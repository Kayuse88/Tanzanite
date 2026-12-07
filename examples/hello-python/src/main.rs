use anyhow::Result;
use tanzanite_apphost::AppHost;
use tanzanite_python::PythonAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut app = AppHost::new();
    app.add_python_app("web", "web", "server.py")?
        .listen_tcp("http", "PORT");
    app.run().await
}
