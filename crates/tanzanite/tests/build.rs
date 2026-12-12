use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

use tanzanite::cargo::build_binary;

fn package(root: &Path, name: &str, default: Option<&str>) {
    let package = root.join(name);
    fs::create_dir_all(package.join("src/bin")).unwrap();
    let mut manifest = format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n");
    if let Some(bin) = default {
        manifest.push_str(&format!("default-run='{bin}'\n"));
    }
    fs::write(package.join("Cargo.toml"), manifest).unwrap();
}

#[tokio::test]
async fn selects_workspace_and_member_targets_and_uses_the_artifact_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let manifest = root.join("Cargo.toml");
    fs::write(
        &manifest,
        "[workspace]\nmembers=['server','tool']\ndefault-members=['tool']\nresolver='2'",
    )
    .unwrap();
    package(&root, "server", Some("api"));
    package(&root, "tool", None);
    fs::write(root.join("tool/src/bin/tool.rs"), "fn main() {}").unwrap();
    fs::write(
        root.join("server/src/bin/api.rs"),
        "fn main() { println!(\"api\"); }",
    )
    .unwrap();
    fs::write(
        root.join("server/src/bin/worker.rs"),
        "fn main() { println!(\"worker\"); }",
    )
    .unwrap();
    // The unselected sibling must never be compiled.
    fs::write(
        root.join("server/src/bin/broken.rs"),
        "compile_error!(\"wrong target\");",
    )
    .unwrap();
    fs::create_dir(root.join("server/.cargo")).unwrap();
    fs::write(
        root.join("server/.cargo/config.toml"),
        "[build]\ntarget-dir='target with spaces'",
    )
    .unwrap();

    let default = build_binary(&manifest, None, None).await.unwrap();
    assert_eq!(default.file_stem().unwrap(), "tool");
    let api = build_binary(&manifest, Some("server"), None).await.unwrap();
    if env::var_os("CARGO_TARGET_DIR").is_none() && env::var_os("CARGO_BUILD_TARGET_DIR").is_none()
    {
        assert!(
            api.starts_with(root.join("server/target with spaces/tanzanite")),
            "{}",
            api.display()
        );
    }
    assert_eq!(Command::new(api).output().unwrap().stdout, b"api\n");
    let worker = build_binary(&root.join("server/Cargo.toml"), None, Some("worker"))
        .await
        .unwrap();
    assert_eq!(Command::new(worker).output().unwrap().stdout, b"worker\n");
    for (package, bin, message) in [
        (Some("absent"), None, "no workspace package named 'absent'"),
        (Some("server"), Some("absent"), "no binary named 'absent'"),
    ] {
        assert!(build_binary(&manifest, package, bin)
            .await
            .unwrap_err()
            .to_string()
            .contains(message));
    }

    fs::write(
        &manifest,
        "[workspace]\nmembers=['server','tool']\nresolver='2'",
    )
    .unwrap();
    assert!(build_binary(&manifest, None, None)
        .await
        .unwrap_err()
        .to_string()
        .contains("multiple runnable default members"));
    package(&root, "server", None);
    assert!(build_binary(&manifest, Some("server"), None)
        .await
        .unwrap_err()
        .to_string()
        .contains("multiple binaries"));
}

#[tokio::test]
async fn identically_named_binaries_still_run_their_own_package_after_both_builds() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let manifest = root.join("Cargo.toml");
    fs::write(
        &manifest,
        "[workspace]\nmembers=['one', 'two']\nresolver='2'",
    )
    .unwrap();
    for name in ["one", "two"] {
        package(root, name, None);
        fs::write(
            root.join(name).join("src/bin/service.rs"),
            format!("fn main() {{ println!(\"{name}\"); }}"),
        )
        .unwrap();
    }
    let (one, two) = tokio::join!(
        build_binary(&manifest, Some("one"), None),
        build_binary(&manifest, Some("two"), None),
    );
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_ne!(one, two);
    assert_eq!(Command::new(one).output().unwrap().stdout, b"one\n");
    assert_eq!(Command::new(two).output().unwrap().stdout, b"two\n");
}

#[tokio::test]
async fn separate_projects_with_the_same_package_name_can_share_a_custom_target_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut binaries = Vec::new();
    for project in ["first", "second"] {
        let directory = root.join(project);
        package(&directory, "api", None);
        let member = directory.join("api");
        fs::create_dir(member.join(".cargo")).unwrap();
        fs::write(
            member.join(".cargo/config.toml"),
            "[build]\ntarget-dir='../../shared target'",
        )
        .unwrap();
        fs::write(
            member.join("src/bin/server.rs"),
            format!("fn main() {{ println!(\"{project}\"); }}"),
        )
        .unwrap();
        binaries.push(
            build_binary(&member.join("Cargo.toml"), None, None)
                .await
                .unwrap(),
        );
    }
    assert_ne!(binaries[0], binaries[1]);
    assert_eq!(
        Command::new(&binaries[0]).output().unwrap().stdout,
        b"first\n"
    );
    assert_eq!(
        Command::new(&binaries[1]).output().unwrap().stdout,
        b"second\n"
    );
}
