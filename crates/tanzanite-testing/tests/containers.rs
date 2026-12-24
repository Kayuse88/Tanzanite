use anyhow::{ensure, Result};
use std::time::Duration;
use tanzanite_mysql::MySqlExt;
use tanzanite_postgres::PostgresExt;
use tanzanite_redis::RedisExt;
use tanzanite_testing::{Host, TestApp};

#[tokio::test]
#[ignore = "requires DCP, Docker and the official Redis, PostgreSQL and MySQL images"]
async fn databases_and_dockerfile() -> Result<()> {
    let context = tempfile::tempdir()?;
    std::fs::write(
        context.path().join("Dockerfile.test"),
        "FROM redis:7 AS server\nARG LABEL\nRUN test \"$LABEL\" = roadmap\n",
    )?;
    let host = Host::new();
    host.add_dockerfile("built", context.path())
        .dockerfile("Dockerfile.test")
        .build_arg("LABEL", "roadmap")
        .build_stage("server")
        .endpoint("redis", 6379)
        .tcp_health_check("redis")
        .replicas(2);
    host.add_connection_string("external")
        .default("fixture-external");
    let cache = host.add_redis("cache");
    let pg = host.add_postgres("pg");
    let first = pg.add_database("orders");
    let second = pg.add_database("orders_archive");
    let password = host
        .add_secret("sample-db-secret")
        .default("fixture-P@ss:word/42");
    let mysql = host.add_mysql_password("sql", password);
    let main = mysql.add_database("inventory");
    let archive = mysql.add_database("inventory_archive");
    let probes = [
        (
            "redis-client",
            "redis:7",
            r#"test "$(redis-cli -u "$ConnectionStrings__cache" ping)" = PONG"#,
        ),
        (
            "postgres-client",
            "postgres:17",
            r#"psql "$ConnectionStrings__orders" -c 'SELECT 1' && psql "$ConnectionStrings__orders_archive" -c 'SELECT 1'"#,
        ),
        (
            "mysql-client",
            "mysql:8.4",
            r#"case "$ConnectionStrings__inventory" in mysql://root:*@sql.dev.internal:3306/inventory) ;; *) exit 1 ;; esac
mysql -u root -h sql.dev.internal inventory -e 'SELECT 1' && mysql -u root -h sql.dev.internal inventory_archive -e 'SELECT 1'"#,
        ),
    ];
    for (name, image, script) in probes {
        let probe = host.add_container(name, image).entrypoint("sh").args([
            "-ec".to_string(),
            format!("if ({script}); then echo verified; else echo failed; fi; exec sleep 180"),
        ]);
        match name {
            "redis-client" => {
                probe.wait(cache).reference(cache);
            }
            "postgres-client" => {
                probe.wait(first).reference(first).reference(second);
            }
            _ => {
                probe
                    .wait(archive)
                    .reference(main)
                    .reference(archive)
                    .env("MYSQL_PWD", password);
            }
        }
    }
    let app = TestApp::start(host).await?;
    let verify = async {
        ensure!(app.connection_string("external")? == "fixture-external");
        let redis = app.connection_string("cache")?;
        ensure!(redis.starts_with("redis://default:") && redis.contains("@127.0.0.1:"));
        ensure!(
            app.connection_string("orders")? == app.database_connection_string("pg", "orders")?
        );
        let uri = app.connection_string("inventory_archive")?;
        ensure!(
            uri.starts_with("mysql://root:fixture-P%40ss%3Aword%2F42@127.0.0.1:")
                && uri.ends_with("/inventory_archive")
        );
        ensure!(app.database_connection_string("sql", "orders").is_err());
        ensure!(app.connection_string("sample-db-secret").is_err());
        for (name, _, _) in probes {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let output = app.logs(name, "stdout").await?;
                    if output.contains("verified") {
                        break;
                    }
                    let status = app.status(name)?;
                    ensure!(
                        !output.contains("failed") && status.state == "Running",
                        "{name} failed: {}",
                        app.logs(name, "stderr").await?
                    );
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    app.shutdown().await?;
    verify
}

#[tokio::test]
#[ignore = "requires DCP, Docker and caddy:2-alpine"]
async fn non_root_https_container_reads_its_session_certificates() -> Result<()> {
    let context = tempfile::tempdir()?;
    std::fs::write(
        context.path().join("Dockerfile"),
        r#"FROM caddy:2-alpine
COPY Caddyfile /etc/caddy/Caddyfile
ENV XDG_DATA_HOME=/tmp/data XDG_CONFIG_HOME=/tmp/config
USER 65534:65534
"#,
    )?;
    std::fs::write(
        context.path().join("Caddyfile"),
        r#"{
    admin off
    auto_https off
    default_sni localhost
}
https://:8443 {
    tls {$TANZANITE_TLS_CERT} {$TANZANITE_TLS_KEY}
    respond "tls-ready" 200
}
"#,
    )?;
    let host = Host::new();
    host.add_dockerfile("tls-test", context.path())
        .https_endpoint(8443)
        .dev_certificate()
        .http_health_check("/health");
    let app = TestApp::start(host).await?;
    let result = app.get("tls-test", "/").await;
    app.shutdown().await?;
    ensure!(result?.text().await? == "tls-ready");
    Ok(())
}
