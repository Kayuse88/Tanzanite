//! Resolve workspace packages with Cargo and return the executables Cargo actually builds.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

#[derive(Deserialize)]
pub struct Workspace {
    pub workspace_root: PathBuf,
    target_directory: PathBuf,
    pub packages: Vec<Package>,
    workspace_default_members: Vec<String>,
}

#[derive(Deserialize)]
pub struct Package {
    id: String,
    pub name: String,
    pub manifest_path: PathBuf,
    default_run: Option<String>,
    targets: Vec<Target>,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}

impl Workspace {
    pub fn manifest_package(&self, canonical_manifest: &Path) -> Option<&Package> {
        self.packages.iter().find(|p| {
            p.manifest_path == canonical_manifest
                || p.manifest_path.canonicalize().ok().as_deref() == Some(canonical_manifest)
        })
    }

    fn select(&self, manifest: &Path, package: Option<&str>) -> Result<&Package> {
        if let Some(name) = package {
            return self
                .packages
                .iter()
                .find(|p| p.name == name)
                .ok_or_else(|| {
                    anyhow!(
                        "no workspace package named '{name}' in {}",
                        manifest.display()
                    )
                });
        }
        if let Some(package) = self.manifest_package(manifest) {
            return Ok(package);
        }
        let candidates: Vec<_> = self
            .packages
            .iter()
            .filter(|p| self.workspace_default_members.contains(&p.id) && p.has_binary())
            .collect();
        match candidates.as_slice() {
            [only] => Ok(*only),
            [] => bail!(
                "{} has no runnable default member; specify a package",
                manifest.display()
            ),
            _ => bail!(
                "{} has multiple runnable default members ({}); specify a package",
                manifest.display(),
                candidates
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

impl Package {
    fn bins(&self) -> impl Iterator<Item = &str> {
        self.targets
            .iter()
            .filter(|t| t.kind.iter().any(|k| k == "bin"))
            .map(|t| t.name.as_str())
    }

    pub fn has_binary(&self) -> bool {
        self.bins().next().is_some()
    }

    pub fn depends_on(&self, name: &str) -> bool {
        self.dependencies.iter().any(|d| d.name == name)
    }

    fn binary(&self, requested: Option<&str>, apphost: bool) -> Result<&str> {
        if let Some(name) = requested.or(self.default_run.as_deref()) {
            return self
                .bins()
                .find(|bin| *bin == name)
                .ok_or_else(|| anyhow!("package '{}' has no binary named '{name}'", self.name));
        }
        let bins: Vec<_> = self.bins().collect();
        match bins.as_slice() {
            [] => bail!("package '{}' has no binary targets", self.name),
            [only] => Ok(*only),
            many if apphost && many.contains(&self.name.as_str()) => Ok(&self.name),
            _ => bail!(
                "package '{}' has multiple binaries ({}); specify a binary or set default-run",
                self.name,
                bins.join(", ")
            ),
        }
    }

    /// Build the entire AppHost package so sibling binaries are available at startup.
    pub async fn build_apphost(&self, bin: Option<&str>) -> Result<PathBuf> {
        let bin = self.binary(bin, true)?;
        let mut command = cargo(&env::current_dir()?)?;
        command.args(["build", "--bins"]);
        self.build(bin, command).await
    }

    async fn build(&self, bin: &str, mut command: Command) -> Result<PathBuf> {
        let mut child = command
            .arg("--manifest-path")
            .arg(&self.manifest_path)
            .args(["--package", &self.name, "--message-format=json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("could not start cargo build")?;
        let stdout = child.stdout.take().context("missing Cargo output stream")?;
        let mut lines = BufReader::new(stdout).lines();
        let mut artifact = None;
        while let Some(line) = lines.next_line().await? {
            let message: serde_json::Value =
                serde_json::from_str(&line).context("invalid Cargo build message")?;
            match message["reason"].as_str() {
                Some("compiler-message") => {
                    if let Some(diagnostic) = message["message"]["rendered"].as_str() {
                        eprint!("{diagnostic}");
                    }
                }
                Some("compiler-artifact")
                    if message["package_id"].as_str() == Some(&self.id)
                        && message["target"]["name"].as_str() == Some(bin)
                        && message["target"]["kind"]
                            .as_array()
                            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "bin")) =>
                {
                    if let Some(path) = message["executable"].as_str() {
                        artifact = Some(PathBuf::from(path));
                    }
                }
                _ => {}
            }
        }
        let status = child.wait().await?;
        if !status.success() {
            bail!(
                "cargo build for '{}:{}' exited with {status}",
                self.name,
                bin
            );
        }
        artifact.ok_or_else(|| anyhow!("Cargo produced no executable for '{}:{}'", self.name, bin))
    }
}

fn cargo(cwd: &Path) -> Result<Command> {
    let mut program = PathBuf::from(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    if program.is_relative() && program.file_name() != Some(program.as_os_str()) {
        program = std::path::absolute(program)?;
    }
    let mut command = Command::new(program);
    command
        .current_dir(cwd)
        .kill_on_drop(true)
        .stdin(Stdio::null());
    Ok(command)
}

pub async fn metadata(manifest: &Path, cwd: &Path) -> Result<Workspace> {
    let output = cargo(cwd)?
        .args([
            "metadata",
            "--no-deps",
            "--format-version=1",
            "--manifest-path",
        ])
        .arg(manifest)
        .stderr(Stdio::inherit())
        .output()
        .await
        .context("could not run cargo metadata")?;
    if !output.status.success() {
        bail!(
            "cargo metadata for {} exited with {}",
            manifest.display(),
            output.status
        );
    }
    serde_json::from_slice(&output.stdout).context("invalid cargo metadata")
}

/// Build one workload target in its own Cargo project, using the selected
/// package's local Cargo config and the executable path in Cargo's JSON output.
pub async fn build_binary(
    manifest: &Path,
    package: Option<&str>,
    bin: Option<&str>,
) -> Result<PathBuf> {
    let manifest = manifest
        .canonicalize()
        .with_context(|| format!("cannot locate manifest {}", manifest.display()))?;
    let cwd = manifest
        .parent()
        .context("invalid Cargo manifest directory")?;
    let workspace = metadata(&manifest, cwd).await?;
    let package = workspace.select(&manifest, package)?;
    let bin = package.binary(bin, false)?;
    let directory = package
        .manifest_path
        .parent()
        .context("invalid package directory")?;
    // Cargo names the final executable after the target alone. A second package
    // with the same binary name can overwrite it before DCP starts the first.
    // Member-local .cargo/config.toml can also redirect artifacts to a shared root.
    let target_dir = if directory == cwd {
        workspace.target_directory.clone()
    } else {
        metadata(&package.manifest_path, directory)
            .await?
            .target_directory
    };
    let duplicate = workspace.packages.iter().any(|other| {
        other.id != package.id && other.bins().any(|name| name.eq_ignore_ascii_case(bin))
    });
    let mut command = cargo(directory)?;
    command.args(["build", "--bin", bin]);
    if duplicate || target_dir != workspace.workspace_root.join("target") {
        let key = Sha256::digest(package.id.as_bytes());
        let isolated = target_dir
            .join("tanzanite")
            .join(format!("{}-{key:x}", package.name));
        command.arg("--target-dir").arg(isolated);
    }
    package.build(bin, command).await
}
