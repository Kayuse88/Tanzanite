// Shared by the build-time indexer and the executable's installer.
use std::collections::BTreeSet;
use std::io::{self, Read};

use anyhow::{ensure, Context, Result};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

pub fn sha256(mut data: impl Read) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut data, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn portable_component(value: &str) -> bool {
    // All supported package members have portable ASCII names. Reject Windows
    // device names and aliases even when cross-compiling the release on Unix.
    let device = value.split('.').next().unwrap_or("").to_ascii_uppercase();
    !value.is_empty()
        && !value.ends_with(['.', ' '])
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._- ".contains(&c))
        && !matches!(device.as_str(), "CON" | "NUL" | "AUX" | "PRN")
        && !(device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && device.as_bytes()[3].is_ascii_digit())
}

pub fn visit_files(
    data: impl Read,
    mut file: impl FnMut(&str, u32, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(data));
    let mut seen = BTreeSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw_path = entry.path_bytes();
        let path = std::str::from_utf8(&raw_path).context("invalid UTF-8 bundle path")?;
        let kind = entry.header().entry_type();
        ensure!(
            kind.is_file() || kind.is_dir(),
            "unsupported tar member type at {path}"
        );
        let path = if kind.is_dir() {
            path.trim_end_matches('/')
        } else {
            path
        };
        ensure!(
            path.split('/').all(portable_component),
            "unsafe bundle path: {path}"
        );
        ensure!(
            seen.insert(path.to_ascii_lowercase()),
            "duplicate bundle path: {path}"
        );
        if kind.is_file() {
            let path = path.to_owned();
            let mode = if entry.header().mode()? & 0o111 == 0 {
                0o644
            } else {
                0o755
            };
            file(&path, mode, &mut entry)?;
        }
    }
    // Tar iteration can stop before reaching the gzip trailer. Read it so an
    // invalid CRC or a truncated stream fails the build or installation.
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nonportable_and_traversal_components() {
        for value in [
            "", ".", "..", "/dcp", r"..\dcp", "C:", "NUL", "CoM1.txt", "dcp.", "dcp ",
        ] {
            assert!(!portable_component(value), "{value}");
        }
        for value in ["dcp.exe", "dcptun_c", "_manifest", "ESRPClientLogs01.json"] {
            assert!(portable_component(value), "{value}");
        }
    }
}
