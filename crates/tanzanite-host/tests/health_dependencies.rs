//! Process-only DCP test. Run with a cached or installed pinned DCP and --ignored.
use std::{env, fs, path::Path, process::Stdio, time::Duration};

use anyhow::{ensure, Context, Result};
use axum::{http::StatusCode, routing::get, Router};
use reqwest::Client;
use serde_json::Value;
use tanzanite::SessionDescriptor;
use tanzanite_host::{Host, Process, Resource};
use tokio::{
    net::TcpListener,
    process::Command,
    time::{sleep, timeout},
};
use uuid::Uuid;

const TEST: &str = "health_and_completion_gate_dependents";
const ROLE: &str = "TANZANITE_HEALTH_TEST_ROLE";
const POLL: Duration = Duration::from_millis(50);

async fn wait_for_file(path: &Path) -> Result<()> {
    timeout(Duration::from_secs(20), async {
        while !path.exists() {
            sleep(POLL).await;
        }
    })
    .await
    .with_context(|| format!("timed out waiting for {}", path.display()))
}

fn process<'a>(host: &'a mut Host, name: &str) -> Result<Resource<'a, Process>> {
    let mut child = host.add_process(name, env::current_exe()?);
    child
        .arg("--ignored")
        .arg("--exact")
        .arg(TEST)
        .env(ROLE, name);
    Ok(child)
}

async fn run_host() -> Result<()> {
    let mut host = Host::new();
    // Deliberately declare the consumer before either of its prerequisites.
    process(&mut host, "consumer")?
        .wait_for_completion("migration")
        .wait_for("db");
    // This explicitly referenced task must not hold up unrelated services.
    // It can finish as soon as the DB has bound its port, before HTTP is healthy.
    process(&mut host, "prepare")?.run_to_completion();
    let db = process(&mut host, "db")?
        .listen_tcp("http", "PORT")
        .with_tcp_health_check("http")
        .with_http_health_check("/health")
        .endpoint("http");
    process(&mut host, "migration")?
        .env("DB_ADDR", db.address())
        .wait_for(&db)
        .wait_for_completion("prepare")
        .run_to_completion();

    let result = host.run().await;
    if Path::new("fail").exists() {
        let error = result.expect_err("failed migration must abort startup");
        ensure!(format!("{error:#}").contains("exit code 17"), "{error:#}");
        ensure!(!Path::new("consumer").exists());
        return Ok(());
    }
    result
}

async fn serve_db() -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", env::var("PORT")?.parse::<u16>()?)).await?;
    fs::write("listening", b"")?;
    let router = Router::new().route(
        "/health",
        get(|| async {
            if Path::new("ready").exists() {
                StatusCode::OK
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            }
        }),
    );
    axum::serve(listener, router).await?;
    Ok(())
}

async fn migrate() -> Result<()> {
    fs::File::create_new("migration")?;
    let address = env::var("DB_ADDR")?;
    Client::builder()
        .no_proxy()
        .build()?
        .get(format!("http://{address}/health"))
        .send()
        .await?
        .error_for_status()?;
    wait_for_file(Path::new("finish")).await?;
    if Path::new("fail").exists() {
        std::process::exit(17);
    }
    fs::write("migrated", b"")?;
    Ok(())
}

async fn check(dir: &Path, session: SessionDescriptor, fail: bool) -> Result<()> {
    let client = Client::builder().no_proxy().build()?;
    let url = format!("http://{}/v1/resources", session.address);
    let wait_db = async |condition: fn(&Value) -> bool| -> Result<Value> {
        loop {
            let rows: Vec<Value> = client
                .get(&url)
                .bearer_auth(&session.token)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let db = rows
                .into_iter()
                .find(|row| row["name"] == "db")
                .context("missing db")?;
            if condition(&db) {
                return Ok(db);
            }
            sleep(POLL).await;
        }
    };

    // The TCP listener is up but the HTTP readiness check still returns 503.
    let unavailable = |db: &Value| {
        db["health"] == "Unhealthy"
            && db["health_message"]
                .as_str()
                .is_some_and(|m| m.contains("503"))
    };
    wait_db(unavailable).await?;
    ensure!(!dir.join("migration").exists());
    fs::write(dir.join("ready"), b"")?;
    wait_for_file(&dir.join("migration")).await?;
    ensure!(!dir.join("consumer").exists());
    fs::write(dir.join("finish"), b"")?;
    if fail {
        return Ok(());
    }
    wait_for_file(&dir.join("consumer")).await?;
    let db = wait_db(|db| {
        db["health"] == "Healthy" && db["actions"].as_array().is_some_and(|a| !a.is_empty())
    })
    .await?;
    fs::remove_file(dir.join("ready"))?;
    let unhealthy = wait_db(unavailable).await?;
    ensure!(unhealthy["state"] == "Running");
    let restart = || {
        client
            .post(format!("{url}/consumer/restart"))
            .bearer_auth(&session.token)
    };
    let blocked = restart().send().await?;
    ensure!(blocked.status() == StatusCode::BAD_GATEWAY);
    ensure!(blocked.text().await?.contains("db"));
    fs::write(dir.join("ready"), b"")?;
    wait_db(|db| db["health"] == "Healthy").await?;
    // The migration creates its marker exclusively, so running it again would fail.
    restart().send().await?.error_for_status()?;

    for action in ["stop", "start", "restart"] {
        client
            .post(format!("{url}/db/{action}"))
            .bearer_auth(&session.token)
            .send()
            .await?
            .error_for_status()?;
        if action == "stop" {
            wait_db(|db| db["state"] == "Stopped" && db["health"].is_null()).await?;
        } else {
            let next = wait_db(|db| db["state"] == "Running" && db["health"] == "Healthy").await?;
            ensure!(next["endpoints"]["http"] == db["endpoints"]["http"]);
        }
    }
    Ok(())
}

async fn scenario(fail: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    if fail {
        fs::write(root.join("fail"), b"")?;
    }
    let id = Uuid::new_v4().to_string();
    let mut child = Command::new(env::current_exe()?)
        .args(["--ignored", "--exact", TEST, "--nocapture"])
        .current_dir(root)
        .env(ROLE, "host")
        .env("TANZANITE_HOST_DIR", root)
        .env("TANZANITE_WORKSPACE", root)
        .env("TANZANITE_RUNTIME_DIR", root.join("runtime"))
        .env("TANZANITE_RUN_ID", &id)
        .env("TANZANITE_DASHBOARD", "0")
        .env("TANZANITE_DCP_AUTO_INSTALL", "0")
        .env("TANZANITE_CLI_PARENT", "1")
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let pipe = child.stdin.take();
    let result = timeout(Duration::from_secs(75), async {
        let path = root.join(format!("runtime/sessions/{id}.json"));
        tokio::select! {
            status = child.wait() => anyhow::bail!("Host exited before registration: {}", status?),
            result = wait_for_file(&path) => result?,
        }
        check(root, serde_json::from_slice(&fs::read(path)?)?, fail).await
    })
    .await;
    // A failed migration should stop the Host on its own. Otherwise signal shutdown.
    if !fail || !matches!(result, Ok(Ok(()))) {
        drop(pipe);
    }
    let status = timeout(Duration::from_secs(30), child.wait()).await??;
    result.context("timed out checking dependency and health transitions")??;
    ensure!(status.success(), "Host subprocess exited with {status}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires the pinned DCP binary and local sockets"]
async fn health_and_completion_gate_dependents() -> Result<()> {
    match env::var(ROLE).as_deref() {
        Ok("host") => run_host().await,
        Ok("db") => serve_db().await,
        Ok("prepare") => wait_for_file(Path::new("listening")).await,
        Ok("migration") => migrate().await,
        Ok("consumer") => {
            fs::write("consumer", b"")?;
            ensure!(Path::new("migrated").exists());
            std::future::pending().await
        }
        _ => {
            scenario(false).await?;
            scenario(true).await
        }
    }
}
