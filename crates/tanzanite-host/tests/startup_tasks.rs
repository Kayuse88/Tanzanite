//! Run with TANZANITE_DCP_PATH pointing to the bundled DCP and --ignored.
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{ensure, Result};
use tanzanite_host::Host;
use tokio::time::timeout;

const STEP: &str = "TANZANITE_STARTUP_TEST_STEP";
const TEST: &str = "runs_tasks_in_order_and_stops_after_failure";

fn add_step(app: &mut Host, cwd: &Path, name: &str, startup: bool) -> Result<()> {
    let mut child = app.add_process(name, std::env::current_exe()?);
    child
        .cwd(cwd)
        .arg("--ignored")
        .arg("--exact")
        .arg(TEST)
        .env(STEP, name);
    if startup {
        child.run_to_completion();
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the pinned DCP binary and local sockets"]
async fn runs_tasks_in_order_and_stops_after_failure() -> Result<()> {
    if let Ok(step) = std::env::var(STEP) {
        let mut trace = OpenOptions::new().create(true).append(true).open("steps")?;
        writeln!(trace, "{step}")?;
        if step == "fail" {
            std::process::exit(17);
        }
        return Ok(());
    }

    // This test runs the Host directly. Isolate its browser preference from
    // the test runner's environment, including the mixed service/task case.
    if std::env::var("TANZANITE_DASHBOARD_OPEN").as_deref() != Ok("0") {
        let status = tokio::process::Command::new(std::env::current_exe()?)
            .args(["--ignored", "--exact", TEST])
            .env("TANZANITE_DASHBOARD_OPEN", "0")
            .status()
            .await?;
        ensure!(status.success(), "startup task test exited with {status}");
        return Ok(());
    }

    let dir = tempfile::tempdir()?;
    let trace = dir.path().join("steps");
    let limit = Duration::from_secs(60);
    let mut app = Host::new();
    add_step(&mut app, dir.path(), "first", true)?;
    add_step(&mut app, dir.path(), "second", true)?;
    timeout(limit, app.run()).await??;
    ensure!(fs::read_to_string(&trace)? == "first\nsecond\n");

    let mut app = Host::new();
    add_step(&mut app, dir.path(), "service", false)?;
    add_step(&mut app, dir.path(), "fail", true)?;
    add_step(&mut app, dir.path(), "later", true)?;
    let error = timeout(limit, app.run())
        .await?
        .expect_err("failed task must stop startup");
    ensure!(format!("{error:#}").contains("exit code 17"), "{error:#}");
    ensure!(fs::read_to_string(trace)? == "first\nsecond\nfail\n");
    Ok(())
}
