use anyhow::Result;
use tanzanite_apphost::AppHost;
use tanzanite_pnpm::{PnpmAppExt, PnpmWorkspace};
use tanzanite_turbo::{TurboAppExt, TurboWorkspace};

#[tokio::main]
async fn main() -> Result<()> {
    let mut app = AppHost::new();
    let web = TurboWorkspace::new("..").filter("@tanzanite/web");
    app.add_turbo_build("build-web", web.clone(), "build")?;

    let python = if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    };
    let api = app
        .add_pnpm_exec(
            "api",
            PnpmWorkspace::new("..").filter("@tanzanite/api"),
            python,
        )?
        .arg("server.py")
        .listen_tcp("http", "PORT")
        .endpoint("http");
    app.add_turbo_task("web", web, "dev")?
        .listen_tcp("http", "PORT")
        .env("API_ADDR", api.address())
        .wait_for_tcp(api);
    app.run().await
}
