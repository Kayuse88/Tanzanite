//! Write standalone hosts without replacing existing application source.
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{bail, ensure, Context, Result};
use clap::{Args, ValueEnum};
use toml_edit::{value, DocumentMut, InlineTable, Item, Table};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const INTEGRATIONS: &[&str] = &[
    "rust",
    "javascript",
    "python",
    "pnpm",
    "bun",
    "yarn",
    "turbo",
    "redis",
    "postgres",
    "mysql",
    "testing",
];

#[derive(Clone, Copy, ValueEnum)]
pub enum Template {
    /// A Rust HTTP server and a Dockerfile for Compose
    Http,
    /// An authenticated Redis server with a project volume
    Redis,
    /// A Host with one short-lived startup task
    Minimal,
}

#[derive(Args)]
pub struct Options {
    /// Starter project. Init also recognizes an existing Cargo package.
    #[arg(long, value_enum)]
    pub template: Option<Template>,
    /// Reference SDK crates in a local Tanzanite checkout
    #[arg(long)]
    pub sdk_path: Option<PathBuf>,
}

fn dependency(name: &str, sdk: Option<&Path>) -> Result<Item> {
    if let Some(root) = sdk {
        let path = root
            .join("crates")
            .join(name)
            .canonicalize()
            .with_context(|| format!("cannot find '{name}' in {}", root.display()))?;
        ensure!(
            path.join("Cargo.toml").is_file(),
            "missing manifest for '{name}'"
        );
        let mut dep = InlineTable::new();
        dep.insert(
            "path",
            path.to_str().context("SDK path must be UTF-8")?.into(),
        );
        Ok(value(dep))
    } else {
        Ok(value(VERSION))
    }
}

fn manifest(integration: Option<&str>, sdk: Option<&Path>) -> Result<String> {
    let mut doc = r#"[package]
name = "host"
version = "0.1.0"
edition = "2021"
publish = false

[workspace]

[dependencies]
anyhow = "1"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
"#
    .parse::<DocumentMut>()?;
    doc["dependencies"]["tanzanite-host"] = dependency("tanzanite-host", sdk)?;
    if let Some(name) = integration {
        doc["dependencies"][name] = dependency(name, sdk)?;
    }
    Ok(doc.to_string())
}

pub fn create(root: &Path, new: bool, opts: Options) -> Result<()> {
    if root.try_exists()? {
        ensure!(root.is_dir(), "{} is not a directory", root.display());
        ensure!(
            !new || fs::read_dir(root)?.next().is_none(),
            "{} is not empty, use init to add a Host",
            root.display()
        );
    }
    let package = root.join("Cargo.toml");
    let existing = !new
        && opts.template.is_none()
        && package.is_file()
        && fs::read_to_string(&package)?
            .parse::<DocumentMut>()?
            .contains_key("package");
    let (main, integration, web) = if existing {
        (
            include_str!("templates/existing.rs.txt"),
            Some("tanzanite-rust"),
            false,
        )
    } else {
        match opts.template.unwrap_or(Template::Http) {
            Template::Http => (
                include_str!("templates/http.rs.txt"),
                Some("tanzanite-rust"),
                true,
            ),
            Template::Redis => (
                include_str!("templates/redis.rs.txt"),
                Some("tanzanite-redis"),
                false,
            ),
            Template::Minimal => (include_str!("templates/minimal.rs.txt"), None, false),
        }
    };
    let cargo = manifest(integration, opts.sdk_path.as_deref())?;
    let mut files = vec![
        ("host/Cargo.toml", cargo.as_str()),
        ("host/src/main.rs", main),
    ];
    if web {
        files.extend([
            ("web/Cargo.toml", "[package]\nname = \"web\"\nversion = \"0.1.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n"),
            ("web/src/main.rs",include_str!("templates/web.rs.txt")),
            ("web/Dockerfile",include_str!("templates/Dockerfile")),
            ("web/.dockerignore","*\n!Cargo.toml\n!src\n!src/**\n"),
        ]);
    }
    if new {
        files.push((".gitignore", "**/target/\n/artifacts/\n.env\n"));
    }
    // Refuse entire conflicting subtrees (including symlinks) before writing.
    for dir in ["host", "web"] {
        if dir == "web" && !web {
            continue;
        }
        let path = root.join(dir);
        ensure!(
            fs::symlink_metadata(&path).is_err(),
            "refusing to overwrite {}",
            path.display()
        );
    }
    fs::create_dir_all(root)?;
    for (relative, contents) in files {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::File::create_new(&path)?.write_all(contents.as_bytes())?;
    }
    println!(
        "Created {}. Run tanzanite run from {}",
        root.join("host").display(),
        root.display()
    );
    Ok(())
}

pub async fn add(explicit: Option<&Path>, integration: &str, sdk: Option<&Path>) -> Result<()> {
    let id = integration
        .strip_prefix("tanzanite-")
        .unwrap_or(integration);
    if !INTEGRATIONS.contains(&id) {
        bail!(
            "unknown integration '{id}', choose from {}",
            INTEGRATIONS.join(", ")
        );
    }
    let path = crate::project::host_manifest(explicit).await?;
    let mut doc = fs::read_to_string(&path)?.parse::<DocumentMut>()?;
    let name = format!("tanzanite-{id}");
    let section = if id == "testing" {
        "dev-dependencies"
    } else {
        "dependencies"
    };
    let deps = doc
        .entry(section)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .context("dependency section must be a TOML table")?;
    if deps.contains_key(&name) {
        println!("{name} is already in {}", path.display());
        return Ok(());
    }
    deps.insert(&name, dependency(&name, sdk)?);
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.as_file()
        .set_permissions(fs::metadata(&path)?.permissions())?;
    tmp.write_all(doc.to_string().as_bytes())?;
    tmp.persist(&path)?;
    println!("Added {name} to {}", path.display());
    Ok(())
}
