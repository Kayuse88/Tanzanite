//! Register Cargo applications with a Tanzanite Host.

use std::path::PathBuf;

use tanzanite::{Process, Resource, ResourceBuilder};

/// Select the package and binary to run from a Cargo manifest.
pub struct RustApp {
    manifest: PathBuf,
    package: Option<String>,
    bin: Option<String>,
}

impl RustApp {
    /// Relative manifest paths are resolved from the Host's working directory.
    pub fn new(manifest: impl Into<PathBuf>) -> Self {
        Self {
            manifest: manifest.into(),
            package: None,
            bin: None,
        }
    }

    /// Select a member of the Cargo workspace.
    pub fn package(mut self, name: impl Into<String>) -> Self {
        self.package = Some(name.into());
        self
    }

    /// Select a binary target in the package.
    pub fn bin(mut self, name: impl Into<String>) -> Self {
        self.bin = Some(name.into());
        self
    }
}

impl<P: Into<PathBuf>> From<P> for RustApp {
    fn from(manifest: P) -> Self {
        Self::new(manifest)
    }
}

/// Import this trait to add Cargo applications to a [ResourceBuilder].
pub trait RustAppExt {
    /// Build the selected binary at Host startup and run it as a process.
    /// The process's working directory defaults to the manifest's directory.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    /// use tanzanite_rust::{RustApp, RustAppExt};
    ///
    /// let app = ResourceBuilder::new();
    /// let api = app.add_rust_app("api", "../api/Cargo.toml").listen_tcp("http", "PORT");
    /// app.add_rust_app("jobs", RustApp::new("../Cargo.toml").package("backend").bin("worker"))
    ///     .with_reference(api)
    ///     .wait_for(api);
    /// app.validate().unwrap();
    /// ```
    fn add_rust_app(
        &self,
        name: impl Into<String>,
        app: impl Into<RustApp>,
    ) -> Resource<'_, Process>;
}

impl RustAppExt for ResourceBuilder {
    fn add_rust_app(
        &self,
        name: impl Into<String>,
        app: impl Into<RustApp>,
    ) -> Resource<'_, Process> {
        let app = app.into();
        let directory = app.manifest.parent().map(|path| path.to_owned());
        let resource = self.add_process_with(name, app.manifest.clone(), async move {
            tanzanite::cargo::build_binary(
                &tanzanite::host_path(&app.manifest)?,
                app.package.as_deref(),
                app.bin.as_deref(),
            )
            .await
        });
        if let Some(directory) = directory {
            resource.cwd(directory);
        }
        resource
    }
}
