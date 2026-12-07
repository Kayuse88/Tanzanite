use std::collections::HashSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};

#[path = "../bundle_format.rs"]
mod format;

struct Member<'a> {
    path: &'a str,
    mode: u32,
    sha256: &'a str,
}

struct Bundle<'a> {
    archive: &'a [u8],
    sha256: &'a str,
    members: &'a [Member<'a>],
}

include!(concat!(env!("OUT_DIR"), "/bundle.rs"));

pub fn dcp_path() -> Result<Option<OsString>> {
    if let Some(path) = env::var_os("TANZANITE_DCP_PATH").filter(|s| !s.is_empty()) {
        return Ok(Some(resolve_override(&path)?));
    }
    EMBEDDED
        .as_ref()
        .map(|bundle| bundle.install(&cache_dir()?).map(PathBuf::into_os_string))
        .transpose()
}

fn resolve_override(value: &OsStr) -> Result<OsString> {
    let path = Path::new(value);
    if path.is_absolute() || path.file_name() == Some(value) {
        return Ok(value.to_owned());
    }
    Ok(std::path::absolute(path)?.into_os_string())
}

fn cache_dir() -> Result<PathBuf> {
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

fn link(metadata: &fs::Metadata) -> bool {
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

fn private_dir(path: &Path) -> Result<()> {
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
        meta.is_dir() && !link(&meta),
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

impl Bundle<'_> {
    fn install(&self, root: &Path) -> Result<PathBuf> {
        private_dir(root)?;
        let parent = root.join("dcp");
        private_dir(&parent)?;
        let destination = parent.join(self.sha256);
        match fs::symlink_metadata(&destination) {
            Ok(_) => self.verify_cached(&destination)?,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let mut staging = tempfile::Builder::new();
                staging.prefix(".install-");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    staging.permissions(fs::Permissions::from_mode(0o700));
                }
                let staging = staging.tempdir_in(&parent)?;
                self.extract(staging.path())
                    .context("extract embedded DCP bundle")?;
                match fs::rename(staging.path(), &destination) {
                    Ok(()) => {}
                    // Another invocation may have published a complete directory first.
                    Err(_) if fs::symlink_metadata(&destination).is_ok() => {
                        self.verify_cached(&destination)?
                    }
                    Err(error) => return Err(error).context("publish extracted DCP bundle"),
                }
            }
            Err(error) => return Err(error.into()),
        }
        Ok(destination.join(if cfg!(windows) { "dcp.exe" } else { "dcp" }))
    }

    fn extract(&self, destination: &Path) -> Result<()> {
        // Names are checked on both packaging and extraction. Files are created
        // exclusively inside a fresh directory, and tar links are never followed.
        let mut expected = self.members.iter();
        format::visit_files(self.archive, |path, mode, data| {
            let member = expected
                .next()
                .context("unexpected member in embedded DCP bundle")?;
            ensure!(
                member.path == path && member.mode == mode,
                "invalid bundled member {path}"
            );
            let target = destination.join(path);
            fs::create_dir_all(target.parent().context("invalid member parent")?)?;
            let mut file = fs::File::create_new(&target)?;
            io::copy(data, &mut file)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(mode))?;
            }
            Ok(())
        })?;
        ensure!(expected.next().is_none(), "incomplete DCP bundle");
        self.verify_cached(destination)
    }

    fn verify_cached(&self, directory: &Path) -> Result<()> {
        self.verify_files(directory).with_context(|| {
            format!(
                "invalid DCP cache at {}; remove this cache entry to reinstall the embedded copy",
                directory.display()
            )
        })
    }

    fn verify_files(&self, directory: &Path) -> Result<()> {
        let meta = fs::symlink_metadata(directory)?;
        ensure!(meta.is_dir() && !link(&meta), "invalid DCP cache directory");
        let mut remaining: HashSet<&Path> =
            self.members.iter().map(|m| Path::new(m.path)).collect();
        let directories: HashSet<&Path> = self
            .members
            .iter()
            .flat_map(|m| Path::new(m.path).ancestors().skip(1))
            .collect();
        let mut pending = vec![PathBuf::new()];
        while let Some(parent) = pending.pop() {
            for entry in fs::read_dir(directory.join(&parent))? {
                let entry = entry?;
                let path = parent.join(entry.file_name());
                let meta = fs::symlink_metadata(entry.path())?;
                ensure!(!link(&meta), "unexpected link {}", path.display());
                if meta.is_dir() && directories.contains(path.as_path()) {
                    pending.push(path);
                } else {
                    ensure!(
                        meta.is_file() && remaining.remove(path.as_path()),
                        "unexpected member {}",
                        path.display()
                    );
                }
            }
        }
        if let Some(missing) = remaining.iter().next() {
            bail!("missing cached file {}", missing.display());
        }
        for member in self.members {
            let file = fs::File::open(directory.join(member.path))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let metadata = file.metadata()?;
                ensure!(
                    metadata.mode() & 0o7777 == member.mode && metadata.nlink() == 1,
                    "invalid permissions or links for {}",
                    member.path
                );
            }
            ensure!(
                format::sha256(file)? == member.sha256,
                "checksum mismatch for {}",
                member.path
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::sync::{Arc, Barrier};
    use tar::{Builder, EntryType, Header};

    const EXE: &str = if cfg!(windows) { "dcp.exe" } else { "dcp" };
    const CONTENT: &[u8] = b"tiny test binary";

    fn tar(entries: &[(&str, EntryType)]) -> Vec<u8> {
        let mut builder = Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (path, kind) in entries {
            let mut header = Header::new_gnu();
            header.set_entry_type(*kind);
            header.set_mode(0o755);
            let body = if kind.is_file() { CONTENT } else { b"" };
            header.set_size(body.len() as u64);
            if kind.is_symlink() {
                header.set_link_name("test-only").unwrap();
            }
            builder.append_data(&mut header, path, body).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn concurrent_publication_and_corrupt_cache() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        let bytes = tar(&[(EXE, EntryType::Regular), ("dcptun_c", EntryType::Regular)]);
        let hash = format::sha256(CONTENT).unwrap();
        let digest = format::sha256(bytes.as_slice()).unwrap();
        let members = [EXE, "dcptun_c"].map(|path| Member {
            path,
            mode: 0o755,
            sha256: &hash,
        });
        let bundle = Bundle {
            archive: &bytes,
            sha256: &digest,
            members: &members,
        };
        std::thread::scope(|scope| {
            let barrier = Arc::new(Barrier::new(4));
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let (cache, bundle, barrier) = (&cache, &bundle, barrier.clone());
                    scope.spawn(move || {
                        barrier.wait();
                        bundle.install(cache).unwrap()
                    })
                })
                .collect();
            for handle in handles {
                assert_eq!(
                    handle.join().unwrap(),
                    cache.join("dcp").join(&digest).join(EXE)
                );
            }
        });
        let dir = cache.join("dcp").join(&digest);
        let before = fs::metadata(dir.join(EXE)).unwrap().modified().unwrap();
        bundle.install(&cache).unwrap();
        assert_eq!(
            fs::metadata(dir.join(EXE)).unwrap().modified().unwrap(),
            before
        );

        fs::write(dir.join("dcptun_c"), vec![0; CONTENT.len()]).unwrap();
        let err = bundle.install(&cache).unwrap_err();
        assert!(format!("{err:#}").contains("checksum mismatch"));
        fs::remove_file(dir.join("dcptun_c")).unwrap();
        assert!(
            format!("{:#}", bundle.install(&cache).unwrap_err()).contains("missing cached file")
        );
    }

    #[cfg(unix)]
    #[test]
    fn cache_accepts_readable_directories_and_rejects_shared_writes() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        private_dir(&cache).unwrap();
        assert_eq!(
            fs::metadata(&cache).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for mode in [0o755, 0o750] {
            fs::set_permissions(&cache, fs::Permissions::from_mode(mode)).unwrap();
            private_dir(&cache).unwrap();
        }
        for mode in [0o770, 0o707] {
            fs::set_permissions(&cache, fs::Permissions::from_mode(mode)).unwrap();
            assert!(private_dir(&cache).is_err());
        }
    }

    #[test]
    fn rejects_link_and_duplicate_archive_members() {
        for entries in [
            vec![("helper", EntryType::Symlink)],
            vec![("dcp", EntryType::Regular), ("DCP", EntryType::Regular)],
        ] {
            let bytes = tar(&entries);
            assert!(format::visit_files(bytes.as_slice(), |_, _, _| Ok(())).is_err());
        }
    }

    #[test]
    fn path_override_keeps_commands_and_absolutizes_relative_paths() {
        assert_eq!(resolve_override(OsStr::new("dcp")).unwrap(), "dcp");
        assert!(Path::new(&resolve_override(OsStr::new("./tools/dcp")).unwrap()).is_absolute());
    }
}
