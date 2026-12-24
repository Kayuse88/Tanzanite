//! Test a native release archive selected with TANZANITE_TEST_ARCHIVE.
mod support;

use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, ensure, Context, Result};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tanzanite::SessionDescriptor;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout, Instant};

const QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const WORKER_MESSAGE: &str = "Tanzanite bundled worker is running";

fn extract_cli(archive: &Path, directory: &Path) -> Result<PathBuf> {
    let mut checksum_file = archive.as_os_str().to_owned();
    checksum_file.push(".sha256");
    let checksum = fs::read_to_string(&checksum_file)
        .with_context(|| format!("read checksum at {checksum_file:?}"))?;
    let mut hash = Sha256::new();
    io::copy(&mut File::open(archive)?, &mut hash)?;
    let digest = format!("{:x}", hash.finalize());
    ensure!(
        checksum.split_whitespace().next() == Some(digest.as_str()),
        "release checksum mismatch for {}",
        archive.display()
    );

    let name = format!("tanzanite{}", env::consts::EXE_SUFFIX);
    let mut release = tar::Archive::new(GzDecoder::new(File::open(archive)?));
    for entry in release.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_ref() == Path::new(&name) {
            ensure!(
                entry.header().entry_type().is_file(),
                "{name} must be a file"
            );
            #[cfg(unix)]
            ensure!(
                entry.header().mode()? & 0o111 != 0,
                "{name} must be executable"
            );
            let binary = directory.join(name);
            entry.unpack(&binary)?;
            return Ok(binary);
        }
    }
    bail!("{name} is missing from the release archive")
}

async fn build_fixture(project: &Path) -> Result<()> {
    let crates = support::workspace_root().join("crates");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    fs::create_dir_all(project.join("worker"))?;
    fs::write(
        project.join("Cargo.toml"),
        format!(
            r#"
[workspace]
members = ["worker"]
[package]
name = "tanzanite-bundle-smoke"
version = "0.1.0"
edition = "2021"
[[bin]]
name = "tanzanite-bundle-smoke"
path = {}
[dependencies]
tanzanite-host = {{path = {}}}
tanzanite-rust = {{path = {}}}
tokio = {{version = "1", features = ["rt", "macros"]}}
"#,
            support::toml_path(&fixtures.join("bundle_host.rs"))?,
            support::toml_path(&crates.join("tanzanite-host"))?,
            support::toml_path(&crates.join("tanzanite-rust"))?
        ),
    )?;
    fs::write(
        project.join("worker/Cargo.toml"),
        format!(
            r#"
[package]
name = "tanzanite-smoke-worker"
version = "0.1.0"
edition = "2021"
[[bin]]
name = "tanzanite-smoke-worker"
path = {}
"#,
            support::toml_path(&fixtures.join("bundle_worker.rs"))?
        ),
    )?;
    fs::copy(
        support::workspace_root().join("Cargo.lock"),
        project.join("Cargo.lock"),
    )?;
    // Resolve the fixture once before testing that the release works offline.
    support::checked(
        Command::new("cargo")
            .args(["build", "--quiet"])
            .current_dir(project)
            .env("CARGO_TARGET_DIR", support::cargo_target_dir()),
        Duration::from_secs(600),
    )
    .await?;
    Ok(())
}

struct Fixture {
    project: PathBuf,
    runtime: PathBuf,
    cache: PathBuf,
    offline_path: OsString,
}

impl Fixture {
    fn command(&self, cli: &Path) -> Command {
        let mut command = Command::new(cli);
        command
            .current_dir(&self.project)
            .env("TANZANITE_RUNTIME_DIR", &self.runtime)
            .env("TANZANITE_DASHBOARD_OPEN", "0")
            .env("TANZANITE_CACHE_DIR", &self.cache)
            .env_remove("TANZANITE_DCP_PATH")
            .env_remove("TANZANITE_DCP_BUNDLE")
            .env("PATH", &self.offline_path)
            .env("CARGO_TARGET_DIR", support::cargo_target_dir())
            .env("CARGO_NET_OFFLINE", "true");
        for key in ["all_proxy", "https_proxy", "http_proxy"] {
            command
                .env(key, "http://127.0.0.1:1")
                .env(key.to_uppercase(), "http://127.0.0.1:1");
        }
        for key in ["NO_PROXY", "no_proxy"] {
            command.env(key, "localhost,127.0.0.1,::1");
        }
        command
    }

    async fn wait_for_worker(
        &self,
        cli: &Path,
        child: &mut Child,
    ) -> Result<(PathBuf, SessionDescriptor)> {
        let start = Instant::now();
        let mut last_output = String::from("waiting for the session descriptor");
        while start.elapsed() < Duration::from_secs(90) {
            if let Some(status) = child.try_wait()? {
                bail!("tanzanite run exited early with {status}");
            }
            if let Some((path, session)) = support::session_descriptor(&self.runtime)? {
                let ps = support::run(
                    self.command(cli).args(["ps", "--run", &session.run_id]),
                    QUERY_TIMEOUT,
                )
                .await?;
                let stdout = String::from_utf8_lossy(&ps.stdout);
                let running = stdout.lines().any(|line| {
                    let mut fields = line.split_whitespace();
                    fields.next() == Some("worker")
                        && fields.next() == Some("process")
                        && fields.next() == Some("Running")
                        && fields
                            .next()
                            .and_then(|s| s.parse::<u32>().ok())
                            .is_some_and(|pid| pid > 0)
                });
                if ps.status.success() && running {
                    let logs = support::run(
                        self.command(cli)
                            .args(["logs", "worker", "--run", &session.run_id]),
                        QUERY_TIMEOUT,
                    )
                    .await?;
                    if logs.status.success()
                        && String::from_utf8_lossy(&logs.stdout).contains(WORKER_MESSAGE)
                    {
                        return Ok((path, session));
                    }
                    last_output = format!(
                        "logs: {} {}",
                        String::from_utf8_lossy(&logs.stdout),
                        String::from_utf8_lossy(&logs.stderr)
                    );
                } else {
                    last_output = format!("ps: {stdout} {}", String::from_utf8_lossy(&ps.stderr));
                }
            }
            sleep(Duration::from_millis(200)).await;
        }
        bail!("worker status and logs did not become ready: {last_output}")
    }

    async fn check_worker_controls(&self, cli: &Path, id: &str) -> Result<()> {
        let details = support::checked(
            self.command(cli).args(["ps", "--json", "--run", id]),
            QUERY_TIMEOUT,
        )
        .await?;
        let workers: Vec<serde_json::Value> = serde_json::from_str(&details)?;
        let worker = workers
            .iter()
            .find(|r| r["name"] == "worker")
            .context("worker missing from JSON")?;
        ensure!(
            worker["commands"] == serde_json::json!(["report"]),
            "missing custom command"
        );
        support::checked(
            self.command(cli)
                .args(["command", "worker", "report", "--run", id]),
            QUERY_TIMEOUT,
        )
        .await?;
        let report = self.project.join("report.txt");
        ensure!(
            fs::read_to_string(&report)? == "Running",
            "missing command output"
        );
        fs::remove_file(report)?;
        let unknown = support::run(
            self.command(cli)
                .args(["command", "worker", "unknown", "--run", id]),
            QUERY_TIMEOUT,
        )
        .await?;
        ensure!(!unknown.status.success(), "unregistered command succeeded");
        #[cfg(unix)]
        {
            ensure!(worker["interactive"] == true, "missing interactive flag");
            let line = "literal $(example) $input";
            support::checked(
                self.command(cli)
                    .args(["send", "worker", line, "--run", id]),
                QUERY_TIMEOUT,
            )
            .await?;
            timeout(QUERY_TIMEOUT, async {
                loop {
                    let output = support::checked(
                        self.command(cli).args(["logs", "worker", "--run", id]),
                        QUERY_TIMEOUT,
                    )
                    .await?;
                    if output.contains(&format!("received {line}")) {
                        return Ok::<_, anyhow::Error>(());
                    }
                    sleep(Duration::from_millis(200)).await;
                }
            })
            .await
            .context("worker did not echo literal input")??;
        }
        Ok(())
    }

    async fn run_session(&self, cli: &Path) -> Result<PathBuf> {
        let log_file = self.project.join("session.log");
        let log = File::create(&log_file)?;
        let mut command = self.command(cli);
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
        let mut child = command
            .arg("run")
            .kill_on_drop(true)
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?;
        let result: Result<()> = async {
            let (descriptor, session) = self.wait_for_worker(cli, &mut child).await?;
            self.check_worker_controls(cli, &session.run_id).await?;
            request_stop(&session).await?;
            let status = timeout(Duration::from_secs(150), child.wait())
                .await
                .context("timed out waiting for the CLI to stop")??;
            ensure!(status.success(), "CLI shutdown returned {status}");
            ensure!(!descriptor.exists(), "Host left its session descriptor");
            Ok(())
        }
        .await;
        if let Err(error) = result {
            if child.try_wait()?.is_none()
                && (support::interrupt(&child).is_err()
                    || !matches!(
                        timeout(Duration::from_secs(30), child.wait()).await,
                        Ok(Ok(_))
                    ))
            {
                child.kill().await?;
            }
            return Err(error.context(format!(
                "tanzanite run log:\n{}",
                String::from_utf8_lossy(&fs::read(log_file)?)
            )));
        }
        let observed = self.project.join("observed-dcp.txt");
        let dcp = fs::read_to_string(&observed)?;
        fs::remove_file(observed)?;
        Ok(PathBuf::from(dcp))
    }
}

async fn request_stop(session: &SessionDescriptor) -> Result<()> {
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()?
        .post(format!("http://{}/v1/stop", session.address))
        .bearer_auth(&session.token)
        .timeout(Duration::from_secs(5))
        .send()
        .await?;
    ensure!(
        response.status() == reqwest::StatusCode::ACCEPTED,
        "stop returned {}",
        response.status()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires a native release archive and local sockets"]
async fn relocated_cli_reuses_bundled_dcp_offline() -> Result<()> {
    let archive = env::var_os("TANZANITE_TEST_ARCHIVE")
        .context("set TANZANITE_TEST_ARCHIVE to the native release .tar.gz")?;
    let archive = support::workspace_root().join(archive);
    let dir = tempfile::tempdir()?;
    let dcp_name = format!("dcp{}", env::consts::EXE_SUFFIX);
    let paths = env::var_os("PATH").unwrap_or_default();
    let fixture = Fixture {
        project: dir.path().join("host"),
        runtime: dir.path().join("runtime"),
        cache: dir.path().join("private cache"),
        offline_path: env::join_paths(
            env::split_paths(&paths)
                .filter(|p| !p.as_os_str().is_empty() && !p.join(&dcp_name).is_file()),
        )?,
    };
    build_fixture(&fixture.project).await?;
    let cli = extract_cli(&archive, dir.path())?;
    let dcp = fixture
        .run_session(&cli)
        .await
        .context("initial CLI launch")?;
    ensure!(
        dcp.ends_with(&dcp_name) && dcp.with_file_name("dcptun_c").is_file(),
        "incomplete DCP payload at {}",
        dcp.display()
    );

    // Mark the extracted file so cache replacement is detectable even on a
    // filesystem with coarse timestamps. Read back its actual timestamp.
    // DCP helpers may still be exiting. Never request data-write access to
    // the running executable just to set its timestamp.
    let mut options = File::options();
    #[cfg(unix)]
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES;
        options.access_mode(FILE_WRITE_ATTRIBUTES);
    }
    options
        .open(&dcp)?
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))?;
    let before = dcp.metadata()?;
    let moved_dir = dir.path().join("relocated cli");
    fs::create_dir(&moved_dir)?;
    let moved = moved_dir.join(cli.file_name().unwrap());
    fs::rename(cli, &moved)?;
    let reused = fixture
        .run_session(&moved)
        .await
        .context("relocated CLI launch")?;
    let after = reused.metadata()?;
    assert_eq!(dcp, reused, "relocated CLI selected a different DCP");
    assert_eq!(
        before.modified()?,
        after.modified()?,
        "cached DCP was replaced"
    );
    assert_eq!(before.len(), after.len(), "cached DCP size changed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(before.ino(), after.ino(), "cached DCP inode changed");
    }
    Ok(())
}
