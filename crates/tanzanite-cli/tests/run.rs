use std::fs;
use std::process::Command;

#[test]
fn runs_default_apphost_from_cargo_artifacts_and_returns_its_status() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("apphost/src/bin")).unwrap();
    for name in ["sdk", "integration"] {
        fs::create_dir_all(dir.path().join(name).join("src")).unwrap();
        fs::write(dir.path().join(name).join("src/lib.rs"), "").unwrap();
    }
    fs::write(
        dir.path().join("sdk/Cargo.toml"),
        "[package]\nname='tanzanite-apphost'\nversion='0.1.0'\nedition='2021'",
    )
    .unwrap();
    fs::write(dir.path().join("integration/Cargo.toml"),
        "[package]\nname='tanzanite-rust'\nversion='0.1.0'\nedition='2021'\n[dependencies]\ntanzanite-apphost={path='../sdk'}").unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers=[\"apphost\",\"sdk\",\"integration\"]\nresolver=\"2\"",
    )
    .unwrap();
    fs::write(
        dir.path().join("apphost/Cargo.toml"),
        r#"
[package]
name = "fixture"
version = "0.1.0"
edition = "2021"
default-run = "host"
[dependencies]
tanzanite-apphost = { path = "../sdk" }
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("apphost/src/bin/service.rs"),
        "fn main() {}",
    )
    .unwrap();
    fs::write(
        dir.path().join("apphost/src/bin/host.rs"),
        r#"
fn main() {
    let sibling = std::env::current_exe().unwrap()
        .with_file_name(format!("service{}", std::env::consts::EXE_SUFFIX));
    assert!(sibling.is_file());
    let workspace = std::path::PathBuf::from(std::env::var_os("TANZANITE_WORKSPACE").unwrap());
    assert_eq!(std::env::current_dir().unwrap().canonicalize().unwrap(), workspace.join("apphost"));
    assert_eq!(std::env::var("TANZANITE_CLI_PARENT").unwrap(), "1");
    std::process::exit(23);
}
"#,
    )
    .unwrap();
    // Both the conventional apphost/ location and virtual workspace discovery
    // must find the executable even with an integration library using the SDK.
    for args in [vec!["run"], vec!["run", "--manifest-path", "Cargo.toml"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_tanzanite"))
            .args(args)
            .env("CARGO_TARGET_DIR", dir.path().join("build elsewhere"))
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(23),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
