//! Register Python scripts and modules with a Tanzanite Host.
//!
//! Each process runs unbuffered in the project directory. Tanzanite first uses
//! an explicit interpreter, then the interpreter under the project's `.venv`,
//! then `python3` from PATH (`python.exe` on Windows). An explicit path must
//! name an executable file. If `.venv` exists, its interpreter must be usable.
//!
//! ```no_run
//! use tanzanite::ResourceBuilder;
//! use tanzanite_python::{PythonAppExt, PythonProject};
//!
//! # fn main() -> anyhow::Result<()> {
//! let mut app = ResourceBuilder::new();
//! app.add_python_app("api", "../api", "server.py")?
//!     .listen_tcp("http", "PORT");
//! let worker = PythonProject::new("../jobs").interpreter("env/bin/python");
//! app.add_python_module("worker", worker, "jobs.worker")?.arg("--verbose");
//! # Ok(())
//! # }
//! ```

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use tanzanite::{Process, Resource, ResourceBuilder};

const SYSTEM_PYTHON: &str = if cfg!(windows) {
    "python.exe"
} else {
    "python3"
};
const VENV_PYTHON: &str = if cfg!(windows) {
    "Scripts/python.exe"
} else {
    "bin/python"
};

/// A Python project directory and optional interpreter override.
pub struct PythonProject {
    directory: PathBuf,
    interpreter: Option<PathBuf>,
}

impl PythonProject {
    /// Relative directories are resolved from the Host's working directory.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            interpreter: None,
        }
    }

    /// Use this executable. Relative interpreter paths start at the project directory.
    pub fn interpreter(mut self, path: impl Into<PathBuf>) -> Self {
        self.interpreter = Some(path.into());
        self
    }

    fn resolve(self, name: &str) -> Result<(PathBuf, PathBuf)> {
        ensure!(
            !name.trim().is_empty(),
            "Python resource name cannot be empty"
        );
        ensure!(
            !self.directory.as_os_str().is_empty(),
            "empty project directory for '{name}'"
        );
        let directory = tanzanite::host_path(&self.directory).with_context(|| {
            format!(
                "resolve Python project directory for '{name}': {}",
                self.directory.display()
            )
        })?;
        let metadata = fs::metadata(&directory).with_context(|| {
            format!(
                "locate Python project directory for '{name}': {}",
                directory.display()
            )
        })?;
        ensure!(
            metadata.is_dir(),
            "project path for '{name}' is not a directory: {}",
            directory.display()
        );

        let python = if let Some(path) = self.interpreter {
            ensure!(
                !path.as_os_str().is_empty(),
                "empty interpreter path for '{name}'"
            );
            directory.join(path)
        } else {
            let venv = directory.join(".venv");
            // A broken .venv symlink is still an explicitly present environment.
            match fs::symlink_metadata(&venv) {
                Ok(_) => venv.join(VENV_PYTHON),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    return Ok((directory, SYSTEM_PYTHON.into()))
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "inspect virtual environment for '{name}': {}",
                            venv.display()
                        )
                    })
                }
            }
        };
        let metadata = fs::metadata(&python).with_context(|| {
            format!(
                "locate Python interpreter for '{name}': {}",
                python.display()
            )
        })?;
        ensure!(
            metadata.is_file(),
            "interpreter for '{name}' is not a file: {}",
            python.display()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o111 != 0,
                "interpreter for '{name}' is not executable: {}",
                python.display()
            );
        }
        // The invoked path allows Python to discover pyvenv.cfg beside a venv
        // launcher. Canonicalizing the symlink would select the base interpreter.
        Ok((directory, python))
    }
}

impl<P: Into<PathBuf>> From<P> for PythonProject {
    fn from(directory: P) -> Self {
        Self::new(directory)
    }
}

/// Import this trait to add Python workloads to a [ResourceBuilder].
pub trait PythonAppExt {
    /// Run a script file. Relative script paths start at the project directory.
    fn add_python_app(
        &mut self,
        name: impl Into<String>,
        project: impl Into<PythonProject>,
        script: impl AsRef<Path>,
    ) -> Result<Resource<'_, Process>>;

    /// Run an importable module with `python -m`. Python resolves the module at
    /// launch, including modules installed in the selected environment.
    fn add_python_module(
        &mut self,
        name: impl Into<String>,
        project: impl Into<PythonProject>,
        module: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;
}

impl PythonAppExt for ResourceBuilder {
    fn add_python_app(
        &mut self,
        name: impl Into<String>,
        project: impl Into<PythonProject>,
        script: impl AsRef<Path>,
    ) -> Result<Resource<'_, Process>> {
        let name = name.into();
        let (directory, python) = project.into().resolve(&name)?;
        let file = directory.join(script.as_ref());
        let metadata = fs::metadata(&file)
            .with_context(|| format!("locate Python script for '{name}': {}", file.display()))?;
        ensure!(
            metadata.is_file(),
            "script for '{name}' is not a file: {}",
            file.display()
        );
        let argument = file.to_str().with_context(|| {
            format!(
                "Python script path for '{name}' must be UTF-8: {}",
                file.display()
            )
        })?;
        let mut process = self.add_process(name, python);
        process.cwd(directory).arg("-u").arg("--").arg(argument);
        Ok(process)
    }

    fn add_python_module(
        &mut self,
        name: impl Into<String>,
        project: impl Into<PythonProject>,
        module: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        let name = name.into();
        let (directory, python) = project.into().resolve(&name)?;
        let module = module.into();
        ensure!(
            !module.trim().is_empty()
                && !module.contains(['/', '\\', '\0'])
                && module.split('.').all(|component| !component.is_empty()),
            "expected an absolute Python module name for '{name}', got {module:?}"
        );
        let mut process = self.add_process(name, python);
        process.cwd(directory).arg("-u").arg("-m").arg(module);
        Ok(process)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tanzanite::ResourceKindSpec;

    // Model tests only need an executable file; keep a venv-style symlink where supported.
    fn make_interpreter(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let executable = std::env::current_exe().unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(executable, path).unwrap();
        #[cfg(windows)]
        fs::copy(executable, path).unwrap();
    }

    #[test]
    fn script_without_a_venv_uses_path_and_keeps_arguments_separate() {
        let project = tempfile::Builder::new()
            .prefix("python project ")
            .tempdir()
            .unwrap();
        let script = project.path().join("my server.py");
        fs::write(&script, "").unwrap();
        let mut app = ResourceBuilder::new();
        app.add_python_app("api", project.path(), "my server.py")
            .unwrap()
            .arg("two words")
            .listen_tcp("http", "PORT");
        app.validate().unwrap();
        let spec = &app.model().resources[0];
        let ResourceKindSpec::Process { program, cwd, args } = &spec.kind else {
            panic!("expected a process")
        };
        let expected = if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        };
        assert_eq!(program, Path::new(expected));
        assert_eq!(cwd.as_deref(), Some(project.path()));
        assert_eq!(args, &["-u", "--", script.to_str().unwrap(), "two words"]);
        assert_eq!(spec.endpoints[0].name, "http");
    }

    #[test]
    fn installed_modules_use_the_project_venv_invocation_path() {
        let project = tempfile::tempdir().unwrap();
        let local = if cfg!(windows) {
            ".venv/Scripts/python.exe"
        } else {
            ".venv/bin/python"
        };
        let venv_python = project.path().join(local);
        make_interpreter(&venv_python);
        let mut app = ResourceBuilder::new();
        let unicode_module = "installed_pkg.\u{c791}\u{c5c5}-worker";
        app.add_python_module("worker", project.path(), unicode_module)
            .unwrap()
            .arg("--queue");
        let ResourceKindSpec::Process { program, cwd, args } = &app.model().resources[0].kind
        else {
            panic!("expected a process")
        };
        assert_eq!(program, &venv_python);
        assert_eq!(cwd.as_deref(), Some(project.path()));
        assert_eq!(args, &["-u", "-m", unicode_module, "--queue"]);
    }

    #[test]
    fn explicit_interpreter_wins_and_never_falls_back() {
        let project = tempfile::tempdir().unwrap();
        let interpreter = project.path().join("custom env").join(SYSTEM_PYTHON);
        make_interpreter(&interpreter);
        make_interpreter(&project.path().join(".venv").join(VENV_PYTHON));
        for input in [
            interpreter.clone(),
            Path::new("custom env").join(SYSTEM_PYTHON),
        ] {
            let mut app = ResourceBuilder::new();
            let config = PythonProject::new(project.path()).interpreter(input);
            app.add_python_module("worker", config, "worker").unwrap();
            let ResourceKindSpec::Process { program, .. } = &app.model().resources[0].kind else {
                panic!("expected a process")
            };
            assert_eq!(program, &interpreter);
        }
        let mut app = ResourceBuilder::new();
        let config = PythonProject::new(project.path()).interpreter("missing");
        assert!(app.add_python_module("bad", config, "worker").is_err());
        assert!(app.model().resources.is_empty());
    }

    #[test]
    fn present_but_incomplete_venv_does_not_use_path() {
        let project = tempfile::tempdir().unwrap();
        fs::create_dir(project.path().join(".venv")).unwrap();
        let mut app = ResourceBuilder::new();
        let error = app
            .add_python_module("worker", project.path(), "worker")
            .err()
            .unwrap();
        assert!(error.to_string().contains(".venv"));
        assert!(error.to_string().contains("worker"));
        assert!(app.model().resources.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn dangling_venv_symlink_and_nonexecutable_override_are_errors() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let project = tempfile::tempdir().unwrap();
        symlink("absent", project.path().join(".venv")).unwrap();
        let mut app = ResourceBuilder::new();
        assert!(app
            .add_python_module("worker", project.path(), "worker")
            .is_err());
        let file = project.path().join("python");
        fs::write(&file, "").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let config = PythonProject::new(project.path()).interpreter(&file);
        assert!(app
            .add_python_module("worker", config, "worker")
            .err()
            .unwrap()
            .to_string()
            .contains("not executable"));
        assert!(app.model().resources.is_empty());
    }

    #[test]
    fn invalid_inputs_leave_the_model_unchanged() {
        let project = tempfile::tempdir().unwrap();
        let mut app = ResourceBuilder::new();
        assert!(app
            .add_python_module(" ", project.path(), "worker")
            .is_err());
        assert!(app
            .add_python_module("worker", project.path().join("absent"), "worker")
            .is_err());
        assert!(app
            .add_python_app("worker", project.path(), "missing.py")
            .is_err());
        assert!(app.add_python_app("worker", project.path(), ".").is_err());
        for name in [" ", ".relative", "one..two", "package/file"] {
            assert!(app
                .add_python_module("worker", project.path(), name)
                .is_err());
        }
        assert!(app.model().resources.is_empty());
    }
}
