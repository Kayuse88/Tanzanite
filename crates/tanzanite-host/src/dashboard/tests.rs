use axum::body::{to_bytes, Body};
use axum::http::{Method, Request};
use tanzanite::EnvValue;
use tower::ServiceExt;

use super::*;
use crate::Host;

const ORIGIN: &str = "http://127.0.0.1:12345";

#[test]
fn process_defaults_preserve_configured_exporters_and_port_variables() {
    let mut app = Host::new();
    app.add_process("web", "web");
    app.add_process("worker", "worker")
        .env("OTEL_SERVICE_NAME", "jobs")
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4317");
    app.add_process("backend", "api")
        .env("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc");
    app.add_process("port", "test")
        .listen_tcp("http", "OTEL_SERVICE_NAME");
    app.add_container("cache", "redis");
    let mut model = app.model().clone();
    configure_exporters(&mut model, ORIGIN, |_| false);
    fn literal(value: &EnvValue) -> &str {
        match value {
            EnvValue::Literal(v) => v,
            _ => panic!("expected literal"),
        }
    }
    let web = &model.resources[0].env;
    assert_eq!(literal(&web["OTEL_SERVICE_NAME"]), "web");
    assert_eq!(literal(&web["OTEL_EXPORTER_OTLP_ENDPOINT"]), ORIGIN);
    assert_eq!(
        literal(&web["OTEL_EXPORTER_OTLP_PROTOCOL"]),
        "http/protobuf"
    );
    let worker = &model.resources[1].env;
    assert_eq!(literal(&worker["OTEL_SERVICE_NAME"]), "jobs");
    assert_eq!(
        literal(&worker["OTEL_EXPORTER_OTLP_ENDPOINT"]),
        "http://collector:4317"
    );
    assert!(!worker.contains_key("OTEL_EXPORTER_OTLP_PROTOCOL"));
    assert!(!model.resources[2]
        .env
        .contains_key("OTEL_EXPORTER_OTLP_ENDPOINT"));
    assert!(!model.resources[3].env.contains_key("OTEL_SERVICE_NAME"));
    assert!(model.resources[4].env.is_empty());

    let mut inherited = app.model().clone();
    configure_exporters(&mut inherited, ORIGIN, |key| {
        key != "OTEL_EXPORTER_OTLP_PROTOCOL"
    });
    assert!(inherited.resources[0].env.is_empty());
}

#[tokio::test]
async fn dashboard_requires_its_own_token_and_same_origin_for_actions() {
    let router = Router::new()
        .route("/api/test", get(|| async {}).post(|| async {}))
        .merge(ui::router())
        .layer(middleware::from_fn_with_state(
            Arc::new(Access {
                origin: ORIGIN.into(),
                token: "secret".into(),
            }),
            authorize,
        ));
    let get = |path| Request::get(path).header(header::HOST, "127.0.0.1:12345");
    let post = || {
        Request::post("/api/test")
            .header(header::HOST, "127.0.0.1:12345")
            .header("x-tanzanite-token", "secret")
    };
    let cases = [
        (get("/api/test"), StatusCode::UNAUTHORIZED),
        (
            get("/api/test").header("x-tanzanite-token", "wrong"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            get("/api/test").header("x-tanzanite-token", "secret"),
            StatusCode::OK,
        ),
        (
            get("/api/test")
                .header("x-tanzanite-token", "secret")
                .header(header::ORIGIN, "http://elsewhere"),
            StatusCode::FORBIDDEN,
        ),
        (
            Request::builder()
                .method(Method::GET)
                .uri("/")
                .header(header::HOST, "elsewhere"),
            StatusCode::FORBIDDEN,
        ),
        (
            post().header("x-tanzanite", "dashboard"),
            StatusCode::FORBIDDEN,
        ),
        (post().header(header::ORIGIN, ORIGIN), StatusCode::FORBIDDEN),
        (
            post()
                .header(header::ORIGIN, ORIGIN)
                .header("x-tanzanite", "dashboard"),
            StatusCode::OK,
        ),
    ];
    for (request, status) in cases {
        let response = router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
    let page = router
        .oneshot(get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(page.into_body(), 2 * 1024 * 1024).await.unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(html.contains("Tanzanite") && html.contains("x-tanzanite-token"));
    assert!(!html.contains("<script src=") && !html.contains("href=\"/_app/"));
}
