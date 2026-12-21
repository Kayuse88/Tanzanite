use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let host = Host::new();
    let cache = host
        .add_container("cache", "redis:7")
        .tcp("redis", 6379)
        .with_tcp_health_check("redis");
    cache.with_connection_string(cache.endpoint("redis").address());

    host.add_rust_app("api", "../api/Cargo.toml")
        .listen_tcp("http", "PORT")
        .with_reference(cache)
        .wait_for(cache)
        .with_http_health_check("/ping");

    host.build()?.run().await
}
