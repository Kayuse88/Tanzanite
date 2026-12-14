//! Register Node.js entry files and package scripts with a Tanzanite Host.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use tanzanite::{Process, Resource, ResourceBuilder};

/// Import this trait to add Node.js workloads to a [ResourceBuilder].
pub trait JavaScriptAppExt {
    /// Run `node -- <entrypoint>` in the project directory. Relative project paths
    /// start at the Host's working directory and relative files at the project.
    fn add_node_app(
        &mut self,
        name: impl Into<String>,
        project_dir: impl AsRef<Path>,
        entrypoint: impl AsRef<Path>,
    ) -> Result<Resource<'_, Process>>;

    /// Run a script from the project's own `package.json` using Node.js 22+.
    /// Arguments added with `.arg()` follow the script argument separator.
    fn add_javascript_app(
        &mut self,
        name: impl Into<String>,
        project_dir: impl AsRef<Path>,
        script: impl Into<String>,
    ) -> Result<Resource<'_, Process>>;
}

impl JavaScriptAppExt for ResourceBuilder {
    fn add_node_app(
        &mut self,
        name: impl Into<String>,
        project_dir: impl AsRef<Path>,
        entrypoint: impl AsRef<Path>,
    ) -> Result<Resource<'_, Process>> {
        let name = name.into();
        let directory = project_directory(&name, project_dir.as_ref())?;
        let file = directory.join(entrypoint.as_ref());
        let metadata = fs::metadata(&file).with_context(|| {
            format!("locate Node.js entrypoint for '{name}': {}", file.display())
        })?;
        ensure!(
            metadata.is_file(),
            "entrypoint for '{name}' is not a file: {}",
            file.display()
        );
        let argument = file.to_str().with_context(|| {
            format!("entrypoint for '{name}' must be UTF-8: {}", file.display())
        })?;
        let mut process = self.add_process(name, "node");
        process.cwd(directory).arg("--").arg(argument);
        Ok(process)
    }

    fn add_javascript_app(
        &mut self,
        name: impl Into<String>,
        project_dir: impl AsRef<Path>,
        script: impl Into<String>,
    ) -> Result<Resource<'_, Process>> {
        let name = name.into();
        let directory = project_directory(&name, project_dir.as_ref())?;
        let script = script.into();
        ensure!(
            !script.trim().is_empty(),
            "empty package script name for '{name}'"
        );
        let path = directory.join("package.json");
        let manifest = fs::read(&path)
            .with_context(|| format!("read package manifest for '{name}': {}", path.display()))?;
        let json = manifest.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&manifest);
        let package: serde_json::Value = serde_json::from_slice(json)
            .with_context(|| format!("parse package manifest for '{name}': {}", path.display()))?;
        ensure!(
            package["scripts"]
                .get(&script)
                .and_then(serde_json::Value::as_str)
                .is_some(),
            "script '{script}' is missing or is not a string in {}",
            path.display()
        );
        let mut process = self.add_process(name, "node");
        process
            .cwd(directory)
            .arg(format!("--run={script}"))
            .arg("--");
        Ok(process)
    }
}

fn project_directory(name: &str, path: &Path) -> Result<PathBuf> {
    ensure!(
        !name.trim().is_empty(),
        "JavaScript resource name cannot be empty"
    );
    ensure!(
        !path.as_os_str().is_empty(),
        "empty project directory for '{name}'"
    );
    let directory = tanzanite::host_path(path)
        .with_context(|| format!("resolve project directory for '{name}': {}", path.display()))?;
    let metadata = fs::metadata(&directory).with_context(|| {
        format!(
            "locate project directory for '{name}': {}",
            directory.display()
        )
    })?;
    ensure!(
        metadata.is_dir(),
        "project path for '{name}' is not a directory: {}",
        directory.display()
    );
    Ok(directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tanzanite::ResourceKindSpec;

    #[test]
    fn entrypoint_and_user_arguments_remain_individual_arguments() {
        let project = tempfile::Builder::new()
            .prefix("node app ")
            .tempdir()
            .unwrap();
        let entry = project.path().join("my server.js");
        fs::write(&entry, "").unwrap();
        let mut host = ResourceBuilder::new();
        host.add_node_app("web", project.path(), "my server.js")
            .unwrap()
            .listen_tcp("http", "PORT")
            .arg("--label")
            .arg("two words");
        host.validate().unwrap();
        let spec = &host.model().resources[0];
        let ResourceKindSpec::Process { program, args, cwd } = &spec.kind else {
            panic!("expected process")
        };
        assert_eq!(program, Path::new("node"));
        assert_eq!(cwd.as_deref(), Some(project.path()));
        assert_eq!(
            args,
            &["--", entry.to_str().unwrap(), "--label", "two words"]
        );
        assert_eq!(spec.endpoints[0].name, "http");
    }

    #[test]
    fn package_script_names_and_arguments_can_contain_spaces_or_start_with_a_dash() {
        let project = tempfile::tempdir().unwrap();
        fs::write(
            project.path().join("package.json"),
            b"\xef\xbb\xbf{\"scripts\":{\"--serve dev\":\"node server.js\"}}",
        )
        .unwrap();
        let mut host = ResourceBuilder::new();
        host.add_javascript_app("web", project.path(), "--serve dev")
            .unwrap()
            .arg("two words")
            .arg("--verbose");
        let ResourceKindSpec::Process { program, args, cwd } = &host.model().resources[0].kind
        else {
            panic!("expected process")
        };
        assert_eq!(program, Path::new("node"));
        assert_eq!(cwd.as_deref(), Some(project.path()));
        assert_eq!(args, &["--run=--serve dev", "--", "two words", "--verbose"]);
    }

    #[test]
    fn requires_a_local_manifest_with_the_requested_script() {
        let project = tempfile::tempdir().unwrap();
        fs::write(
            project.path().join("package.json"),
            r#"{"scripts":{"start":"node parent.js"}}"#,
        )
        .unwrap();
        let child = project.path().join("child");
        fs::create_dir(&child).unwrap();
        let mut host = ResourceBuilder::new();
        assert!(host.add_javascript_app("web", &child, "start").is_err());
        fs::write(
            child.join("package.json"),
            r#"{"scripts":{"other":"node child.js"}}"#,
        )
        .unwrap();
        assert!(host.add_javascript_app("web", &child, "start").is_err());
        fs::write(child.join("package.json"), "{broken").unwrap();
        let error = host
            .add_javascript_app("web", &child, "start")
            .err()
            .unwrap();
        assert!(error.to_string().contains("parse package manifest"));
        assert!(host.model().resources.is_empty());
    }

    #[test]
    fn checks_resource_name_working_directory_entrypoint_and_script_name() {
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join("entry.js");
        fs::write(&file, "").unwrap();
        let mut host = ResourceBuilder::new();
        assert!(host.add_node_app(" ", project.path(), &file).is_err());
        assert!(host.add_node_app("web", &file, "entry.js").is_err());
        assert!(host
            .add_node_app("web", project.path(), "missing.js")
            .is_err());
        assert!(host.add_node_app("web", project.path(), ".").is_err());
        assert!(host.add_javascript_app("web", project.path(), " ").is_err());
        assert!(host.model().resources.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_the_supplied_entrypoint_symlink() {
        let project = tempfile::tempdir().unwrap();
        let entry = project.path().join("api.cjs");
        fs::write(project.path().join("main.cjs"), "").unwrap();
        std::os::unix::fs::symlink("main.cjs", &entry).unwrap();
        let mut host = ResourceBuilder::new();
        host.add_node_app("web", project.path(), "api.cjs").unwrap();
        let ResourceKindSpec::Process { args, .. } = &host.model().resources[0].kind else {
            panic!("expected process")
        };
        assert_eq!(args[1], entry.to_str().unwrap());
    }
}
