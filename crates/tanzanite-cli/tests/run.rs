use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn workspace(members: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        format!("[workspace]\nmembers={members:?}\nresolver='2'"),
    )
    .unwrap();
    dir
}

fn write_package(
    root: &Path,
    directory: &str,
    name: &str,
    settings: &str,
    source: &str,
    code: &str,
) {
    let path = root.join(directory);
    let source = path.join("src").join(source);
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(
        path.join("Cargo.toml"),
        format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n{settings}"),
    )
    .unwrap();
    fs::write(source, code).unwrap();
}

fn run_command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tanzanite"));
    command
        .arg("run")
        .args(args)
        .env("CARGO_TARGET_DIR", root.join("build elsewhere"))
        .current_dir(root);
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    run_command(root, args).output().unwrap()
}

fn assert_exit(output: Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn rejects_conflicting_dashboard_flags() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["--no-dashboard", "--no-open"] {
        let output = run(dir.path(), &["--open", flag]);
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(message.contains("--open") && message.contains(flag));
        assert_exit(output, 2);
    }
}

#[test]
fn dashboard_flags_override_inherited_settings() {
    let dir = workspace(&["host"]);
    write_package(
        dir.path(),
        "host",
        "host",
        "",
        "main.rs",
        r#"
fn main() {
    let dashboard = std::env::var("TANZANITE_DASHBOARD").unwrap();
    let open = std::env::var("TANZANITE_DASHBOARD_OPEN").unwrap();
    println!("{dashboard} {open}");
}
"#,
    );
    for (args, dashboard, open, expected) in [
        (vec![], "0", "0", "0 0"),
        (vec!["--manifest-path", "Cargo.toml"], "1", "0", "1 0"),
        (vec!["--open"], "0", "0", "1 1"),
        (vec!["--no-open"], "1", "1", "1 0"),
        (vec!["--no-open"], "0", "1", "0 0"),
        (vec!["--no-dashboard"], "1", "1", "0 0"),
        (vec!["--no-open", "--no-dashboard"], "1", "1", "0 0"),
    ] {
        let output = run_command(dir.path(), &args)
            .env("TANZANITE_DASHBOARD", dashboard)
            .env("TANZANITE_DASHBOARD_OPEN", open)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
        assert_exit(output, 0);
    }
}

#[test]
fn runs_default_host_from_cargo_artifacts_and_returns_its_status() {
    for name in ["host", "apphost"] {
        let dir = workspace(&[name, "sdk", "integration"]);
        let root = dir.path();
        let sdk = format!("tanzanite-{name}");
        let dependency = format!("[dependencies]\n{sdk}={{path='../sdk'}}");
        write_package(root, "sdk", &sdk, "", "lib.rs", "");
        write_package(
            root,
            "integration",
            "tanzanite-rust",
            &dependency,
            "lib.rs",
            "",
        );
        write_package(
            root,
            name,
            "fixture",
            &format!("default-run='launcher'\n{dependency}"),
            "bin/launcher.rs",
            r#"
fn main() {
    let sibling = std::env::current_exe().unwrap()
        .with_file_name(format!("service{}", std::env::consts::EXE_SUFFIX));
    assert!(sibling.is_file());
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    let workspace = std::path::PathBuf::from(std::env::var_os("TANZANITE_WORKSPACE").unwrap());
    assert_eq!(cwd.parent(), Some(workspace.as_path()));
    for key in ["TANZANITE_HOST_DIR", "TANZANITE_APPHOST_DIR"] {
        assert_eq!(std::path::PathBuf::from(std::env::var_os(key).unwrap()).canonicalize().unwrap(), cwd);
    }
    assert_eq!(std::env::var("TANZANITE_CLI_PARENT").unwrap(), "1");
    std::process::exit(23);
}
"#,
        );
        fs::write(root.join(name).join("src/bin/service.rs"), "fn main() {}").unwrap();

        // Both the conventional directory and SDK-based discovery must ignore
        // the integration library, even though it depends on the same SDK.
        assert_exit(run(root, &[]), 23);
        assert_exit(run(root, &["--manifest-path", "Cargo.toml"]), 23);
    }
}

#[test]
fn prefers_sdk_dependency_over_an_unrelated_host_binary_unless_explicit() {
    let dir = workspace(&["launcher", "host", "sdk"]);
    let root = dir.path();
    write_package(root, "sdk", "tanzanite-host", "", "lib.rs", "");
    write_package(root, "host", "host", "", "main.rs", "fn main() {}");
    write_package(
        root,
        "launcher",
        "launcher",
        "[dependencies]\ntanzanite-host={path='../sdk'}",
        "main.rs",
        "fn main() { std::process::exit(23); }",
    );
    assert_exit(run(root, &[]), 23);
    assert_exit(run(root, &["--manifest-path", "Cargo.toml"]), 23);
    assert_exit(run(root, &["--manifest-path", "host/Cargo.toml"]), 0);
}

#[test]
fn recognizes_both_package_names_and_rejects_ambiguous_workspaces() {
    for name in ["host", "apphost"] {
        let dir = workspace(&["launcher"]);
        write_package(dir.path(), "launcher", name, "", "main.rs", "fn main() {}");
        assert_exit(run(dir.path(), &[]), 0);
    }

    let dir = workspace(&["host", "apphost"]);
    for name in ["host", "apphost"] {
        write_package(dir.path(), name, name, "", "main.rs", "fn main() {}");
    }
    let output = run(dir.path(), &[]);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        error.contains("several Hosts") && error.contains("--manifest-path"),
        "{error}"
    );
    assert_exit(run(dir.path(), &["--manifest-path", "host/Cargo.toml"]), 0);
}
