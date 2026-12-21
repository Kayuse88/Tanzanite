//! Requires a pinned DCP with dcptun_c and a local redis:7 image. Set
//! TANZANITE_TEST_ENGINE to the CLI for the engine DCP uses (default docker).
//! Set TANZANITE_TUNNEL_BASE_IMAGE=redis:7 for an offline tunnel build.
use std::{env, process::Stdio, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use tanzanite_host::Host;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::Command,
    time::{sleep, timeout},
};
use uuid::Uuid;

const TEST: &str = "container_resolves_container_and_host_endpoints";
const ROLE: &str = "TANZANITE_DISCOVERY_TEST_ROLE";

async fn run_host() -> Result<()> {
    let mut host = Host::new();
    let cache = host
        .add_container("cache", "redis:7")
        .tcp("redis", 6379)
        .endpoint("redis");
    let server = host
        .add_process("server", env::current_exe()?)
        .arg("--ignored")
        .arg("--exact")
        .arg(TEST)
        .env(ROLE, "server")
        .listen_tcp("redis", "PORT")
        .endpoint("redis");
    host.add_container("consumer", "redis:7")
        .env("DISCOVERY_CONSUMER", env::var("TANZANITE_RUN_ID")?)
        .with_reference("cache")
        .with_reference(&server)
        .env("CACHE_HOST", cache.host())
        .env("CACHE_PORT", cache.port())
        .env("SERVER_ADDR", server.address())
        .env("SERVER_HOST", server.host())
        .env("SERVER_PORT", server.port())
        .env("SERVER_URL", server.url())
        .wait_for_tcp(cache)
        .wait_for_tcp(server);
    host.run().await
}

// A distinct RESP reply proves the second PING reached the loopback-only process.
async fn serve() -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", env::var("PORT")?.parse::<u16>()?)).await?;
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut request = [0; 14];
        if matches!(
            timeout(Duration::from_secs(3), socket.read_exact(&mut request)).await,
            Ok(Ok(_))
        ) && request.eq_ignore_ascii_case(b"*1\r\n$4\r\nPING\r\n")
        {
            socket.write_all(b"+HOST-PONG\r\n").await?;
        }
    }
}

async fn engine(args: &[&str]) -> Result<String> {
    let output =
        Command::new(env::var_os("TANZANITE_TEST_ENGINE").unwrap_or_else(|| "docker".into()))
            .args(args)
            .kill_on_drop(true)
            .output()
            .await?;
    ensure!(
        output.status.success(),
        "{} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

async fn verify(id: &str) -> Result<()> {
    let network = format!("network=tanzanite-{id}");
    let marker = format!("DISCOVERY_CONSUMER={id}");
    loop {
        let containers = engine(&[
            "ps",
            "-q",
            "--filter",
            &network,
            "--filter",
            "ancestor=redis:7",
        ])
        .await?;
        for container in containers.lines() {
            let vars = engine(&[
                "inspect",
                "--format",
                "{{range .Config.Env}}{{println .}}{{end}}",
                container,
            ])
            .await?;
            if vars.lines().any(|line| line == marker) {
                engine(&[
                    "exec",
                    container,
                    "sh",
                    "-euxc",
                    r#"
                    test "$CACHE_HOST:$CACHE_PORT" = cache.dev.internal:6379
                    test "$services__cache__redis__0" = "tcp://$CACHE_HOST:$CACHE_PORT"
                    test "$SERVER_HOST" = host.tanzanite.internal
                    test "$SERVER_ADDR" = "$SERVER_HOST:$SERVER_PORT"
                    test "$SERVER_URL" = "tcp://$SERVER_ADDR"
                    test "$services__server__redis__0" = "$SERVER_URL"
                    test "$(redis-cli -h "$CACHE_HOST" -p "$CACHE_PORT" PING)" = PONG
                    test "$(redis-cli -h "$SERVER_HOST" -p "$SERVER_PORT" PING)" = HOST-PONG
                "#,
                ])
                .await?;
                return Ok(());
            }
        }
        sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test]
#[ignore = "requires DCP, a running container engine and redis:7"]
async fn container_resolves_container_and_host_endpoints() -> Result<()> {
    match env::var(ROLE).as_deref() {
        Ok("host") => return run_host().await,
        Ok("server") => return serve().await,
        _ => {}
    }
    let dir = tempfile::tempdir()?;
    let id = Uuid::new_v4().to_string();
    let mut host = Command::new(env::current_exe()?)
        .args(["--ignored", "--exact", TEST, "--nocapture"])
        .current_dir(dir.path())
        .env(ROLE, "host")
        .env("TANZANITE_HOST_DIR", dir.path())
        .env("TANZANITE_WORKSPACE", dir.path())
        .env("TANZANITE_RUNTIME_DIR", dir.path().join("runtime"))
        .env("TANZANITE_RUN_ID", &id)
        .env("TANZANITE_DASHBOARD", "0")
        .env("TANZANITE_DCP_AUTO_INSTALL", "0")
        .env("TANZANITE_CLI_PARENT", "1")
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let pipe = host.stdin.take();
    let result = timeout(Duration::from_secs(120), async {
        tokio::select! {
            status = host.wait() => bail!("Host exited before discovery: {}", status?),
            result = verify(&id) => result,
        }
    })
    .await;
    // Closing the parent pipe lets the Host remove its session network and workloads.
    drop(pipe);
    // Allow DCP its own cleanup and shutdown deadlines before killing the Host.
    let status = timeout(Duration::from_secs(270), host.wait())
        .await
        .context("timed out waiting for DCP cleanup")??;
    result.context("timed out checking container discovery")??;
    ensure!(status.success(), "Host exited with {status}");
    Ok(())
}
