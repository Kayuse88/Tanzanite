//! Run with a cached or installed pinned DCP and --ignored. No containers required.
use std::{env, fs, path::Path, process::Stdio, time::Duration};

use anyhow::{ensure, Context, Result};
use axum::{routing::get, Router};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tanzanite::SessionDescriptor;
use tanzanite_host::{expr, Host, Process, Resource};
use tokio::{
    net::TcpListener,
    process::Command,
    time::{sleep, timeout},
};
use uuid::Uuid;

const TEST: &str = "discovered_urls_survive_producer_restart";
const ROLE: &str = "TANZANITE_DISCOVERY_TEST_ROLE";
const PASSWORD: &str = "test {{literal}} password";
const EXTERNAL: &str = "test://external-store/fixture";

fn process<'a>(host: &'a Host, name: &str) -> Result<Resource<'a, Process>> {
    Ok(host
        .add_process(name, env::current_exe()?)
        .arg("--ignored")
        .arg("--exact")
        .arg(TEST)
        .env(ROLE, name))
}

async fn run_host() -> Result<()> {
    let host = Host::new();
    let user = host.add_parameter("db-user").default("alice");
    let password = host.add_secret("db-password").from_env("TEST_DB_PASSWORD");
    let key = host.add_secret("generated-key").generate();
    let external = host
        .add_connection_string("external")
        .from_env("TEST_CONNECTION");
    // Discovery needs the DCP addresses but must not wait for the provider to start.
    let configure = process(&host, "configure")?
        .env("SESSION_KEY", key)
        .env("services__backend__http__0", "explicit")
        .reference_as("catalog-api", "backend")
        .run_to_completion();
    let api = process(&host, "catalog-api")?
        .arg("--nocapture")
        .env("SESSION_KEY", key)
        .env("LOGIN", expr!(user, ":", password))
        .reference(external)
        .http_endpoint("PUBLIC_PORT")
        .endpoint("admin", "ADMIN_PORT")
        .endpoint_scheme("admin", "http")
        .http_health_check_on("http", "/")
        .http_health_check_on("admin", "/")
        .wait_completion(configure);
    let http = api.get_endpoint("http");
    let admin = api.get_endpoint("admin");

    let store = process(&host, "store")?.endpoint("sql", "SQL_PORT");
    let sql = store.get_endpoint("sql");
    store.connection_string(expr!(
        "user=",
        user,
        ";password=",
        password,
        ";addr=",
        sql.address()
    ));

    process(&host, "probe")?
        .reference(api)
        .reference_as(&admin, "ops-ui")
        .reference_as(store, "inventory-db")
        .reference_as(&sql, "raw-db")
        .env("DB_ADDR", sql.address())
        .env("API_URL", http.url())
        .env("API_ADDR", http.address())
        .env("API_HOST", http.host())
        .env("API_PORT", http.port())
        .wait(api)
        .run_to_completion();
    host.build()?.run().await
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
    let expected = format!(
        "user=alice;password={PASSWORD};addr={}",
        env::var("DB_ADDR")?
    );
    ensure!(
        tanzanite::discovery::connection_string("inventory-db")? == expected,
        "wrong connection string"
    );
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
        ensure!(api["dependencies"] == serde_json::json!(["configure"]));
        // The CLI and dashboard request the same console stream. Check the raw
        // output is masked for the original and restarted processes.
        let logs = loop {
            let logs = client
                .get(format!("http://{}/v1/logs/catalog-api", session.address))
                .bearer_auth(&session.token)
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?;
            if logs.contains("login=") {
                break logs;
            }
            sleep(Duration::from_millis(100)).await;
        };
        ensure!(
            logs.contains("login=alice:*** external=*** session=***")
                && !logs.contains(PASSWORD)
                && !logs.contains(EXTERNAL),
            "console did not mask configured and generated secrets"
        );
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
            let key = env::var("SESSION_KEY")?;
            ensure!(
                fs::read("key-digest")? == Sha256::digest(&key)[..],
                "session key changed"
            );
            let external = tanzanite::discovery::connection_string("external")?;
            ensure!(external == EXTERNAL, "wrong external connection string");
            println!(
                "login={} external={external} session={key}",
                env::var("LOGIN")?
            );
            tokio::try_join!(serve("PUBLIC_PORT", "http"), serve("ADMIN_PORT", "admin"))?;
            return Ok(());
        }
        Ok("store") => return serve("SQL_PORT", "store").await,
        Ok("configure") => {
            ensure!(env::var_os("TEST_DB_PASSWORD").is_none());
            ensure!(env::var_os("TEST_CONNECTION").is_none());
            ensure!(env::var_os("ConnectionStrings__external").is_none());
            ensure!(env::var("services__backend__http__0")? == "explicit");
            let key = env::var("SESSION_KEY")?;
            ensure!(!key.is_empty(), "missing generated key");
            fs::write("key-digest", Sha256::digest(&key))?;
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
        .env("TEST_DB_PASSWORD", PASSWORD)
        .env("TEST_CONNECTION", EXTERNAL)
        .env_remove("TANZANITE_PARAMETER_DB_USER")
        .env_remove("Parameters__db-user")
        .env_remove("TANZANITE_PARAMETER_GENERATED_KEY")
        .env_remove("Parameters__generated-key")
        .env_remove("ConnectionStrings__external")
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
