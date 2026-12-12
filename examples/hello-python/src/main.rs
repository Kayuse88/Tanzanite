use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_python::PythonAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut host = Host::new();
    host.add_python_app("web", "web", "server.py")?
        .listen_tcp("http", "PORT");
    host.run().await
}
