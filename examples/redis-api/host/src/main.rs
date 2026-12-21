use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut host = Host::new();
    let mut cache = host.add_container("cache", "redis:7");
    let redis = cache
        .tcp("redis", 6379)
        .with_tcp_health_check("redis")
        .endpoint("redis");
    let cache = cache.with_connection_string(redis.address()).resource_ref();
    host.add_rust_app("api", "../api/Cargo.toml")
        .listen_tcp("http", "PORT")
        .with_reference(&cache)
        .wait_for(cache)
        .with_http_health_check("/ping");
    host.run().await
}
