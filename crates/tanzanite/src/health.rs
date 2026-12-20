use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::ResourceSpec;

/// The outcome of a check, independent of the service's process or container state.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum HealthStatus {
    Checking,
    Healthy,
    Degraded,
    Unhealthy,
}

/// A custom check can include a diagnostic for users of the Host.
/// Keep credentials and private data out of the message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HealthReport {
    pub status: HealthStatus,
    pub message: Option<String>,
}

impl HealthReport {
    pub fn healthy() -> Self {
        HealthStatus::Healthy.into()
    }

    pub fn degraded(reason: impl Into<String>) -> Self {
        Self {
            status: HealthStatus::Degraded,
            message: Some(reason.into()),
        }
    }

    pub fn unhealthy(reason: impl Into<String>) -> Self {
        Self {
            status: HealthStatus::Unhealthy,
            message: Some(reason.into()),
        }
    }
}

impl From<HealthStatus> for HealthReport {
    fn from(status: HealthStatus) -> Self {
        Self {
            status,
            message: None,
        }
    }
}

/// Input to one invocation of a custom check.
#[derive(Clone, Debug)]
pub struct HealthCheckContext {
    pub resource: String,
    /// Backend addresses keyed by endpoint name, bypassing the DCP service proxy.
    pub endpoints: BTreeMap<String, SocketAddr>,
}

type CheckFuture = Pin<Box<dyn Future<Output = HealthReport> + Send>>;

/// A service check run by the Host.
#[derive(Clone)]
pub enum HealthCheck {
    Http {
        endpoint: Option<String>,
        path: String,
    },
    Tcp {
        endpoint: String,
    },
    Custom {
        name: String,
        check: Arc<dyn Fn(HealthCheckContext) -> CheckFuture + Send + Sync>,
    },
}

impl fmt::Debug for HealthCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http { endpoint, path } => f
                .debug_struct("Http")
                .field("endpoint", endpoint)
                .field("path", path)
                .finish(),
            Self::Tcp { endpoint } => f.debug_struct("Tcp").field("endpoint", endpoint).finish(),
            Self::Custom { name, .. } => f
                .debug_struct("Custom")
                .field("name", name)
                .finish_non_exhaustive(),
        }
    }
}

impl HealthCheck {
    /// Resolve the endpoint for a built-in check. An implicit HTTP check uses
    /// the endpoint named `http` or the only endpoint on the resource.
    pub fn endpoint<'a>(&'a self, spec: &'a ResourceSpec) -> Option<&'a str> {
        match self {
            Self::Tcp { endpoint }
            | Self::Http {
                endpoint: Some(endpoint),
                ..
            } => Some(endpoint),
            Self::Http { endpoint: None, .. } => match spec.endpoints.as_slice() {
                [single] => Some(&single.name),
                endpoints => endpoints
                    .iter()
                    .find(|e| e.name == "http")
                    .map(|e| e.name.as_str()),
            },
            Self::Custom { .. } => None,
        }
    }

    pub(crate) fn validate(&self, spec: &ResourceSpec) -> Result<()> {
        match self {
            Self::Custom { name, .. } => {
                ensure!(
                    !name.trim().is_empty(),
                    "empty health check name on '{}'",
                    spec.name
                );
                return Ok(());
            }
            Self::Http { path, .. } => ensure!(
                path.starts_with('/')
                    && !path.starts_with("//")
                    && !path.contains(['\\', '#'])
                    && !path.chars().any(|c| c.is_control() || c.is_whitespace()),
                "HTTP health check on '{}' requires a local absolute path such as /health",
                spec.name
            ),
            Self::Tcp { .. } => {}
        }
        let endpoint = self.endpoint(spec).with_context(|| format!(
            "HTTP health check on '{}' needs an 'http' endpoint, a single endpoint, or an explicit endpoint via with_http_health_check_on",
            spec.name
        ))?;
        ensure!(
            spec.endpoints.iter().any(|e| e.name == endpoint),
            "health check references unknown endpoint '{}.{endpoint}'",
            spec.name
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ResourceBuilder;

    #[test]
    fn http_resolves_named_or_only_endpoint_after_the_whole_declaration() {
        let mut app = ResourceBuilder::new();
        app.add_process("api", "server")
            .with_http_health_check("/health?mode=ready")
            .tcp("admin", 3001)
            .listen_tcp("http", "PORT")
            .with_http_health_check_on("admin", "/live");
        app.add_container("cache", "cache")
            .tcp("management", 9000)
            .with_http_health_check("/ready");
        app.validate().unwrap();

        let api = &app.model().resources[0];
        assert_eq!(api.health_checks[0].endpoint(api), Some("http"));
        assert_eq!(api.health_checks[1].endpoint(api), Some("admin"));
        let cache = &app.model().resources[1];
        assert_eq!(cache.health_checks[0].endpoint(cache), Some("management"));
    }

    #[test]
    fn check_targets_must_be_unambiguous_and_exist_on_the_service() {
        for case in ["none", "ambiguous", "http", "tcp", "blank"] {
            let mut app = ResourceBuilder::new();
            let mut server = app.add_process("api", "server");
            match case {
                "none" => server.with_http_health_check("/health"),
                "ambiguous" => server
                    .tcp("web", 80)
                    .tcp("admin", 90)
                    .with_http_health_check("/"),
                "http" => server
                    .tcp("web", 80)
                    .with_http_health_check_on("admin", "/"),
                "tcp" => server.with_tcp_health_check("db"),
                _ => server.with_health_check(" ", |_| async { HealthStatus::Healthy }),
            };
            let error = app.validate().unwrap_err().to_string();
            assert!(
                error.contains("api") && error.contains("health check"),
                "{error}"
            );
        }
    }

    #[test]
    fn http_rejects_urls_and_malformed_paths() {
        for path in [
            "",
            "health",
            "http://other/",
            "//other",
            "/\\other",
            "/a b",
            "/a\r\n",
            "/#fragment",
        ] {
            let mut app = ResourceBuilder::new();
            app.add_process("web", "server")
                .tcp("http", 80)
                .with_http_health_check(path);
            assert!(app
                .validate()
                .unwrap_err()
                .to_string()
                .contains("local absolute path"));
        }
    }

    #[tokio::test]
    async fn custom_checks_receive_context_and_accept_status_or_report() {
        let mut app = ResourceBuilder::new();
        app.add_process("worker", "run")
            .with_health_check("basic", |ctx| async move {
                assert_eq!(ctx.resource, "worker");
                HealthStatus::Healthy
            })
            .with_health_check("queue", |_| async { HealthReport::degraded("slow") });
        app.validate().unwrap();
        let model = app.model().clone();
        let checks = &model.resources[0].health_checks;
        let ctx = HealthCheckContext {
            resource: "worker".into(),
            endpoints: BTreeMap::new(),
        };
        let [HealthCheck::Custom { check: basic, .. }, HealthCheck::Custom { check: queue, .. }] =
            &checks[..]
        else {
            panic!("expected two custom checks");
        };
        assert_eq!(basic(ctx.clone()).await, HealthReport::healthy());
        let report = queue(ctx).await;
        assert_eq!(report.status, HealthStatus::Degraded);
        assert_eq!(report.message.as_deref(), Some("slow"));
    }
}
