use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::Value;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout, Instant};

use super::{bootstrap, DcpClient, Kind};
use crate::parameters::Parameters;
use crate::redaction::Redactor;

#[derive(Debug)]
pub struct DcpStartCancelled;

impl fmt::Display for DcpStartCancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DCP startup cancelled")
    }
}
impl std::error::Error for DcpStartCancelled {}

pub struct DcpSession {
    child: Child,
    // Keep the private executable and its helper alive through shutdown.
    _program: bootstrap::Program,
    client: DcpClient,
    diagnostic_log: PathBuf,
    stopped: bool,
}

fn dcp_command(path: &Path, parameters: &Parameters) -> Command {
    let mut command = Command::new(path);
    parameters.remove_sources(&mut command);
    // A nested Host can reuse this executable, but its stdin is not the CLI's
    // private lifetime pipe.
    command
        .env("TANZANITE_DCP_PATH", path)
        .env_remove("TANZANITE_CLI_PARENT")
        .kill_on_drop(true);
    command
}

async fn probe(path: &Path, command: &str, parameters: &Parameters) -> Result<Value> {
    let result = timeout(
        Duration::from_secs(20),
        dcp_command(path, parameters).arg(command).output(),
    )
    .await
    .with_context(|| format!("DCP {command} timed out"))?
    .with_context(|| format!("run {path:?} {command}; check TANZANITE_DCP_PATH"))?;
    ensure!(
        result.status.success(),
        "DCP {command} failed ({}): {}",
        result.status,
        String::from_utf8_lossy(&result.stderr).trim()
    );
    serde_json::from_slice(&result.stdout).with_context(|| format!("decode dcp {command} output"))
}

impl DcpSession {
    /// The caller supplies a unique, private DCP directory per session. DCP removes
    /// that directory on exit. Its diagnostic log is kept beside it, for the host.
    pub async fn start_cancelable(
        directory: &Path,
        needs_containers: bool,
        parameters: &Parameters,
        cancel: impl Future<Output = ()>,
    ) -> Result<Self> {
        tokio::pin!(cancel);
        let program = tokio::select! {
            biased;
            () = &mut cancel => return Err(DcpStartCancelled.into()),
            result = bootstrap::resolve() => result?,
        };
        let path = &program.path;
        let version = tokio::select! {
            biased;
            () = &mut cancel => return Err(DcpStartCancelled.into()),
            result = probe(path, "version", parameters) => result?,
        };
        let found = version["version"]
            .as_str()
            .context("dcp version did not report a version")?;
        let required = bootstrap::version();
        ensure!(
            found == required,
            "expected DCP {required}, found {found} at {path:?}"
        );
        if needs_containers {
            let info = tokio::select! {
                biased;
                () = &mut cancel => return Err(DcpStartCancelled.into()),
                result = probe(path, "info", parameters) => result?,
            };
            ensure!(
                info.pointer("/containers/installed")
                    .and_then(Value::as_bool)
                    == Some(true)
                    && info.pointer("/containers/running").and_then(Value::as_bool) == Some(true),
                "DCP requires a running container runtime for this app; start Docker or Podman"
            );
        }

        tokio::fs::create_dir_all(directory).await?;
        // Elevated DCP rejects the \\?\C:\... paths returned by canonicalize
        // when it writes kubeconfig. Keep the private temp directory's drive path.
        #[cfg(windows)]
        let directory = std::path::absolute(directory)?;
        #[cfg(not(windows))]
        let directory = tokio::fs::canonicalize(directory).await?;
        let config_path = directory.join("kubeconfig");
        ensure!(
            tokio::fs::read_dir(&directory)
                .await?
                .next_entry()
                .await?
                .is_none(),
            "DCP session directory must be empty: {}",
            directory.display()
        );
        let diagnostic_log = directory.with_file_name("dcp.log");
        let log = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&diagnostic_log)
            .with_context(|| format!("create {}", diagnostic_log.display()))?;
        let mut cmd = dcp_command(path, parameters);
        cmd.arg("start-apiserver")
            .arg("--monitor")
            .arg(std::process::id().to_string())
            .arg("--kubeconfig")
            .arg(&config_path)
            .env("DCP_SESSION_FOLDER", &directory)
            // Ask DCP to generate unique credentials for every run.
            .env_remove("DCP_SECURE_TOKEN")
            .env_remove("DCP_LOG_SOCKET")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
        let mut child = cmd.spawn().context("launch DCP API server")?;
        let ready = tokio::select! {
            biased;
            () = &mut cancel => Err(anyhow::Error::from(DcpStartCancelled)),
            result = connect(&mut child, &config_path, &parameters.redactor) => result,
        };
        let client = match ready {
            Ok(client) => client,
            Err(error) => {
                // No resources have been registered at this point. Always reap this child.
                if child.try_wait()?.is_none() {
                    child
                        .kill()
                        .await
                        .with_context(|| format!("could not reap DCP after {error:#}"))?;
                }
                #[cfg(windows)]
                let error = match tokio::fs::read_to_string(&diagnostic_log)
                    .await
                    .ok()
                    .as_deref()
                    .and_then(startup_hint)
                {
                    Some(hint) => error.context(hint),
                    None => error,
                };
                return Err(error.context(format!(
                    "DCP startup; diagnostics at {}",
                    diagnostic_log.display()
                )));
            }
        };
        Ok(Self {
            child,
            _program: program,
            client,
            diagnostic_log,
            stopped: false,
        })
    }

    pub fn client(&self) -> DcpClient {
        self.client.clone()
    }

    pub fn try_exit(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.child.try_wait()?)
    }

    pub async fn shutdown(&mut self) -> Result<()> {
        if self.stopped {
            return Ok(());
        }
        if let Some(exit) = self.child.try_wait()? {
            bail!(
                "DCP exited early ({exit}); cleanup unconfirmed; see {}",
                self.diagnostic_log.display()
            );
        }
        // Stopping still requests Full cleanup if the initial confirmation failed.
        let cleanup = timeout(Duration::from_secs(120), async {
            let mut state = self.client.execution(Some("CleaningResources")).await?;
            while state["status"] != "CleanupComplete" {
                sleep(Duration::from_millis(100)).await;
                state = self.client.execution(None).await?;
            }
            // DCP marks its cleanup pass complete even if a deletion failed.
            // Confirm this session's workload objects have actually disappeared.
            for kind in [
                Kind::Container,
                Kind::Executable,
                Kind::Service,
                Kind::Tunnel,
                Kind::Network,
            ] {
                ensure!(
                    self.client.list(kind).await?.is_empty(),
                    "DCP cleanup left {kind:?} resources"
                );
            }
            Ok::<(), anyhow::Error>(())
        })
        .await
        .context("DCP resource cleanup timed out")
        .and_then(|result| result);
        let stop = self.client.execution(Some("Stopping")).await;
        let exit = timeout(
            Duration::from_secs(if stop.is_ok() { 125 } else { 3 }),
            self.child.wait(),
        )
        .await;
        let result = match exit {
            Ok(status) => status.map_err(anyhow::Error::from).and_then(|exit| {
                ensure!(exit.success(), "DCP exited with {exit}");
                Ok(())
            }),
            Err(_) => {
                let _ = self.child.kill().await;
                Err(anyhow!("DCP shutdown timed out, forced child termination"))
            }
        };
        if cleanup.is_err() || stop.is_err() || result.is_err() {
            let errors: Vec<String> = [cleanup.err(), stop.err(), result.err()]
                .into_iter()
                .flatten()
                .map(|err| format!("{err:#}"))
                .collect();
            bail!(
                "DCP shutdown: {}; diagnostics at {}",
                errors.join("; "),
                self.diagnostic_log.display()
            );
        }
        self.stopped = true;
        Ok(())
    }
}

// Keep DCP log contents and credentials out of the CLI and public CI logs.
#[cfg(any(windows, test))]
fn startup_hint(log: &str) -> Option<&'static str> {
    let log = log.to_ascii_lowercase();
    [
        (
            "unsupported restricted file path",
            "DCP rejected the session path",
        ),
        (
            "absolute path on a fixed local drive",
            "DCP requires a local drive path",
        ),
        ("invalid security", "DCP rejected the session permissions"),
        ("access is denied", "DCP was denied access"),
        (
            "could not write kubeconfig",
            "DCP could not write kubeconfig",
        ),
        ("address already in use", "DCP could not bind the API port"),
    ]
    .into_iter()
    .find_map(|(pattern, hint)| log.contains(pattern).then_some(hint))
}

#[test]
fn startup_hint_only_reports_known_causes() {
    assert_eq!(
        startup_hint("could not write kubeconfig: unsupported restricted file path: private-data"),
        Some("DCP rejected the session path")
    );
    assert_eq!(startup_hint("unknown failure: private-data"), None);
}

async fn connect(child: &mut Child, config_path: &Path, redactor: &Redactor) -> Result<DcpClient> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut client = None;
    loop {
        if let Some(status) = child.try_wait()? {
            bail!("DCP exited before its API was ready ({status})");
        }
        let error = match &client {
            Some(client) => {
                let client: &DcpClient = client;
                match client.list(Kind::Service).await {
                    Ok(_) => return Ok(client.clone()),
                    Err(err) => err,
                }
            }
            None => match tokio::fs::read(config_path).await {
                Ok(bytes) => match DcpClient::from_config(&bytes, redactor.clone()) {
                    Ok(ready) => {
                        client = Some(ready);
                        continue;
                    }
                    Err(err) => err,
                },
                Err(err) => err.into(),
            },
        };
        if Instant::now() >= deadline {
            return Err(error.context("DCP API readiness timed out"));
        }
        sleep(Duration::from_millis(100)).await;
    }
}
