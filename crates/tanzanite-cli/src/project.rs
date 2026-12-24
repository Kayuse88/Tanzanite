use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use tanzanite::cargo::{metadata, Package, Workspace};

pub struct BuiltHost {
    pub executable: PathBuf,
    pub directory: PathBuf,
    pub workspace: PathBuf,
}

pub fn locate_manifest(explicit: Option<&Path>) -> Result<PathBuf> {
    let path = match explicit {
        Some(path) => path.to_owned(),
        None => discover_manifest(&std::env::current_dir()?)?,
    };
    path.canonicalize()
        .with_context(|| format!("cannot locate manifest {}", path.display()))
}

fn discover_manifest(cwd: &Path) -> Result<PathBuf> {
    for dir in cwd.ancestors() {
        let host = dir.join("host/Cargo.toml");
        let legacy = dir.join("apphost/Cargo.toml");
        let root = dir.join("Cargo.toml");
        match (host.is_file(), legacy.is_file()) {
            (true, false) => return Ok(host),
            (false, true) => return Ok(legacy),
            _ if root.is_file() => return Ok(root),
            (true, true) => {
                bail!("found both host/ and apphost/; pass the package --manifest-path")
            }
            _ => {}
        }
    }
    bail!("no Cargo.toml found; pass --manifest-path path/to/host/Cargo.toml")
}

pub async fn workspace_root(manifest: &Path) -> Result<PathBuf> {
    let workspace = metadata(manifest, &std::env::current_dir()?).await?;
    Ok(workspace.workspace_root.canonicalize()?)
}

fn uses_sdk(package: &Package) -> bool {
    package.depends_on("tanzanite-host") || package.depends_on("tanzanite-apphost")
}

fn unique_host<'a>(
    mut candidates: impl Iterator<Item = &'a Package>,
) -> Result<Option<&'a Package>> {
    let first = candidates.next();
    if candidates.next().is_some() {
        bail!("the workspace contains several Hosts; pass the package --manifest-path");
    }
    Ok(first)
}

fn host<'a>(workspace: &'a Workspace, manifest: &Path, explicit: bool) -> Result<&'a Package> {
    let selected = workspace.manifest_package(manifest);
    if let Some(package) = selected {
        if explicit || !manifest.ends_with("host/Cargo.toml") || uses_sdk(package) {
            return Ok(package);
        }
    }
    // An ordinary binary or directory can also be called "host". Prefer SDK
    // users before falling back to the conventional directory or package name.
    let binaries = workspace.packages.iter().filter(|p| p.has_binary());
    if let Some(package) = unique_host(binaries.clone().filter(|p| uses_sdk(p)))?.or(selected) {
        return Ok(package);
    }
    unique_host(binaries.filter(|p| matches!(p.name.as_str(), "host" | "apphost")))?
        .context("the workspace contains no identifiable Host; pass its package --manifest-path")
}

pub async fn host_manifest(explicit: Option<&Path>) -> Result<PathBuf> {
    let manifest = locate_manifest(explicit)?;
    let workspace = metadata(&manifest, &std::env::current_dir()?).await?;
    Ok(host(&workspace, &manifest, explicit.is_some())?
        .manifest_path
        .clone())
}

pub async fn build(explicit: Option<&Path>, requested: Option<&str>) -> Result<BuiltHost> {
    let manifest = locate_manifest(explicit)?;
    let workspace = metadata(&manifest, &std::env::current_dir()?).await?;
    let package = host(&workspace, &manifest, explicit.is_some())?;
    let executable = package.build_host(requested).await?;
    Ok(BuiltHost {
        executable,
        directory: package
            .manifest_path
            .parent()
            .context("invalid manifest directory")?
            .to_owned(),
        workspace: workspace.workspace_root.canonicalize()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_standalone_host_directories_without_a_workspace_manifest() {
        for name in ["host", "apphost"] {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join(name);
            std::fs::create_dir(&directory).unwrap();
            let manifest = directory.join("Cargo.toml");
            std::fs::write(&manifest, "").unwrap();
            assert_eq!(discover_manifest(root.path()).unwrap(), manifest);
        }
    }
}
