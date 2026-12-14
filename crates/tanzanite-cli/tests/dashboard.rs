//! Run the HTTP example with and without its embedded dashboard.
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use reqwest::{Client, Url};
use serde_json::Value;
use tanzanite::SessionDescriptor;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

async fn check_and_stop_dashboard(
    client: &Client,
    url: &Url,
    session: &SessionDescriptor,
) -> Result<()> {
    let token = url
        .fragment()
        .and_then(|fragment| fragment.strip_prefix("token="))
        .context("expected a dashboard token in the URL fragment")?;
    Uuid::parse_str(token)?;
    ensure!(
        token != session.token,
        "dashboard exposed the control token"
    );
    ensure!(url.scheme() == "http" && url.host_str() == Some("127.0.0.1"));
    ensure!(url.port().is_some() && url.query().is_none());

    let html = client
        .get(url.join("/")?)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    ensure!(html.contains("Tanzanite") && html.contains("<script"));
    let api = url.join("/api/sessions")?;
    let denied = client.get(api.clone()).send().await?;
    ensure!(denied.status().is_client_error(), "unprotected session API");
    let body = client
        .get(api)
        .header("x-tanzanite-token", token)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    ensure!(
        !body.contains(&session.token),
        "control token in session API"
    );
    let sessions: Vec<Value> = serde_json::from_str(&body)?;
    ensure!(sessions.len() == 1 && sessions[0]["id"] == session.run_id);
    let web = &sessions[0]["resources"][0];
    ensure!(web["name"] == "web" && web["state"] == "Running");
    ensure!(web["endpoints"]["http"].is_string());

    client
        .post(url.join(&format!("/api/sessions/{}/stop", session.run_id))?)
        .header("origin", url.origin().ascii_serialization())
        .header("x-tanzanite-token", token)
        .header("x-tanzanite", "dashboard")
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

async fn run_example(enabled: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let runtime = dir.path().join("runtime");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tanzanite"));
    cmd.current_dir(&root)
        .args(["run", "--manifest-path", "examples/hello-http/Cargo.toml"])
        .env("TANZANITE_RUNTIME_DIR", &runtime)
        .env_remove("TANZANITE_DASHBOARD")
        .env_remove("TANZANITE_DASHBOARD_OPEN");
    cmd.arg(if enabled {
        "--no-open"
    } else {
        "--no-dashboard"
    });
    let mut child = cmd.stderr(Stdio::piped()).kill_on_drop(true).spawn()?;
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut dashboard = None;
    let mut run_id = None;
    loop {
        let line = lines
            .next_line()
            .await?
            .context("CLI exited before readiness")?;
        if let Some(url) = line.strip_prefix("Dashboard: ") {
            dashboard = Some(Url::parse(url)?);
        } else if let Some(id) = line.strip_prefix("Tanzanite run ") {
            run_id = Some(Uuid::parse_str(id)?);
        } else if line == "Application ready" {
            break;
        } else {
            eprintln!("{line}");
        }
    }
    let id = run_id.context("missing run ID")?;
    let descriptor = runtime.join("sessions").join(format!("{id}.json"));
    let session: SessionDescriptor = serde_json::from_slice(&fs::read(&descriptor)?)?;
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()?;
    ensure!(dashboard.is_some() == enabled, "unexpected dashboard state");
    if let Some(url) = &dashboard {
        check_and_stop_dashboard(&client, url, &session).await?;
    } else {
        client
            .post(format!("http://{}/v1/stop", session.address))
            .bearer_auth(&session.token)
            .send()
            .await?
            .error_for_status()?;
    }
    let status = timeout(Duration::from_secs(60), child.wait()).await??;
    ensure!(status.success(), "CLI shutdown returned {status}");
    ensure!(!descriptor.exists(), "session descriptor survived shutdown");
    if let Some(url) = dashboard {
        let result = client.get(url.join("/")?).send().await;
        ensure!(
            matches!(result, Err(e) if e.is_connect()),
            "dashboard stayed open"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the pinned DCP binary and local sockets"]
async fn dashboard_follows_host_lifetime_unless_disabled() -> Result<()> {
    for enabled in [true, false] {
        timeout(Duration::from_secs(300), run_example(enabled)).await??;
    }
    Ok(())
}
