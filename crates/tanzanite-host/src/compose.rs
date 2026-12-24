//! Portable Compose publication from the validated, unresolved model.
mod render;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use tanzanite::{AppModel, EnvValue, ParameterSpec, COMPOSE_HEADER as HEADER};
use tokio::process::Command;

use crate::{parameters::Parameters, Application};

pub(super) fn publish(app: &Application, output: &Path) -> Result<PathBuf> {
    let host = tanzanite::host_path(".")?.canonicalize()?;
    let inputs = Inputs::new(&app.model)?;
    let doc = render::document(&app.model, &host, &inputs)?;
    let yaml = format!("{HEADER}{}", serde_yaml::to_string(&doc)?);
    fs::create_dir_all(output)?;
    let compose = output.join("compose.yaml");
    let example = output.join(".env.example");
    for file in [&compose, &example] {
        if file.try_exists()? {
            let meta = fs::symlink_metadata(file)?;
            ensure!(
                meta.is_file()
                    && !tanzanite::cache::is_link(&meta)
                    && fs::read_to_string(file)?.starts_with(HEADER),
                "refusing to replace {} (choose another output directory)",
                file.display()
            );
        }
    }
    for (path, contents) in [(&compose, yaml), (&example, inputs.template())] {
        let mut file = tempfile::NamedTempFile::new_in(output)?;
        file.write_all(contents.as_bytes())?;
        file.persist(path)?;
    }
    Ok(compose)
}

pub(super) async fn from_cli(app: &Application, dir: &Path) -> Result<()> {
    let mode = std::env::var("TANZANITE_PUBLISH_MODE").unwrap_or_else(|_| "publish".into());
    let file = publish(app, dir)?;
    match mode.as_str() {
        "publish" => (),
        "deploy" | "validate" => {
            let inputs = Inputs::new(&app.model)?;
            let parameters = if mode == "validate" {
                Parameters::preview(&app.model)?
            } else {
                Parameters::resolve_model(&app.model, true)?
            };
            let mut cmd = Command::new("docker");
            cmd.arg("compose")
                .arg("-f")
                .arg(file.canonicalize()?)
                .current_dir(dir)
                .env_remove("TANZANITE_PUBLISH_MODE")
                .env_remove("TANZANITE_PUBLISH_DIR")
                .env_remove("TANZANITE_PUBLISH_RECEIPT")
                .kill_on_drop(true);
            parameters.remove_sources(&mut cmd);
            for (name, key) in &inputs.keys {
                let value = parameters.get(name)?;
                cmd.env(key, value);
                if inputs.encoded.contains(name) {
                    cmd.env(
                        encoded_key(key),
                        tanzanite::discovery::encode_component(value),
                    );
                }
            }
            if mode == "validate" {
                cmd.args(["config", "--quiet"]);
            } else {
                cmd.args(["up", "--detach", "--build", "--wait"]);
            }
            let output = cmd.output().await.context("start Docker Compose")?;
            if !output.status.success() {
                let detail = parameters
                    .redactor
                    .redact(&String::from_utf8_lossy(&output.stderr));
                bail!(
                    "Docker Compose failed ({}): {}",
                    output.status,
                    detail.trim()
                );
            }
        }
        other => bail!("unknown publish mode '{other}'"),
    }
    if let Some(path) = std::env::var_os("TANZANITE_PUBLISH_RECEIPT") {
        fs::File::create_new(path)?;
    }
    Ok(())
}

struct Inputs {
    keys: BTreeMap<String, String>,
    encoded: BTreeSet<String>,
}

fn encoded_key(key: &str) -> String {
    format!("{key}_URLENCODED")
}

fn literal(value: &str) -> String {
    value.replace('$', "$$")
}

impl Inputs {
    fn new(model: &AppModel) -> Result<Self> {
        let mut keys = BTreeMap::new();
        let mut encoded = BTreeSet::new();
        for spec in &model.resources {
            for part in spec
                .env
                .values()
                .chain(&spec.connection_string)
                .flat_map(EnvValue::parts)
            {
                if let EnvValue::UrlParameter(name) = part {
                    encoded.insert(name.clone());
                }
            }
        }
        let mut taken = BTreeSet::new();
        for param in &model.parameters {
            // Never export arbitrary host variable names as environment settings
            // of the Docker CLI itself. Host-side from_env() still supplies values.
            let mut spec = param.clone();
            spec.source = None;
            let key = spec.env_keys().remove(0);
            ensure!(
                taken.insert(key.clone())
                    && (!encoded.contains(&spec.name) || taken.insert(encoded_key(&key))),
                "ambiguous Compose variable for '{}'",
                spec.name
            );
            keys.insert(spec.name, key);
        }
        Ok(Self { keys, encoded })
    }

    fn reference(&self, param: &ParameterSpec, encode: bool) -> String {
        let key = &self.keys[&param.name];
        let fallback = match &param.default {
            Some(value) if !param.is_secret() && !value.contains(['}', '$', '\n', '\r']) => {
                format!(":-{value}")
            }
            _ if param.optional => ":-".to_string(),
            _ => format!(":?set {key}"),
        };
        let raw = format!("${{{key}{fallback}}}");
        if encode {
            format!("${{{}:-{}}}", encoded_key(key), raw)
        } else {
            raw
        }
    }
    fn template(&self) -> String {
        let mut lines = String::from(HEADER);
        for (name, key) in &self.keys {
            lines.push_str(&format!("{key}=\n"));
            if self.encoded.contains(name) {
                lines.push_str(&format!(
                    "# For URI components with reserved characters, set {} too.\n# {}=\n",
                    encoded_key(key),
                    encoded_key(key)
                ));
            }
        }
        lines
    }
}
