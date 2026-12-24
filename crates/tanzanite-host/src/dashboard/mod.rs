//! Per-run dashboard. The CLI control socket and its bearer token stay private.
mod telemetry;
#[cfg(test)]
mod tests;
mod ui;

use std::env;
use std::ffi::OsString;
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
use tanzanite::{AppModel, ResourceLifecycle, SessionDescriptor};
use tokio::net::TcpListener;
use tokio::process::Command;
use uuid::Uuid;

use crate::control::{Action, Api, ResourceView};

pub(super) struct Dashboard {
    listener: TcpListener,
    collector: TcpListener,
    origin: String,
    open: bool,
}

impl Dashboard {
    pub(super) async fn bind(model: &AppModel) -> Result<Option<Self>> {
        if !flag("TANZANITE_DASHBOARD", true)? {
            return Ok(None);
        }
        let open = flag(
            "TANZANITE_DASHBOARD_OPEN",
            open_by_default(model, |key| env::var_os(key)),
        )?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .context("bind local dashboard")?;
        let origin = format!("http://{}", listener.local_addr()?);
        let collector = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .context("bind dashboard OTLP receiver")?;
        Ok(Some(Self {
            listener,
            collector,
            origin,
            open,
        }))
    }

    pub(super) fn collector_address(&self) -> Result<std::net::SocketAddr> {
        Ok(self.collector.local_addr()?)
    }

    pub(super) fn origin(&self) -> &str {
        &self.origin
    }

    pub(super) async fn serve(self, api: Api, descriptor: &SessionDescriptor) -> Result<()> {
        let stop = api.stop.clone();
        let collector = telemetry::Collector::new(api.parameters.redactor.clone());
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
            .route(
                "/api/sessions/{id}/resources/{name}/{action}",
                post(resource_action),
            )
            .route(
                "/api/sessions/{id}/resources/{name}/commands/{command}",
                post(custom_command),
            )
            .route(
                "/api/sessions/{id}/resources/{name}/input",
                post(input).layer(axum::extract::DefaultBodyLimit::max(512)),
            )
            .route("/api/sessions/{id}/stop", post(shutdown))
            .with_state(Arc::new(session))
            .merge(collector.dashboard())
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
        tokio::select! {
            result = axum::serve(self.listener, routes).with_graceful_shutdown(stop.clone().cancelled_owned()) => result.context("dashboard server stopped"),
            result = axum::serve(self.collector, collector.ingestion()).with_graceful_shutdown(stop.cancelled_owned()) => result.context("OTLP receiver stopped")
        }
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

// IDE launches may have no terminal, even on a local desktop.
fn open_by_default(model: &AppModel, get: impl Fn(&str) -> Option<OsString>) -> bool {
    let ci = get("CI").is_some_and(|value| {
        !value.is_empty() && value != "0" && !value.to_string_lossy().eq_ignore_ascii_case("false")
    });
    let present = |key| get(key).is_some_and(|value| !value.is_empty());
    let ssh = ["SSH_CLIENT", "SSH_CONNECTION", "SSH_TTY"]
        .into_iter()
        .any(present);
    let desktop = !cfg!(target_os = "linux") || present("DISPLAY") || present("WAYLAND_DISPLAY");
    let has_service = model
        .resources
        .iter()
        .any(|resource| resource.lifecycle == ResourceLifecycle::Service);
    has_service && desktop && !ci && !ssh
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

async fn input(
    State(session): State<Arc<Session>>,
    Path((id, name)): Path<(String, String)>,
    line: String,
) -> Result<StatusCode, (StatusCode, String)> {
    if session.id != id {
        return Err((StatusCode::NOT_FOUND, "unknown session".into()));
    }
    session.api.input(&name, &line)
}

async fn custom_command(
    State(session): State<Arc<Session>>,
    Path((id, name, command)): Path<(String, String, String)>,
) -> Result<StatusCode, (StatusCode, String)> {
    if session.id != id {
        return Err((StatusCode::NOT_FOUND, "unknown session".into()));
    }
    session.api.invoke(&name, &command).await
}

async fn resource_action(
    State(session): State<Arc<Session>>,
    Path((id, name, action)): Path<(String, String, Action)>,
) -> Response {
    if session.id != id {
        return StatusCode::NOT_FOUND.into_response();
    }
    session.api.act(&name, action).await.into_response()
}

async fn shutdown(State(session): State<Arc<Session>>, Path(id): Path<String>) -> StatusCode {
    if session.id != id {
        return StatusCode::NOT_FOUND;
    }
    session.api.stop.cancel();
    StatusCode::ACCEPTED
}
