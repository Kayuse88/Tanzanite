//! Session-local TLS for servers that explicitly opt in. The issuer's private
//! key lives only during provisioning and is never added to a trust store.
use std::{fs, io::Write, path::Path, sync::Arc};

use anyhow::{ensure, Context, Result};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use tanzanite::{AppModel, ContainerMount, EnvValue, MountSource, ResourceKindSpec, ResourceSpec};
use time::{Duration, OffsetDateTime};

use crate::dcp::network;

pub(crate) struct Certificates {
    pub ca: Arc<[u8]>,
    _directory: tempfile::TempDir,
}

fn params(name: &str, san: Vec<String>) -> Result<CertificateParams> {
    let mut params = CertificateParams::new(san)?;
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::minutes(5);
    params.not_after = now + Duration::days(7);
    params.distinguished_name.push(DnType::CommonName, name);
    Ok(params)
}

pub(crate) fn provision(model: &mut AppModel) -> Result<Option<Certificates>> {
    if !model.resources.iter().any(|r| r.dev_certificate) {
        return Ok(None);
    }
    let dir = tempfile::Builder::new()
        .prefix("tanzanite-tls-")
        .tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    }
    let mut root = params("Tanzanite local development", vec![])?;
    root.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    root.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let key = KeyPair::generate()?;
    let ca: Arc<[u8]> = root.self_signed(&key)?.pem().into_bytes().into();
    let issuer = Issuer::new(root, key);
    let ca_file = dir.path().join("ca.pem");
    fs::write(&ca_file, &ca)?;
    let servers = model
        .resources
        .iter()
        .filter(|r| r.dev_certificate)
        .map(|r| r.name.clone())
        .collect::<Vec<_>>();
    for spec in &mut model.resources {
        let references_tls = spec
            .env
            .values()
            .flat_map(EnvValue::endpoints)
            .any(|ep| servers.contains(&ep.resource));
        if !spec.dev_certificate && !references_tls {
            continue;
        }
        ensure!(
            !spec.is_persistent_container(),
            "persistent resource '{}' cannot mount session-only certificates",
            spec.name
        );
        let ca_path = expose(spec, "TANZANITE_CA_CERT", &ca_file, "ca.pem")?;
        spec.env
            .entry("NODE_EXTRA_CA_CERTS".into())
            .or_insert(ca_path.into());
        if !spec.dev_certificate {
            continue;
        }
        let name = &spec.name;
        let mut leaf = params(
            name,
            vec![
                "localhost".into(),
                "127.0.0.1".into(),
                "::1".into(),
                name.clone(),
                network::alias(name),
                network::HOST_ALIAS.into(),
            ],
        )?;
        leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf.use_authority_key_identifier_extension = true;
        let key = KeyPair::generate()?;
        let cert = leaf.signed_by(&key, &issuer)?;
        let cert_file = dir.path().join(format!("{name}.crt"));
        let key_file = dir.path().join(format!("{name}.key"));
        fs::write(&cert_file, cert.pem())?;
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&key_file)?
            .write_all(key.serialize_pem().as_bytes())?;
        expose(spec, "TANZANITE_TLS_CERT", &cert_file, "server.crt")?;
        expose(spec, "TANZANITE_TLS_KEY", &key_file, "server.key")?;
    }
    Ok(Some(Certificates {
        ca,
        _directory: dir,
    }))
}

fn expose(spec: &mut ResourceSpec, key: &str, source: &Path, file: &str) -> Result<String> {
    let path = if let ResourceKindSpec::Container { options, .. } = &mut spec.kind {
        // Only this file is mounted in the designated container. Its parent
        // stays private (0700) on the Host. Permit an unprivileged image UID
        // to read the bind mount even when it differs from the Host UID.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(source, fs::Permissions::from_mode(0o444))?;
        }
        let target = format!("/run/tanzanite/{file}");
        ensure!(
            !options.mounts.iter().any(|m| m.target == target),
            "conflicting TLS mount on '{}'",
            spec.name
        );
        options.mounts.push(ContainerMount {
            source: MountSource::Bind(source.to_owned()),
            target: target.clone(),
            read_only: true,
        });
        target
    } else {
        source
            .to_str()
            .context("TLS file path must be UTF-8")?
            .to_owned()
    };
    ensure!(
        spec.env.insert(key.into(), path.clone().into()).is_none(),
        "conflicting '{key}' on '{}'",
        spec.name
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_server_gets_a_key_and_shutdown_removes_all_files() {
        let host = crate::Host::new();
        let api = host
            .add_process("api", "bin")
            .https_endpoint("PORT")
            .dev_certificate();
        host.add_container("web", "web")
            .env("API", api.get_endpoint("https").url());
        host.add_process("other", "bin");
        let mut model = host.model();
        let certs = provision(&mut model).unwrap().unwrap();
        let EnvValue::Literal(path) = &model.resources[0].env["TANZANITE_TLS_KEY"] else {
            panic!()
        };
        assert!(Path::new(path).is_file());
        assert!(!model.resources[1].env.contains_key("TANZANITE_TLS_KEY"));
        assert!(model.resources[1].env.contains_key("TANZANITE_CA_CERT"));
        assert!(model.resources[2].env.is_empty());
        drop(certs);
        assert!(!Path::new(path).exists());
    }
}
