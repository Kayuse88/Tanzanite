//! In-process application control used by integration tests and embedding hosts.
use anyhow::{anyhow, ensure, Context, Result};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::{
    control::{Action, Api},
    Application, ResourceStatus,
};

/// An isolated session. Dropping it requests cleanup. Await [Self::shutdown]
/// before ending the Tokio runtime to wait for DCP and all hooks to finish.
pub struct RunningApplication {
    api: Api,
    task: JoinHandle<Result<()>>,
    _shutdown: DropGuard,
}

impl Application {
    /// Launch without signal handlers, browser, or a CLI session registration.
    /// Returns when automatically started services are ready.
    pub async fn start(self) -> Result<RunningApplication> {
        let stop = CancellationToken::new();
        let guard = stop.clone().drop_guard();
        let (tx, rx) = oneshot::channel();
        let task = tokio::spawn(crate::runtime::start(self, stop, tx));
        match rx.await {
            Ok(api) => Ok(RunningApplication {
                api,
                task,
                _shutdown: guard,
            }),
            Err(_) => {
                task.await??;
                Err(anyhow!("application stopped before readiness"))
            }
        }
    }
}

impl RunningApplication {
    /// Public CA certificate for HTTPS test clients, valid only for this run.
    pub fn ca_certificate(&self) -> Option<&[u8]> {
        self.api.ca.as_deref()
    }

    pub fn resources(&self) -> Result<Vec<ResourceStatus>> {
        ensure!(!self.task.is_finished(), "application has stopped");
        Ok(self
            .api
            .snapshot()
            .map_err(|(_, msg)| anyhow!(msg))?
            .into_iter()
            .map(|r| r.status)
            .collect())
    }

    pub fn status(&self, name: &str) -> Result<ResourceStatus> {
        self.resources()?
            .into_iter()
            .find(|s| s.name == name)
            .with_context(|| format!("unknown resource '{name}'"))
    }

    /// Resolve the published URL of a named endpoint.
    pub fn endpoint(&self, name: &str, endpoint: &str) -> Result<String> {
        let status = self.status(name)?;
        let address = status
            .endpoints
            .get(endpoint)
            .with_context(|| format!("endpoint '{name}.{endpoint}' is unavailable"))?;
        let ep = self
            .api
            .model
            .resources
            .iter()
            .find(|s| s.name == name)
            .and_then(|s| s.endpoints.iter().find(|e| e.name == endpoint))
            .context("endpoint has no declaration")?;
        Ok(format!("{}://{address}", ep.scheme()))
    }

    /// Return a connection string as seen by a local process. The result
    /// can contain real credentials. Do not print it or put it in diagnostics.
    /// Service and external connection names take precedence over database names.
    pub fn connection_string(&self, name: &str) -> Result<String> {
        let model = &self.api.model;
        if model
            .parameters
            .iter()
            .any(|p| p.name == name && p.kind == tanzanite::ParameterKind::ConnectionString)
        {
            return self.resolve_connection(&tanzanite::EnvValue::Parameter(name.into()));
        }
        if let Some(value) = model
            .resources
            .iter()
            .find(|r| r.name == name)
            .and_then(|r| r.connection_string.as_ref())
        {
            return self.resolve_connection(value);
        }
        let mut matches = model
            .resources
            .iter()
            .filter_map(|r| r.database_connection(name));
        let value = matches
            .next()
            .with_context(|| format!("unknown connection string '{name}'"))?;
        ensure!(
            matches.next().is_none(),
            "ambiguous database '{name}', use database_connection_string(server, database)"
        );
        self.resolve_connection(&value)
    }

    /// Select a database explicitly when multiple servers use the same name.
    /// This value can contain credentials.
    pub fn database_connection_string(&self, server: &str, database: &str) -> Result<String> {
        let value = self
            .api
            .model
            .resources
            .iter()
            .find(|r| r.name == server)
            .and_then(|r| r.database_connection(database))
            .with_context(|| format!("unknown database '{database}' on '{server}'"))?;
        self.resolve_connection(&value)
    }

    fn resolve_connection(&self, value: &tanzanite::EnvValue) -> Result<String> {
        ensure!(!self.task.is_finished(), "application has stopped");
        crate::discovery::local_value(
            value,
            &self.api.model,
            &self.api.observed,
            &self.api.parameters,
        )?
        .context("connection endpoint is unavailable")
    }

    pub fn send_line(&self, name: &str, line: &str) -> Result<()> {
        self.api
            .input(name, line)
            .map_err(|(_, msg)| anyhow!(msg))?;
        Ok(())
    }

    pub async fn logs(&self, name: &str, source: &str) -> Result<String> {
        let response = self.api.console(name, Some(source), false).await;
        ensure!(
            response.status().is_success(),
            "logs unavailable for '{name}'"
        );
        let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub async fn start_resource(&self, name: &str) -> Result<()> {
        self.action(name, Action::Start).await
    }
    pub async fn stop_resource(&self, name: &str) -> Result<()> {
        self.action(name, Action::Stop).await
    }
    pub async fn restart_resource(&self, name: &str) -> Result<()> {
        self.action(name, Action::Restart).await
    }
    async fn action(&self, name: &str, action: Action) -> Result<()> {
        self.api
            .act(name, action)
            .await
            .map_err(|(_, msg)| anyhow!(msg))?;
        Ok(())
    }
    pub async fn command(&self, name: &str, command: &str) -> Result<()> {
        self.api
            .invoke(name, command)
            .await
            .map_err(|(_, msg)| anyhow!(msg))?;
        Ok(())
    }

    /// Stop the application and verify cleanup, including lifecycle callbacks.
    pub async fn shutdown(self) -> Result<()> {
        self.api.stop.cancel();
        self.task.await?
    }
}
