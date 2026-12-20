use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut host = Host::new();
    let redis = host
        .add_container("cache", "redis:7")
        .tcp("redis", 6379)
        .with_tcp_health_check("redis")
        .endpoint("redis");
    host.add_rust_app("api", "../api/Cargo.toml")
        .listen_tcp("http", "PORT")
        .env("REDIS_ADDR", redis.address())
        .wait_for(redis)
        .with_http_health_check("/ping");
    host.run().await
}
