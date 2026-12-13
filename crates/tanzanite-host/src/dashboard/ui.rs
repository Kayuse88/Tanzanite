//! Single-file SvelteKit build. Cargo users don't need a JS toolchain.
use std::io::Read;

use axum::body::Bytes;
use axum::http::{header, HeaderValue};
use axum::response::Html;
use axum::routing::get;
use axum::Router;
use flate2::read::GzDecoder;

const PAGE: &[u8] = include_bytes!("../../dashboard-dist/index.html.gz");
const NOTICES: &str = include_str!("../../dashboard-dist/THIRD-PARTY-NOTICES.txt");

pub(super) fn router() -> Router {
    let mut page = Vec::new();
    GzDecoder::new(PAGE)
        .read_to_end(&mut page)
        .expect("valid embedded dashboard");
    let html = Bytes::from(page);
    Router::new()
        .route("/", get(move || async move {
            ([(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'",
            ))], Html(html))
        }))
        .route("/THIRD-PARTY-NOTICES.txt", get(|| async { NOTICES }))
}
