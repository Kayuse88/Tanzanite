use anyhow::Result;
use tanzanite_apphost::AppHost;
use tanzanite_javascript::JavaScriptAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut app = AppHost::new();
    app.add_javascript_app("web", "web", "start")?
        .listen_tcp("http", "PORT");
    app.run().await
}
