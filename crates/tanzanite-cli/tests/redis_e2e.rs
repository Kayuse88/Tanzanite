//! Requires DCP and a running Docker or Podman engine with redis:7 already pulled.
mod support;

use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const QUERY_LIMIT: Duration = Duration::from_secs(20);

fn command(program: &Path, runtime: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(support::workspace_root())
        .env("CARGO_TARGET_DIR", support::cargo_target_dir())
        .env("CARGO_NET_OFFLINE", "true")
        .env("TANZANITE_DASHBOARD_OPEN", "0")
        .env("TANZANITE_RUNTIME_DIR", runtime);
    cmd
}

fn running_endpoint(ps: &str, name: &str, kind: &str, key: &str) -> Option<SocketAddr> {
    ps.lines().find_map(|line| {
        let mut cols = line.split_whitespace();
        if cols.next()? != name
            || cols.next()? != kind
            || !cols.next()?.eq_ignore_ascii_case("running")
        {
            return None;
        }
        let pid = cols.next()?;
        if kind == "process" && pid.parse::<u32>().ok()? == 0 {
            return None;
        }
        cols.find_map(|col| col.strip_prefix(key)?.trim_end_matches(',').parse().ok())
    })
}

async fn ready_endpoints(
    child: &mut Child,
    cli: &Path,
    manifest: &Path,
    runtime: &Path,
    trace: &Path,
) -> Result<(String, [SocketAddr; 3])> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()?;
    loop {
        ensure!(
            child.try_wait()?.is_none(),
            "CLI exited before Redis readiness"
        );
        if fs::read_to_string(trace)?.contains("Application ready") {
            let mut ps_command = command(cli, runtime);
            let ps = support::checked(
                ps_command.args(["ps", "--manifest-path"]).arg(manifest),
                QUERY_LIMIT,
            )
            .await?;
            let run_id = ps
                .lines()
                .find_map(|line| line.strip_prefix("RUN "))
                .context("missing RUN in ps output")?;
            if let (Some(api), Some(redis)) = (
                running_endpoint(&ps, "api", "process", "http="),
                running_endpoint(&ps, "cache", "container", "redis="),
            ) {
                let output = support::run(
                    command(cli, runtime).args(["logs", "api", "--run", run_id]),
                    QUERY_LIMIT,
                )
                .await?;
                let logs = String::from_utf8_lossy(&output.stdout);
                if let Some(backend) = logs.split_whitespace().find_map(|word| {
                    word.strip_prefix("http://")?
                        .strip_suffix("/ping")?
                        .parse::<SocketAddr>()
                        .ok()
                }) {
                    ensure!(output.status.success(), "CLI logs failed: {logs}");
                    let reply = client
                        .get(format!("http://{api}/ping"))
                        .send()
                        .await?
                        .error_for_status()?
                        .text()
                        .await?;
                    ensure!(reply == "PONG\n");
                    check_cache_controls(cli, runtime, run_id, &ps, &client, api, redis).await?;
                    return Ok((run_id.to_owned(), [api, backend, redis]));
                }
            }
        }
        sleep(Duration::from_millis(200)).await;
    }
}

async fn check_cache_controls(
    cli: &Path,
    runtime: &Path,
    run: &str,
    original: &str,
    client: &reqwest::Client,
    api: SocketAddr,
    redis: SocketAddr,
) -> Result<()> {
    let api_row = original
        .lines()
        .find(|line| line.starts_with("api "))
        .context("missing API process")?;
    ensure!(api_row.ends_with("Healthy"), "{original}");
    for action in ["stop", "start", "restart"] {
        support::checked(
            command(cli, runtime).args([action, "cache", "--run", run]),
            QUERY_LIMIT,
        )
        .await?;
        let ps = support::checked(
            command(cli, runtime).args(["ps", "--run", run]),
            QUERY_LIMIT,
        )
        .await?;
        // The API's health may change while Redis is down. Its state, PID
        // and published address must remain unchanged.
        ensure!(
            ps.lines().any(|line| line
                .split_whitespace()
                .take(5)
                .eq(api_row.split_whitespace().take(5))),
            "API changed after {action}: {ps}"
        );
        if action == "stop" {
            ensure!(
                ps.lines().any(|line| line.split_whitespace().take(3).eq([
                    "cache",
                    "container",
                    "Stopped"
                ])),
                "{ps}"
            );
            let blocked = support::run(
                command(cli, runtime).args(["restart", "api", "--run", run]),
                QUERY_LIMIT,
            )
            .await?;
            ensure!(
                !blocked.status.success()
                    && String::from_utf8_lossy(&blocked.stderr).contains("cache"),
                "restarting the API should require its stopped dependency"
            );
            continue;
        }
        ensure!(
            running_endpoint(&ps, "cache", "container", "redis=") == Some(redis)
                && ps
                    .lines()
                    .any(|line| line.starts_with("cache ") && line.ends_with("Healthy")),
            "{ps}"
        );
        // The existing API process must still reach the new container through
        // the address injected before any of these commands.
        timeout(QUERY_LIMIT, async {
            loop {
                if let Ok(response) = client.get(format!("http://{api}/ping")).send().await {
                    if response.text().await.is_ok_and(|text| text == "PONG\n") {
                        break;
                    }
                }
                sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .with_context(|| format!("Redis never recovered after {action}"))?;
    }
    Ok(())
}

async fn healthy_run(cli: &Path, runtime: &Path, trace: &Path) -> Result<()> {
    let manifest = support::workspace_root().join("examples/redis-api/host/Cargo.toml");
    let log = fs::File::create(trace)?;
    let mut cmd = command(cli, runtime);
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
    let mut child = cmd
        .args(["run", "--manifest-path"])
        .arg(&manifest)
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .kill_on_drop(true)
        .spawn()?;
    let readiness = timeout(
        Duration::from_secs(180),
        ready_endpoints(&mut child, cli, &manifest, runtime, trace),
    )
    .await;
    if child.try_wait()?.is_none() {
        support::interrupt(&child)?;
    }
    let status = timeout(Duration::from_secs(150), child.wait())
        .await
        .context("CLI shutdown timed out")??;
    let (run_id, endpoints) = readiness.context("Redis readiness timed out")??;
    ensure!(status.success(), "CLI exited with {status}");
    for address in endpoints {
        timeout(Duration::from_secs(10), async {
            loop {
                match TcpStream::connect(address).await {
                    Err(err) if err.kind() == ErrorKind::ConnectionRefused => return Ok(()),
                    Err(err) => return Err(err),
                    Ok(_) => sleep(Duration::from_millis(200)).await,
                }
            }
        })
        .await
        .with_context(|| format!("port {address} stayed open"))??;
    }
    ensure!(
        !runtime
            .join("sessions")
            .join(format!("{run_id}.json"))
            .exists(),
        "session descriptor survived shutdown"
    );
    Ok(())
}

async fn broken_run(cli: &Path, engine: &Path, base: &Path, runtime: &Path) -> Result<()> {
    let project = base.join("broken");
    fs::create_dir(&project)?;
    let manifest = project.join("Cargo.toml");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/redis_broken_host.rs");
    let sdk = support::workspace_root().join("crates/tanzanite-host");
    fs::write(
        &manifest,
        format!(
            r#"[workspace]
[package]
name = "tanzanite-redis-failure"
version = "0.1.0"
edition = "2021"
[[bin]]
name = "tanzanite-redis-failure"
path = {}
[dependencies]
anyhow = "1"
tokio = {{version = "1", features = ["macros", "rt-multi-thread"]}}
tanzanite-host = {{path = {}}}
"#,
            support::toml_path(&source)?,
            support::toml_path(&sdk)?
        ),
    )?;
    fs::copy(
        support::workspace_root().join("Cargo.lock"),
        project.join("Cargo.lock"),
    )?;
    let cache = format!("cache-{}", Uuid::new_v4().simple());
    let output = support::run(
        command(cli, runtime)
            .args(["run", "--manifest-path"])
            .arg(&manifest)
            .env("TANZANITE_TEST_CACHE_NAME", &cache),
        Duration::from_secs(240),
    )
    .await?;
    let trace = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(
        !output.status.success() && trace.contains("missing-e2e-api"),
        "expected post-Redis launch failure:\n{trace}"
    );
    ensure!(!trace.contains("cleanup could not be confirmed"), "{trace}");
    let remaining = support::checked(
        command(engine, runtime).args(["ps", "-aq", "--filter", &format!("name={cache}")]),
        QUERY_LIMIT,
    )
    .await?;
    ensure!(
        remaining.trim().is_empty(),
        "Redis container {cache} survived failure"
    );
    ensure!(
        support::session_descriptor(runtime)?.is_none(),
        "session descriptor survived failure"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires DCP and Docker or Podman with redis:7"]
async fn redis_responds_and_is_cleaned_up_on_interrupt_and_failure() -> Result<()> {
    let cli = std::env::var_os("TANZANITE_TEST_CLI")
        .map_or_else(
            || PathBuf::from(env!("CARGO_BIN_EXE_tanzanite")),
            PathBuf::from,
        )
        .canonicalize()?;
    let engine =
        PathBuf::from(std::env::var_os("TANZANITE_TEST_ENGINE").unwrap_or_else(|| "docker".into()));
    let temp = tempfile::tempdir()?;
    let runtime = temp.path().join("runtime");
    support::checked(
        command(&engine, &runtime).args(["image", "inspect", "redis:7"]),
        QUERY_LIMIT,
    )
    .await?;
    for iteration in 1..=2 {
        let trace = temp.path().join(format!("run-{iteration}.log"));
        healthy_run(&cli, &runtime, &trace).await.with_context(|| {
            format!(
                "healthy Redis run {iteration}:\n{}",
                fs::read_to_string(&trace).unwrap_or_default()
            )
        })?;
    }
    broken_run(&cli, &engine, temp.path(), &runtime).await
}
