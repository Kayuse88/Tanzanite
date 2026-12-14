//! Run scripts and executables in a Yarn project with a Tanzanite Host.
//! Install the project's dependencies with Yarn before starting the Host.
//!
//! ```no_run
//! use tanzanite::ResourceBuilder;
//! use tanzanite_yarn::{YarnAppExt, YarnWorkspace};
//!
//! let mut app = ResourceBuilder::new();
//! let web = YarnWorkspace::new("../frontend").package("@acme/web");
//! app.add_yarn_script("web", web, "dev")?.listen_tcp("http", "PORT");
//! app.add_yarn_exec("check", "../frontend", "tsc")?.arg("--noEmit").run_to_completion();
//! # Ok::<(), anyhow::Error>(())
//! ```

#[cfg(any(windows, test))]
use std::path::Path;
use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use tanzanite::{Process, Resource, ResourceBuilder};

/// A Yarn project and an optional workspace package name.
#[derive(Clone, Debug)]
pub struct YarnWorkspace {
    root: PathBuf,
    package: Option<String>,
    executable: PathBuf,
}

impl YarnWorkspace {
    /// Supply the directory containing `package.json`. Relative paths start
    /// at the Host's working directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            package: None,
            executable: "yarn".into(),
        }
    }

    /// Run the command in the workspace with this exact package name.
    pub fn package(mut self, name: impl Into<String>) -> Self {
        self.package = Some(name.into());
        self
    }

    /// Choose a Yarn executable or a Yarn CLI file such as
    /// `.yarn/releases/yarn-4.10.3.cjs`. Node launches JavaScript CLI files.
    /// Relative file paths start at the project root.
    pub fn executable(mut self, executable: impl Into<PathBuf>) -> Self {
        self.executable = executable.into();
        self
    }

    fn register<'a>(
        self,
        builder: &'a mut ResourceBuilder,
        name: String,
        verb: &str,
        target: String,
    ) -> Result<Resource<'a, Process>> {
        ensure!(
            !name.trim().is_empty(),
            "Yarn resource name cannot be empty"
        );
        ensure!(
            !target.trim().is_empty() && !target.contains('\0'),
            "invalid Yarn {verb} target for '{name}': {target:?}"
        );
        if verb == "exec" {
            // Yarn Classic spawns this argument directly. Yarn Modern parses it
            // as a portable-shell command. Only pass a literal command word.
            ensure!(
                target.chars().all(|c| c.is_alphanumeric() || "-_./:+@".contains(c)),
                "Yarn exec for '{name}' requires an executable name without spaces or shell syntax: {target:?}"
            );
        }
        if let Some(package) = &self.package {
            ensure!(
                !package.trim().is_empty() && !package.contains('\0'),
                "invalid Yarn workspace package for '{name}': {package:?}"
            );
        }
        ensure!(
            !self.root.as_os_str().is_empty(),
            "empty Yarn project directory for '{name}'"
        );
        let root = tanzanite::host_path(self.root)
            .with_context(|| format!("resolve Yarn project directory for '{name}'"))?;
        ensure!(
            root.join("package.json").is_file(),
            "Yarn project for '{name}' must contain a package.json file: {}",
            root.display()
        );
        let executable = self.executable;
        #[cfg(windows)]
        let executable = if executable == Path::new("yarn") {
            windows_yarn(&root, &std::env::var_os("PATH").unwrap_or_default())?
        } else {
            executable
        };
        ensure!(
            !executable.as_os_str().is_empty(),
            "empty Yarn executable for '{name}'"
        );
        let mut resource = if executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("cjs"))
        {
            let path = root.join(executable);
            let script = path.to_str().with_context(|| {
                format!(
                    "Yarn CLI path for '{name}' must be UTF-8: {}",
                    path.display()
                )
            })?;
            let mut process =
                builder.add_process(name, if cfg!(windows) { "node.exe" } else { "node" });
            process.arg("--").arg(script);
            process
        } else {
            #[cfg(windows)]
            let executable = match executable.extension() {
                None => executable.with_extension("exe"),
                Some(ext) if ext.eq_ignore_ascii_case("exe") => executable,
                _ => anyhow::bail!(
                    "supply a native .exe or a .js/.cjs Yarn CLI for '{name}': {}",
                    executable.display()
                ),
            };
            builder.add_process(name, executable)
        };
        resource.cwd(root);
        // Classic consumes one separator in each Yarn invocation. Keep flags
        // for the workload intact across both the workspace and inner command.
        if let Some(package) = self.package {
            resource.arg("workspace").arg("--").arg(package);
        }
        resource.arg(verb).arg("--").arg(target);
        Ok(resource)
    }
}

#[cfg(any(windows, test))]
fn windows_yarn(root: &Path, path: &std::ffi::OsStr) -> Result<PathBuf> {
    for dir in std::env::split_paths(path) {
        let dir = root.join(dir);
        let native = dir.join("yarn.exe");
        if native.is_file() {
            return Ok(native);
        }
        let shim = dir.join("yarn.cmd");
        if shim.is_file() {
            return yarn_shim_script(&shim).with_context(|| format!(
                "locate the Yarn CLI behind {} or supply its .js/.cjs path with YarnWorkspace::executable",
                shim.display()
            ));
        }
    }
    Ok("yarn.exe".into())
}

#[cfg(any(windows, test))]
fn yarn_shim_script(shim: &Path) -> Option<PathBuf> {
    // npm, Corepack and Yarn Classic distribute JavaScript entry points beside
    // their Windows shims. Use the entry referenced by the installed shim.
    let contents = std::fs::read_to_string(shim)
        .ok()?
        .replace('\\', "/")
        .to_ascii_lowercase();
    let dir = shim.parent()?;
    for relative in [
        "node_modules/corepack/dist/yarn.js",
        "node_modules/yarn/bin/yarn.js",
        "../corepack/dist/yarn.js",
        "../yarn/bin/yarn.js",
        "../dist/yarn.js",
        "yarn.js",
    ] {
        let file = dir.join(relative);
        if ["%~dp0", "%dp0%"]
            .iter()
            .any(|prefix| contents.contains(&format!("{prefix}/{relative}\"")))
            && file.is_file()
        {
            return Some(file);
        }
    }
    None
}

impl<P: Into<PathBuf>> From<P> for YarnWorkspace {
    fn from(root: P) -> Self {
        Self::new(root)
    }
}

/// Import this trait to add Yarn workloads to a [ResourceBuilder].
pub trait YarnAppExt {
    /// Run a package script with `yarn run`. Append script arguments with `.arg()`.
    fn add_yarn_script(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<YarnWorkspace>,
        script: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;

    /// Run an executable such as `tsc` with `yarn exec` in the package
    /// environment. Supply a command name or forward-slash path composed of
    /// letters, digits and `-_./:+@`. Use `.arg()` for individual arguments,
    /// including values with spaces. Put shell expressions in a package script.
    fn add_yarn_exec(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<YarnWorkspace>,
        command: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;
}

impl YarnAppExt for ResourceBuilder {
    fn add_yarn_script(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<YarnWorkspace>,
        script: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        workspace
            .into()
            .register(self, name.into(), "run", script.into())
    }

    fn add_yarn_exec(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<YarnWorkspace>,
        command: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        workspace
            .into()
            .register(self, name.into(), "exec", command.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tanzanite::ResourceKindSpec;

    fn project() -> tempfile::TempDir {
        let dir = tempfile::Builder::new()
            .prefix("yarn root ")
            .tempdir()
            .unwrap();
        fs::write(dir.path().join("package.json"), "{}").unwrap();
        dir
    }

    #[test]
    fn named_workspace_and_script_arguments_are_forwarded_separately() {
        let dir = project();
        let workspace = YarnWorkspace::new(dir.path())
            .package("@scope/web")
            .executable("tools/custom yarn.exe");
        let mut host = ResourceBuilder::new();
        host.add_yarn_script("web", workspace, "--dev server")
            .unwrap()
            .arg("--version")
            .arg("--")
            .arg("two words")
            .listen_tcp("http", "PORT");
        host.validate().unwrap();
        let resource = &host.model().resources[0];
        let ResourceKindSpec::Process { program, args, cwd } = &resource.kind else {
            panic!("expected a process");
        };
        assert_eq!(program, Path::new("tools/custom yarn.exe"));
        assert_eq!(cwd.as_deref(), Some(dir.path()));
        assert_eq!(
            args,
            &[
                "workspace",
                "--",
                "@scope/web",
                "run",
                "--",
                "--dev server",
                "--version",
                "--",
                "two words"
            ]
        );
        assert_eq!(resource.endpoints[0].name, "http");
    }

    #[test]
    fn project_exec_uses_yarn_without_a_workspace_selector() {
        let dir = project();
        let mut host = ResourceBuilder::new();
        let workspace = YarnWorkspace::from(dir.path());
        #[cfg(windows)]
        let workspace = workspace.executable("yarn.exe");
        host.add_yarn_exec("worker", workspace, "tsc")
            .unwrap()
            .arg("--pretty")
            .arg("two words");
        let ResourceKindSpec::Process { program, args, cwd } = &host.model().resources[0].kind
        else {
            panic!("expected a process");
        };
        assert_eq!(cwd.as_deref(), Some(dir.path()));
        assert_eq!(
            program,
            Path::new(if cfg!(windows) { "yarn.exe" } else { "yarn" })
        );
        assert_eq!(args, &["exec", "--", "tsc", "--pretty", "two words"]);
    }

    #[test]
    fn node_launches_a_project_relative_yarn_cli_as_a_single_argument() {
        let dir = project();
        let cli = Path::new("tools/yarn cli.cjs");
        let workspace = YarnWorkspace::new(dir.path()).executable(cli);
        let mut host = ResourceBuilder::new();
        host.add_yarn_exec("tool", workspace, "./tools/check")
            .unwrap()
            .arg("$HOME");
        let ResourceKindSpec::Process { program, args, .. } = &host.model().resources[0].kind
        else {
            panic!("expected a process");
        };
        assert_eq!(
            program,
            Path::new(if cfg!(windows) { "node.exe" } else { "node" })
        );
        assert_eq!(
            args,
            &[
                "--",
                dir.path().join(cli).to_str().unwrap(),
                "exec",
                "--",
                "./tools/check",
                "$HOME"
            ]
        );
    }

    #[test]
    fn invalid_inputs_leave_the_host_unmodified() {
        let dir = project();
        let mut host = ResourceBuilder::new();
        assert!(host
            .add_yarn_exec("tool", dir.path(), "echo && exit")
            .is_err());
        assert!(host.add_yarn_exec("tool", dir.path(), "tool\0").is_err());
        assert!(host.add_yarn_script("web", dir.path(), " ").is_err());
        assert!(host.add_yarn_script("", dir.path(), "dev").is_err());
        assert!(host.add_yarn_script("web", "", "dev").is_err());
        assert!(host
            .add_yarn_script("web", dir.path().join("missing"), "dev")
            .is_err());
        assert!(host
            .add_yarn_script("web", YarnWorkspace::new(dir.path()).package(" "), "dev")
            .is_err());
        assert!(host
            .add_yarn_script("web", YarnWorkspace::new(dir.path()).executable(""), "dev")
            .is_err());
        assert!(host.model().resources.is_empty());
    }

    #[test]
    fn windows_shims_resolve_to_the_cli_they_reference() {
        let dir = project();
        let shim = dir.path().join("yarn.cmd");
        for entry in [
            "node_modules/corepack/dist/yarn.js",
            "node_modules/yarn/bin/yarn.js",
            "yarn.js",
        ] {
            let file = dir.path().join(entry);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "").unwrap();
            let windows_path = entry.replace('/', "\\");
            fs::write(&shim, format!(r#"node "%~dp0\{windows_path}" %*"#)).unwrap();
            assert_eq!(
                windows_yarn(dir.path(), dir.path().as_os_str()).unwrap(),
                file
            );
        }
        fs::write(&shim, r#"node "%~dp0\other\yarn.js" %*"#).unwrap();
        assert!(windows_yarn(dir.path(), dir.path().as_os_str()).is_err());
    }
}
