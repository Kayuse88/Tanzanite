use super::*;
use crate::dcp::{DcpSession, DcpStartCancelled};
use zip::{write::SimpleFileOptions, ZipWriter};

#[test]
fn configured_program_precedes_path_and_never_falls_back_on_error() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    let bin = cwd.join("bin");
    fs::create_dir(&bin).unwrap();
    for path in [cwd.join(EXE), bin.join(EXE)] {
        fs::write(&path, b"dummy").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let path = Some(bin.as_os_str());
    let explicit = Path::new(".").join(EXE);
    assert_eq!(
        installed(Some(explicit.as_os_str()), path, cwd).unwrap(),
        Some(cwd.join(EXE))
    );
    assert_eq!(
        installed(Some(OsStr::new("")), path, cwd).unwrap(),
        Some(bin.join(EXE))
    );
    assert!(installed(Some(OsStr::new("missing")), path, cwd).is_err());
    assert!(installed(Some(OsStr::new("./missing")), path, cwd).is_err());
    assert!(installed(None, Some(OsStr::new("")), cwd)
        .unwrap()
        .is_none());
    assert!(installed(None, None, cwd).unwrap().is_none());
}

fn archive(commit: &str, extra: Option<&str>) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for name in [EXE, "dcptun_c", "LICENSE", "NOTICE"] {
        zip.start_file(format!("tools/{name}"), options).unwrap();
        zip.write_all(name.as_bytes()).unwrap();
    }
    zip.start_file("THIRD-PARTY-NOTICES.TXT", options).unwrap();
    zip.start_file("tools/_manifest/spdx_2.2/bsi.json", options)
        .unwrap();
    let data = serde_json::json!({"Data":{
        "Build.BuildNumber": version(), "Build.SourceVersion": commit
    }});
    write!(zip, "\u{feff}{data}").unwrap();
    match extra {
        Some("link") => zip.add_symlink("tools/link", "dcp", options).unwrap(),
        Some(name) => zip.start_file(name, options).unwrap(),
        None => {}
    }
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn offline_hosts_reverify_the_package_and_own_separate_executables() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("cache");
    let bytes = archive(&LOCK.dcp_commit, None);
    let package = Package {
        rid: "test".into(),
        sha256: format!("{:x}", Sha256::digest(&bytes)),
    };
    assert!(provision(&root, &package, false).await.is_err());
    assert!(!root.exists());
    let dir = root.join("host-dcp");
    private_dir(&dir).unwrap();
    let path = dir.join(format!(
        "aspire.hosting.orchestration.test.{}.nupkg",
        LOCK.nuget_version
    ));
    fs::write(&path, bytes).unwrap();

    let (first, second) = tokio::try_join!(
        provision(&root, &package, false),
        provision(&root, &package, false)
    )
    .unwrap();
    assert_ne!(first.path, second.path);
    assert_eq!(fs::read(&first.path).unwrap(), EXE.as_bytes());
    let files = first.path.parent().unwrap().to_path_buf();
    assert!(files.join("dcptun_c").is_file());
    assert!(files.join("THIRD-PARTY-NOTICES.TXT").is_file());
    assert!(resolve_program(&first.path, &files).is_ok());
    drop(first);
    assert!(!files.exists());
    assert!(second.path.is_file());
    fs::write(&path, b"tampered").unwrap();
    let error = provision(&root, &package, false).await.err().unwrap();
    assert!(error.to_string().contains("SHA-256 mismatch"));
}

#[test]
fn rejects_wrong_build_and_unsafe_members_before_extracting() {
    let temp = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    assert!(extract(&archive("wrong", None), temp.path(), &cancel).is_err());
    for name in ["tools/../outside", "link", "tools/C:\\unsafe"] {
        let bytes = archive(&LOCK.dcp_commit, Some(name));
        assert!(extract(&bytes, temp.path(), &cancel).is_err());
    }
    cancel.cancel();
    let interrupted = extract(&archive(&LOCK.dcp_commit, None), temp.path(), &cancel);
    assert!(interrupted.err().unwrap().is::<DcpStartCancelled>());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn cancellation_precedes_provisioning() {
    let temp = tempfile::tempdir().unwrap();
    let result = DcpSession::start_cancelable(
        &temp.path().join("dcp"),
        false,
        &Default::default(),
        async {},
    )
    .await;
    assert!(result.err().unwrap().is::<DcpStartCancelled>());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}
