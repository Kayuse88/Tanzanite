//! Declare local processes and containers, then run them in a DCP session.
//!
//! ```no_run
//! use tanzanite_host::Host;
//!
//! # async fn example() -> anyhow::Result<()> {
//! let mut host = Host::new();
//! host.add_process("check", "rustc").arg("--version").run_to_completion();
//! host.run().await
//! # }
//! ```

mod control;
mod dashboard;
mod dcp;
mod discovery;
mod environment;
mod health;
mod observe;
mod runtime;

use std::ops::{Deref, DerefMut};

use anyhow::Result;
pub use tanzanite::{
    AppModel, Container, EndpointRef, EnvValue, HealthCheck, HealthCheckContext, HealthReport,
    HealthStatus, Process, Resource, ResourceBuilder, ResourceRef, ServiceReference,
};

/// A local runtime for a Tanzanite application.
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

    /// Validate the application, prepare its resources, and run a DCP session.
    pub async fn run(self) -> Result<()> {
        self.validate()?;
        runtime::run(self).await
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

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    #[tokio::test]
    async fn invalid_model_never_polls_preparation() {
        let mut app = Host::new();
        app.add_process_with("duplicate", "input.manifest", async {
            panic!("invalid model began preparing an executable")
        });
        app.add_process("duplicate", "other");
        assert!(app
            .run()
            .await
            .unwrap_err()
            .to_string()
            .contains("duplicate resource"));
    }

    #[tokio::test]
    async fn failed_preparation_identifies_resource_and_preserves_cause() {
        let mut app = Host::new();
        app.add_process_with("worker", "input.manifest", async {
            bail!("compiler failed")
        });
        let error = app.run().await.unwrap_err();
        assert!(error.to_string().contains("preparing process 'worker'"));
        assert_eq!(error.root_cause().to_string(), "compiler failed");
    }
}
