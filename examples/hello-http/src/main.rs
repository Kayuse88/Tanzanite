use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut host = Host::new();
    host.add_rust_app("web", "web/Cargo.toml")
        .listen_tcp("http", "PORT");
    host.run().await
}
