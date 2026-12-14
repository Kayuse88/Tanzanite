use axum::body::{to_bytes, Body};
use axum::http::{Method, Request};
use tower::ServiceExt;

use super::*;
use crate::Host;

const ORIGIN: &str = "http://127.0.0.1:12345";

#[test]
fn only_local_desktop_services_open_a_browser_by_default() {
    let mut host = Host::new();
    host.add_process("build", "build").run_to_completion();
    let desktop = |key: &str| (key == "DISPLAY").then(|| OsString::from(":0"));
    assert!(!open_by_default(host.model(), desktop));

    host.add_process("web", "web");
    let model = host.model();
    assert!(open_by_default(model, desktop));
    assert!(open_by_default(model, |key| {
        (key == "WAYLAND_DISPLAY").then(|| "wayland-0".into())
    }));
    assert_eq!(open_by_default(model, |_| None), !cfg!(target_os = "linux"));
    assert_eq!(
        open_by_default(model, |_| Some(OsString::new())),
        !cfg!(target_os = "linux")
    );
    for remote in ["CI", "SSH_CLIENT", "SSH_CONNECTION", "SSH_TTY"] {
        assert!(!open_by_default(model, |key| {
            if key == remote {
                Some("1".into())
            } else {
                desktop(key)
            }
        }));
    }
    for value in ["0", "false", "FALSE"] {
        assert!(open_by_default(model, |key| {
            if key == "CI" {
                Some(value.into())
            } else {
                desktop(key)
            }
        }));
    }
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
