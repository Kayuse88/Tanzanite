//! Symbolic configuration inputs. The Host resolves values once when a run starts.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use anyhow::{ensure, Result};

use crate::{discovery::connection_key, AppModel, EnvValue, ResourceBuilder, ServiceReference};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParameterKind {
    Parameter,
    Secret,
    /// An external connection string is a secret that can be imported with `reference()`.
    ConnectionString,
}

/// An input declaration. Environment values are never read into the application model.
#[derive(Clone, Eq, PartialEq)]
pub struct ParameterSpec {
    pub name: String,
    pub kind: ParameterKind,
    pub source: Option<String>,
    pub default: Option<String>,
    pub generate: bool,
    pub optional: bool,
}

impl fmt::Debug for ParameterSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParameterSpec")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("source", &self.source)
            .field("has_default", &self.default.is_some())
            .field("generate", &self.generate)
            .field("optional", &self.optional)
            .finish()
    }
}

pub(super) fn valid_segment(name: &str) -> bool {
    name.split(['-', '_'])
        .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric()))
}

impl ParameterSpec {
    pub fn is_secret(&self) -> bool {
        self.kind != ParameterKind::Parameter
    }

    fn normalized_name(&self) -> String {
        self.name.replace('-', "_").to_ascii_uppercase()
    }

    /// Host environment keys in lookup order. An explicit source replaces both defaults.
    pub fn env_keys(&self) -> Vec<String> {
        if let Some(source) = &self.source {
            return vec![source.clone()];
        }
        let key = self.normalized_name();
        match self.kind {
            ParameterKind::Parameter | ParameterKind::Secret => vec![
                format!("TANZANITE_PARAMETER_{key}"),
                format!("Parameters__{}", self.name),
            ],
            ParameterKind::ConnectionString => vec![
                format!("TANZANITE_CONNECTION_STRING_{key}"),
                connection_key(&self.name),
            ],
        }
    }

    fn validate(&self) -> Result<()> {
        let name = &self.name;
        ensure!(
            valid_segment(name),
            "invalid parameter name '{name}': use ASCII letters and digits with single '-' or '_' separators"
        );
        if let Some(key) = &self.source {
            ensure!(
                !key.trim().is_empty() && !key.contains(['=', '\0']),
                "invalid environment source for parameter '{name}'"
            );
        }
        ensure!(
            !self.generate || self.kind == ParameterKind::Secret,
            "generate() requires a secret, got '{name}'"
        );
        ensure!(
            u8::from(self.default.is_some()) + u8::from(self.generate) + u8::from(self.optional)
                <= 1,
            "parameter '{name}' can use only one of default(), generate() or optional()"
        );
        if let Some(value) = &self.default {
            ensure!(
                !value.contains('\0') && (!self.is_secret() || !value.is_empty()),
                "invalid default for parameter '{name}'"
            );
        }
        Ok(())
    }
}

impl AppModel {
    pub(super) fn validate_parameters(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        let mut normalized = BTreeMap::new();
        for parameter in &self.parameters {
            parameter.validate()?;
            let name = parameter.name.as_str();
            ensure!(names.insert(name), "duplicate parameter '{name}'");
            if let Some(other) = normalized.insert(parameter.normalized_name(), name) {
                anyhow::bail!("parameter names '{name}' and '{other}' normalize to the same key");
            }
        }
        for resource in &self.resources {
            let name = resource.name.as_str();
            ensure!(
                !names.contains(name),
                "resource '{name}' conflicts with parameter '{name}'"
            );
            if let crate::ResourceKindSpec::Container { options, .. } = &resource.kind {
                if let Some(key) = &options.data_password {
                    ensure!(
                        self.parameters.iter().any(|p| &p.name == key
                            && p.kind == ParameterKind::Secret
                            && !p.optional),
                        "data store '{name}' requires a non-optional secret for its password"
                    );
                }
            }
            for value in resource.env.values().chain(&resource.connection_string) {
                for part in value.parts() {
                    match part {
                        EnvValue::Parameter(key) | EnvValue::UrlParameter(key) => ensure!(
                            names.contains(key.as_str()),
                            "'{name}' references unknown parameter '{key}'"
                        ),
                        EnvValue::Literal(text) => ensure!(
                            !text.contains('\0'),
                            "invalid environment value or connection string on '{name}'"
                        ),
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }
}

impl ResourceBuilder {
    /// Declare a required input such as `db-user`. Set `TANZANITE_PARAMETER_DB_USER`
    /// or `Parameters__db-user` in the Host environment, or configure a default.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    ///
    /// let app = ResourceBuilder::new();
    /// let user = app.add_parameter("db-user").default("postgres");
    /// let password = app.add_secret("db-password").from_env("DATABASE_PASSWORD");
    /// app.add_container("db", "postgres:17")
    ///     .env("POSTGRES_USER", user)
    ///     .env("POSTGRES_PASSWORD", password);
    /// app.validate()?;
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn add_parameter(&self, name: impl Into<String>) -> Parameter<'_> {
        self.register_parameter(name.into(), ParameterKind::Parameter)
    }

    /// Declare a secret with the same lookup rules as [`Self::add_parameter`].
    /// Prefer an environment source or [`Parameter::generate`] to embedding credentials.
    pub fn add_secret(&self, name: impl Into<String>) -> Parameter<'_> {
        self.register_parameter(name.into(), ParameterKind::Secret)
    }

    /// Declare an external connection string without launching a workload.
    /// The Host checks `TANZANITE_CONNECTION_STRING_DB` then `ConnectionStrings__db`
    /// for a declaration named `db`. Use `reference()` or `reference_as()` to import it.
    pub fn add_connection_string(&self, name: impl Into<String>) -> Parameter<'_> {
        self.register_parameter(name.into(), ParameterKind::ConnectionString)
    }

    fn register_parameter(&self, name: String, kind: ParameterKind) -> Parameter<'_> {
        let index = self.edit_parameters(|parameters| {
            parameters.push(ParameterSpec {
                name,
                kind,
                source: None,
                default: None,
                generate: false,
                optional: false,
            });
            parameters.len() - 1
        });
        Parameter {
            builder: self,
            index,
        }
    }
}

/// A copyable handle to one declaration. Pass it to `env()` or an expression.
#[derive(Clone, Copy)]
pub struct Parameter<'a> {
    builder: &'a ResourceBuilder,
    index: usize,
}

impl Parameter<'_> {
    pub(crate) fn name(self) -> String {
        self.builder.edit_parameters(|p| p[self.index].name.clone())
    }

    fn update(self, apply: impl FnOnce(&mut ParameterSpec)) -> Self {
        self.builder.edit_parameters(|p| apply(&mut p[self.index]));
        self
    }

    /// Escape a single component in a URI, including separators such as @ and /.
    pub fn url_encoded(self) -> EnvValue {
        EnvValue::UrlParameter(self.name())
    }

    /// Read only this Host environment variable in place of the standard keys.
    pub fn from_env(self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.update(|p| p.source = Some(key))
    }

    /// Use this literal when the configured environment source is absent.
    pub fn default(self, value: impl Into<String>) -> Self {
        let value = value.into();
        self.update(|p| p.default = Some(value))
    }

    /// Use an empty string when the input is absent.
    pub fn optional(self) -> Self {
        self.update(|p| p.optional = true)
    }

    /// Generate a secret if no value is supplied. All consumers share it for the run.
    pub fn generate(self) -> Self {
        self.update(|p| p.generate = true)
    }
}

impl From<Parameter<'_>> for EnvValue {
    fn from(parameter: Parameter<'_>) -> Self {
        Self::Parameter(parameter.name())
    }
}

impl From<&Parameter<'_>> for EnvValue {
    fn from(parameter: &Parameter<'_>) -> Self {
        (*parameter).into()
    }
}

impl From<Parameter<'_>> for ServiceReference {
    fn from(parameter: Parameter<'_>) -> Self {
        parameter.name().into()
    }
}

impl From<&Parameter<'_>> for ServiceReference {
    fn from(parameter: &Parameter<'_>) -> Self {
        (*parameter).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{expr, EndpointRef};

    #[test]
    fn parameter_handles_remain_symbolic_and_snapshots_hide_defaults() {
        let app = ResourceBuilder::new();
        let user = app.add_parameter("db-user").default("alice");
        let password = app.add_secret("db-password");
        let snapshot = app.model();
        let db = app
            .add_container("db", "postgres")
            .env("USER", user)
            .env("PASSWORD", password)
            .endpoint("sql", 5432);
        let sql = db.get_endpoint("sql");
        let connection = expr!(user, ":", &password, "@", sql.address());
        db.connection_string(&connection);
        app.add_process("api", "./api").reference(db);
        password.from_env("PGPASSWORD").default("private-value");
        app.validate().unwrap();

        let model = app.model();
        assert!(snapshot.parameters[1].default.is_none());
        assert_eq!(
            model.parameters[0].env_keys(),
            ["TANZANITE_PARAMETER_DB_USER", "Parameters__db-user"]
        );
        assert!(!model.parameters[0].is_secret());
        assert_eq!(model.parameters[1].env_keys(), ["PGPASSWORD"]);
        assert!(model.parameters[1].is_secret());
        assert_eq!(
            model.resources[0].env["PASSWORD"],
            EnvValue::Parameter("db-password".into())
        );
        assert_eq!(
            model.reference_env(&model.resources[1]).unwrap()["ConnectionStrings__db"],
            connection.into()
        );
        assert!(!format!("{model:?}").contains("private-value"));
    }

    #[test]
    fn external_connection_strings_support_aliases_and_overrides_without_a_workload() {
        let app = ResourceBuilder::new();
        let db = app.add_connection_string("orders-db");
        let borrowed = &db;
        app.add_process("api", "./api")
            .reference(db)
            .reference_as(borrowed, "orders")
            .reference_as("orders-db", "orders")
            .env("ConnectionStrings__orders-db", "manual");
        app.validate().unwrap();

        let model = app.model();
        assert_eq!(model.resources.len(), 1);
        let consumer = &model.resources[0];
        assert!(consumer.wait_dependencies().next().is_none());
        assert_eq!(consumer.references.len(), 2);
        assert_eq!(
            model.reference_env(consumer).unwrap(),
            BTreeMap::from([(
                "ConnectionStrings__orders".into(),
                EnvValue::Parameter("orders-db".into())
            ),])
        );
        assert_eq!(
            model.parameters[0].env_keys(),
            [
                "TANZANITE_CONNECTION_STRING_ORDERS_DB",
                "ConnectionStrings__orders-db"
            ]
        );
        assert!(model.parameters[0].is_secret());
    }

    #[test]
    fn inputs_validate_names_fallbacks_and_sources_without_printing_values() {
        for (case, reason) in [
            ("invalid", "invalid parameter name"),
            ("duplicate", "duplicate parameter"),
            ("normalized", "normalize"),
            ("resource", "conflicts"),
            ("source", "environment source"),
            ("nul", "invalid default"),
            ("empty", "invalid default"),
            ("generate-plain", "requires a secret"),
            ("generate-external", "requires a secret"),
            ("generate-and-default", "only one"),
            ("optional-and-default", "only one"),
        ] {
            let app = ResourceBuilder::new();
            app.add_process("api", "run");
            let key = app.add_secret("db-key");
            match case {
                "invalid" => app.add_parameter("bad__key"),
                "duplicate" => app.add_secret("db-key"),
                "normalized" => app.add_parameter("DB_KEY"),
                "resource" => app.add_connection_string("api"),
                "source" => key.from_env("bad=key"),
                "nul" => key.default("private\0"),
                "empty" => key.default(""),
                "generate-plain" => app.add_parameter("plain").generate(),
                "generate-external" => app.add_connection_string("external").generate(),
                "generate-and-default" => key.generate().default("private"),
                _ => key.optional().default("private"),
            };
            let error = app.validate().unwrap_err().to_string();
            assert!(
                error.contains(reason) && !error.contains("private"),
                "{case}: {error}"
            );
        }
    }

    #[test]
    fn checks_every_part_of_nested_environment_and_export_expressions() {
        for (case, reason) in [
            ("parameter", "unknown parameter"),
            ("endpoint", "other.missing"),
            ("foreign", "own endpoint"),
            ("missing", "db.missing"),
            ("nul", "invalid environment"),
        ] {
            let app = ResourceBuilder::new();
            let db = app.add_container("db", "db").endpoint("sql", 5432);
            let other = app.add_process("other", "other").http_endpoint("PORT");
            let value = match case {
                "parameter" => EnvValue::Parameter("undeclared".into()),
                "endpoint" => other.get_endpoint("missing").url(),
                "foreign" => other.get_endpoint("http").url(),
                "missing" => db.get_endpoint("missing").port(),
                _ => "private\0".into(),
            };
            let expression = expr!(db.get_endpoint("sql").url(), expr!("/", value));
            if matches!(case, "endpoint" | "nul") {
                other.env("CONFIG", expression);
            } else {
                db.connection_string(expression);
            }
            let error = app.validate().unwrap_err().to_string();
            assert!(
                error.contains(reason) && !error.contains("private"),
                "{case}: {error}"
            );
        }
    }

    #[test]
    fn rejects_invalid_references_and_alias_conflicts_with_external_connections() {
        for (case, reason) in [
            ("secret", "use env()"),
            ("endpoint", "no endpoints"),
            ("collision", "conflict"),
            ("port", "already assigned"),
        ] {
            let app = ResourceBuilder::new();
            let db = app.add_connection_string("db");
            let api = app.add_process("api", "server").reference(db);
            match case {
                "secret" => api.reference(app.add_secret("password")),
                "endpoint" => api.reference(EndpointRef {
                    resource: "db".into(),
                    endpoint: "sql".into(),
                }),
                "collision" => {
                    api.reference_as(app.add_container("other", "db").endpoint("sql", 5432), "db")
                }
                _ => api.http_endpoint("ConnectionStrings__db"),
            };
            let error = app.validate().unwrap_err().to_string();
            assert!(error.contains(reason), "{case}: {error}");
        }
    }
}
