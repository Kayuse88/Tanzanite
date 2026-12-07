use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use tanzanite_cargo::{metadata, Package, Workspace};

pub struct BuiltAppHost {
    pub executable: PathBuf,
    pub directory: PathBuf,
    pub workspace: PathBuf,
}

pub fn locate_manifest(explicit: Option<&Path>) -> Result<PathBuf> {
    let path = match explicit {
        Some(path) => path.to_owned(),
        None => {
            let cwd = std::env::current_dir()?;
            cwd.ancestors()
                .flat_map(|dir| [dir.join("apphost/Cargo.toml"), dir.join("Cargo.toml")])
                .find(|path| path.is_file())
                .context("no Cargo.toml found; pass --manifest-path path/to/apphost/Cargo.toml")?
        }
    };
    path.canonicalize()
        .with_context(|| format!("cannot locate manifest {}", path.display()))
}

pub async fn workspace_root(manifest: &Path) -> Result<PathBuf> {
    let workspace = metadata(manifest, &std::env::current_dir()?).await?;
    Ok(workspace.workspace_root.canonicalize()?)
}

fn apphost<'a>(workspace: &'a Workspace, manifest: &Path) -> Result<&'a Package> {
    if let Some(package) = workspace.manifest_package(manifest) {
        return Ok(package);
    }
    let mut candidates = workspace
        .packages
        .iter()
        .filter(|p| p.has_binary() && (p.name == "apphost" || p.depends_on("tanzanite-apphost")));
    let candidate = candidates.next().context(
        "the workspace contains no identifiable AppHost; pass its package --manifest-path",
    )?;
    if candidates.next().is_some() {
        bail!("the workspace contains several AppHosts; pass the package --manifest-path");
    }
    Ok(candidate)
}

pub async fn build(manifest: &Path, requested: Option<&str>) -> Result<BuiltAppHost> {
    let workspace = metadata(manifest, &std::env::current_dir()?).await?;
    let package = apphost(&workspace, manifest)?;
    let executable = package.build_apphost(requested).await?;
    Ok(BuiltAppHost {
        executable,
        directory: package
            .manifest_path
            .parent()
            .context("invalid manifest directory")?
            .to_owned(),
        workspace: workspace.workspace_root.canonicalize()?,
    })
}
