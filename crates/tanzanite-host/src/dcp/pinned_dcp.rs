//! Set TANZANITE_DCP_PATH to the pinned binary and pass --ignored to exercise
//! the vendor API without requiring an installed container runtime.
use std::future::pending;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use tanzanite::EndpointTarget;
use tempfile::tempdir;
use tokio::time::{sleep, timeout};

use super::{DcpSession, Kind};

const WORKER_ENV: &str = "TANZANITE_TEST_WORKER_PORT";

fn serve_fixture(port: &str) -> Result<()> {
    let port: u16 = port.parse()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let marker = std::env::var("SMOKE")?;
    println!("serving {marker} on {port}");
    for conn in listener.incoming() {
        // Send a greeting immediately so the test exercises a full round trip
        // through the service proxy without needing a separate http server.
        writeln!(conn?, "{marker}")?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the pinned DCP binary and local sockets"]
async fn registers_observes_and_cleans_up_a_real_process() -> Result<()> {
    if let Ok(port) = std::env::var(WORKER_ENV) {
        return serve_fixture(&port);
    }
    let temp = tempdir()?;
    let mut session = match DcpSession::start_cancelable(
        &temp.path().join("dcp"),
        false,
        &Default::default(),
        pending(),
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            return Err(err.context(format!(
                "test diagnostics retained in {}",
                temp.keep().display()
            )))
        }
    };
    let client = session.client();
    let run = timeout(Duration::from_secs(30), async {
        client.create_service("smoke-tcp").await?;
        let front = loop {
            if let Some(addr) = client.service_address("smoke-tcp").await? {
                break addr;
            }
            sleep(Duration::from_millis(100)).await;
        };
        let marker = "literal {{.Name}}";
        let args = [
            "--ignored",
            "--exact",
            "dcp::pinned_dcp::registers_observes_and_cleans_up_a_real_process",
            "--nocapture",
        ]
        .map(str::to_owned);
        client
            .create_executable(
                "worker",
                &std::env::current_exe()?,
                &args,
                temp.path(),
                &[("SMOKE".into(), marker.into())],
                &[(
                    "smoke-tcp".into(),
                    EndpointTarget::Dynamic {
                        port_env: WORKER_ENV.into(),
                    },
                )],
            )
            .await?;
        loop {
            if let Some(obj) = client.get(Kind::Executable, "worker").await? {
                if obj["status"]["state"] == "Running"
                    && client.backend_address("smoke-tcp").await?.is_some()
                {
                    ensure!(obj["status"]["pid"].as_u64().is_some_and(|pid| pid > 0));
                    let output = client
                        .log(Kind::Executable, "worker", "stdout", false)
                        .await?
                        .text()
                        .await?;
                    if output.contains(marker) {
                        // DCP has separate controllers for Endpoint updates and proxy routing.
                        // Retry until the published Service actually returns the worker's bytes.
                        use tokio::io::AsyncReadExt;
                        let reply = timeout(Duration::from_secs(1), async {
                            let mut stream = tokio::net::TcpStream::connect(front).await?;
                            let mut text = String::new();
                            stream.read_to_string(&mut text).await?;
                            Ok::<_, std::io::Error>(text)
                        })
                        .await;
                        if matches!(reply, Ok(Ok(text)) if text.trim_end() == marker) {
                            break;
                        }
                    }
                } else if obj["status"]["state"] == "Finished"
                    || obj["status"]["state"] == "FailedToStart"
                {
                    anyhow::bail!("fixture process failed: {}", obj["status"]["state"]);
                }
            }
            sleep(Duration::from_millis(100)).await;
        }
        Ok::<(), anyhow::Error>(())
    })
    .await;
    let cleanup = session.shutdown().await;
    if run.as_ref().is_err() || run.as_ref().is_ok_and(Result::is_err) || cleanup.is_err() {
        let dir = temp.keep();
        eprintln!("DCP test diagnostics retained in {}", dir.display());
    }
    cleanup?;
    run.context("timed out waiting for DCP service to route to dynamic port")??;
    Ok(())
}
