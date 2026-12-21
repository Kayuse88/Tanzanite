//! Run with TANZANITE_DCP_PATH pointing to the pinned DCP and --ignored.
use std::{env, fs, path::PathBuf, time::Duration};

use anyhow::{ensure, Context, Result};
use tanzanite_host::Host;
use tokio::{process::Command, time::timeout};
use uuid::Uuid;

const ROLE: &str = "TANZANITE_TEST_ENV_ROLE";
const TEST: &str = "direct_host_supplies_process_environment";
const OVERRIDES: [(&str, &str); 4] = [
    ("TANZANITE_RESOURCE_NAME", "custom-name"),
    ("OTEL_SERVICE_NAME", "custom-service"),
    ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4317"),
    ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc"),
];

#[tokio::test]
#[ignore = "requires the pinned DCP binary and local sockets"]
async fn direct_host_supplies_process_environment() -> Result<()> {
    match env::var(ROLE).as_deref() {
        Ok("defaults") => {
            Uuid::parse_str(&env::var("TANZANITE_RUN_ID")?)?;
            let cwd = env::current_dir()?.canonicalize()?;
            for key in ["TANZANITE_HOST_DIR", "TANZANITE_APPHOST_DIR"] {
                let path = PathBuf::from(env::var_os(key).context(key)?);
                ensure!(
                    path.is_absolute() && path.canonicalize()? == cwd,
                    "unexpected {key}"
                );
            }
            let workspace = PathBuf::from(env::var_os("TANZANITE_WORKSPACE").context("workspace")?);
            ensure!(workspace.is_absolute() && Some(workspace.as_path()) == cwd.parent());
            assert_eq!(env::var("TANZANITE_RESOURCE_NAME")?, "defaults");
            assert_eq!(env::var("OTEL_SERVICE_NAME")?, "defaults");
            assert_eq!(env::var("OTEL_EXPORTER_OTLP_PROTOCOL")?, "http/protobuf");
            let url = env::var("TANZANITE_DASHBOARD_URL")?;
            let port = url
                .strip_prefix("http://127.0.0.1:")
                .context("expected loopback dashboard")?;
            ensure!(port.parse::<u16>()? > 0);
            assert_eq!(env::var("OTEL_EXPORTER_OTLP_ENDPOINT")?, url);
            ensure!(env::var_os("TANZANITE_DCP_PATH").is_some_and(|p| !p.is_empty()));
            ensure!(env::var_os("TANZANITE_CLI_PARENT").is_none());
            fs::write("defaults", b"")?;
        }
        Ok("overrides") => {
            for (key, value) in OVERRIDES {
                assert_eq!(env::var(key)?, value, "{key}");
            }
            fs::write("overrides", b"")?;
        }
        Ok("host") => {
            let host = Host::new();
            for name in ["defaults", "overrides"] {
                let task = host
                    .add_process(name, env::current_exe()?)
                    .arg("--ignored")
                    .arg("--exact")
                    .arg(TEST)
                    .env(ROLE, name)
                    .run_to_completion();
                if name == "overrides" {
                    for (key, value) in OVERRIDES {
                        task.env(key, value);
                    }
                }
            }
            timeout(Duration::from_secs(60), host.run()).await??;
        }
        _ => {
            // Keep the runner's DCP selection, but isolate the Host from CLI and exporter settings.
            let dir = tempfile::tempdir()?;
            let package = dir.path().join("host");
            fs::create_dir_all(package.join("src"))?;
            fs::write(
                dir.path().join("Cargo.toml"),
                "[workspace]\nmembers = ['host']\n",
            )?;
            fs::write(
                package.join("Cargo.toml"),
                "[package]\nname = 'host'\nversion = '0.1.0'\n",
            )?;
            fs::write(package.join("src/main.rs"), "fn main() {}")?;
            let mut host = Command::new(env::current_exe()?);
            host.args(["--ignored", "--exact", TEST])
                .current_dir(dir.path())
                .env("CARGO_MANIFEST_DIR", &package)
                .env(ROLE, "host")
                .env("TANZANITE_RUNTIME_DIR", dir.path().join("runtime"))
                .env("TANZANITE_DASHBOARD", "1")
                .env("TANZANITE_DASHBOARD_OPEN", "0");
            for key in [
                "TANZANITE_CLI_PARENT",
                "TANZANITE_RUN_ID",
                "TANZANITE_HOST_DIR",
                "TANZANITE_APPHOST_DIR",
                "TANZANITE_WORKSPACE",
                "TANZANITE_DASHBOARD_URL",
                "TANZANITE_RESOURCE_TIMEOUT_SECS",
            ] {
                host.env_remove(key);
            }
            for (key, _) in OVERRIDES {
                host.env_remove(key);
            }
            let status = host.status().await?;
            ensure!(status.success(), "Host subprocess exited with {status}");
            for task in ["defaults", "overrides"] {
                ensure!(package.join(task).is_file(), "{task} did not run");
            }
        }
    }
    Ok(())
}
