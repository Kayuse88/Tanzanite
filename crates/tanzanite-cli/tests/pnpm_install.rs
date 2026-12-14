//! Exercise real pnpm installations and Turbo's strict environment with a Tanzanite Host.
//! Use TANZANITE_DCP_PATH for the Cargo-built CLI or set TANZANITE_TEST_CLI to a bundled
//! CLI. TANZANITE_TEST_TURBO can point to an installed Turbo executable outside PATH.
mod support;

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::process::Command;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

fn write_package(directory: &Path, manifest: Value) -> Result<()> {
    fs::create_dir_all(directory)?;
    fs::write(
        directory.join("package.json"),
        serde_json::to_vec(&manifest)?,
    )?;
    Ok(())
}

fn write_workspace(root: &Path, pnpm_version: &str) -> Result<()> {
    // The workspace link is detectably stale in a fresh checkout even without registry packages.
    write_package(
        root,
        json!({
            "name": "fixture", "private": true, "packageManager": format!("pnpm@{pnpm_version}"),
            "scripts": { "preinstall": "node record.cjs installs install" }
        }),
    )?;
    write_package(
        &root.join("packages/lib"),
        json!({
            "name": "@fixture/lib", "version": "1.0.0",
            "scripts": { "build": "node ../../record.cjs runs lib" }
        }),
    )?;
    write_package(
        &root.join("packages/app"),
        json!({
            "name": "@fixture/app", "version": "1.0.0",
            "dependencies": { "@fixture/lib": "workspace:*" },
            "scripts": { "probe": "node ../../record.cjs runs", "build": "pnpm run probe nested" }
        }),
    )?;
    fs::write(
        root.join("pnpm-workspace.yaml"),
        "packages:\n  - packages/*\nverifyDepsBeforeRun: install\npmOnFail: ignore\n",
    )?;
    fs::write(
        root.join("turbo.json"),
        serde_json::to_vec(&json!({
            "tasks": { "build": { "dependsOn": ["^build"], "cache": false } }
        }))?,
    )?;
    fs::write(
        root.join("record.cjs"),
        r#"const [log, action] = process.argv.slice(2);
require("node:fs").appendFileSync(require("node:path").join(__dirname, log), action + "\n");
"#,
    )?;
    Ok(())
}

fn write_host(directory: &Path) -> Result<()> {
    let root = support::workspace_root();
    fs::create_dir_all(directory)?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pnpm_host.rs");
    let mut manifest = format!(
        r#"[workspace]
[package]
name = "pnpm-install-check"
version = "0.0.0"
edition = "2021"
[[bin]]
name = "pnpm-install-check"
path = {}
[dependencies]
tokio = {{ version = "1", features = ["rt", "macros"] }}
"#,
        support::toml_path(&source)?
    );
    for name in ["tanzanite-host", "tanzanite-pnpm", "tanzanite-turbo"] {
        let path = support::toml_path(&root.join("crates").join(name))?;
        manifest.push_str(&format!("{name} = {{ path = {path} }}\n"));
    }
    fs::write(directory.join("Cargo.toml"), manifest)?;
    fs::copy(root.join("Cargo.lock"), directory.join("Cargo.lock"))?;
    Ok(())
}

fn log_lines(root: &Path, name: &str) -> Result<Vec<String>> {
    let path = root.join(name);
    match fs::read_to_string(&path) {
        Ok(log) => Ok(log.lines().map(str::to_owned).collect()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

#[tokio::test]
#[ignore = "requires pnpm 12, Turbo 2.10+, Node.js and a DCP installation or bundled CLI"]
async fn pnpm_and_turbo_reuse_one_workspace_install() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path();
    let workspace = base.join("workspace");
    let control = base.join("control");
    let host = workspace.join("host");
    let pnpm = Path::new(if cfg!(windows) { "pnpm.exe" } else { "pnpm" });
    let cargo = PathBuf::from(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    let cli = env::var_os("TANZANITE_TEST_CLI")
        .map_or_else(
            || PathBuf::from(env!("CARGO_BIN_EXE_tanzanite")),
            PathBuf::from,
        )
        .canonicalize()
        .context("locate Tanzanite CLI")?;
    let turbo = env::var_os("TANZANITE_TEST_TURBO")
        .map(|path| {
            fs::canonicalize(&path).with_context(|| format!("locate TANZANITE_TEST_TURBO {path:?}"))
        })
        .transpose()?;
    let command = |program: &Path, cwd: &Path| {
        let mut command = Command::new(program);
        command
            .current_dir(cwd)
            .env("CARGO_TARGET_DIR", support::cargo_target_dir())
            .env("TANZANITE_RUNTIME_DIR", base.join("sessions"))
            .env("TANZANITE_DASHBOARD_OPEN", "0")
            .env("TANZANITE_CACHE_DIR", base.join("cache"))
            .env("PNPM_CONFIG_STORE_DIR", base.join("store"))
            .env("PNPM_CONFIG_VERIFY_DEPS_BEFORE_RUN", "install")
            .env("TURBO_TELEMETRY_DISABLED", "1");
        #[cfg(unix)]
        command.env("pnpm_config_verify_deps_before_run", "install");
        if let Some(turbo) = &turbo {
            command.env("TANZANITE_TEST_TURBO", turbo);
        }
        command
    };

    let version = support::checked(command(pnpm, base).arg("--version"), COMMAND_TIMEOUT).await?;
    write_workspace(&workspace, version.trim())?;
    support::checked(
        command(pnpm, &workspace).args([
            "install",
            "--offline",
            "--lockfile-only",
            "--ignore-scripts",
        ]),
        COMMAND_TIMEOUT,
    )
    .await?;

    // Demonstrate that the install hook detects an actual auto-install from plain pnpm.
    write_workspace(&control, version.trim())?;
    fs::copy(
        workspace.join("pnpm-lock.yaml"),
        control.join("pnpm-lock.yaml"),
    )?;
    support::checked(
        command(pnpm, &control).args(["--filter=@fixture/app", "run", "probe", "control"]),
        COMMAND_TIMEOUT,
    )
    .await?;
    assert_eq!(log_lines(&control, "installs")?, ["install"]);

    write_host(&host)?;
    support::checked(
        command(&cargo, &host).args(["build", "--quiet"]),
        Duration::from_secs(600),
    )
    .await?;
    let steps = ["direct", "exec", "lib", "nested"];
    for attempt in 1..=2 {
        support::checked(command(&cli, &workspace).arg("run"), COMMAND_TIMEOUT).await?;
        assert!(
            log_lines(&workspace, "installs")?.is_empty(),
            "unexpected install on run {attempt}"
        );
        assert_eq!(log_lines(&workspace, "runs")?, steps.repeat(attempt));
        assert!(
            !workspace
                .join("packages/app/node_modules/@fixture/lib")
                .exists(),
            "Tanzanite materialized an uninstalled workspace dependency on run {attempt}"
        );
    }

    support::checked(
        command(pnpm, &workspace).args(["install", "--offline", "--frozen-lockfile"]),
        COMMAND_TIMEOUT,
    )
    .await?;
    support::checked(command(&cli, &workspace).arg("run"), COMMAND_TIMEOUT).await?;
    assert_eq!(log_lines(&workspace, "installs")?, ["install"]);
    assert_eq!(log_lines(&workspace, "runs")?, steps.repeat(3));
    Ok(())
}
