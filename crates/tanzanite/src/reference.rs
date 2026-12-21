use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};

use crate::{
    builder::env_key,
    discovery::{connection_key, service_key},
    AppModel, EndpointRef, EndpointTarget, EnvValue, ResourceLifecycle, ResourceRef, ResourceSpec,
};

#[cfg(test)]
mod tests;

/// A consumer's request for a whole service or one named endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceReference {
    pub resource: String,
    pub endpoint: Option<String>,
    pub alias: Option<String>,
}

impl From<String> for ServiceReference {
    fn from(resource: String) -> Self {
        Self {
            resource,
            endpoint: None,
            alias: None,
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
        }
    }
}

impl From<&EndpointRef> for ServiceReference {
    fn from(endpoint: &EndpointRef) -> Self {
        endpoint.clone().into()
    }
}

impl ResourceSpec {
    pub(super) fn validate_connection_string(&self) -> Result<()> {
        match &self.connection_string {
            None => {}
            Some(EnvValue::Literal(value)) => ensure!(
                !value.contains('\0'),
                "invalid connection string on '{}'",
                self.name
            ),
            Some(value) => {
                let endpoint = value.endpoint().expect("nonliteral endpoint value");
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
            let target = self
                .resources
                .iter()
                .find(|r| r.name == reference.resource)
                .with_context(|| {
                    format!(
                        "'{name}' references unknown resource '{}'",
                        reference.resource
                    )
                })?;
            let provider = target.name.as_str();
            ensure!(
                target.lifecycle == ResourceLifecycle::Service,
                "with_reference on '{name}' requires a service, got startup task '{provider}'"
            );
            let alias = reference.alias.as_deref().unwrap_or(provider);
            if reference.alias.is_some() {
                ensure!(
                    alias
                        .split(['-', '_'])
                        .all(|part| !part.is_empty()
                            && part.bytes().all(|c| c.is_ascii_alphanumeric())),
                    "invalid reference alias on '{name}' for '{provider}'"
                );
            }
            // A single alias can select several endpoints of the same service.
            // Keep the first spelling for case-insensitive environment keys.
            let (source, alias) = *aliases.entry(env_key(alias)).or_insert((provider, alias));
            ensure!(
                source == provider,
                "reference alias '{alias}' on '{name}' conflicts between '{source}' and '{provider}'"
            );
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
