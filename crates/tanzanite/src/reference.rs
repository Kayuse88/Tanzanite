use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};

use crate::{
    builder::env_key,
    discovery::{connection_key, service_key},
    parameter::valid_segment,
    AppModel, EndpointRef, EndpointTarget, EnvValue, ParameterKind, ResourceLifecycle, ResourceRef,
    ResourceSpec,
};

#[cfg(test)]
mod tests;

/// A consumer's request for a service, a named endpoint or an external connection string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceReference {
    pub resource: String,
    pub endpoint: Option<String>,
    pub alias: Option<String>,
    /// A named logical database on the provider.
    pub database: Option<String>,
}

impl From<String> for ServiceReference {
    fn from(resource: String) -> Self {
        Self {
            resource,
            endpoint: None,
            alias: None,
            database: None,
        }
    }
}

impl From<&str> for ServiceReference {
    fn from(resource: &str) -> Self {
        resource.to_owned().into()
    }
}

impl From<ResourceRef> for ServiceReference {
    fn from(resource: ResourceRef) -> Self {
        resource.name.into()
    }
}

impl From<&ResourceRef> for ServiceReference {
    fn from(resource: &ResourceRef) -> Self {
        resource.clone().into()
    }
}

impl From<EndpointRef> for ServiceReference {
    fn from(endpoint: EndpointRef) -> Self {
        Self {
            resource: endpoint.resource,
            endpoint: Some(endpoint.endpoint),
            alias: None,
            database: None,
        }
    }
}

impl From<&EndpointRef> for ServiceReference {
    fn from(endpoint: &EndpointRef) -> Self {
        endpoint.clone().into()
    }
}

impl ResourceSpec {
    /// The symbolic connection string for a logical database on this server.
    pub fn database_connection(&self, name: &str) -> Option<EnvValue> {
        let crate::ResourceKindSpec::Container { options, .. } = &self.kind else {
            return None;
        };
        if !options.databases.iter().any(|db| db == name) {
            return None;
        }
        let base = self.connection_string.as_ref()?;
        Some(crate::expr!(base, name).into())
    }

    pub(super) fn validate_connection_string(&self) -> Result<()> {
        if let Some(value) = &self.connection_string {
            for endpoint in value.endpoints() {
                ensure!(
                    endpoint.resource == self.name,
                    "connection string for '{}' must refer to its own endpoint",
                    self.name
                );
                ensure!(
                    self.endpoints.iter().any(|e| e.name == endpoint.endpoint),
                    "connection string references unknown endpoint '{}.{}'",
                    self.name,
                    endpoint.endpoint
                );
            }
        }
        Ok(())
    }
}

impl AppModel {
    /// Expand the consumer's service references into environment variables.
    /// Endpoint values remain symbolic until the Host knows the consumer's network.
    /// Keys already supplied through [`Resource::env`](crate::Resource::env) are omitted.
    pub fn reference_env(&self, consumer: &ResourceSpec) -> Result<BTreeMap<String, EnvValue>> {
        let mut generated = BTreeMap::new();
        if consumer.references.is_empty() {
            return Ok(generated);
        }
        let name = &consumer.name;
        let mut aliases = BTreeMap::new();
        for reference in &consumer.references {
            let provider = reference.resource.as_str();
            let alias = reference
                .alias
                .as_deref()
                .or(reference.database.as_deref())
                .unwrap_or(provider);
            if reference.alias.is_some() {
                ensure!(
                    valid_segment(alias),
                    "invalid reference alias on '{name}' for '{provider}'"
                );
            }
            // A single alias can select several endpoints of the same service.
            // Keep the first spelling for case-insensitive environment keys.
            let (source, alias) = *aliases
                .entry(env_key(alias))
                .or_insert(((provider, reference.database.as_deref()), alias));
            ensure!(
                source == (provider, reference.database.as_deref()),
                "reference alias '{alias}' on '{name}' conflicts between '{}' and '{provider}'",
                source.0
            );
            if let Some(parameter) = self.parameters.iter().find(|p| p.name == provider) {
                ensure!(
                    parameter.kind == ParameterKind::ConnectionString && reference.database.is_none(),
                    "reference on '{name}' requires a service or external connection string, use env() for parameter '{provider}'"
                );
                ensure!(
                    reference.endpoint.is_none(),
                    "external connection string '{provider}' has no endpoints"
                );
                generated.insert(
                    connection_key(alias),
                    EnvValue::Parameter(provider.to_owned()),
                );
                continue;
            }
            let target = self
                .resources
                .iter()
                .find(|r| r.name == provider)
                .with_context(|| format!("'{name}' references unknown resource '{provider}'"))?;
            ensure!(
                target.lifecycle == ResourceLifecycle::Service,
                "reference on '{name}' requires a service, got startup task '{provider}'"
            );
            if let Some(db) = &reference.database {
                ensure!(
                    reference.endpoint.is_none(),
                    "a database cannot also select an endpoint"
                );
                let value = target
                    .database_connection(db)
                    .with_context(|| format!("unknown database '{db}' on '{provider}'"))?;
                generated.insert(connection_key(alias), value);
                continue;
            }
            if let (None, Some(value)) = (&reference.endpoint, &target.connection_string) {
                generated.insert(connection_key(alias), value.clone());
                continue;
            }
            let endpoints = match &reference.endpoint {
                Some(endpoint) => {
                    let selected = target
                        .endpoints
                        .iter()
                        .find(|e| &e.name == endpoint)
                        .with_context(|| {
                            format!("'{name}' references unknown endpoint '{provider}.{endpoint}'")
                        })?;
                    std::slice::from_ref(selected)
                }
                None => {
                    ensure!(
                        !target.endpoints.is_empty(),
                        "'{name}' references service '{provider}' with no endpoints or connection string"
                    );
                    target.endpoints.as_slice()
                }
            };
            for endpoint in endpoints {
                let key = service_key(alias, &endpoint.name);
                generated.insert(
                    key,
                    EnvValue::Url(EndpointRef {
                        resource: target.name.clone(),
                        endpoint: endpoint.name.clone(),
                    }),
                );
            }
        }
        let explicit: BTreeSet<_> = consumer.env.keys().map(|k| env_key(k)).collect();
        generated.retain(|key, _| !explicit.contains(&env_key(key)));
        for endpoint in &consumer.endpoints {
            if let EndpointTarget::Dynamic { port_env } = &endpoint.target {
                let port_key = env_key(port_env);
                ensure!(
                    !generated.keys().any(|key| env_key(key) == port_key),
                    "listening-port environment variable '{port_env}' is already assigned by a reference on '{name}'"
                );
            }
        }
        Ok(generated)
    }
}
