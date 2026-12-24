//! Declare local processes and containers, then run them in a DCP session.
//!
//! ```no_run
//! use tanzanite_host::Host;
//!
//! # async fn example() -> anyhow::Result<()> {
//! let host = Host::new();
//! host.add_process("check", "rustc").arg("--version").run_to_completion();
//! host.run().await
//! # }
//! ```

mod certificates;
mod compose;
mod control;
mod dashboard;
mod dcp;
mod discovery;
mod environment;
mod health;
mod input;
mod observe;
mod parameters;
mod redaction;
mod running;
mod runtime;
pub use running::RunningApplication;

use std::collections::BTreeMap;
use std::fmt;
use std::ops::{Deref, DerefMut};

use anyhow::Result;
use tanzanite::ProcessPreparation;
pub use tanzanite::{
    expr, AppModel, Container, ContainerLifetime, ContainerMount, ContainerOptions, Database,
    DockerBuild, Dockerfile, EndpointRef, EndpointTarget, EnvValue, HealthCheck,
    HealthCheckContext, HealthPolicy, HealthReport, HealthStatus, MountSource, OtlpProtocol,
    Parameter, ParameterKind, ParameterSpec, Process, ReferenceExpression, Resource,
    ResourceBuilder, ResourceContext, ResourceEvent, ResourceRef, ResourceStatus, ServiceReference,
};

/// Declare local resources and their dependencies before building an application.
///
/// Resource methods and integration traits are available directly on the Host
/// through its [`ResourceBuilder`].
#[derive(Default)]
pub struct Host {
    builder: ResourceBuilder,
}

impl Host {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate the declarations and transfer ownership to an [`Application`].
    /// This works without an async runtime. Project builds, address allocation
    /// and DCP startup are deferred until [`Application::run`].
    ///
    /// ```
    /// use tanzanite_host::Host;
    ///
    /// let host = Host::new();
    /// let api = host.add_process("api", "./api").http_endpoint("PORT");
    /// host.add_process("web", "./web").reference(api).wait(api);
    /// let app = host.build()?;
    /// assert_eq!(app.model().resources.len(), 2);
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    ///
    /// Building consumes the Host. Finish configuring all handles first.
    ///
    /// ```compile_fail,E0505
    /// use tanzanite_host::Host;
    ///
    /// let host = Host::new();
    /// let api = host.add_process("api", "./api");
    /// let app = host.build().unwrap();
    /// api.http_endpoint("PORT"); // The handle still borrows the consumed Host.
    /// ```
    pub fn build(self) -> Result<Application> {
        self.validate()?;
        let (model, preparations) = self.builder.into_parts();
        Ok(Application {
            model,
            preparations,
        })
    }

    /// Build and run the application in one step, equivalent to `host.build()?.run().await`.
    pub async fn run(self) -> Result<()> {
        self.build()?.run().await
    }
}

impl Deref for Host {
    type Target = ResourceBuilder;

    fn deref(&self) -> &Self::Target {
        &self.builder
    }
}

impl DerefMut for Host {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.builder
    }
}

/// A validated application, ready to run once. Created by [`Host::build`].
pub struct Application {
    model: AppModel,
    preparations: BTreeMap<String, ProcessPreparation>,
}

impl Application {
    /// Borrow the validated declarations before runtime defaults and endpoint
    /// addresses are applied. Unlike [`ResourceBuilder::model`], this does not copy them.
    pub fn model(&self) -> &AppModel {
        &self.model
    }

    /// Prepare the registered projects and run the application in a DCP session.
    pub async fn run(self) -> Result<()> {
        if let Some(dir) = std::env::var_os("TANZANITE_PUBLISH_DIR") {
            return compose::from_cli(&self, std::path::Path::new(&dir)).await;
        }
        runtime::run(self).await
    }

    /// Write compose.yaml and a redacted .env.example without preparing
    /// executables, resolving credentials or contacting DCP.
    pub fn publish(&self, directory: impl AsRef<std::path::Path>) -> Result<std::path::PathBuf> {
        compose::publish(self, directory.as_ref())
    }
}

impl fmt::Debug for Application {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Resource arguments and environment values can contain credentials.
        f.debug_struct("Application")
            .field("resource_count", &self.model.resources.len())
            .field("preparation_count", &self.preparations.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    #[test]
    fn build_and_inspect_without_running_preparations() {
        let host = Host::new();
        let api = host
            .add_process_with("api", "input.manifest", async {
                panic!("preparation polled before run")
            })
            .http_endpoint("PORT");
        host.add_process("web", "web").reference(api).wait(api);
        let app = host.build().unwrap();
        let [api, web] = &app.model().resources[..] else {
            panic!("expected API and web")
        };
        assert_eq!(web.references[0].resource, api.name);
        assert_eq!(web.wait_for_ready[0].name, api.name);
        assert_eq!(api.endpoints[0].name, "http");
        drop(app);
    }

    #[test]
    fn build_rejects_an_unknown_dependency() {
        let host = Host::new();
        host.add_process("web", "web").reference("missing-api");
        let error = host.build().unwrap_err().to_string();
        assert!(error.contains("missing-api"), "{error}");
    }

    #[tokio::test]
    async fn invalid_model_never_polls_preparation() {
        let host = Host::new();
        host.add_process_with("duplicate", "input.manifest", async {
            panic!("invalid model began preparing an executable")
        });
        host.add_process("duplicate", "other");
        assert!(host
            .run()
            .await
            .unwrap_err()
            .to_string()
            .contains("duplicate resource"));
    }

    #[tokio::test]
    async fn failed_preparation_identifies_resource_and_preserves_cause() {
        let host = Host::new();
        host.add_process_with("worker", "input.manifest", async {
            bail!("compiler failed")
        });
        let app = host.build().unwrap();
        let error = app.run().await.unwrap_err();
        assert!(error.to_string().contains("preparing process 'worker'"));
        assert_eq!(error.root_cause().to_string(), "compiler failed");
    }
}
