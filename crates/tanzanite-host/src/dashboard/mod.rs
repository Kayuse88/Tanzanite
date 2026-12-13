//! Per-run dashboard. The CLI control socket and its bearer token stay private.
mod telemetry;
#[cfg(test)]
mod tests;
mod ui;

use std::env;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tanzanite::{AppModel, EndpointTarget, ResourceKindSpec, SessionDescriptor};
use tokio::net::TcpListener;
use tokio::process::Command;
use uuid::Uuid;

use crate::control::{Api, ResourceView};

pub(super) struct Dashboard {
    listener: TcpListener,
    origin: String,
    open: bool,
}

impl Dashboard {
    pub(super) async fn bind(model: &mut AppModel) -> Result<Option<Self>> {
        if !flag("TANZANITE_DASHBOARD", true)? {
            return Ok(None);
        }
        let open = flag("TANZANITE_DASHBOARD_OPEN", false)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .context("bind local dashboard")?;
        let origin = format!("http://{}", listener.local_addr()?);
        configure_exporters(model, &origin, |key| env::var_os(key).is_some());
        Ok(Some(Self {
            listener,
            origin,
            open,
        }))
    }

    pub(super) async fn serve(self, api: Api, descriptor: &SessionDescriptor) -> Result<()> {
        let stop = api.stop.clone();
        let session = Session {
            api,
            id: descriptor.run_id.clone(),
            workspace: descriptor.workspace.clone(),
            pid: descriptor.pid,
            started_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64,
        };
        let token = Uuid::new_v4().to_string();
        // A URL fragment isn't sent in the HTTP request. Only the browser gets this
        // token; the OTLP endpoint supplied to processes contains no credentials.
        let url = format!("{}/#token={token}", self.origin);
        let routes = Router::new()
            .route("/api/sessions", get(sessions))
            .route("/api/sessions/{id}/logs", get(logs))
            .route("/api/sessions/{id}/stop", post(shutdown))
            .with_state(Arc::new(session))
            .merge(telemetry::router())
            .merge(ui::router())
            .layer(middleware::from_fn_with_state(
                Arc::new(Access {
                    origin: self.origin,
                    token,
                }),
                authorize,
            ));

        eprintln!("Dashboard: {url}");
        if self.open {
            tokio::spawn(open_browser(url));
        }
        axum::serve(self.listener, routes)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .context("dashboard server stopped")
    }
}

fn flag(key: &str, default: bool) -> Result<bool> {
    match env::var(key) {
        Err(env::VarError::NotPresent) => Ok(default),
        Ok(value) if value == "1" || value.eq_ignore_ascii_case("true") => Ok(true),
        Ok(value) if value == "0" || value.eq_ignore_ascii_case("false") => Ok(false),
        _ => bail!("{key} must be 1, 0, true, or false"),
    }
}

fn configure_exporters(model: &mut AppModel, origin: &str, inherited: impl Fn(&str) -> bool) {
    const SERVICE: &str = "OTEL_SERVICE_NAME";
    const ENDPOINT: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";
    const PROTOCOL: &str = "OTEL_EXPORTER_OTLP_PROTOCOL";
    for resource in &mut model.resources {
        // A container's loopback address would point back inside that container.
        if !matches!(resource.kind, ResourceKindSpec::Process { .. }) {
            continue;
        }
        let defined = |key: &str| {
            let matches_key = |name: &str| {
                if cfg!(windows) {
                    name.eq_ignore_ascii_case(key)
                } else {
                    name == key
                }
            };
            inherited(key)
                || resource.env.keys().any(|k| matches_key(k))
                || resource.endpoints.iter().any(|endpoint| {
                    matches!(&endpoint.target, EndpointTarget::Dynamic { port_env } if matches_key(port_env))
                })
        };
        let service = !defined(SERVICE);
        // Preserve the endpoint/protocol pair for custom collectors, including gRPC.
        let automatic = !defined(ENDPOINT) && !defined(PROTOCOL);
        if service {
            resource
                .env
                .insert(SERVICE.into(), resource.name.clone().into());
        }
        if automatic {
            resource.env.insert(ENDPOINT.into(), origin.into());
            resource.env.insert(PROTOCOL.into(), "http/protobuf".into());
        }
    }
}

async fn open_browser(url: String) {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("/usr/bin/open");
    #[cfg(windows)]
    let mut command = {
        let mut executable = Command::new("rundll32.exe");
        executable.arg("url.dll,FileProtocolHandler");
        executable
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut command = Command::new("xdg-open");
    let status = command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    if !matches!(status, Ok(code) if code.success()) {
        eprintln!("Could not open the browser. Open the Dashboard link above.");
    }
}

struct Access {
    origin: String,
    token: String,
}

async fn authorize(State(access): State<Arc<Access>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let origin = headers.get(header::ORIGIN);
    if host != access.origin.strip_prefix("http://")
        || origin.is_some_and(|v| v.as_bytes() != access.origin.as_bytes())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.uri().path().starts_with("/api/") {
        if !headers
            .get("x-tanzanite-token")
            .is_some_and(|v| v.as_bytes() == access.token.as_bytes())
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if request.method() == axum::http::Method::POST
            && (origin.is_none() || !headers.get("x-tanzanite").is_some_and(|v| v == "dashboard"))
        {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    headers.insert(header::X_FRAME_OPTIONS, "DENY".parse().unwrap());
    response
}

struct Session {
    api: Api,
    id: String,
    workspace: PathBuf,
    pid: u32,
    started_at: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionView {
    id: String,
    workspace: PathBuf,
    pid: u32,
    started_at: u64,
    resources: Vec<ResourceView>,
}

async fn sessions(
    State(session): State<Arc<Session>>,
) -> Result<Json<[SessionView; 1]>, (StatusCode, String)> {
    Ok(Json([SessionView {
        id: session.id.clone(),
        workspace: session.workspace.clone(),
        pid: session.pid,
        started_at: session.started_at,
        resources: session.api.snapshot()?,
    }]))
}

#[derive(Deserialize)]
struct Console {
    name: String,
    source: Option<String>,
    #[serde(default)]
    follow: bool,
}

async fn logs(
    State(session): State<Arc<Session>>,
    Path(id): Path<String>,
    Query(q): Query<Console>,
) -> Response {
    if session.id != id {
        return StatusCode::NOT_FOUND.into_response();
    }
    session
        .api
        .console(&q.name, q.source.as_deref(), q.follow)
        .await
}

async fn shutdown(State(session): State<Arc<Session>>, Path(id): Path<String>) -> StatusCode {
    if session.id != id {
        return StatusCode::NOT_FOUND;
    }
    session.api.stop.cancel();
    StatusCode::ACCEPTED
}
