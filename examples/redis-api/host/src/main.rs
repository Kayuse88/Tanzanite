use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let host = Host::new();
    let cache = host
        .add_container("cache", "redis:7")
        .endpoint("redis", 6379)
        .tcp_health_check("redis");
    cache.connection_string(cache.get_endpoint("redis").address());

    host.add_rust_app("api", "../api/Cargo.toml")
        .http_endpoint("PORT")
        .reference(cache)
        .wait_for(cache)
        .http_health_check("/ping");

    host.build()?.run().await
}
