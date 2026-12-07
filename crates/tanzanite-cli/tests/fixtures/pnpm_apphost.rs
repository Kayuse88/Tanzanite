use tanzanite_apphost::AppHost;
use tanzanite_pnpm::{PnpmAppExt, PnpmWorkspace};
use tanzanite_turbo::{TurboAppExt, TurboWorkspace};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = AppHost::new();
    let package = PnpmWorkspace::new("..").filter("@fixture/app");
    app.add_pnpm_script("script", package.clone(), "probe")?
        .arg("direct")
        .run_to_completion();
    app.add_pnpm_exec("exec", package, "node")?
        .arg("../../record.cjs")
        .arg("runs")
        .arg("exec")
        .run_to_completion();

    let mut turbo = TurboWorkspace::new("..").filter("@fixture/app");
    if let Some(executable) = std::env::var_os("TANZANITE_TEST_TURBO") {
        turbo = turbo.executable(executable);
    }
    app.add_turbo_build("build", turbo, "build")?;
    app.run().await?;
    Ok(())
}
