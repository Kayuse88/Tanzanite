use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use tanzanite_core::SessionDescriptor;
use tokio::process::{Child, Command};

pub fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("tanzanite-cli lives in crates/")
}

pub fn cargo_target_dir() -> PathBuf {
    workspace_root().join(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()))
}

pub fn toml_path(path: &Path) -> Result<String> {
    Ok(serde_json::to_string(
        path.to_str().context("fixture path must be UTF-8")?,
    )?)
}

pub async fn run(command: &mut Command, limit: Duration) -> Result<Output> {
    let program = command.as_std().get_program().to_owned();
    tokio::time::timeout(limit, command.kill_on_drop(true).output())
        .await
        .with_context(|| format!("{program:?} timed out after {limit:?}"))?
        .with_context(|| format!("starting {program:?}"))
}

pub async fn checked(command: &mut Command, limit: Duration) -> Result<String> {
    let output = run(command, limit).await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    ensure!(
        output.status.success(),
        "{:?} {:?} exited with {}\nstdout:\n{stdout}\nstderr:\n{}",
        command.as_std().get_program(),
        command.as_std().get_args(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(stdout.into_owned())
}

// The pnpm test runs its AppHost to completion without querying the session.
#[allow(dead_code)]
pub fn session_descriptor(runtime: &Path) -> Result<Option<(PathBuf, SessionDescriptor)>> {
    let entries = match fs::read_dir(runtime.join("sessions")) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            let descriptor = serde_json::from_slice(&fs::read(&path)?)?;
            return Ok(Some((path, descriptor)));
        }
    }
    Ok(None)
}

#[allow(dead_code)]
pub fn interrupt(child: &Child) -> Result<()> {
    let pid = child.id().context("CLI exited before interruption")?;
    #[cfg(unix)]
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(pid.try_into()?).context("invalid CLI PID")?,
        rustix::process::Signal::INT,
    )?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
        // Callers launch a new console process group with the CLI pid as group ID.
        if unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}
