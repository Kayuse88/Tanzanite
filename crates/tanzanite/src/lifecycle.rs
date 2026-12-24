//! Lifecycle hooks and operations registered by application code.
use std::{collections::BTreeSet, fmt, future::Future, pin::Pin, sync::Arc, time::Duration};

use anyhow::{ensure, Result};

use crate::{
    builder::valid_name, EndpointTarget, Resource, ResourceKindSpec, ResourceLifecycle,
    ResourceRef, ResourceSpec, ResourceStatus,
};

/// Lifecycle hooks run once for the logical resource, including all its replicas.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceEvent {
    Starting,
    Started,
    Ready,
    Stopping,
    Stopped,
    Completed,
}

/// A snapshot of the resource at the time a hook or custom command is invoked.
/// Endpoints are the stable, host-visible addresses. Credentials are not exposed.
#[derive(Clone, Debug)]
pub struct ResourceContext {
    pub status: ResourceStatus,
    pub replicas: u16,
}

type Callback =
    dyn Fn(ResourceContext) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync;

/// A named operation supplied by the Host author. Remote clients can select
/// only the declared names and cannot supply executable paths or arguments.
#[derive(Clone)]
pub struct ResourceCommand {
    pub name: String,
    callback: Arc<Callback>,
}

impl fmt::Debug for ResourceCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResourceCommand")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl ResourceCommand {
    fn new<F, Fut>(name: String, callback: F) -> Self
    where
        F: Fn(ResourceContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self {
            name,
            callback: Arc::new(move |ctx| Box::pin(callback(ctx))),
        }
    }

    pub async fn invoke(&self, context: ResourceContext) -> Result<()> {
        (self.callback)(context).await
    }
}

/// Timing applies to each probe independently. A failed first probe never
/// opens the readiness gate, even when a retry budget is configured.
#[derive(Clone, Debug)]
pub struct HealthPolicy {
    pub interval: Duration,
    pub timeout: Duration,
    pub retry_interval: Duration,
    pub retries: u32,
}

impl Default for HealthPolicy {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(2),
            retry_interval: Duration::from_millis(500),
            retries: 0,
        }
    }
}

impl<K> Resource<'_, K> {
    /// Publish one logical service with a pool of independently launched instances.
    pub fn replicas(self, count: u16) -> Self {
        self.update(|spec| spec.replicas = count)
    }

    /// Leave this service stopped until a Start request. Dependents remain pending.
    pub fn explicit_start(self) -> Self {
        self.update(|spec| spec.explicit_start = true)
    }

    /// Wait only until every instance is running, without waiting for health checks.
    pub fn wait_start(self, service: impl Into<ResourceRef>) -> Self {
        let service = service.into();
        self.update(|spec| spec.wait_for_start.push(service))
    }

    /// Invoke an asynchronous callback at a lifecycle transition.
    pub fn on<F, Fut>(self, event: ResourceEvent, callback: F) -> Self
    where
        F: Fn(ResourceContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let hook = ResourceCommand::new(format!("{event:?}"), callback);
        self.update(|spec| spec.hooks.push((event, hook)))
    }

    /// Register an operation for the CLI and dashboard.
    pub fn command<F, Fut>(self, name: impl Into<String>, callback: F) -> Self
    where
        F: Fn(ResourceContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let command = ResourceCommand::new(name.into(), callback);
        self.update(|spec| spec.commands.push(command))
    }

    /// Interval between successful health checks.
    pub fn health_interval(self, interval: Duration) -> Self {
        self.update(|spec| spec.health_policy.interval = interval)
    }
    /// Timeout per health check.
    pub fn health_timeout(self, timeout: Duration) -> Self {
        self.update(|spec| spec.health_policy.timeout = timeout)
    }
    /// Interval between attempts when a check has failed.
    pub fn health_retry_interval(self, interval: Duration) -> Self {
        self.update(|spec| spec.health_policy.retry_interval = interval)
    }
    /// Number of consecutive failures to retry before reporting an unhealthy state.
    pub fn health_retries(self, retries: u32) -> Self {
        self.update(|spec| spec.health_policy.retries = retries)
    }
}

impl ResourceSpec {
    /// Workload names used by DCP for this logical declaration.
    pub fn instances(&self) -> impl Iterator<Item = String> + '_ {
        (1..=self.replicas).map(|i| {
            if self.replicas == 1 {
                self.name.clone()
            } else {
                format!("{}-{i}", self.name)
            }
        })
    }

    pub(crate) fn validate_lifecycle(&self) -> Result<()> {
        let name = &self.name;
        ensure!(self.replicas > 0, "replicas must be positive on '{name}'");
        if self.lifecycle == ResourceLifecycle::StartupTask {
            ensure!(
                self.replicas == 1 && !self.explicit_start && self.commands.is_empty(),
                "startup task '{name}' cannot have replicas, explicit start or commands"
            );
        }
        if self.interactive {
            ensure!(
                cfg!(unix) && self.replicas == 1 && self.lifecycle == ResourceLifecycle::Service,
                "interactive() on '{name}' requires a single service process on Unix"
            );
        }
        if self.replicas > 1 {
            ensure!(
                !self.is_persistent_container(),
                "persistent container '{name}' cannot be replicated"
            );
            if let ResourceKindSpec::Container { options, .. } = &self.kind {
                ensure!(
                    options.data_password.is_none(),
                    "data store '{name}' requires a single writer"
                );
            }
            if matches!(self.kind, ResourceKindSpec::Process { .. }) {
                ensure!(
                    self.endpoints
                        .iter()
                        .all(|e| matches!(e.target, EndpointTarget::Dynamic { .. })),
                    "replicated process '{name}' requires dynamic listening ports"
                );
            }
        }
        let policy = &self.health_policy;
        ensure!(
            !policy.interval.is_zero()
                && !policy.timeout.is_zero()
                && !policy.retry_interval.is_zero(),
            "health timings must be positive on '{name}'"
        );
        let mut names = BTreeSet::new();
        for cmd in &self.commands {
            ensure!(
                valid_name(&cmd.name) && !matches!(cmd.name.as_str(), "start" | "stop" | "restart"),
                "invalid custom command '{}' on '{name}'",
                cmd.name
            );
            ensure!(
                names.insert(&cmd.name),
                "duplicate command '{}' on '{name}'",
                cmd.name
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ResourceBuilder;

    fn invalid(configure: impl FnOnce(&ResourceBuilder), expected: &str) {
        let app = ResourceBuilder::new();
        configure(&app);
        let error = app.validate().unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }

    #[test]
    fn instances_cannot_shadow_workloads_or_groups() {
        for replicas in [1, 2] {
            invalid(
                |app| {
                    app.add_process("server", "serve").replicas(3);
                    app.add_process("server-2", "serve").replicas(replicas);
                },
                "duplicate workload",
            );
        }
        let app = ResourceBuilder::new();
        app.add_process("api", "serve")
            .replicas(2)
            .http_endpoint("PORT");
        app.validate().unwrap();
        assert_eq!(
            app.model().resources[0].instances().collect::<Vec<_>>(),
            ["api-1", "api-2"]
        );
    }

    #[test]
    fn invalid_replica_configurations_are_rejected_before_startup() {
        invalid(
            |app| {
                app.add_process("api", "serve").replicas(0);
            },
            "positive",
        );
        invalid(
            |app| {
                app.add_process("api", "serve")
                    .http_endpoint(80)
                    .replicas(2);
            },
            "dynamic listening ports",
        );
        invalid(
            |app| {
                app.add_process("api", "serve")
                    .replicas(2)
                    .env("TANZANITE_INSTANCE_NAME", "bad");
            },
            "reserved",
        );
        invalid(
            |app| {
                app.add_process("api", "serve")
                    .replicas(2)
                    .http_endpoint("TANZANITE_REPLICA_INDEX");
            },
            "already assigned",
        );
        invalid(
            |app| {
                app.add_process("api", "serve").replicas(2).interactive();
            },
            "interactive",
        );
        invalid(
            |app| {
                app.add_process("setup", "bin")
                    .explicit_start()
                    .run_to_completion();
            },
            "startup task",
        );
    }

    #[test]
    fn checks_require_positive_timings_and_commands_use_distinct_names() {
        invalid(
            |app| {
                app.add_process("api", "bin")
                    .health_retry_interval(Duration::ZERO);
            },
            "positive",
        );
        invalid(
            |app| {
                app.add_process("api", "bin").health_timeout(Duration::ZERO);
            },
            "positive",
        );
        invalid(
            |app| {
                app.add_process("api", "bin")
                    .health_interval(Duration::ZERO);
            },
            "positive",
        );
        for name in ["start", "stop", "restart", "has spaces", "../api", ""] {
            invalid(
                |app| {
                    app.add_process("api", "bin")
                        .command(name, |_| async { Ok(()) });
                },
                "invalid custom command",
            );
        }
        invalid(
            |app| {
                app.add_process("api", "bin")
                    .command("clear", |_| async { Ok(()) })
                    .command("clear", |_| async { Ok(()) });
            },
            "duplicate command",
        );
    }

    #[test]
    fn manual_start_propagates_through_waits_but_never_references() {
        let app = ResourceBuilder::new();
        let web = app.add_process("web", "bin");
        let api = app.add_process("api", "bin");
        let db = app
            .add_container("db", "test")
            .endpoint("db", 8000)
            .explicit_start();
        web.wait(api);
        api.wait_start(db);
        app.add_process("observer", "bin").reference(db);
        app.validate().unwrap();
        assert_eq!(
            app.model().deferred_resources(),
            BTreeSet::from(["db", "api", "web"])
        );
        db.wait_start(web);
        assert!(app.validate().unwrap_err().to_string().contains("cyclic"));
    }
}
