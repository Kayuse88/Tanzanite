use anyhow::Result;
use tanzanite_apphost::AppHost;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut app = AppHost::new();
    app.add_rust_app("web", "web/Cargo.toml")
        .listen_tcp("http", "PORT");
    app.run().await
}
