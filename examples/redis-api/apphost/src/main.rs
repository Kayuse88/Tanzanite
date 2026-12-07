use anyhow::Result;
use tanzanite_apphost::AppHost;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut app = AppHost::new();
    let redis = app
        .add_container("cache", "redis:7")
        .tcp("redis", 6379)
        .endpoint("redis");
    app.add_rust_app("api", "../api/Cargo.toml")
        .listen_tcp("http", "PORT")
        .env("REDIS_ADDR", redis.address())
        .wait_for_tcp(redis);
    app.run().await
}
