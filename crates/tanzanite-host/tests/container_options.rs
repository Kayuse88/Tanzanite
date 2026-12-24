//! Requires the pinned DCP and a local redis:7 image. TANZANITE_TEST_ENGINE
//! must select the same engine as DCP (default docker).
use std::{env, fs, path::Path, process::Stdio, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use tanzanite::{HealthStatus, ResourceStatus, SessionDescriptor};
use tanzanite_host::{ContainerLifetime, Host};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};
use uuid::Uuid;

const TEST: &str = "persistent_container_survives_and_reattaches";
const VOLUME: &str = "TANZANITE_TEST_CONTAINER_VOLUME";
const LITERAL: &str = "two words and {{literal}}";

async fn run_host(volume: &str) -> Result<()> {
    let host = Host::new();
    let cache = host
        .add_container("cache", "redis:7")
        .volume(volume, "/data")
        .bind_mount_read_only("test input", "/input")
        .lifetime(ContainerLifetime::Persistent)
        .entrypoint("/bin/sh")
        .args([
            "-ec",
            r#"
                test "$1" = "$(cat /input/expected)"
                if touch /input/write 2>/dev/null; then exit 1; fi
                printf '%s\n' "$1" >> /data/starts
                exec redis-server
            "#,
            "bootstrap",
            LITERAL,
        ])
        .endpoint("redis", 6379)
        .tcp_health_check("redis");
    // A session container must be able to join the persistent network on both
    // runs, read the same volume and write through its own bind mount.
    host.add_container("client", "redis:7")
        .wait(cache)
        .env("CACHE", cache.get_endpoint("redis").host())
        .volume_read_only(volume, "/data")
        .bind_mount("output", "/output")
        .entrypoint("/bin/sh")
        .args([
            "-ec",
            r#"
            test -s /data/starts
            if touch /data/write 2>/dev/null; then exit 1; fi
            redis-cli -h "$CACHE" ping >> /output/replies
            exec redis-server --save ""
        "#,
        ])
        .endpoint("redis", 6379)
        .tcp_health_check("redis");
    host.run().await
}

async fn wait_ready(path: &Path, restart: bool) -> Result<()> {
    let poll = Duration::from_millis(100);
    while !path.exists() {
        sleep(poll).await;
    }
    let session: SessionDescriptor = serde_json::from_slice(&fs::read(path)?)?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    loop {
        let resources: Vec<ResourceStatus> = client
            .get(format!("http://{}/v1/resources", session.address))
            .bearer_auth(&session.token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if resources.len() == 2
            && resources.iter().all(|r| {
                r.state == "Running"
                    && r.endpoints.contains_key("redis")
                    && r.health == Some(HealthStatus::Healthy)
            })
        {
            if restart {
                let response = client
                    .post(format!(
                        "http://{}/v1/resources/cache/restart",
                        session.address
                    ))
                    .bearer_auth(&session.token)
                    .send()
                    .await?;
                if response.status() == reqwest::StatusCode::CONFLICT {
                    // The Host registers controls after all health checks pass.
                    sleep(poll).await;
                    continue;
                }
                response.error_for_status()?;
            }
            return Ok(());
        }
        sleep(poll).await;
    }
}

async fn session(root: &Path, volume: &str, restart: bool) -> Result<()> {
    let id = Uuid::new_v4().to_string();
    let descriptor = root.join(format!("runtime/sessions/{id}.json"));
    let mut host = Command::new(env::current_exe()?)
        .args(["--ignored", "--exact", TEST, "--nocapture"])
        .current_dir(root.join("cwd"))
        .env(VOLUME, volume)
        .env("TANZANITE_HOST_DIR", root)
        .env("TANZANITE_WORKSPACE", root)
        .env("TANZANITE_RUNTIME_DIR", root.join("runtime"))
        .env("TANZANITE_RUN_ID", id)
        .env("TANZANITE_DASHBOARD", "0")
        .env("TANZANITE_DCP_AUTO_INSTALL", "0")
        .env("TANZANITE_CLI_PARENT", "1")
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let pipe = host.stdin.take();
    let result = timeout(Duration::from_secs(120), async {
        tokio::select! {
            status = host.wait() => bail!("Host exited before Redis was ready: {}", status?),
            result = wait_ready(&descriptor, restart) => result,
        }
    })
    .await;
    drop(pipe);
    let status = timeout(Duration::from_secs(270), host.wait())
        .await
        .context("timed out waiting for DCP cleanup")??;
    result.context("timed out waiting for Redis")??;
    ensure!(status.success(), "Host exited with {status}");
    Ok(())
}

async fn engine(args: &[&str]) -> Result<String> {
    let mut cmd =
        Command::new(env::var_os("TANZANITE_TEST_ENGINE").unwrap_or_else(|| "docker".into()));
    let output = timeout(
        Duration::from_secs(20),
        cmd.args(args).kill_on_drop(true).output(),
    )
    .await??;
    ensure!(
        output.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

async fn containers(volume: &str) -> Result<String> {
    engine(&[
        "ps",
        "-aq",
        "--no-trunc",
        "--filter",
        &format!("volume={volume}"),
    ])
    .await
}

async fn verify(root: &Path, volume: &str) -> Result<()> {
    session(root, volume, true).await?;
    let ids = containers(volume).await?;
    ensure!(
        ids.lines().count() == 1,
        "expected one persistent container, got {ids:?}"
    );
    let id = ids.trim();
    let reply = engine(&["exec", id, "redis-cli", "ping"]).await?;
    ensure!(reply.trim() == "PONG", "Redis ping failed: {reply}");

    session(root, volume, false).await?;
    ensure!(
        containers(volume).await? == ids,
        "container replaced on reattach"
    );
    let starts = engine(&["exec", id, "cat", "/data/starts"]).await?;
    ensure!(
        starts == format!("{LITERAL}\n").repeat(2),
        "unexpected starts: {starts:?}"
    );
    let replies = fs::read_to_string(root.join("output/replies"))?;
    ensure!(replies == "PONG\nPONG\n", "unexpected replies: {replies:?}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires DCP, a running container engine and redis:7"]
async fn persistent_container_survives_and_reattaches() -> Result<()> {
    if let Ok(volume) = env::var(VOLUME) {
        return run_host(&volume).await;
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("cwd"))?;
    fs::create_dir(root.join("test input"))?;
    fs::create_dir(root.join("output"))?;
    fs::write(root.join("test input/expected"), LITERAL)?;
    let volume = format!("tanzanite-test-{}", Uuid::new_v4());
    let result = verify(root, &volume).await;

    // Even if a check failed, remove only the resources using this run's unique volume.
    for id in containers(&volume).await?.lines() {
        engine(&["rm", "-f", id]).await?;
    }
    let digest = Sha256::digest(root.canonicalize()?.as_os_str().as_encoded_bytes());
    let network = format!("tanzanite-{}", &format!("{digest:x}")[..16]);
    let networks = engine(&["network", "ls", "--format", "{{.Name}}"]).await?;
    if networks.lines().any(|name| name == network) {
        engine(&["network", "rm", &network]).await?;
    }
    let volumes = engine(&["volume", "ls", "-q", "--filter", &format!("name={volume}")]).await?;
    if volumes.lines().any(|name| name == volume) {
        engine(&["volume", "rm", &volume]).await?;
    }
    result
}
