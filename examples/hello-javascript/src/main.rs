use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_javascript::JavaScriptAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut host = Host::new();
    host.add_javascript_app("web", "web", "start")?
        .listen_tcp("http", "PORT");
    host.run().await
}
