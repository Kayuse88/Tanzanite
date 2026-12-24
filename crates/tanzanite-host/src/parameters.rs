//! Resolve configuration once for the whole run. Never put the resolved values
//! back into the model, which can be inspected and formatted by integrations.
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, ensure, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use tanzanite::{AppModel, ParameterSpec, ResourceKindSpec};
use tokio::process::Command;

use crate::redaction::Redactor;

#[derive(Default)]
pub(crate) struct Parameters {
    values: BTreeMap<String, String>,
    source_keys: BTreeSet<String>,
    pub(crate) redactor: Redactor,
}

impl Parameters {
    pub(crate) fn for_model(model: &AppModel) -> Result<Self> {
        Self::resolve_model(model, false)
    }

    /// Compose validation must never create, read or rotate stored credentials.
    pub(crate) fn preview(model: &AppModel) -> Result<Self> {
        Self::resolve_inputs(&model.parameters, |key| env::var_os(key), generate)
    }

    pub(crate) fn resolve_model(model: &AppModel, deployment: bool) -> Result<Self> {
        let stored = model
            .resources
            .iter()
            .filter_map(|r| {
                let ResourceKindSpec::Container { options, .. } = &r.kind else {
                    return None;
                };
                if !deployment
                    && !r.is_persistent_container()
                    && !options.mounts.iter().any(|m| !m.read_only)
                {
                    return None;
                }
                options.data_password.as_deref()
            })
            .collect::<BTreeSet<_>>();
        Self::resolve_inputs(
            &model.parameters,
            |key| env::var_os(key),
            |name| {
                if stored.contains(name) {
                    let host = tanzanite::host_path(".")?.canonicalize()?;
                    let path = data_dir()?
                        .join("credentials")
                        .join(crate::dcp::host_id(&host));
                    stored_secret(&path, name)
                } else {
                    generate(name)
                }
            },
        )
    }

    #[cfg(test)]
    fn resolve_with(
        specs: &[ParameterSpec],
        read: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self> {
        Self::resolve_inputs(specs, read, generate)
    }

    fn resolve_inputs(
        specs: &[ParameterSpec],
        read: impl Fn(&str) -> Option<OsString>,
        generate: impl Fn(&str) -> Result<String>,
    ) -> Result<Self> {
        let mut values = BTreeMap::new();
        let mut source_keys = BTreeSet::new();
        let mut secrets = Vec::new();
        for spec in specs {
            let keys = spec.env_keys();
            let name = &spec.name;
            let value = match keys.iter().find_map(|key| read(key).map(|v| (key, v))) {
                Some((key, raw)) => raw
                    .into_string()
                    .map_err(|_| anyhow!("invalid UTF-8 in '{key}' for parameter '{name}'"))?,
                None => match &spec.default {
                    Some(value) => value.clone(),
                    None if spec.generate => generate(name)?,
                    None if spec.optional => String::new(),
                    None => bail!(
                        "missing required parameter '{name}', set {}",
                        keys.join(" or ")
                    ),
                },
            };
            if spec.is_secret() {
                ensure!(spec.optional || !value.is_empty(), "empty secret '{name}'");
                if !value.is_empty() {
                    secrets.push(tanzanite::discovery::encode_component(&value));
                    secrets.push(value.clone());
                }
            }
            source_keys.extend(keys);
            values.insert(name.clone(), value);
        }
        Ok(Self {
            values,
            source_keys,
            redactor: Redactor::new(secrets),
        })
    }

    pub(crate) fn get(&self, name: &str) -> Result<&str> {
        self.values
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| anyhow!("unknown parameter '{name}'"))
    }

    // DCP passes its inherited environment on to local executables. Only the
    // variables explicitly mapped to each consumer should reach that workload.
    pub(crate) fn remove_sources(&self, command: &mut Command) {
        for key in &self.source_keys {
            command.env_remove(key);
        }
    }

    pub(crate) fn sanitize_error(&self, error: anyhow::Error) -> anyhow::Error {
        let original = format!("{error:#}");
        let safe = self.redactor.redact(&original);
        if safe == original {
            error
        } else {
            anyhow!(safe)
        }
    }
}

fn generate(name: &str) -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow!("could not generate secret '{name}'"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn data_dir() -> Result<PathBuf> {
    let dir = env::var_os("TANZANITE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            #[cfg(windows)]
            let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
            #[cfg(unix)]
            let base = env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")));
            base.map(|p| p.join("tanzanite"))
        })
        .ok_or_else(|| anyhow!("cannot locate data directory, set TANZANITE_DATA_DIR"))?;
    ensure!(dir.is_absolute(), "TANZANITE_DATA_DIR must be absolute");
    Ok(dir)
}

// Publish only complete files. Two Hosts starting concurrently must agree on one
// password. Never replace an unreadable or damaged file with a fresh password.
fn stored_secret(dir: &Path, name: &str) -> Result<String> {
    tanzanite::cache::private_dir(dir)?;
    let path = dir.join(format!("{name}.key"));
    if !path.try_exists()? {
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(generate(name)?.as_bytes())?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(&path) {
            Ok(_) => (),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.error.into()),
        }
    }
    let meta = std::fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_file() && !tanzanite::cache::is_link(&meta) && meta.len() == 43,
        "invalid credential file for '{name}'"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "credential file for '{name}' must be private"
        );
    }
    let value = std::fs::read_to_string(path)?;
    ensure!(
        URL_SAFE_NO_PAD.decode(&value).is_ok_and(|b| b.len() == 32),
        "invalid credential for '{name}'"
    );
    Ok(value)
}

#[cfg(test)]
mod tests {
    #[test]
    fn persistent_password_is_stable_and_never_replaces_damaged_data() {
        let dir = tempfile::tempdir().unwrap();
        let resolve = || super::stored_secret(dir.path(), "db-password");
        let first = resolve().unwrap();
        assert_eq!(first, resolve().unwrap());
        std::fs::write(dir.path().join("db-password.key"), "bad").unwrap();
        assert!(resolve().is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("db-password.key")).unwrap(),
            "bad"
        );
    }

    use super::*;
    use crate::Host;

    #[test]
    fn sources_override_fallbacks_and_never_expand_their_own_contents() {
        let host = Host::new();
        host.add_parameter("user").default("guest");
        host.add_parameter("region").default("local");
        host.add_secret("password")
            .from_env("CUSTOM_PASSWORD")
            .generate();
        host.add_connection_string("external");
        host.add_parameter("tag").optional();
        let model = host.model();
        let resolved = Parameters::resolve_with(&model.parameters, |key| match key {
            "Parameters__user" => Some("second".into()),
            "TANZANITE_PARAMETER_USER" => Some("alice".into()),
            "TANZANITE_PARAMETER_PASSWORD" => Some("ignored".into()),
            "CUSTOM_PASSWORD" => Some("literal {{.Name}}".into()),
            "ConnectionStrings__external" => Some("private connection".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(resolved.get("user").unwrap(), "alice");
        assert_eq!(resolved.get("region").unwrap(), "local");
        assert_eq!(resolved.get("password").unwrap(), "literal {{.Name}}");
        assert_eq!(resolved.get("tag").unwrap(), "");
        assert_eq!(resolved.get("external").unwrap(), "private connection");
        assert_eq!(
            resolved
                .redactor
                .redact("alice literal {{.Name}} private connection"),
            "alice *** ***"
        );
    }

    #[test]
    fn generation_is_per_run_and_plaintext_stays_out_of_error_chains() {
        let host = Host::new();
        host.add_secret("key").generate();
        let model = host.model();
        let resolve = || Parameters::resolve_with(&model.parameters, |_| None).unwrap();
        let parameters = resolve();
        let key = parameters.get("key").unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(key).unwrap().len(), 32);
        assert_eq!(key, parameters.get("key").unwrap());
        assert_ne!(key, resolve().get("key").unwrap());
        let error = anyhow!("failed with {key}").context("launch");
        let safe = parameters.sanitize_error(error);
        assert_eq!(format!("{safe:#}"), "launch: failed with ***");
        assert!(!format!("{safe:?}").contains(key));
    }

    #[tokio::test]
    async fn a_connection_expression_uses_the_consumer_network_and_the_shared_secret() {
        use crate::{discovery::Discovery, expr, observe::Observation};

        let host = Host::new();
        let key = host.add_secret("key").generate();
        let db = host.add_container("db", "database").endpoint("sql", 5432);
        let sql = db.get_endpoint("sql");
        db.connection_string(expr!(
            "remote=",
            sql.host(),
            ":",
            sql.port(),
            ",token=",
            key
        ));
        host.add_container("worker", "worker")
            .reference_as(db, "store")
            .env("TOKEN", key);
        let app = host.build().unwrap();
        let model = app.model();
        let parameters = Parameters::resolve_with(&model.parameters, |_| None).unwrap();
        let mut worker = model.resources[1].clone();
        worker.env.extend(model.reference_env(&worker).unwrap());
        let values: BTreeMap<_, _> = Discovery::default()
            .environment(&worker, model, &Observation::default(), &parameters)
            .await
            .unwrap()
            .into_iter()
            .collect();
        let connection = &values["ConnectionStrings__store"];
        assert!(connection.ends_with(&values["TOKEN"]));
        assert_eq!(
            parameters.redactor.redact(connection),
            "remote=db.dev.internal:5432,token=***"
        );
    }

    #[test]
    fn an_empty_secret_does_not_use_an_alternate_source_or_generate() {
        let host = Host::new();
        host.add_secret("key").generate();
        let result = Parameters::resolve_with(&host.model().parameters, |_| Some(OsString::new()));
        assert!(result
            .err()
            .unwrap()
            .to_string()
            .contains("empty secret 'key'"));
    }

    #[cfg(unix)]
    #[test]
    fn invalid_utf8_does_not_reveal_the_original_bytes() {
        use std::os::unix::ffi::OsStringExt;
        let host = Host::new();
        host.add_secret("token");
        let result = Parameters::resolve_with(&host.model().parameters, |_| {
            Some(OsString::from_vec(b"private\xff".to_vec()))
        });
        let error = format!("{:?}", result.err().unwrap());
        assert!(error.contains("TANZANITE_PARAMETER_TOKEN") && !error.contains("private"));
    }

    #[tokio::test]
    async fn required_inputs_are_checked_at_run_before_any_preparation() {
        let host = Host::new();
        let key = format!("TANZANITE_TEST_MISSING_{}", uuid::Uuid::new_v4().simple());
        let secret = host.add_secret("api-key").from_env(&key);
        host.add_process_with("service", "worker", async {
            panic!("prepared executable before checking configuration")
        })
        .env("KEY", secret);
        let app = host.build().unwrap();
        let error = app.run().await.unwrap_err().to_string();
        assert!(error.contains("api-key") && error.contains(&key));
    }
}
