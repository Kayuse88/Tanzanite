//! Integration tests for a real Host. No global environment changes or CLI required.
//!
//! ```no_run
//! use tanzanite_testing::{Host, TestApp};
//!
//! # async fn test() -> anyhow::Result<()> {
//! let host = Host::new();
//! host.add_process("api", "./api").http_endpoint("PORT").http_health_check("/health");
//! let app = TestApp::start(host).await?;
//! let response = app.get("api", "/health").await?;
//! app.shutdown().await?;
//! assert!(response.status().is_success());
//! # Ok(()) }
//! ```
use std::{ops::Deref, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use reqwest::{Client, Response};
pub use tanzanite_host::{Application, HealthStatus, Host, ResourceStatus, RunningApplication};
use tokio::time::{sleep, timeout};

pub struct TestApp {
    application: RunningApplication,
    client: Client,
}

impl Deref for TestApp {
    type Target = RunningApplication;
    fn deref(&self) -> &Self::Target {
        &self.application
    }
}

impl TestApp {
    /// Build and start the supplied declarations in a private DCP session.
    pub async fn start(host: Host) -> Result<Self> {
        Self::launch(host.build()?).await
    }

    pub async fn launch(app: Application) -> Result<Self> {
        let application = app.start().await?;
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15));
        if let Some(pem) = application.ca_certificate() {
            builder = builder.add_root_certificate(reqwest::Certificate::from_pem(pem)?);
        }
        Ok(Self {
            application,
            client: builder.build()?,
        })
    }

    /// Wait for a service to be running and healthy, including after manual start.
    pub async fn wait(&self, name: &str, limit: Duration) -> Result<ResourceStatus> {
        timeout(limit, async {
            loop {
                let s = self.status(name)?;
                if s.state.eq_ignore_ascii_case("running")
                    && matches!(s.health, None | Some(HealthStatus::Healthy))
                {
                    return Ok(s);
                }
                if matches!(s.state.as_str(), "Failed" | "FailedToStart" | "Terminated") {
                    bail!("resource '{name}' failed ({})", s.state);
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .with_context(|| format!("waiting for '{name}' timed out"))?
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Issue a GET to the named https endpoint, falling back to http if undeclared.
    pub async fn get(&self, name: &str, path: &str) -> Result<Response> {
        ensure!(
            path.starts_with('/') && !path.starts_with("//"),
            "expected an absolute local path"
        );
        let endpoint = if self.status(name)?.endpoints.contains_key("https") {
            "https"
        } else {
            "http"
        };
        let base = self.endpoint(name, endpoint)?;
        Ok(self.client.get(format!("{base}{path}")).send().await?)
    }

    pub async fn shutdown(self) -> Result<()> {
        self.application.shutdown().await
    }
}
