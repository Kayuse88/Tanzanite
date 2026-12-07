use anyhow::Result;
use tanzanite_apphost::AppHost;

#[tokio::main]
async fn main() -> Result<()> {
    let mut app = AppHost::new();
    let redis = app
        .add_container(std::env::var("TANZANITE_TEST_CACHE_NAME")?, "redis:7")
        .tcp("redis", 6379)
        .endpoint("redis");
    app.add_process("api", "./missing-e2e-api")
        .wait_for_tcp(redis);
    app.run().await
}
