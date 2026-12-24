use std::collections::BTreeSet;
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

/// Settings for an image-based container.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContainerOptions {
    pub mounts: Vec<ContainerMount>,
    pub lifetime: ContainerLifetime,
    pub entrypoint: Option<String>,
    pub args: Vec<String>,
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
        let mut targets = BTreeSet::new();
        for mount in &self.mounts {
            match &mount.source {
                MountSource::Volume(volume) => {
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
