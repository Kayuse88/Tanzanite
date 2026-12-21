use anyhow::Result;
use tanzanite_host::Host;

#[tokio::main]
async fn main() -> Result<()> {
    let app = Host::new();
    let redis = app
        .add_container(std::env::var("TANZANITE_TEST_CACHE_NAME")?, "redis:7")
        .endpoint("redis", 6379)
        .get_endpoint("redis");
    app.add_process("api", "./missing-e2e-api")
        .wait_for_tcp(redis);
    app.run().await
}
