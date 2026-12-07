mod bundle_format;

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};

fn main() -> Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=bundle_format.rs");
    println!("cargo:rerun-if-env-changed=TANZANITE_DCP_BUNDLE");
    let output = PathBuf::from(env::var_os("OUT_DIR").context("missing OUT_DIR")?);
    let generated = match env::var_os("TANZANITE_DCP_BUNDLE").filter(|p| !p.is_empty()) {
        Some(path) => index_bundle(&PathBuf::from(path), &output)?,
        None => "const EMBEDDED: Option<Bundle> = None;\n".into(),
    };
    fs::write(output.join("bundle.rs"), generated)?;
    Ok(())
}

fn index_bundle(source: &Path, output: &Path) -> Result<String> {
    ensure!(
        source.is_absolute(),
        "TANZANITE_DCP_BUNDLE must be an absolute file path"
    );
    println!("cargo:rerun-if-changed={}", source.display());
    let archive = output.join("dcp-bundle.tar.gz");
    fs::copy(source, &archive).with_context(|| format!("copy DCP bundle {}", source.display()))?;
    let digest = bundle_format::sha256(fs::File::open(&archive)?)?;
    let executable = if env::var("CARGO_CFG_TARGET_OS")? == "windows" {
        "dcp.exe"
    } else {
        "dcp"
    };
    let mut members = Vec::new();
    bundle_format::visit_files(fs::File::open(&archive)?, |path, mode, data| {
        members.push((path.to_owned(), mode, bundle_format::sha256(data)?));
        Ok(())
    })
    .context("index DCP bundle")?;
    for name in [executable, "dcptun_c"] {
        ensure!(
            members
                .iter()
                .any(|(path, mode, _)| path == name && *mode == 0o755),
            "DCP bundle requires executable member {name}"
        );
    }
    let mut source = format!(
        "const EMBEDDED: Option<Bundle> = Some(Bundle {{ archive: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/dcp-bundle.tar.gz\")), sha256: {digest:?}, members: &[\n"
    );
    for (path, mode, sha256) in members {
        writeln!(
            source,
            "Member {{ path: {path:?}, mode: {mode}, sha256: {sha256:?} }},"
        )?;
    }
    source.push_str("] });\n");
    Ok(source)
}
