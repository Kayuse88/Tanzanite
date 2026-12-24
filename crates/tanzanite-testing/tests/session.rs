use anyhow::{ensure, Result};
use axum::{routing::get, Router};
use std::{
    collections::BTreeSet,
    env,
    sync::{Arc, Mutex},
    time::Duration,
};
use tanzanite_host::ResourceEvent;
use tanzanite_testing::{Host, TestApp};

#[tokio::test]
#[ignore = "started by the DCP session test"]
async fn http_worker() -> Result<()> {
    if let Ok(port) = env::var("TANZANITE_FIXTURE_PORT") {
        let name = env::var("TANZANITE_INSTANCE_NAME").unwrap_or_else(|_| "worker".into());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port.parse::<u16>()?)).await?;
        println!("serving {name}");
        axum::serve(
            listener,
            Router::new().route("/", get(move || async move { name })),
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the pinned DCP"]
async fn replicas_commands_and_explicit_start() -> Result<()> {
    let host = Host::new();
    let events = Arc::new(Mutex::new(vec![]));
    let api = host
        .add_process("api", env::current_exe()?)
        .args(["--ignored", "--exact", "http_worker", "--nocapture"])
        .http_endpoint("TANZANITE_FIXTURE_PORT")
        .http_health_check("/")
        .health_check("instance-identity", |ctx| async move {
            let response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("http://{}/", ctx.endpoints["http"]))
                .send()
                .await;
            if let Ok(response) = response {
                if response.text().await.is_ok_and(|name| name == ctx.resource) {
                    return tanzanite_host::HealthReport::healthy();
                }
            }
            tanzanite_host::HealthReport::unhealthy("backend does not match instance")
        })
        .health_interval(Duration::from_millis(150))
        .health_retry_interval(Duration::from_millis(100))
        .replicas(3)
        .explicit_start()
        .command("flush", |ctx| async move {
            ensure!(ctx.replicas == 3 && ctx.status.name == "api");
            tokio::time::sleep(Duration::from_millis(150)).await;
            Ok(())
        });
    for event in [
        ResourceEvent::Starting,
        ResourceEvent::Started,
        ResourceEvent::Ready,
        ResourceEvent::Stopping,
        ResourceEvent::Stopped,
    ] {
        let events = events.clone();
        api.on(event, move |ctx| {
            events.lock().unwrap().push(event);
            async move {
                if event == ResourceEvent::Stopped {
                    ensure!(
                        ctx.status.state == "Stopped"
                            && ctx.status.pid.is_none()
                            && ctx.status.health.is_none(),
                        "stale shutdown state"
                    );
                }
                Ok(())
            }
        });
    }
    host.add_process("consumer", env::current_exe()?)
        .args(["--ignored", "--exact", "http_worker", "--nocapture"])
        .http_endpoint("TANZANITE_FIXTURE_PORT")
        .http_health_check("/")
        .wait_start(api)
        .reference(api);
    let app = TestApp::start(host).await?;
    let verify = async {
        ensure!(app.status("api")?.state == "Stopped");
        ensure!(app.status("consumer")?.state == "Pending");
        ensure!(app.command("api", "flush").await.is_err());
        app.start_resource("api").await?;
        app.wait("consumer", Duration::from_secs(15)).await?;
        let (a, b) = tokio::join!(app.command("api", "flush"), app.command("api", "flush"));
        ensure!(a.is_ok() != b.is_ok(), "command serialization");
        ensure!(app.command("api", "unknown").await.is_err());
        let published = app.endpoint("api", "http")?;
        let mut seen = BTreeSet::new();
        for _ in 0..40 {
            let value = app
                .client()
                .get(&published)
                .header("connection", "close")
                .send()
                .await?
                .text()
                .await?;
            seen.insert(value);
            if seen.len() == 3 {
                break;
            }
        }
        ensure!(seen.len() == 3, "expected 3 replicas, got {seen:?}");
        let group_logs = app.logs("api", "stdout").await?;
        for name in &seen {
            ensure!(app.logs(name, "stdout").await?.contains(name));
            ensure!(group_logs.contains(&format!("[{name}] serving {name}")));
        }
        app.restart_resource("api").await?;
        ensure!(published == app.endpoint("api", "http")?);
        app.stop_resource("api").await?;
        ensure!(app.status("api")?.state == "Stopped");
        app.start_resource("api").await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    app.shutdown().await?;
    verify?;
    let expected = [
        ResourceEvent::Starting,
        ResourceEvent::Started,
        ResourceEvent::Ready,
        ResourceEvent::Stopping,
        ResourceEvent::Stopped,
    ]
    .repeat(3);
    assert_eq!(*events.lock().unwrap(), expected);
    Ok(())
}

#[tokio::test]
#[ignore = "started by DCP, serves via the generated certificate"]
async fn tls_worker() -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{
        rustls::{
            pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
            ServerConfig,
        },
        TlsAcceptor,
    };
    let Ok(port) = env::var("FIXTURE_TLS_PORT") else {
        return Ok(());
    };
    let cert = CertificateDer::from_pem_file(env::var("TANZANITE_TLS_CERT")?)?;
    let key = PrivateKeyDer::from_pem_file(env::var("TANZANITE_TLS_KEY")?)?;
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)?;
    let tls = TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port.parse::<u16>()?)).await?;
    loop {
        let (stream, _) = listener.accept().await?;
        let accept = tls.clone();
        tokio::spawn(async move {
            if let Ok(mut stream) = accept.accept(stream).await {
                let mut buf = [0; 1024];
                if stream.read(&mut buf).await.is_ok() {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = stream.shutdown().await;
                }
            }
        });
    }
}

#[tokio::test]
#[ignore = "requires the pinned DCP"]
async fn tls_health_and_discovery() -> Result<()> {
    let host = Host::new();
    host.add_process("secure", env::current_exe()?)
        .args(["--ignored", "--exact", "tls_worker", "--nocapture"])
        .https_endpoint("FIXTURE_TLS_PORT")
        .dev_certificate()
        .http_health_check("/health");
    host.add_process("plain", env::current_exe()?)
        .args(["--ignored", "--exact", "http_worker", "--nocapture"])
        .http_endpoint("TANZANITE_FIXTURE_PORT")
        .http_health_check("/");
    let app = TestApp::start(host).await?;
    let verify = async {
        let url = app.endpoint("secure", "https")?;
        ensure!(app.client().get(&url).send().await?.text().await? == "ok");
        let resolver = tanzanite::discovery::Resolver::from_pairs([(
            "services__secure__https__0",
            url.clone(),
        )]);
        let client = tanzanite::discovery::HttpClient::from_parts(resolver, app.client().clone());
        ensure!(
            client
                .get("https+http://secure/items")
                .await?
                .text()
                .await?
                == "ok"
        );
        let untrusted = reqwest::Client::builder().no_proxy().build()?;
        ensure!(untrusted.get(&url).send().await.is_err());
        let plain = app.endpoint("plain", "http")?;
        let refused = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let resolver = tanzanite::discovery::Resolver::from_pairs([
            ("services__secure__https__0", url),
            ("services__secure__http__0", plain.clone()),
            ("services__offline__https__0", format!("https://{refused}")),
            ("services__offline__http__0", plain),
        ]);
        let client = tanzanite::discovery::HttpClient::from_parts(resolver, untrusted);
        ensure!(
            client.get("https+http://secure/").await.is_err(),
            "TLS failure caused downgrade"
        );
        ensure!(
            client
                .get("https+http://offline/")
                .await?
                .status()
                .is_success(),
            "unreachable endpoint prevented fallback"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    app.shutdown().await?;
    verify
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires DCP and Unix FIFOs"]
async fn process_console_sends_literal_lines_and_reconnects() -> Result<()> {
    let host = Host::new();
    host.add_process("echo", "cat").interactive();
    let app = TestApp::start(host).await?;
    let result = async {
        ensure!(app.send_line("echo", "one\ntwo").is_err());
        for message in ["first $(literal)", "second $HOME"] {
            app.send_line("echo", message)?;
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if app.logs("echo", "stdout").await?.contains(message) {
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await??;
            app.restart_resource("echo").await?;
        }
        app.stop_resource("echo").await?;
        ensure!(app.send_line("echo", "closed").is_err());
        Ok::<_, anyhow::Error>(())
    }
    .await;
    app.shutdown().await?;
    result
}
