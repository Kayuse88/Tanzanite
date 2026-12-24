//! Materialize references using the network visible to each consumer.
//! DCP Services and tunnel ports belong to the run, not to an individual PID.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use tanzanite::{
    service_name, AppModel, EndpointRef, EndpointTarget, EnvValue, ResourceKindSpec, ResourceSpec,
};
use uuid::Uuid;

use crate::dcp::{network, DcpClient};
use crate::observe::Observation;
use crate::parameters::Parameters;

#[derive(Default)]
pub(crate) struct Discovery {
    collector: Option<String>,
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
        host: &Path,
        collector: Option<std::net::SocketAddr>,
    ) -> Result<()> {
        let mut servers = BTreeSet::new();
        for consumer in &model.resources {
            if !matches!(consumer.kind, ResourceKindSpec::Container { .. }) {
                continue;
            }
            if let Some(address) =
                collector.filter(|_| crate::environment::container_otel(consumer))
            {
                self.members.insert(consumer.name.clone());
                if self.collector.is_none() {
                    let service = format!("otlp-{}", run_id.simple());
                    client.collector_service(&service, address).await?;
                    servers.insert(service.clone());
                    self.collector = Some(service);
                }
            }
            for ep in consumer.env.values().flat_map(EnvValue::endpoints) {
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
        // Only networks with persistent members need a stable engine identity.
        let persistent = model
            .resources
            .iter()
            .any(|r| self.members.contains(&r.name) && r.is_persistent_container());
        client
            .create_network(run_id, persistent.then_some(host))
            .await?;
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
        parameters: &Parameters,
    ) -> Result<Vec<(String, String)>> {
        let mut env = Vec::with_capacity(spec.env.len());
        for (key, value) in &spec.env {
            let resolved = match &spec.kind {
                ResourceKindSpec::Process { .. } => loop {
                    if let Some(value) = local_value(value, model, observed, parameters)? {
                        break value;
                    }
                    observed.change_or_tick().await;
                },
                ResourceKindSpec::Container { .. } => expand(value, parameters, |ep, part| {
                    self.container_endpoint(model, ep, part).map(Some)
                })?
                .context("missing container endpoint")?,
            };
            env.push((key.clone(), resolved));
        }
        if let Some(service) = self
            .collector
            .as_ref()
            .filter(|_| crate::environment::container_otel(spec))
        {
            let port = self
                .tunnels
                .get(service)
                .context("missing dashboard OTLP tunnel")?;
            env.push((
                "OTEL_EXPORTER_OTLP_ENDPOINT".into(),
                format!("http://{}:{port}", network::HOST_ALIAS),
            ));
            env.push((
                "OTEL_EXPORTER_OTLP_PROTOCOL".into(),
                crate::environment::protocol(spec).into(),
            ));
            if !spec.env.contains_key("OTEL_SERVICE_NAME") {
                env.push(("OTEL_SERVICE_NAME".into(), spec.name.clone()));
            }
        }
        Ok(env)
    }

    fn container_endpoint(
        &self,
        model: &AppModel,
        ep: &EndpointRef,
        part: &EnvValue,
    ) -> Result<String> {
        let target = provider(model, ep);
        let endpoint = target
            .endpoints
            .iter()
            .find(|e| e.name == ep.endpoint)
            .expect("validated endpoint reference");
        let service = service_name(&ep.resource, &ep.endpoint);
        let (host, port) = match &target.kind {
            ResourceKindSpec::Container { .. } => {
                let EndpointTarget::Fixed(port) = endpoint.target else {
                    anyhow::bail!("container endpoint '{service}' has no target port");
                };
                (network::alias(&target.name), port)
            }
            ResourceKindSpec::Process { .. } => {
                let port = self
                    .tunnels
                    .get(&service)
                    .with_context(|| format!("missing DCP tunnel for '{service}'"))?;
                (network::HOST_ALIAS.to_owned(), *port)
            }
        };
        Ok(format_endpoint(part, endpoint.scheme(), host, port))
    }
}

/// In-process fixtures and child processes use exactly the same endpoint
/// projection. Return None until DCP has published every required address.
pub(crate) fn local_value(
    value: &EnvValue,
    model: &AppModel,
    observed: &Observation,
    parameters: &Parameters,
) -> Result<Option<String>> {
    expand(value, parameters, |ep, part| {
        let Some(addr) = observed.front(&service_name(&ep.resource, &ep.endpoint))? else {
            return Ok(None);
        };
        let endpoint = provider(model, ep)
            .endpoints
            .iter()
            .find(|e| e.name == ep.endpoint)
            .context("missing endpoint declaration")?;
        Ok(Some(format_endpoint(
            part,
            endpoint.scheme(),
            addr.ip().to_string(),
            addr.port(),
        )))
    })
}

fn expand(
    value: &EnvValue,
    parameters: &Parameters,
    endpoint: impl Fn(&EndpointRef, &EnvValue) -> Result<Option<String>>,
) -> Result<Option<String>> {
    let mut result = String::new();
    for part in value.parts() {
        match part {
            EnvValue::Literal(text) => result.push_str(text),
            EnvValue::Parameter(name) => result.push_str(parameters.get(name)?),
            EnvValue::UrlParameter(name) => result.push_str(
                &tanzanite::discovery::encode_component(parameters.get(name)?),
            ),
            _ => {
                let ep = part.endpoint().context("invalid expression part")?;
                let Some(address) = endpoint(ep, part)? else {
                    return Ok(None);
                };
                result.push_str(&address);
            }
        }
    }
    Ok(Some(result))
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
    async fn web_endpoints_publish_distinct_urls_to_container_consumers() {
        let host = Host::new();
        let api = host
            .add_container("api", "server")
            .http_endpoint(8080)
            .https_endpoint(8443);
        host.add_container("web", "web")
            .reference(api)
            .env("SECURE_URL", api.get_endpoint("https").url());
        let app = host.build().unwrap();
        let model = app.model();
        let mut web = model.resources[1].clone();
        web.env.extend(model.reference_env(&web).unwrap());
        let env: BTreeMap<_, _> = Discovery::default()
            .environment(&web, model, &Observation::default(), &Parameters::default())
            .await
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(
            env["services__api__http__0"],
            "http://api.dev.internal:8080"
        );
        assert_eq!(
            env["services__api__https__0"],
            "https://api.dev.internal:8443"
        );
        assert_eq!(env["SECURE_URL"], env["services__api__https__0"]);
    }

    #[tokio::test]
    async fn containers_receive_internal_ports_and_only_the_referenced_host_tunnel() {
        let host = Host::new();
        let db = host.add_container("cache", "redis:7");
        let redis = db
            .endpoint("redis", 6379)
            .endpoint_scheme("redis", "redis")
            .get_endpoint("redis");
        db.connection_string(redis.url());
        let api = host
            .add_process("api", "server")
            .endpoint("admin", "PORT")
            .endpoint_scheme("admin", "https")
            .get_endpoint("admin");
        host.add_container("client", "client")
            .reference_as(db, "store")
            .reference(&api)
            .env("API_HOST", api.host())
            .env("API_PORT", api.port())
            .env("DB_ADDR", redis.address());
        let app = host.build().unwrap();
        let model = app.model();
        let mut client = model.resources[2].clone();
        client.env.extend(model.reference_env(&client).unwrap());
        let discovery = Discovery {
            tunnels: BTreeMap::from([("api-admin".into(), 32000)]),
            ..Default::default()
        };
        let env: BTreeMap<_, _> = discovery
            .environment(
                &client,
                model,
                &Observation::default(),
                &Parameters::default(),
            )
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

#[tokio::test]
#[ignore = "requires the pinned DCP, Docker and redis:7"]
async fn container_otel_tunnel_reaches_the_collector() -> Result<()> {
    use crate::dcp::{ContainerRequest, DcpSession};
    use std::{sync::Arc, time::Duration};
    use tokio::time::timeout;
    let host = crate::Host::new();
    host.add_container("sender","redis:7").otel().entrypoint("bash").args(["-ec",r#"
test "$OTEL_SERVICE_NAME" = sender
test "$OTEL_EXPORTER_OTLP_PROTOCOL" = http/protobuf
port="${OTEL_EXPORTER_OTLP_ENDPOINT##*:}"
exec 3<>"/dev/tcp/host.tanzanite.internal/$port"
printf 'POST /v1/logs HTTP/1.1\r\nHost: local\r\nContent-Length: 2\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}' >&3
cat <&3
"#]);
    let model = host.build()?.model().clone();
    let temp = tempfile::tempdir()?;
    let parameters = Parameters::default();
    let mut session = DcpSession::start_cancelable(
        &temp.path().join("dcp"),
        true,
        &parameters,
        std::future::pending(),
    )
    .await?;
    let client = session.client();
    let observed = Arc::new(Observation::default());
    let watches = observed.start(&client, &model);
    let result = timeout(Duration::from_secs(45), async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let mut discovery = Discovery::default();
        discovery
            .provision(
                &model,
                &client,
                &observed,
                Uuid::new_v4(),
                temp.path(),
                Some(address),
            )
            .await?;
        let spec = &model.resources[0];
        let env = discovery
            .environment(spec, &model, &observed, &parameters)
            .await?;
        ContainerRequest::prepare(spec, temp.path(), &env, discovery.network("sender"))?
            .register(&client, "sender")
            .await?;
        let (mut stream, _) = listener.accept().await?;
        use tokio::io::AsyncReadExt;
        let mut request = [0; 19];
        stream.read_exact(&mut request).await?;
        anyhow::ensure!(&request == b"POST /v1/logs HTTP/");
        Ok::<_, anyhow::Error>(())
    })
    .await;
    drop(watches);
    session.shutdown().await?;
    result?
}
