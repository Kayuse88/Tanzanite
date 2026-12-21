use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_javascript::JavaScriptAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let host = Host::new();
    host.add_javascript_app("web", "web", "start")?
        .http_endpoint("PORT");
    host.run().await
}
