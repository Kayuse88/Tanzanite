//! Materialize references using the network visible to each consumer.
//! DCP Services and tunnel ports belong to the run, not to an individual PID.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use tanzanite::{
    service_name, AppModel, EndpointRef, EndpointTarget, EnvValue, ResourceKindSpec, ResourceSpec,
};
use uuid::Uuid;

use crate::dcp::{network, DcpClient};
use crate::observe::Observation;

#[derive(Default)]
pub(crate) struct Discovery {
    members: BTreeSet<String>,
    tunnels: BTreeMap<String, u16>,
}

impl Discovery {
    /// Allocate network routes only for references actually consumed by containers.
    /// Neither endpoint projection nor tunnel creation waits for a workload.
    pub(crate) async fn provision(
        &mut self,
        model: &AppModel,
        client: &DcpClient,
        observed: &Observation,
        run_id: Uuid,
    ) -> Result<()> {
        let mut servers = BTreeSet::new();
        for consumer in &model.resources {
            if !matches!(consumer.kind, ResourceKindSpec::Container { .. }) {
                continue;
            }
            for ep in consumer.env.values().filter_map(EnvValue::endpoint) {
                self.members.insert(consumer.name.clone());
                match provider(model, ep).kind {
                    ResourceKindSpec::Container { .. } => {
                        self.members.insert(ep.resource.clone());
                    }
                    ResourceKindSpec::Process { .. } => {
                        servers.insert(service_name(&ep.resource, &ep.endpoint));
                    }
                }
            }
        }
        if self.members.is_empty() {
            return Ok(());
        }
        client.create_network(run_id).await?;
        if !servers.is_empty() {
            for server in &servers {
                while observed.front(server)?.is_none() {
                    observed.change_or_tick().await;
                }
            }
            self.tunnels = client.create_tunnels(&servers).await?;
        }
        Ok(())
    }

    pub(crate) fn network(&self, name: &str) -> Option<&'static str> {
        self.members.contains(name).then_some(network::NETWORK)
    }

    pub(crate) async fn environment(
        &self,
        spec: &ResourceSpec,
        model: &AppModel,
        observed: &Observation,
    ) -> Result<Vec<(String, String)>> {
        let mut env = Vec::with_capacity(spec.env.len());
        for (key, value) in &spec.env {
            let resolved = match value {
                EnvValue::Literal(text) => text.clone(),
                _ => {
                    let ep = value.endpoint().expect("endpoint value");
                    let target = provider(model, ep);
                    let endpoint = target
                        .endpoints
                        .iter()
                        .find(|e| e.name == ep.endpoint)
                        .expect("validated endpoint reference");
                    let service = service_name(&ep.resource, &ep.endpoint);
                    let (host, port) = match (&spec.kind, &target.kind) {
                        (ResourceKindSpec::Process { .. }, _) => loop {
                            if let Some(addr) = observed.front(&service)? {
                                break (addr.ip().to_string(), addr.port());
                            }
                            observed.change_or_tick().await;
                        },
                        (_, ResourceKindSpec::Container { .. }) => {
                            let EndpointTarget::Fixed(port) = endpoint.target else {
                                anyhow::bail!("container endpoint '{service}' has no target port");
                            };
                            (network::alias(&target.name), port)
                        }
                        (_, ResourceKindSpec::Process { .. }) => {
                            let port = self
                                .tunnels
                                .get(&service)
                                .with_context(|| format!("missing DCP tunnel for '{service}'"))?;
                            (network::HOST_ALIAS.to_owned(), *port)
                        }
                    };
                    format_endpoint(value, endpoint.scheme(), host, port)
                }
            };
            env.push((key.clone(), resolved));
        }
        Ok(env)
    }
}

fn provider<'a>(model: &'a AppModel, endpoint: &EndpointRef) -> &'a ResourceSpec {
    model
        .resources
        .iter()
        .find(|r| r.name == endpoint.resource)
        .expect("validated endpoint provider")
}

fn format_endpoint(value: &EnvValue, scheme: &str, host: String, port: u16) -> String {
    match value {
        EnvValue::Host(_) => return host,
        EnvValue::Port(_) => return port.to_string(),
        _ => {}
    }
    let address = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    if matches!(value, EnvValue::Url(_)) {
        format!("{scheme}://{address}")
    } else {
        address
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;

    #[tokio::test]
    async fn containers_receive_internal_ports_and_only_the_referenced_host_tunnel() {
        let mut host = Host::new();
        let mut db = host.add_container("cache", "redis:7");
        let redis = db
            .tcp("redis", 6379)
            .with_endpoint_scheme("redis", "redis")
            .endpoint("redis");
        db.with_connection_string(redis.url());
        let api = host
            .add_process("api", "server")
            .listen_tcp("admin", "PORT")
            .with_endpoint_scheme("admin", "https")
            .endpoint("admin");
        host.add_container("client", "client")
            .with_reference_as("cache", "store")
            .with_reference(&api)
            .env("API_HOST", api.host())
            .env("API_PORT", api.port())
            .env("DB_ADDR", redis.address());
        host.validate().unwrap();
        let model = host.model();
        let mut client = model.resources[2].clone();
        client.env.extend(model.reference_env(&client).unwrap());
        let discovery = Discovery {
            tunnels: BTreeMap::from([("api-admin".into(), 32000)]),
            ..Default::default()
        };
        let env: BTreeMap<_, _> = discovery
            .environment(&client, model, &Observation::default())
            .await
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(
            env["ConnectionStrings__store"],
            "redis://cache.dev.internal:6379"
        );
        assert_eq!(
            env["services__api__admin__0"],
            "https://host.tanzanite.internal:32000"
        );
        assert_eq!(env["API_HOST"], "host.tanzanite.internal");
        assert_eq!(env["API_PORT"], "32000");
        assert_eq!(env["DB_ADDR"], "cache.dev.internal:6379");
    }

    #[test]
    fn ipv6_literals_are_bracketed_only_in_authorities() {
        let ep = EndpointRef {
            resource: "api".into(),
            endpoint: "http".into(),
        };
        let format = |value| format_endpoint(&value, "http", "::1".into(), 3000);
        assert_eq!(format(ep.host()), "::1");
        assert_eq!(format(ep.address()), "[::1]:3000");
        assert_eq!(format(ep.url()), "http://[::1]:3000");
    }
}
