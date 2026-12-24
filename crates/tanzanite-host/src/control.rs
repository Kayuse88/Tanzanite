mod actions;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{
    stream::{self, BoxStream},
    StreamExt, TryStreamExt,
};
use serde::{Deserialize, Serialize};
use tanzanite::{
    sessions_dir, AppModel, ContainerLifetime, EnvValue, ResourceKindSpec, ResourceSpec,
    ResourceStatus, SessionDescriptor,
};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

use crate::dcp::DcpClient;
use crate::observe::{kind, Observation};
pub(crate) use actions::{Action, Controls};

#[derive(Clone)]
pub(crate) struct Api {
    pub ca: Option<Arc<[u8]>>,
    pub collector: Option<std::net::SocketAddr>,
    pub parameters: Arc<crate::parameters::Parameters>,
    pub inputs: Arc<crate::input::Inputs>,
    pub client: DcpClient,
    pub model: Arc<AppModel>,
    pub observed: Arc<Observation>,
    pub controls: Arc<Controls>,
    pub stop: CancellationToken,
}

pub(crate) fn router(api: Api, token: &str) -> Router {
    let bearer = format!("Bearer {token}");
    Router::new()
        .route("/v1/resources", get(resources))
        .route("/v1/resources/{name}/{action}", post(resource_action))
        .route(
            "/v1/resources/{name}/commands/{command}",
            post(custom_command),
        )
        .route(
            "/v1/resources/{name}/input",
            post(input).layer(axum::extract::DefaultBodyLimit::max(512)),
        )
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

#[derive(Serialize)]
pub(crate) struct ResourceView {
    #[serde(flatten)]
    pub(crate) status: ResourceStatus,
    command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    commands: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    interactive: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    replicas: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lifetime: Option<ContainerLifetime>,
    dependencies: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    endpoint_schemes: BTreeMap<String, String>,
    actions: &'static [Action],
    generation: u64,
}

impl ResourceView {
    fn new(spec: &ResourceSpec, observed: &Observation) -> Result<Self> {
        // Keep private paths, mount sources, arguments and environment values
        // out of the dashboard and exported snapshots.
        let (command, lifetime) = match &spec.kind {
            ResourceKindSpec::Container { image, options } => {
                (image.clone(), Some(options.lifetime))
            }
            ResourceKindSpec::Process { program, .. } => (
                program
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                None,
            ),
        };
        Ok(Self {
            status: observed.status(spec)?,
            commands: Vec::new(),
            interactive: spec.interactive,
            replicas: if spec.replicas > 1 {
                observed
                    .instances(spec)?
                    .into_iter()
                    .map(|s| (s.name, s.state))
                    .collect()
            } else {
                BTreeMap::new()
            },
            command,
            lifetime,
            actions: &[],
            generation: 0,
            endpoint_schemes: spec
                .endpoints
                .iter()
                .filter_map(|e| {
                    e.scheme
                        .as_ref()
                        .map(|scheme| (e.name.clone(), scheme.clone()))
                })
                .collect(),
            dependencies: spec
                .wait_dependencies()
                .chain(spec.references.iter().map(|r| r.resource.as_str()))
                .chain(
                    spec.env
                        .values()
                        .flat_map(EnvValue::endpoints)
                        .map(|e| e.resource.as_str()),
                )
                .map(str::to_owned)
                .collect(),
        })
    }
}

async fn resources(
    State(api): State<Api>,
) -> Result<Json<Vec<ResourceView>>, (StatusCode, String)> {
    api.snapshot().map(Json)
}

async fn input(
    State(api): State<Api>,
    Path(name): Path<String>,
    line: String,
) -> Result<StatusCode, (StatusCode, String)> {
    api.input(&name, &line)
}

async fn custom_command(
    State(api): State<Api>,
    Path((name, command)): Path<(String, String)>,
) -> Result<StatusCode, (StatusCode, String)> {
    api.invoke(&name, &command).await
}

async fn resource_action(
    State(api): State<Api>,
    Path((name, action)): Path<(String, Action)>,
) -> Result<StatusCode, (StatusCode, String)> {
    api.act(&name, action).await
}

#[derive(Deserialize)]
struct Logs {
    #[serde(default)]
    follow: bool,
    source: Option<String>,
}

async fn logs(State(api): State<Api>, Path(name): Path<String>, Query(q): Query<Logs>) -> Response {
    api.console(&name, q.source.as_deref(), q.follow).await
}

impl Api {
    pub(crate) fn snapshot(&self) -> Result<Vec<ResourceView>, (StatusCode, String)> {
        self.model
            .resources
            .iter()
            .map(|spec| {
                let mut view = self.controls.view(spec, &self.observed)?;
                for message in [&mut view.status.message, &mut view.status.health_message]
                    .into_iter()
                    .flatten()
                {
                    *message = self.parameters.redactor.redact(message);
                }
                Ok(view)
            })
            .collect::<Result<Vec<_>>>()
            .map_err(|e| {
                (
                    StatusCode::BAD_GATEWAY,
                    self.parameters.redactor.redact(&e.to_string()),
                )
            })
    }

    pub(crate) async fn console(&self, name: &str, source: Option<&str>, follow: bool) -> Response {
        let Some(spec) = self
            .model
            .resources
            .iter()
            .find(|r| r.name == name || r.instances().any(|n| n == name))
        else {
            return (StatusCode::NOT_FOUND, format!("unknown resource '{name}'")).into_response();
        };
        let source = source.unwrap_or("stdout");
        if !matches!(source, "stdout" | "stderr") {
            return (StatusCode::BAD_REQUEST, "source must be stdout or stderr").into_response();
        }
        let grouped = spec.replicas > 1 && spec.name == name;
        let instances = spec.instances().filter(|n| spec.name == name || n == name);
        let streams = stream::iter(instances)
            .map(|instance| async move {
                let response = self
                    .client
                    .log(kind(spec), &instance, source, follow)
                    .await?;
                let stream = self.parameters.redactor.stream(response);
                Ok::<_, anyhow::Error>(if grouped {
                    labeled(&instance, stream)
                } else {
                    stream
                })
            })
            .buffered(16)
            .try_collect::<Vec<_>>()
            .await;
        let streams = match streams {
            Ok(streams) => streams,
            Err(error) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    self.parameters.redactor.redact(&error.to_string()),
                )
                    .into_response()
            }
        };
        (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            Body::from_stream(stream::select_all(streams)),
        )
            .into_response()
    }
}

type LogStream = BoxStream<'static, Result<Bytes, reqwest::Error>>;

/// Add labels only after redacting each stream independently. Merge whole
/// lines so a partial read cannot interleave output from another instance.
/// Flush long unterminated lines periodically to keep buffering bounded.
fn labeled(name: &str, source: LogStream) -> LogStream {
    let state = (source.fuse(), format!("[{name}] "), Vec::new());
    stream::try_unfold(state, |(mut source, prefix, mut pending)| async move {
        let mut output = Vec::new();
        while let Some(chunk) = source.try_next().await? {
            for part in chunk.split_inclusive(|b| *b == b'\n') {
                pending.extend_from_slice(part);
                if pending.ends_with(b"\n") || pending.len() >= 64 * 1024 {
                    output.extend_from_slice(prefix.as_bytes());
                    output.append(&mut pending);
                    if !output.ends_with(b"\n") {
                        output.push(b'\n');
                    }
                }
            }
            if !output.is_empty() {
                return Ok(Some((Bytes::from(output), (source, prefix, pending))));
            }
        }
        if pending.is_empty() {
            return Ok(None);
        }
        output.extend_from_slice(prefix.as_bytes());
        output.append(&mut pending);
        output.push(b'\n');
        Ok(Some((Bytes::from(output), (source, prefix, pending))))
    })
    .boxed()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;
    use serde_json::json;

    #[tokio::test]
    async fn labels_only_whole_redacted_lines_in_group_output() {
        let data = ["a sec", "ret", " here\nbe", "ta\nlast"]
            .map(|part| Ok::<_, std::io::Error>(Bytes::from_static(part.as_bytes())));
        let body = reqwest::Body::wrap_stream(stream::iter(data));
        let response = reqwest::Response::from(axum::http::Response::new(body));
        let mask = crate::redaction::Redactor::new(["secret".to_owned()]);
        let output = labeled("api-2", mask.stream(response))
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert_eq!(
            output.concat(),
            b"[api-2] a *** here\n[api-2] beta\n[api-2] last\n"
        );
    }

    #[test]
    fn discovery_exposes_provider_names_and_schemes_without_connection_strings() {
        let app = Host::new();
        app.add_process("orders", "server")
            .endpoint("admin", 8080)
            .endpoint_scheme("admin", "http")
            .connection_string("private-value");
        app.add_process("api", "api").reference_as("orders", "db");
        let app = app.build().unwrap();
        let observed = Observation::default();
        let view = |i: usize| {
            serde_json::to_value(ResourceView::new(&app.model().resources[i], &observed).unwrap())
                .unwrap()
        };
        assert_eq!(view(0)["endpoint_schemes"], json!({"admin": "http"}));
        assert_eq!(view(1)["dependencies"], json!(["orders"]));
        for resource in [view(0), view(1)] {
            assert!(!resource.to_string().contains("private-value"));
        }
    }

    #[test]
    fn resource_dependencies_include_readiness_and_completion() {
        let app = Host::new();
        let db = app
            .add_container("db", "postgres")
            .endpoint("sql", 5432)
            .get_endpoint("sql");
        app.add_process("migrate", "migrate")
            .wait(&db)
            .run_to_completion();
        app.add_process("api", "server")
            .wait("db")
            .env("DB_ADDR", db.address())
            .wait_completion("migrate");
        let app = app.build().unwrap();
        let observed = Observation::default();
        let deps = |i: usize| {
            ResourceView::new(&app.model().resources[i], &observed)
                .unwrap()
                .dependencies
        };
        assert_eq!(deps(1), BTreeSet::from(["db".into()]));
        assert_eq!(deps(2), BTreeSet::from(["db".into(), "migrate".into()]));
    }

    #[test]
    fn resource_view_preserves_status_and_only_exposes_display_metadata() {
        let app = Host::new();
        let cache = app
            .add_container("cache", "redis:7")
            .lifetime(ContainerLifetime::Persistent)
            .entrypoint("/private/server")
            .args(["--password", "secret"])
            .bind_mount_read_only("private/files", "/conf")
            .endpoint("redis", 6379)
            .get_endpoint("redis");
        let db = app
            .add_container("db", "postgres:17")
            .endpoint("db", 5432)
            .get_endpoint("db");
        let queue = app
            .add_process("queue", "worker")
            .endpoint("admin", 4000)
            .get_endpoint("admin");
        app.add_process("api", "private/bin/server")
            .arg("--password=secret")
            .cwd("private")
            .env("TOKEN", "secret")
            .env("DB", db.address())
            .env("CACHE", cache.address())
            .wait_tcp(queue)
            .wait_tcp(cache);
        let app = app.build().unwrap();

        let observed = Observation::default();
        let view =
            |spec| serde_json::to_value(ResourceView::new(spec, &observed).unwrap()).unwrap();
        let resources = &app.model().resources;
        let cache = view(&resources[0]);
        assert_eq!(cache["command"], "redis:7");
        assert_eq!(cache["lifetime"], "Persistent");
        assert_eq!(view(&resources[1])["lifetime"], "Session");
        assert!(!cache.to_string().contains("private"));
        assert!(!cache.to_string().contains("secret"));
        assert_eq!(cache["dependencies"], json!([]));

        let api = view(&resources[3]);
        assert_eq!(
            api,
            json!({
                "name": "api", "kind": "process", "state": "Pending",
                "pid": null, "endpoints": {}, "message": null,
                "command": "server", "dependencies": ["cache", "db", "queue"],
                "actions": [], "generation": 0
            })
        );
        // The existing CLI decodes this same payload as ResourceStatus.
        let status: ResourceStatus = serde_json::from_value(api).unwrap();
        assert_eq!(status.name, "api");
    }
}
