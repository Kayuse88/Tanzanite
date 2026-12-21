//! Run with a cached or installed pinned DCP and --ignored. No containers required.
use std::{env, fs, path::Path, process::Stdio, time::Duration};

use anyhow::{ensure, Context, Result};
use axum::{routing::get, Router};
use serde_json::Value;
use tanzanite::SessionDescriptor;
use tanzanite_host::{Host, Process, Resource};
use tokio::{
    net::TcpListener,
    process::Command,
    time::{sleep, timeout},
};
use uuid::Uuid;

const TEST: &str = "discovered_urls_survive_producer_restart";
const ROLE: &str = "TANZANITE_DISCOVERY_TEST_ROLE";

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
    // Discovery needs the DCP addresses but must not wait for the provider to start.
    process(&mut host, "configure")?
        .env("services__backend__http__0", "explicit")
        .with_reference_as("catalog-api", "backend")
        .run_to_completion();
    let mut api = process(&mut host, "catalog-api")?;
    api.listen_tcp("http", "PUBLIC_PORT")
        .listen_tcp("admin", "ADMIN_PORT")
        .with_endpoint_scheme("admin", "http")
        .with_http_health_check_on("http", "/")
        .with_http_health_check_on("admin", "/")
        .wait_for_completion("configure");
    let http = api.endpoint("http");
    let admin = api.endpoint("admin");
    let catalog = api.resource_ref();

    let mut store = process(&mut host, "store")?;
    let sql = store.listen_tcp("sql", "SQL_PORT").endpoint("sql");
    store.with_connection_string(sql.address());

    process(&mut host, "probe")?
        .with_reference(catalog)
        .with_reference_as(&admin, "ops-ui")
        .with_reference_as("store", "inventory-db")
        .with_reference_as(&sql, "raw-db")
        .env("DB_ADDR", sql.address())
        .env("API_URL", http.url())
        .env("API_ADDR", http.address())
        .env("API_HOST", http.host())
        .env("API_PORT", http.port())
        .wait_for("catalog-api")
        .run_to_completion();
    host.run().await
}

async fn serve(port: &str, label: &'static str) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", env::var(port)?.parse::<u16>()?)).await?;
    let app = Router::new().route(
        "/",
        get(move || async move { format!("{label}:{}", std::process::id()) }),
    );
    axum::serve(listener, app).await?;
    Ok(())
}

fn probe() -> Result<()> {
    let http = tanzanite::discovery::service_url("catalog-api", "http")?;
    let admin = env::var("services__catalog-api__admin__0")?;
    let address = format!("{}:{}", env::var("API_HOST")?, env::var("API_PORT")?);
    ensure!(env::var("API_ADDR")? == address);
    ensure!(env::var("API_URL")? == http && http == format!("http://{address}"));
    ensure!(env::var("services__ops-ui__admin__0")? == admin);
    ensure!(env::var_os("services__ops-ui__http__0").is_none());
    ensure!(fs::read_to_string("configured")? == admin);
    ensure!(tanzanite::discovery::connection_string("inventory-db")? == env::var("DB_ADDR")?);
    ensure!(env::var_os("services__inventory-db__sql__0").is_none());
    ensure!(env::var("services__raw-db__sql__0")? == format!("tcp://{}", env::var("DB_ADDR")?));
    ensure!(env::var_os("ConnectionStrings__raw-db").is_none());
    // Save exactly what this one-shot received. It won't run again on restart.
    fs::File::create_new("probed")?;
    fs::write("http", http)?;
    fs::write("admin", admin)?;
    Ok(())
}

async fn check(root: &Path, id: &str) -> Result<()> {
    let path = root.join(format!("runtime/sessions/{id}.json"));
    while !path.exists() {
        sleep(Duration::from_millis(100)).await;
    }
    let session: SessionDescriptor = serde_json::from_slice(&fs::read(path)?)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .build()?;
    let url = format!("http://{}/v1/resources", session.address);
    let mut previous = None;
    for _ in 0..2 {
        if previous.is_some() {
            client
                .post(format!("{url}/catalog-api/restart"))
                .bearer_auth(&session.token)
                .send()
                .await?
                .error_for_status()?;
        }
        let api = loop {
            let rows: Vec<Value> = client
                .get(&url)
                .bearer_auth(&session.token)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            // The dashboard graph refers to real resources, even for an alias-only import.
            let configure = rows
                .iter()
                .find(|r| r["name"] == "configure")
                .context("missing configure task")?;
            ensure!(configure["dependencies"] == serde_json::json!(["catalog-api"]));
            let api = rows
                .into_iter()
                .find(|r| r["name"] == "catalog-api")
                .context("missing catalog")?;
            if api["health"] == "Healthy"
                && api["actions"].as_array().is_some_and(|a| !a.is_empty())
            {
                break api;
            }
            sleep(Duration::from_millis(100)).await;
        };
        let pid = api["pid"].as_u64().context("missing PID")?;
        ensure!(previous.replace(pid) != Some(pid));
        for name in ["http", "admin"] {
            let address: std::net::SocketAddr = api["endpoints"][name]
                .as_str()
                .context("missing endpoint")?
                .parse()?;
            ensure!(address.ip().is_loopback() && address.port() > 0);
            let saved = fs::read_to_string(root.join(name))?;
            ensure!(saved == format!("http://{address}"));
            // DCP can finish publishing a new backend just after the direct health check.
            let expected = format!("{name}:{pid}");
            timeout(Duration::from_secs(10), async {
                loop {
                    if let Ok(reply) = client.get(&saved).send().await {
                        if reply.status().is_success()
                            && reply.text().await.is_ok_and(|s| s == expected)
                        {
                            break;
                        }
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .with_context(|| format!("expected {expected} at {saved}"))?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the pinned DCP binary and local sockets"]
async fn discovered_urls_survive_producer_restart() -> Result<()> {
    match env::var(ROLE).as_deref() {
        Ok("host") => return run_host().await,
        Ok("catalog-api") => {
            tokio::try_join!(serve("PUBLIC_PORT", "http"), serve("ADMIN_PORT", "admin"))?;
            return Ok(());
        }
        Ok("store") => return serve("SQL_PORT", "store").await,
        Ok("configure") => {
            ensure!(env::var("services__backend__http__0")? == "explicit");
            fs::write("configured", env::var("services__backend__admin__0")?)?;
            return Ok(());
        }
        Ok("probe") => return probe(),
        _ => {}
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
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
        .env_remove("services__ops-ui__http__0")
        .env_remove("services__inventory-db__sql__0")
        .env_remove("ConnectionStrings__raw-db")
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let pipe = child.stdin.take();
    let result = tokio::select! {
        status = child.wait() => anyhow::bail!("Host exited early: {}", status?),
        result = timeout(Duration::from_secs(75), check(root, &id)) => result,
    };
    drop(pipe);
    let status = timeout(Duration::from_secs(30), child.wait()).await??;
    result.context("timed out checking discovery")??;
    ensure!(status.success(), "Host subprocess exited with {status}");
    Ok(())
}
