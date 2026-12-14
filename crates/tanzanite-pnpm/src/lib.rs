//! Run package scripts and commands in a pnpm workspace with a Tanzanite Host.
//! Install dependencies once at the workspace root with `pnpm install --frozen-lockfile`.
//! Processes registered here skip pnpm's per-command dependency check and automatic
//! installation. Run the root install again after changing workspace dependencies.
//!
//! ```no_run
//! use tanzanite::ResourceBuilder;
//! use tanzanite_pnpm::{PnpmAppExt, PnpmWorkspace};
//!
//! let mut app = ResourceBuilder::new();
//! let api = PnpmWorkspace::new("../workspace").filter("@acme/api");
//! app.add_pnpm_script("api", api, "dev")?.listen_tcp("http", "PORT");
//! app.add_pnpm_exec("jobs", "../workspace", "jobs")?.arg("--watch");
//! # Ok::<(), anyhow::Error>(())
//! ```

use std::fs;
use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use tanzanite::{Process, Resource, ResourceBuilder};

/// Select a workspace and, optionally, the packages in which pnpm runs a command.
#[derive(Clone, Debug)]
pub struct PnpmWorkspace {
    root: PathBuf,
    filters: Vec<String>,
    executable: PathBuf,
}

impl PnpmWorkspace {
    /// The root must contain `pnpm-workspace.yaml`. Relative paths start at the
    /// Host's working directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            filters: Vec::new(),
            executable: "pnpm".into(),
        }
    }

    /// Add a pnpm package selector. Supply the selector as a literal argument
    /// (e.g. `"@acme/*"` or `"!@acme/docs"`) without shell quoting.
    pub fn filter(mut self, selector: impl Into<String>) -> Self {
        self.filters.push(selector.into());
        self
    }

    /// Use an executable on PATH or a path relative to the workspace root.
    /// Windows requires a native `.exe`; a `pnpm.cmd` shim requires a shell.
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
            "pnpm resource name cannot be empty"
        );
        ensure!(
            !target.trim().is_empty(),
            "empty pnpm {verb} target for '{name}'"
        );
        ensure!(
            !target.contains('\0'),
            "pnpm {verb} target for '{name}' contains a NUL character"
        );
        ensure!(
            !self.root.as_os_str().is_empty(),
            "empty pnpm workspace root for '{name}'"
        );
        for filter in &self.filters {
            ensure!(!filter.trim().is_empty(), "empty pnpm filter for '{name}'");
            ensure!(
                !filter.contains('\0'),
                "pnpm filter for '{name}' contains a NUL character"
            );
        }
        ensure!(
            !self.executable.as_os_str().is_empty(),
            "empty pnpm executable for '{name}'"
        );
        let root = tanzanite::host_path(&self.root).with_context(|| {
            format!(
                "resolve pnpm workspace for '{name}': {}",
                self.root.display()
            )
        })?;
        let manifest = root.join("pnpm-workspace.yaml");
        let metadata = fs::metadata(&manifest).with_context(|| {
            format!(
                "locate pnpm workspace manifest for '{name}': {}",
                manifest.display()
            )
        })?;
        ensure!(
            metadata.is_file(),
            "pnpm workspace manifest for '{name}' is not a file: {}",
            manifest.display()
        );

        let executable = self.executable;
        #[cfg(windows)]
        let executable = match executable.extension() {
            None => executable.with_extension("exe"),
            Some(ext) if ext.eq_ignore_ascii_case("exe") => executable,
            _ => anyhow::bail!("pnpm for '{name}' requires a native Windows .exe (e.g. pnpm.exe); cannot launch {}", executable.display()),
        };
        let mut resource = builder.add_process(name, executable);
        // Package scripts can launch another pnpm. Carry the setting into that process too.
        resource
            .cwd(root)
            .env("pnpm_config_verify_deps_before_run", "false");
        // On Unix an inherited uppercase setting can coexist and take precedence.
        #[cfg(unix)]
        resource.env("PNPM_CONFIG_VERIFY_DEPS_BEFORE_RUN", "false");
        if !self.filters.is_empty() {
            for filter in self.filters {
                resource.arg(format!("--filter={filter}"));
            }
            resource.arg("--fail-if-no-match");
        }
        resource.arg(verb);
        if target.starts_with('-') {
            resource.arg("--");
        }
        resource.arg(target);
        Ok(resource)
    }
}

impl<P: Into<PathBuf>> From<P> for PnpmWorkspace {
    fn from(root: P) -> Self {
        Self::new(root)
    }
}

/// Import this trait to add pnpm workloads to a [ResourceBuilder].
pub trait PnpmAppExt {
    /// Run a package script. With no filters pnpm runs in the workspace root.
    /// Append individual script arguments with `.arg()`.
    fn add_pnpm_script(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<PnpmWorkspace>,
        script: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;

    /// Run a command using `pnpm exec`, which adds local dependency binaries
    /// to PATH. Append individual command arguments with `.arg()`.
    fn add_pnpm_exec(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<PnpmWorkspace>,
        command: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;
}

impl PnpmAppExt for ResourceBuilder {
    fn add_pnpm_script(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<PnpmWorkspace>,
        script: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        workspace
            .into()
            .register(self, name.into(), "run", script.into())
    }

    fn add_pnpm_exec(
        &mut self,
        name: impl Into<String>,
        workspace: impl Into<PnpmWorkspace>,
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
    use std::path::Path;
    use tanzanite::{EnvValue, ResourceKindSpec};

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::Builder::new()
            .prefix("pnpm root ")
            .tempdir()
            .unwrap();
        fs::write(dir.path().join("pnpm-workspace.yaml"), "packages: []\n").unwrap();
        dir
    }

    #[test]
    fn script_preserves_filter_order_and_literal_user_arguments() {
        let root = workspace();
        let mut host = ResourceBuilder::new();
        host.add_pnpm_script(
            "web",
            PnpmWorkspace::new(root.path())
                .filter("@acme/*...")
                .filter("!./apps/old web"),
            "start dev",
        )
        .unwrap()
        .arg("--port")
        .arg("two words")
        .listen_tcp("http", "PORT");
        host.validate().unwrap();
        let resource = &host.model().resources[0];
        let ResourceKindSpec::Process { program, args, cwd } = &resource.kind else {
            panic!("expected a process")
        };
        assert_eq!(
            program,
            Path::new(if cfg!(windows) { "pnpm.exe" } else { "pnpm" })
        );
        assert_eq!(cwd.as_deref(), Some(root.path()));
        assert_eq!(
            args,
            &[
                "--filter=@acme/*...",
                "--filter=!./apps/old web",
                "--fail-if-no-match",
                "run",
                "start dev",
                "--port",
                "two words"
            ]
        );
        assert!(matches!(
            resource.env.get("pnpm_config_verify_deps_before_run"),
            Some(EnvValue::Literal(value)) if value == "false"
        ));
        assert_eq!(resource.endpoints[0].name, "http");
    }

    #[test]
    fn exec_uses_workspace_binary_search_and_preserves_command_flags() {
        let root = workspace();
        let mut host = ResourceBuilder::new();
        host.add_pnpm_exec(
            "worker",
            PnpmWorkspace::new(root.path()).executable("tools/custom pnpm.exe"),
            "my-command",
        )
        .unwrap()
        .arg("--filter")
        .arg("*.rs");
        let ResourceKindSpec::Process { program, args, cwd } = &host.model().resources[0].kind
        else {
            panic!("expected a process")
        };
        assert_eq!(program, Path::new("tools/custom pnpm.exe"));
        assert_eq!(cwd.as_deref(), Some(root.path()));
        assert_eq!(args, &["exec", "my-command", "--filter", "*.rs"]);
    }

    #[test]
    fn path_shorthand_and_script_name_beginning_with_a_dash() {
        let root = workspace();
        let mut host = ResourceBuilder::new();
        host.add_pnpm_script("worker", root.path(), "--help")
            .unwrap()
            .arg("--quiet");
        let ResourceKindSpec::Process { args, .. } = &host.model().resources[0].kind else {
            panic!("expected a process")
        };
        assert_eq!(args, &["run", "--", "--help", "--quiet"]);
    }

    #[test]
    fn rejects_nul_in_command_targets_and_filters_before_registration() {
        let root = workspace();
        let mut host = ResourceBuilder::new();
        let err = host
            .add_pnpm_exec("web", root.path(), "tool\0arg")
            .err()
            .unwrap();
        assert!(err.to_string().contains("target for 'web' contains a NUL"));
        let err = host
            .add_pnpm_script(
                "web",
                PnpmWorkspace::new(root.path()).filter("app\0dev"),
                "dev",
            )
            .err()
            .unwrap();
        assert!(err.to_string().contains("filter for 'web' contains a NUL"));
        assert!(host.model().resources.is_empty());
    }

    #[test]
    fn requires_the_manifest_at_the_supplied_root_and_nonempty_fields() {
        let root = workspace();
        let sub = root.path().join("sub");
        fs::create_dir(&sub).unwrap();
        let mut host = ResourceBuilder::new();
        let missing = host.add_pnpm_script("web", &sub, "dev").err().unwrap();
        assert!(missing.to_string().contains("pnpm-workspace.yaml"));
        fs::create_dir(sub.join("pnpm-workspace.yaml")).unwrap();
        assert!(host.add_pnpm_script("web", &sub, "dev").is_err());
        assert!(host.add_pnpm_script("web", "", "dev").is_err());
        assert!(host.add_pnpm_script(" ", root.path(), "dev").is_err());
        assert!(host.add_pnpm_script("web", root.path(), "").is_err());
        assert!(host.add_pnpm_exec("web", root.path(), " ").is_err());
        assert!(host
            .add_pnpm_exec("web", PnpmWorkspace::new(root.path()).filter(" "), "worker")
            .is_err());
        assert!(host
            .add_pnpm_exec(
                "web",
                PnpmWorkspace::new(root.path()).executable(""),
                "worker"
            )
            .is_err());
        assert!(host.model().resources.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn rejects_shell_shims() {
        let root = workspace();
        let mut host = ResourceBuilder::new();
        let err = host
            .add_pnpm_exec(
                "web",
                PnpmWorkspace::new(root.path()).executable("pnpm.CMD"),
                "tool",
            )
            .err()
            .unwrap();
        assert!(err.to_string().contains("native Windows .exe"));
        assert!(host.model().resources.is_empty());
    }
}
