//! Shared cache location and directory checks for the Host and packaged CLI.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};

pub fn cache_dir() -> Result<PathBuf> {
    let path = if let Some(path) = env::var_os("TANZANITE_CACHE_DIR").filter(|p| !p.is_empty()) {
        PathBuf::from(path)
    } else {
        #[cfg(windows)]
        let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(target_os = "macos")]
        let base = env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Caches"));
        #[cfg(all(unix, not(target_os = "macos")))]
        let base = env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")));
        base.context("cannot locate user cache; set TANZANITE_CACHE_DIR")?
            .join("tanzanite")
    };
    ensure!(
        path.is_absolute(),
        "TANZANITE_CACHE_DIR must be an absolute path"
    );
    Ok(path)
}

pub fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(unix)]
    {
        metadata.is_symlink()
    }
}

pub fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !is_link(&meta),
        "unsafe cache directory {}",
        path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == rustix::process::getuid().as_raw() && meta.mode() & 0o022 == 0,
            "cache must be owned by the current user and not writable by the group or others: {}",
            path.display()
        );
    }
    Ok(())
}
