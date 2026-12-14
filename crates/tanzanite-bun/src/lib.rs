//! Register Bun package scripts and installed executables with a Tanzanite Host.
//!
//! ```no_run
//! use tanzanite::ResourceBuilder;
//! use tanzanite_bun::{BunAppExt, BunWorkspace};
//!
//! let mut app = ResourceBuilder::new();
//! let web = BunWorkspace::new("../workspace").filter("@acme/web");
//! app.add_bun_script("web", web, "dev")?.listen_tcp("http", "PORT");
//! app.add_bun_exec("lint", "../workspace/packages/web", "eslint")?
//!     .arg(".").run_to_completion();
//! # Ok::<(), anyhow::Error>(())
//! ```

use std::fs;
use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use tanzanite::{Process, Resource, ResourceBuilder};

/// The package directory and optional workspace selectors for a Bun command.
#[derive(Clone, Debug)]
pub struct BunWorkspace {
    root: PathBuf,
    filters: Vec<String>,
    executable: PathBuf,
}

impl BunWorkspace {
    /// Use the directory containing `package.json`. Relative paths start at
    /// the Host's working directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            filters: Vec::new(),
            executable: "bun".into(),
        }
    }

    /// Add a literal Bun workspace pattern for `add_bun_script`.
    pub fn filter(mut self, selector: impl Into<String>) -> Self {
        self.filters.push(selector.into());
        self
    }

    /// Use a Bun executable on PATH or a path relative to the package directory.
    pub fn executable(mut self, executable: impl Into<PathBuf>) -> Self {
        self.executable = executable.into();
        self
    }

    fn process<'a>(
        &self,
        builder: &'a mut ResourceBuilder,
        name: String,
        target: &str,
    ) -> Result<Resource<'a, Process>> {
        ensure!(!name.trim().is_empty(), "Bun resource name cannot be empty");
        ensure!(!target.trim().is_empty(), "empty Bun target for '{name}'");
        ensure!(
            !target.contains('\0'),
            "Bun target for '{name}' contains a NUL character"
        );
        ensure!(
            !self.root.as_os_str().is_empty(),
            "empty Bun package directory for '{name}'"
        );
        let root = tanzanite::host_path(&self.root).with_context(|| {
            format!(
                "resolve Bun package directory for '{name}': {}",
                self.root.display()
            )
        })?;
        let manifest = root.join("package.json");
        let metadata = fs::metadata(&manifest).with_context(|| {
            format!(
                "locate Bun package manifest for '{name}': {}",
                manifest.display()
            )
        })?;
        ensure!(
            metadata.is_file(),
            "Bun package manifest for '{name}' is not a file: {}",
            manifest.display()
        );
        let executable = &self.executable;
        ensure!(
            !executable.as_os_str().is_empty(),
            "empty Bun executable for '{name}'"
        );
        ensure!(
            !executable.as_os_str().as_encoded_bytes().contains(&0),
            "Bun executable for '{name}' contains a NUL character"
        );
        #[cfg(windows)]
        let executable = match executable.extension() {
            None => executable.with_extension("exe"),
            Some(ext) if ext.eq_ignore_ascii_case("exe") => executable.clone(),
            _ => anyhow::bail!(
                "Bun for '{name}' requires a native Windows .exe: {}",
                executable.display()
            ),
        };
        let mut process = builder.add_process(name, executable);
        process.cwd(root);
        Ok(process)
    }
}

impl<P: Into<PathBuf>> From<P> for BunWorkspace {
    fn from(root: P) -> Self {
        Self::new(root)
    }
}

/// Import this trait to add Bun workloads to a [ResourceBuilder].
pub trait BunAppExt {
    /// Run a script with `bun run` in the package directory or in the workspaces
    /// selected by `filter`. Append script arguments with `.arg()`.
    fn add_bun_script(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<BunWorkspace>,
        script: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;

    /// Run an installed binary with `bun x --no-install`. Select the package
    /// by its directory and append command arguments with `.arg()`.
    fn add_bun_exec(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<BunWorkspace>,
        command: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;
}

impl BunAppExt for ResourceBuilder {
    fn add_bun_script(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<BunWorkspace>,
        script: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        let name = name.into();
        let workspace = workspace.into();
        let script = script.into();
        for selector in &workspace.filters {
            ensure!(!selector.trim().is_empty(), "empty Bun filter for '{name}'");
            ensure!(
                !selector.contains('\0'),
                "Bun filter for '{name}' contains a NUL character"
            );
        }
        let mut process = workspace.process(self, name, &script)?;
        process.arg("run").arg("--no-install");
        for selector in workspace.filters {
            process.arg(format!("--filter={selector}"));
        }
        if script.starts_with('-') {
            process.arg("--");
        }
        process.arg(script);
        Ok(process)
    }

    fn add_bun_exec(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<BunWorkspace>,
        command: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        let name = name.into();
        let workspace = workspace.into();
        let command = command.into();
        ensure!(
            workspace.filters.is_empty(),
            "bun x for '{name}' requires a package directory without workspace filters"
        );
        ensure!(
            !command.starts_with('-'),
            "bun x command for '{name}' cannot start with '-'"
        );
        let mut process = workspace.process(self, name, &command)?;
        process.arg("x").arg("--no-install").arg(command);
        Ok(process)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tanzanite::ResourceKindSpec;

    fn package() -> tempfile::TempDir {
        let root = tempfile::Builder::new()
            .prefix("bun project ")
            .tempdir()
            .unwrap();
        fs::write(root.path().join("package.json"), "{}").unwrap();
        root
    }

    #[test]
    fn script_registers_a_process_with_literal_filters_and_arguments() {
        let root = package();
        let mut app = ResourceBuilder::new();
        let packages = BunWorkspace::new(root.path())
            .filter("@acme/*")
            .filter("!./old api");
        app.add_bun_script("api", packages, "--serve dev")
            .unwrap()
            .arg("two words")
            .arg("--port")
            .listen_tcp("http", "PORT");
        app.validate().unwrap();
        let spec = &app.model().resources[0];
        let ResourceKindSpec::Process { program, args, cwd } = &spec.kind else {
            panic!("expected a process")
        };
        assert_eq!(
            program,
            Path::new(if cfg!(windows) { "bun.exe" } else { "bun" })
        );
        assert_eq!(cwd.as_deref(), Some(root.path()));
        assert_eq!(
            args,
            &[
                "run",
                "--no-install",
                "--filter=@acme/*",
                "--filter=!./old api",
                "--",
                "--serve dev",
                "two words",
                "--port"
            ]
        );
        assert_eq!(spec.endpoints[0].name, "http");
    }

    #[test]
    fn exec_runs_an_installed_binary_in_the_package_directory() {
        let root = package();
        let mut app = ResourceBuilder::new();
        let project = BunWorkspace::new(root.path()).executable("tools/custom bun.exe");
        app.add_bun_exec("lint", project, "eslint")
            .unwrap()
            .arg("--ext")
            .arg(".js,.ts");
        let ResourceKindSpec::Process { program, args, cwd } = &app.model().resources[0].kind
        else {
            panic!("expected a process")
        };
        assert_eq!(program, Path::new("tools/custom bun.exe"));
        assert_eq!(cwd.as_deref(), Some(root.path()));
        assert_eq!(args, &["x", "--no-install", "eslint", "--ext", ".js,.ts"]);
    }

    #[test]
    fn rejects_invalid_inputs_before_registering_a_process() {
        let root = package();
        let mut app = ResourceBuilder::new();
        let workspace = BunWorkspace::new(root.path());
        assert!(app
            .add_bun_exec("worker", workspace.clone().filter("api"), "tool")
            .is_err());
        assert!(app.add_bun_exec("worker", root.path(), "--help").is_err());
        assert!(app
            .add_bun_script("web", workspace.clone().filter("bad\0filter"), "dev")
            .is_err());
        assert!(app
            .add_bun_script("web", workspace.clone().filter(" "), "dev")
            .is_err());
        assert!(app
            .add_bun_script("web", workspace.executable(""), "dev")
            .is_err());
        assert!(app.add_bun_script(" ", root.path(), "dev").is_err());
        assert!(app
            .add_bun_script("web", root.path(), "dev\0script")
            .is_err());
        assert!(app.add_bun_exec("worker", root.path(), " ").is_err());
        assert!(app.add_bun_script("web", "", "dev").is_err());
        let child = root.path().join("child");
        fs::create_dir(&child).unwrap();
        let error = app.add_bun_script("web", &child, "dev").err().unwrap();
        assert!(error.to_string().contains("package.json"));
        fs::create_dir(child.join("package.json")).unwrap();
        assert!(app.add_bun_script("web", &child, "dev").is_err());
        assert!(app.model().resources.is_empty());
    }
}
