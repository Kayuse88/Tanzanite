use anyhow::Result;
use std::{fs, path::Path, process::Command};

fn cli(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tanzanite"));
    cmd.current_dir(dir).env("CARGO_NET_OFFLINE", "true");
    cmd
}

#[test]
fn creates_templates_and_adds_crates_on_the_same_release_line() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    for template in ["minimal", "http", "redis"] {
        assert!(cli(tmp.path())
            .args(["new", template, "--template", template])
            .output()?
            .status
            .success());
        let path = tmp.path().join(template);
        let cargo = path.join("host/Cargo.toml");
        let src = fs::read_to_string(&cargo)?;
        assert!(src.contains(&format!(
            "tanzanite-host = \"{}\"",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(cli(&path).args(["add", "mysql"]).output()?.status.success());
        let modified = fs::read_to_string(&cargo)?;
        assert!(modified.contains("tanzanite-mysql"));
        assert!(cli(&path).args(["add", "mysql"]).output()?.status.success());
        assert_eq!(modified, fs::read_to_string(&cargo)?);
        assert!(!cli(&path)
            .args(["add", "not-an-integration"])
            .output()?
            .status
            .success());
        assert!(cli(&path)
            .args(["add", "testing"])
            .output()?
            .status
            .success());
        assert!(fs::read_to_string(&cargo)?.contains("[dev-dependencies]"));
        assert_eq!(path.join("web/Dockerfile").exists(), template == "http");
        assert!(!cli(&path).arg("init").output()?.status.success());
    }
    Ok(())
}

#[test]
fn init_preserves_a_cargo_project_and_refuses_partial_overwrites() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/main.rs"), "fn main() {}")?;
    let manifest = "[package]\nname=\"existing\"\nversion=\"1.2.3\"\n";
    fs::write(root.join("Cargo.toml"), manifest)?;
    assert!(cli(root).arg("init").output()?.status.success());
    assert_eq!(fs::read_to_string(root.join("Cargo.toml"))?, manifest);
    assert!(fs::read_to_string(root.join("host/src/main.rs"))?.contains("../Cargo.toml"));
    let tmp = tempfile::tempdir()?;
    fs::create_dir(tmp.path().join("web"))?;
    assert!(!cli(tmp.path()).arg("init").output()?.status.success());
    assert!(!tmp.path().join("host").exists());
    Ok(())
}
