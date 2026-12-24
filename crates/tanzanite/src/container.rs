use crate::{Container, Resource, ResourceBuilder};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{ensure, Result};

/// How long the container itself lives, independent of its mounted data.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub enum ContainerLifetime {
    /// Remove the container when the Host session ends.
    #[default]
    Session,
    /// Keep the container after shutdown for reuse by later Host sessions.
    Persistent,
}

/// Marker for an image built by DCP.
pub enum Dockerfile {}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DockerBuild {
    /// Build root, relative to the Host package.
    pub context: PathBuf,
    /// File relative to the build root, defaulting to Dockerfile.
    pub dockerfile: PathBuf,
    pub args: BTreeMap<String, String>,
    pub stage: Option<String>,
}

impl ResourceBuilder {
    /// Build a local Dockerfile before launching the container. Use
    /// `dockerfile()` to select another file relative to the context directory.
    pub fn add_dockerfile(
        &self,
        name: impl Into<String>,
        context: impl Into<PathBuf>,
    ) -> Resource<'_, Container<Dockerfile>> {
        let name = name.into();
        let build = DockerBuild {
            context: context.into(),
            dockerfile: "Dockerfile".into(),
            ..DockerBuild::default()
        };
        self.add_container(&name, format!("tanzanite-{name}:local"))
            .specialize()
            .configure(|options| options.build = Some(Box::new(build)))
    }
}

impl Resource<'_, Container<Dockerfile>> {
    fn build_options(self, apply: impl FnOnce(&mut DockerBuild)) -> Self {
        self.configure(|o| apply(o.build.get_or_insert_with(Default::default)))
    }

    pub fn dockerfile(self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        self.build_options(|build| build.dockerfile = path)
    }
    /// Set a non-secret Docker build argument. Build arguments may be visible in image history.
    pub fn build_arg(self, name: impl Into<String>, value: impl Into<String>) -> Self {
        let (key, value) = (name.into(), value.into());
        self.build_options(|build| {
            build.args.insert(key, value);
        })
    }
    /// Select a target stage in a multi-stage Dockerfile.
    pub fn build_stage(self, stage: impl Into<String>) -> Self {
        let stage = stage.into();
        self.build_options(|build| build.stage = Some(stage))
    }
}

/// Settings for an image-based container.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContainerOptions {
    pub mounts: Vec<ContainerMount>,
    pub build: Option<Box<DockerBuild>>,
    pub lifetime: ContainerLifetime,
    pub entrypoint: Option<String>,
    pub args: Vec<String>,
    /// Logical databases created when a new data directory is initialized.
    pub databases: Vec<String>,
    /// Non-secret initialization SQL for secondary databases.
    pub init_sql: String,
    /// Integration-managed credentials which must survive reuse of the data directory.
    pub data_password: Option<String>,
}

/// A volume or host path mounted at an absolute path in a container.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContainerMount {
    pub source: MountSource,
    pub target: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MountSource {
    /// A named volume managed by the container runtime.
    Volume(String),
    /// Resolved relative to the Host project, avoiding collisions between projects.
    ProjectVolume(String),
    /// A host file or directory. The Host resolves relative paths at launch.
    Bind(PathBuf),
}

impl ContainerOptions {
    pub(super) fn validate(&self, name: &str) -> Result<()> {
        if let Some(executable) = &self.entrypoint {
            ensure!(
                !executable.trim().is_empty() && !executable.contains('\0'),
                "invalid entrypoint on '{name}'"
            );
        }
        ensure!(
            self.args.iter().all(|arg| !arg.contains('\0')),
            "invalid argument on '{name}': arguments cannot contain NUL"
        );
        if let Some(build) = &self.build {
            ensure!(
                [&build.context, &build.dockerfile].iter().all(|p| p
                    .to_str()
                    .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0'))),
                "invalid Dockerfile or build context on '{name}'"
            );
            ensure!(
                build
                    .args
                    .iter()
                    .all(|(k, v)| !k.is_empty() && !k.contains(['=', '\0']) && !v.contains('\0')),
                "invalid build argument on '{name}'"
            );
            ensure!(
                build
                    .stage
                    .as_deref()
                    .is_none_or(|s| !s.trim().is_empty() && !s.contains('\0')),
                "invalid build stage on '{name}'"
            );
        }
        let mut databases = BTreeSet::new();
        for db in &self.databases {
            ensure!(
                db.len() <= 63 && crate::parameter::valid_segment(db),
                "invalid database name '{db}' on '{name}'"
            );
            ensure!(
                databases.insert(db),
                "duplicate database '{db}' on '{name}'"
            );
        }
        let mut targets = BTreeSet::new();
        if !self.init_sql.is_empty() {
            targets.insert(vec!["docker-entrypoint-initdb.d", "10-tanzanite.sql"]);
        }
        for mount in &self.mounts {
            match &mount.source {
                MountSource::Volume(volume) | MountSource::ProjectVolume(volume) => {
                    let mut chars = volume.bytes();
                    ensure!(
                        chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
                            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-')),
                        "invalid volume name on '{name}': start with a letter or digit and use only ASCII letters, digits, '.', '_' and '-'"
                    );
                }
                MountSource::Bind(path) => ensure!(
                    path.to_str()
                        .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0')),
                    "invalid bind mount source on '{name}': expected a nonempty UTF-8 host path"
                ),
            }

            // Container paths use '/' even on Windows hosts. Treat /a, /a/
            // and /./a as the same destination across both mount kinds.
            let target = &mount.target;
            let parts: Vec<_> = target
                .split('/')
                .filter(|part| !part.is_empty() && *part != ".")
                .collect();
            ensure!(
                target.starts_with('/')
                    && !target.contains('\0')
                    && !parts.is_empty()
                    && !parts.contains(&".."),
                "invalid mount target on '{name}': use an absolute container path below '/' without '..'"
            );
            ensure!(
                targets.insert(parts),
                "duplicate mount target '{target}' on '{name}'"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ResourceBuilder, ResourceKindSpec};

    #[test]
    fn container_options_preserve_defaults_and_apply_to_the_same_handle() {
        let app = ResourceBuilder::new();
        let cache = app.add_container("cache", "redis:7");
        let before = app.model();
        let ResourceKindSpec::Container { options, .. } = &before.resources[0].kind else {
            panic!()
        };
        assert_eq!(options.lifetime, ContainerLifetime::Session);
        assert!(
            options.mounts.is_empty() && options.args.is_empty() && options.entrypoint.is_none()
        );

        cache
            .volume("cache_data.1", "/data")
            .volume_read_only("cache-backups", "/backup")
            .bind_mount("../logs", "/logs")
            .bind_mount_read_only("cache.conf", "/etc/cache.conf");
        cache
            .lifetime(ContainerLifetime::Persistent)
            .entrypoint("redis-server")
            .arg("/etc/cache.conf")
            .args(["--appendonly", "yes"]);
        app.validate().unwrap();

        let model = app.model();
        let ResourceKindSpec::Container { options, .. } = &model.resources[0].kind else {
            panic!()
        };
        assert_eq!(options.lifetime, ContainerLifetime::Persistent);
        assert_eq!(options.entrypoint.as_deref(), Some("redis-server"));
        assert_eq!(options.args, ["/etc/cache.conf", "--appendonly", "yes"]);
        assert_eq!(
            options.mounts,
            [
                ContainerMount {
                    source: MountSource::Volume("cache_data.1".into()),
                    target: "/data".into(),
                    read_only: false,
                },
                ContainerMount {
                    source: MountSource::Volume("cache-backups".into()),
                    target: "/backup".into(),
                    read_only: true,
                },
                ContainerMount {
                    source: MountSource::Bind("../logs".into()),
                    target: "/logs".into(),
                    read_only: false,
                },
                ContainerMount {
                    source: MountSource::Bind("cache.conf".into()),
                    target: "/etc/cache.conf".into(),
                    read_only: true,
                },
            ]
        );
    }

    #[test]
    fn argument_lists_preserve_boundaries_and_order_for_both_kinds() {
        let app = ResourceBuilder::new();
        let process = app.add_process("worker", "worker");
        let container = app.add_container("backend", "image");
        let args = ["some words", "", "$VAR", "{{literal}}"];
        process.arg("start").args(args).arg("last");
        container.arg("start").args(args).arg("last");
        app.validate().unwrap();
        let model = app.model();
        for resource in &model.resources {
            let args = match &resource.kind {
                ResourceKindSpec::Process { args, .. } => args,
                ResourceKindSpec::Container { options, .. } => &options.args,
            };
            assert_eq!(
                args,
                &["start", "some words", "", "$VAR", "{{literal}}", "last"]
            );
        }
    }

    #[test]
    fn rejects_invalid_mount_sources_targets_and_commands() {
        for (case, value) in [
            ("volume name", ""),
            ("volume name", "../data"),
            ("volume name", "cache data"),
            ("bind mount source", ""),
            ("bind mount source", "a\0b"),
            ("mount target", "data"),
            ("mount target", "/"),
            ("mount target", "/data/../"),
            ("mount target", "/a\0b"),
            ("duplicate mount target", "/./data/"),
            ("entrypoint", " "),
            ("entrypoint", "/a\0b"),
            ("argument", "invalid\0arg"),
        ] {
            let app = ResourceBuilder::new();
            let cache = app.add_container("cache", "redis:7");
            match case {
                "volume name" => cache.volume(value, "/data"),
                "bind mount source" => cache.bind_mount(value, "/data"),
                "mount target" => cache.volume("cache-data", value),
                "duplicate mount target" => cache
                    .volume("cache-data", "/data")
                    .bind_mount_read_only("other", value),
                "entrypoint" => cache.entrypoint(value),
                _ => cache.args(["valid", value]),
            };
            let error = app.validate().unwrap_err().to_string();
            assert!(error.contains("cache") && error.contains(case), "{error}");
        }
    }
}
