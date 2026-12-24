//! Optional line input for local processes. Each launch has its own private
//! FIFO. Input goes directly to the running program and is never shell text.
use std::{collections::BTreeMap, fs::File, io::Write, path::PathBuf, sync::Mutex};

use anyhow::{Context, Result};
use axum::http::StatusCode;

use crate::control::Api;

#[derive(Default)]
pub(crate) struct Inputs(Mutex<BTreeMap<String, Input>>);

struct Input {
    file: File,
    _directory: tempfile::TempDir,
}

impl Inputs {
    #[cfg(unix)]
    pub async fn wrap(
        &self,
        name: &str,
        program: PathBuf,
        args: &[String],
    ) -> Result<(PathBuf, Vec<String>)> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let directory = tempfile::Builder::new()
            .prefix("tanzanite-stdin-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let fifo = directory.path().join("input");
        let status = tokio::process::Command::new("mkfifo")
            .arg("-m")
            .arg("600")
            .arg(&fifo)
            .kill_on_drop(true)
            .status()
            .await?;
        anyhow::ensure!(status.success(), "failed to create input pipe for '{name}'");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)?;
        let mut wrapped = vec![
            "-c".into(),
            r#"exec "$@" < "$0""#.into(),
            fifo.to_str().context("pipe path must be UTF-8")?.into(),
            program
                .to_str()
                .context("process path must be UTF-8")?
                .into(),
        ];
        wrapped.extend_from_slice(args);
        self.0.lock().unwrap().insert(
            name.into(),
            Input {
                file,
                _directory: directory,
            },
        );
        Ok((PathBuf::from("/bin/sh"), wrapped))
    }

    #[cfg(not(unix))]
    pub async fn wrap(&self, _: &str, _: PathBuf, _: &[String]) -> Result<(PathBuf, Vec<String>)> {
        anyhow::bail!("interactive input requires a Unix host")
    }

    pub fn close(&self, name: &str) {
        self.0.lock().unwrap().remove(name);
    }

    fn send(&self, name: &str, line: &str) -> Result<()> {
        // POSIX guarantees atomic writes of up to 512 bytes. A full pipe
        // fails promptly without stalling the dashboard or writing half a line.
        let mut inputs = self.0.lock().unwrap();
        let input = inputs.get_mut(name).context("process has no input pipe")?;
        input.file.write_all(format!("{line}\n").as_bytes())?;
        Ok(())
    }
}

impl Api {
    pub(crate) fn input(&self, name: &str, line: &str) -> Result<StatusCode, (StatusCode, String)> {
        if line.len() > 511 || line.contains(['\n', '\r', '\0']) {
            return Err((
                StatusCode::BAD_REQUEST,
                "expected one line of at most 511 bytes".into(),
            ));
        }
        let spec = self
            .model
            .resources
            .iter()
            .find(|r| r.name == name && r.interactive)
            .ok_or_else(|| (StatusCode::NOT_FOUND, "no interactive process".into()))?;
        let view = self
            .controls
            .view(spec, &self.observed)
            .map_err(|_| (StatusCode::BAD_GATEWAY, "process unavailable".to_owned()))?;
        if !view.status.state.eq_ignore_ascii_case("running") || self.stop.is_cancelled() {
            return Err((StatusCode::CONFLICT, "process is not running".into()));
        }
        self.inputs.send(name, line).map_err(|_| {
            (
                StatusCode::CONFLICT,
                "process input is unavailable or full".into(),
            )
        })?;
        Ok(StatusCode::NO_CONTENT)
    }
}
