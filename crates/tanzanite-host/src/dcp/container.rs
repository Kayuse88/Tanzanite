//! Translate a validated declaration to DCP before replacing a running container.
use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tanzanite::{
    service_name, ContainerMount, EndpointTarget, MountSource, ResourceKindSpec, ResourceSpec,
};

use super::client::{env_vars, literal};
use super::{network, DcpClient, Kind};

/// The Host passes its canonical package directory. Keep the engine name stable
/// across runs and distinguish identically named resources in other projects.
pub(crate) fn host_id(host: &Path) -> String {
    let digest = Sha256::digest(host.as_os_str().as_encoded_bytes());
    format!("{digest:x}")[..16].to_owned()
}

/// Database images run their initialization scripts as an unprivileged user.
/// Persistent containers can restart after the session's temporary files vanish.
pub(crate) fn prepare_initialization(
    model: &mut tanzanite::AppModel,
    host: &Path,
    session: &Path,
) -> Result<()> {
    for resource in &mut model.resources {
        let persistent = resource.is_persistent_container();
        let ResourceKindSpec::Container { options, .. } = &mut resource.kind else {
            continue;
        };
        if options.init_sql.is_empty() {
            continue;
        }
        let directory = if persistent {
            let stable = crate::parameters::data_dir()?
                .join("initialization")
                .join(host_id(host));
            tanzanite::cache::private_dir(&stable)?;
            stable
        } else {
            session.to_owned()
        };
        let path = initialize_sql(&directory, &options.init_sql)?;
        options.mounts.push(ContainerMount {
            source: MountSource::Bind(path),
            target: "/docker-entrypoint-initdb.d/10-tanzanite.sql".into(),
            read_only: true,
        });
    }
    Ok(())
}

fn initialize_sql(dir: &Path, sql: &str) -> Result<std::path::PathBuf> {
    use std::io::Write;
    let hash = Sha256::digest(sql.as_bytes());
    let path = dir.join(format!("databases-{hash:x}.sql"));
    if !path.try_exists()? {
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(sql.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o644))?;
        }
        match temp.persist_noclobber(&path) {
            Ok(_) => (),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.error.into()),
        }
    }
    let meta = std::fs::symlink_metadata(&path)?;
    anyhow::ensure!(
        meta.is_file()
            && !tanzanite::cache::is_link(&meta)
            && meta.len() == sql.len() as u64
            && std::fs::read_to_string(&path)? == sql,
        "invalid database initialization script"
    );
    Ok(path)
}

fn volume_mount(mount: &ContainerMount, host: &Path) -> Result<Value> {
    let (kind, source) = match &mount.source {
        MountSource::ProjectVolume(name) => {
            ("volume", format!("tanzanite-{}-{name}", host_id(host)))
        }
        MountSource::Volume(name) => ("volume", name.clone()),
        MountSource::Bind(path) => {
            let source = host.join(path);
            let path = source
                .canonicalize()
                .with_context(|| format!("resolve bind mount source '{}'", source.display()))?;
            let path = path.to_str().context("bind mount source must be UTF-8")?;
            // Docker accepts ordinary drive and UNC paths on Windows.
            #[cfg(windows)]
            let path = match path.strip_prefix(r"\\?\") {
                Some(path) if path.starts_with(r"UNC\") => format!(r"\\{}", &path[4..]),
                other => other.unwrap_or(path).to_owned(),
            };
            ("bind", path.to_owned())
        }
    };
    Ok(json!({
        "type": kind, "source": source,
        "target": mount.target, "readOnly": mount.read_only,
    }))
}

pub(crate) struct ContainerRequest {
    producers: Vec<Value>,
    spec: Value,
}

impl ContainerRequest {
    pub(crate) fn prepare(
        resource: &ResourceSpec,
        host: &Path,
        env: &[(String, String)],
        network: Option<&str>,
    ) -> Result<Self> {
        let ResourceKindSpec::Container { image, options } = &resource.kind else {
            bail!("expected a container resource");
        };
        let name = &resource.name;
        let mut published = BTreeSet::new();
        let mut producers = Vec::new();
        for endpoint in &resource.endpoints {
            let EndpointTarget::Fixed(port) = endpoint.target else {
                bail!("container target ports must be fixed");
            };
            published.insert(port);
            producers.push(json!({
                "serviceName": service_name(name, &endpoint.name), "port": port
            }));
        }
        let bindings: Vec<_> = published
            .into_iter()
            .map(|p| json!({"containerPort":p,"hostIP":"127.0.0.1","protocol":"TCP"}))
            .collect();
        let mut spec = json!({"image":image, "ports":bindings, "env":env_vars(env)});
        if let Some(build) = &options.build {
            let context = host
                .join(&build.context)
                .canonicalize()
                .with_context(|| format!("resolve Docker build context for '{name}'"))?;
            let file = context
                .join(&build.dockerfile)
                .canonicalize()
                .with_context(|| format!("resolve Dockerfile for '{name}'"))?;
            anyhow::ensure!(
                context.is_dir() && file.is_file(),
                "expected a build directory and Dockerfile for '{name}'"
            );
            let args: Vec<_> = build
                .args
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            spec["build"] = json!({"context":context, "dockerfile":file, "args":env_vars(&args)});
            spec["image"] = json!(format!("tanzanite-{}-{name}:local", host_id(host)));
            if let Some(stage) = &build.stage {
                spec["build"]["stage"] = json!(stage);
            }
        }
        if resource.is_persistent_container() {
            spec["persistent"] = json!(true);
            spec["containerName"] = json!(format!("tanzanite-{name}-{}", host_id(host)));
        }
        if let Some(entrypoint) = &options.entrypoint {
            spec["command"] = json!(entrypoint);
        }
        if !options.args.is_empty() {
            spec["args"] =
                Value::Array(options.args.iter().map(|arg| json!(literal(arg))).collect());
        }
        if !options.mounts.is_empty() {
            spec["volumeMounts"] = Value::Array(
                options
                    .mounts
                    .iter()
                    .map(|mount| volume_mount(mount, host))
                    .collect::<Result<_>>()
                    .with_context(|| format!("prepare mounts for container '{name}'"))?,
            );
        }
        if let Some(network) = network {
            spec["networks"] = json!([{"name": network, "aliases": [network::alias(name)]}]);
        }
        Ok(Self { producers, spec })
    }

    pub(crate) async fn register(self, client: &DcpClient, instance: &str) -> Result<()> {
        client
            .create(Kind::Container, instance, &self.producers, self.spec)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContainerLifetime, Host};

    #[test]
    fn shared_sql_is_immutable_and_checked_before_each_use() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = initialize_sql(dir.path(), "CREATE DATABASE one;")?;
        assert_eq!(path, initialize_sql(dir.path(), "CREATE DATABASE one;")?);
        assert_ne!(path, initialize_sql(dir.path(), "CREATE DATABASE two;")?);
        std::fs::write(path, "changed")?;
        assert!(initialize_sql(dir.path(), "CREATE DATABASE one;").is_err());
        Ok(())
    }

    #[test]
    fn session_defaults_leave_the_image_command_and_engine_name_alone() {
        let host = Host::new();
        host.add_container("cache", "redis:7")
            .endpoint("redis", 6379)
            .endpoint("tcp", 6379);
        let app = host.build().unwrap();
        let request =
            ContainerRequest::prepare(&app.model().resources[0], Path::new("."), &[], None)
                .unwrap();
        assert_eq!(
            request.spec,
            json!({
                "image":"redis:7", "env":[],
                "ports":[{"containerPort":6379,"hostIP":"127.0.0.1","protocol":"TCP"}]
            })
        );
        assert_eq!(
            request.producers,
            [
                json!({"serviceName":"cache-redis","port":6379}),
                json!({"serviceName":"cache-tcp","port":6379}),
            ]
        );
    }

    #[test]
    fn persistent_names_are_scoped_to_the_host_and_resource() {
        let host = Host::new();
        for name in ["cache", "other"] {
            host.add_container(name, "redis:7")
                .lifetime(ContainerLifetime::Persistent);
        }
        let app = host.build().unwrap();
        let name = |index: usize, path: &str| {
            let spec = ContainerRequest::prepare(
                &app.model().resources[index],
                Path::new(path),
                &[],
                Some(network::NETWORK),
            )
            .unwrap()
            .spec;
            assert_eq!(spec["persistent"], true);
            assert_eq!(spec["networks"][0]["name"], network::NETWORK);
            spec["containerName"].as_str().unwrap().to_owned()
        };
        assert_eq!(name(0, "project-a"), name(0, "project-a"));
        assert_ne!(name(0, "project-a"), name(0, "project-b"));
        assert_ne!(name(0, "project-a"), name(1, "project-a"));
    }

    #[test]
    fn mounts_and_command_are_resolved_before_replacing_a_workload() {
        let dir = tempfile::tempdir().unwrap();
        let host = Host::new();
        host.add_container("cache", "redis:7")
            .volume("cache-data", "/data")
            .bind_mount_read_only("config with spaces", "/conf")
            .entrypoint("/bin/sh")
            .args(["-c", "echo {{.Name}}"]);
        let app = host.build().unwrap();
        let prepare =
            || ContainerRequest::prepare(&app.model().resources[0], dir.path(), &[], None);
        let error = prepare().err().unwrap();
        assert!(format!("{error:#}").contains("config with spaces"));
        let config = dir.path().join("config with spaces");
        std::fs::write(&config, "").unwrap();
        let request = prepare().unwrap();
        let mounts = &request.spec["volumeMounts"];
        assert_eq!(
            mounts[0],
            json!({
                "type":"volume", "source":"cache-data","target":"/data", "readOnly":false
            })
        );
        assert_eq!(mounts[1]["type"], "bind");
        assert_eq!(mounts[1]["target"], "/conf");
        assert_eq!(mounts[1]["readOnly"], true);
        let source = Path::new(mounts[1]["source"].as_str().unwrap());
        assert!(source.is_absolute());
        assert_eq!(
            source.canonicalize().unwrap(),
            config.canonicalize().unwrap()
        );
        assert_eq!(request.spec["command"], "/bin/sh");
        assert_eq!(
            request.spec["args"],
            json!(["-c", literal("echo {{.Name}}")])
        );
    }
}
