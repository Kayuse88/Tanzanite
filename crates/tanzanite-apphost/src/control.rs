use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tanzanite_core::{sessions_dir, AppModel, ResourceStatus, SessionDescriptor};
use tanzanite_dcp::DcpClient;
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

use crate::observe::{kind, Observation};

#[derive(Clone)]
pub(crate) struct Api {
    pub client: DcpClient,
    pub model: Arc<AppModel>,
    pub observed: Arc<Observation>,
    pub stop: CancellationToken,
}

pub(crate) fn router(api: Api, token: &str) -> Router {
    let bearer = format!("Bearer {token}");
    Router::new()
        .route("/v1/resources", get(resources))
        .route("/v1/logs/{name}", get(logs))
        .route("/v1/stop", post(stop))
        .with_state(api)
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            let valid = request
                .headers()
                .get(header::AUTHORIZATION)
                .is_some_and(|value| value.as_bytes() == bearer.as_bytes());
            async move {
                if valid {
                    next.run(request).await
                } else {
                    StatusCode::UNAUTHORIZED.into_response()
                }
            }
        }))
}

async fn resources(
    State(api): State<Api>,
) -> Result<Json<Vec<ResourceStatus>>, (StatusCode, String)> {
    api.model
        .resources
        .iter()
        .map(|spec| api.observed.status(spec))
        .collect::<Result<Vec<_>>>()
        .map(Json)
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))
}

#[derive(Deserialize)]
struct Logs {
    #[serde(default)]
    follow: bool,
    source: Option<String>,
}

async fn logs(State(api): State<Api>, Path(name): Path<String>, Query(q): Query<Logs>) -> Response {
    let Some(spec) = api.model.resources.iter().find(|r| r.name == name) else {
        return (StatusCode::NOT_FOUND, format!("unknown resource '{name}'")).into_response();
    };
    let source = q.source.as_deref().unwrap_or("stdout");
    if !matches!(source, "stdout" | "stderr") {
        return (StatusCode::BAD_REQUEST, "source must be stdout or stderr").into_response();
    }
    match api.client.log(kind(spec), &name, source, q.follow).await {
        Ok(response) => Body::from_stream(response.bytes_stream()).into_response(),
        Err(error) => (StatusCode::BAD_GATEWAY, error.to_string()).into_response(),
    }
}

async fn stop(State(api): State<Api>) -> StatusCode {
    api.stop.cancel();
    StatusCode::ACCEPTED
}

pub(crate) struct Registration(PathBuf);

impl Registration {
    pub fn publish(session: &SessionDescriptor) -> Result<Self> {
        let dir = sessions_dir()?;
        let path = dir.join(format!("{}.json", session.run_id));
        let temporary = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(temporary.as_file(), session)?;
        temporary
            .persist_noclobber(&path)
            .with_context(|| format!("publish session {}", session.run_id))?;
        Ok(Self(path))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
