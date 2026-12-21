//! Register native Turborepo builds and development tasks with a Tanzanite Host.
//!
//! Standalone builds finish before services start. Use `wait_for_completion`
//! to gate specific services on a build while unrelated services can start.
//! Register a persistent task as a process to publish endpoints, attach environment
//! variables, or observe its logs. Turbo retains its environment filtering and
//! caching rules. Declare injected variables such as `PORT` in the task's
//! `passThroughEnv` or `env` in the workspace's Turbo configuration.
//! pnpm-backed tasks inherit `pnpm_config_verify_deps_before_run=false` so they
//! share the dependencies installed at the workspace root. With Turbo versions
//! that filter this key, list it in `globalPassThroughEnv`.
//!
//! The SDK prefers the workspace's installed Turbo executable, then uses
//! `turbo` on PATH (`turbo.exe` on Windows). Package-manager launchers on
//! Unix retain their own behavior. Set `TurboWorkspace::executable` to point
//! directly to a standalone binary when needed.
//!
//! ```no_run
//! use tanzanite::ResourceBuilder;
//! use tanzanite_turbo::{TurboAppExt, TurboWorkspace};
//!
//! # fn main() -> anyhow::Result<()> {
//! let app = ResourceBuilder::new();
//! let workspace = TurboWorkspace::new("../frontend").filter("@example/web");
//! let assets = app.add_turbo_build("assets", workspace.clone(), "build")?;
//! app.add_turbo_task("web", workspace, "dev")?
//!     .listen_tcp("http", "PORT")
//!     .wait_for_completion(assets);
//! # Ok(())
//! # }
//! ```

use std::env;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use tanzanite::{Process, Resource, ResourceBuilder};

const TURBO: &str = if cfg!(windows) { "turbo.exe" } else { "turbo" };

/// A workspace containing `turbo.json` or `turbo.jsonc`.
#[derive(Clone, Debug)]
pub struct TurboWorkspace {
    root: PathBuf,
    filters: Vec<String>,
    executable: Option<PathBuf>,
}

impl TurboWorkspace {
    /// Resolve a relative workspace root from the Host's working directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            filters: Vec::new(),
            executable: None,
        }
    }

    /// Append a Turbo package selector. Turbo interprets each selector verbatim.
    pub fn filter(mut self, selector: impl Into<String>) -> Self {
        self.filters.push(selector.into());
        self
    }

    /// Override the Turbo executable. A bare name uses PATH; relative paths
    /// such as `./tools/turbo` start in the workspace root. On Windows, use a
    /// native `.exe` file. Omitting the extension implies `.exe`.
    pub fn executable(mut self, executable: impl Into<PathBuf>) -> Self {
        self.executable = Some(executable.into());
        self
    }

    fn command(self, name: &str, task: String) -> Result<(PathBuf, PathBuf, Vec<String>)> {
        ensure!(
            !name.trim().is_empty(),
            "Turbo resource name cannot be empty"
        );
        ensure!(
            !task.trim().is_empty() && !task.starts_with('-') && !task.contains('\0'),
            "invalid Turbo task name for '{name}': {task:?}"
        );
        ensure!(
            !self.root.as_os_str().is_empty(),
            "empty Turbo workspace path for '{name}'"
        );
        let root = tanzanite::host_path(self.root)
            .with_context(|| format!("resolve Turbo workspace for '{name}'"))?;
        ensure!(
            ["turbo.json", "turbo.jsonc"]
                .iter()
                .any(|file| root.join(file).is_file()),
            "Turbo workspace for '{name}' must contain turbo.json or turbo.jsonc: {}",
            root.display()
        );

        let mut args = vec![
            "run".to_owned(),
            task,
            "--ui=stream".to_owned(),
            "--log-order=stream".to_owned(),
        ];
        for selector in self.filters {
            ensure!(
                !selector.trim().is_empty() && !selector.contains('\0'),
                "invalid Turbo filter for '{name}': {selector:?}"
            );
            args.push(format!("--filter={selector}"));
        }

        let program = if let Some(path) = self.executable {
            ensure!(
                !path.as_os_str().is_empty(),
                "empty Turbo executable for '{name}'"
            );
            #[cfg(windows)]
            let path = match path.extension() {
                None => path.with_extension("exe"),
                Some(ext) if ext.eq_ignore_ascii_case("exe") => path,
                _ => anyhow::bail!(
                    "Turbo for '{name}' requires a native .exe: {}",
                    path.display()
                ),
            };
            if path.components().count() == 1 && path.file_name().is_some() && !path.is_absolute() {
                path
            } else {
                let path = root.join(path);
                ensure!(
                    executable_file(&path),
                    "invalid Turbo executable for '{name}': {}",
                    path.display()
                );
                path
            }
        } else {
            local_binary(&root.join("node_modules")).unwrap_or_else(|| TURBO.into())
        };
        Ok((program, root, args))
    }
}

impl<P: Into<PathBuf>> From<P> for TurboWorkspace {
    fn from(root: P) -> Self {
        Self::new(root)
    }
}

fn executable_file(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    metadata.is_file()
}

fn platform_package() -> Option<String> {
    let os = match env::consts::OS {
        "macos" => "darwin",
        "windows" => "windows",
        "linux" => "linux",
        _ => return None,
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "64",
        "aarch64" => "arm64",
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

fn local_binary(modules: &Path) -> Option<PathBuf> {
    let bin = modules.join(".bin").join(TURBO);
    if executable_file(&bin) {
        return Some(bin);
    }
    let platform = platform_package()?;
    // pnpm can link the root turbo package into an isolated dependency tree.
    // Search its dependencies before looking in the root's hoisted packages.
    let package = modules.join("turbo").canonicalize().ok();
    let nested = package.as_ref().map(|p| p.join("node_modules"));
    for base in [
        nested.as_deref(),
        package.as_deref().and_then(Path::parent),
        Some(modules),
    ]
    .into_iter()
    .flatten()
    {
        for name in [format!("@turbo/{platform}"), format!("turbo-{platform}")] {
            let path = base.join(name).join("bin").join(TURBO);
            if executable_file(&path) {
                return Some(path);
            }
        }
    }
    None
}

/// Import this trait to add Turbo workloads to a [ResourceBuilder].
pub trait TurboAppExt {
    /// Register a persistent service. Extra `Resource::arg` values are passed
    /// through to the task after Turbo's `--` separator.
    fn add_turbo_task(
        &self,
        name: impl Into<String>,
        workspace: impl Into<TurboWorkspace>,
        task: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;

    /// Run a finite Turbo task once per Host run. A build with no dependencies
    /// or explicit dependents runs before services start. Pass the returned
    /// handle to `wait_for_completion` to select the services that need it.
    fn add_turbo_build(
        &self,
        name: impl Into<String>,
        workspace: impl Into<TurboWorkspace>,
        task: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;
}

impl TurboAppExt for ResourceBuilder {
    fn add_turbo_task(
        &self,
        name: impl Into<String>,
        workspace: impl Into<TurboWorkspace>,
        task: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        let name = name.into();
        let (program, cwd, args) = workspace.into().command(&name, task.into())?;
        let resource = self.add_process(name, program);
        // This exact lowercase spelling is on Turbo's strict-mode passthrough list.
        resource
            .cwd(cwd)
            .env("pnpm_config_verify_deps_before_run", "false");
        // In loose mode both spellings can reach pnpm from a Unix shell.
        #[cfg(unix)]
        resource.env("PNPM_CONFIG_VERIFY_DEPS_BEFORE_RUN", "false");
        for arg in args {
            resource.arg(arg);
        }
        Ok(resource.arg("--"))
    }

    fn add_turbo_build(
        &self,
        name: impl Into<String>,
        workspace: impl Into<TurboWorkspace>,
        task: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        Ok(self
            .add_turbo_task(name, workspace, task)?
            .run_to_completion())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tanzanite::{EnvValue, ResourceKindSpec, ResourceLifecycle};
    use tempfile::tempdir;

    fn write_executable(path: &Path, contents: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn service_and_build_keep_argv_and_workspace_semantics() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("project with spaces");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("turbo.jsonc"), "{}").unwrap();
        let binary = Path::new("my tools").join(TURBO);
        write_executable(&root.join(&binary), b"test executable");
        let workspace = TurboWorkspace::new(&root)
            .executable(&binary)
            .filter("@scope/my-app")
            .filter("...{./apps/has space}");
        let app = ResourceBuilder::new();
        app.add_turbo_build("build", workspace.clone(), "build")
            .unwrap();
        app.add_turbo_task("web", workspace, "dev")
            .unwrap()
            .listen_tcp("http", "PORT")
            .arg("--my-arg")
            .arg("one value");
        app.validate().unwrap();

        let model = app.model();
        assert!(model.is_pre_start_task(&model.resources[0]));
        for (index, spec) in model.resources.iter().enumerate() {
            let ResourceKindSpec::Process { args, cwd, program } = &spec.kind else {
                panic!("expected process");
            };
            assert_eq!(cwd.as_deref(), Some(root.as_path()));
            assert_eq!(program, &root.join(&binary));
            let (task, lifecycle) = if index == 0 {
                ("build", ResourceLifecycle::StartupTask)
            } else {
                ("dev", ResourceLifecycle::Service)
            };
            assert_eq!(spec.lifecycle, lifecycle);
            assert!(matches!(
                spec.env.get("pnpm_config_verify_deps_before_run"),
                Some(EnvValue::Literal(value)) if value == "false"
            ));
            let mut expected = vec![
                "run",
                task,
                "--ui=stream",
                "--log-order=stream",
                "--filter=@scope/my-app",
                "--filter=...{./apps/has space}",
                "--",
            ];
            if index == 1 {
                expected.extend(["--my-arg", "one value"]);
            }
            assert_eq!(args, &expected);
        }
        assert_eq!(model.resources.len(), 2);
    }

    #[test]
    fn build_handle_can_gate_multiple_processes() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("turbo.json"), "{}").unwrap();
        let app = ResourceBuilder::new();
        let assets = app.add_turbo_build("assets", dir.path(), "build").unwrap();
        app.add_turbo_task("web", dir.path(), "dev")
            .unwrap()
            .wait_for_completion(assets);
        app.add_process("preview", "preview")
            .wait_for_completion(assets);
        app.validate().unwrap();

        let model = app.model();
        assert_eq!(model.resources.len(), 3);
        assert!(!model.is_pre_start_task(&model.resources[0]));
        for consumer in &model.resources[1..] {
            assert_eq!(consumer.wait_for_completion, ["assets".into()]);
        }
    }

    #[test]
    fn invalid_config_task_and_filter_leave_model_untouched() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("turbo.json"), "{}").unwrap();
        let nested = dir.path().join("packages");
        fs::create_dir(&nested).unwrap();
        let app = ResourceBuilder::new();
        let workspace = TurboWorkspace::new(dir.path()).executable("custom-turbo");
        assert!(app
            .add_turbo_task("web", nested, "dev")
            .err()
            .unwrap()
            .to_string()
            .contains("turbo.json"));
        assert!(app
            .add_turbo_build("build", workspace.clone(), "--dry")
            .is_err());
        assert!(app.add_turbo_build("build", workspace.clone(), "").is_err());
        assert!(app
            .add_turbo_task("web", workspace.filter(" "), "dev")
            .is_err());
        assert!(app.model().resources.is_empty());
    }

    #[test]
    fn finds_scoped_and_legacy_optional_binary_packages() {
        let Some(platform) = platform_package() else {
            return;
        };
        let dir = tempdir().unwrap();
        let modules = dir.path().join("node_modules");
        let legacy = modules.join(format!("turbo-{platform}/bin/{TURBO}"));
        write_executable(&legacy, b"test executable");
        assert_eq!(local_binary(&modules), Some(legacy));
        let scoped = modules.join(format!("@turbo/{platform}/bin/{TURBO}"));
        write_executable(&scoped, b"test executable");
        assert_eq!(local_binary(&modules), Some(scoped));
    }

    #[cfg(unix)]
    #[test]
    fn finds_native_binary_beside_symlinked_pnpm_package() {
        let Some(platform) = platform_package() else {
            return;
        };
        let dir = tempdir().unwrap();
        let modules = dir.path().join("node_modules");
        let dependencies = modules.join(".pnpm/turbo@2.11.14/node_modules");
        let package = dependencies.join("turbo");
        fs::create_dir_all(&package).unwrap();
        std::os::unix::fs::symlink(&package, modules.join("turbo")).unwrap();
        let binary = dependencies.join(format!("@turbo/{platform}/bin/{TURBO}"));
        write_executable(&binary, b"test executable");
        assert_eq!(
            local_binary(&modules).unwrap().canonicalize().unwrap(),
            binary.canonicalize().unwrap()
        );
    }

    #[test]
    fn prefers_local_launcher_and_falls_back_to_path() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("turbo.json"), "{}").unwrap();
        let workspace = TurboWorkspace::new(dir.path());
        let (program, _, _) = workspace.clone().command("web", "dev".into()).unwrap();
        assert_eq!(program, Path::new(TURBO));

        let bin = dir.path().join("node_modules/.bin").join(TURBO);
        write_executable(&bin, b"#!/usr/bin/env node");
        let (program, _, _) = workspace.command("web", "dev".into()).unwrap();
        assert_eq!(program, bin);
    }

    #[cfg(windows)]
    #[test]
    fn rejects_command_shell_overrides_on_windows() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("turbo.json"), "{}").unwrap();
        let workspace = TurboWorkspace::new(dir.path());
        let (program, _, _) = workspace
            .clone()
            .executable("custom")
            .command("web", "dev".into())
            .unwrap();
        assert_eq!(program, Path::new("custom.exe"));
        assert!(workspace
            .executable("turbo.cmd")
            .command("web", "dev".into())
            .is_err());
    }
}
