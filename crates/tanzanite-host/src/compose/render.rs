use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use tanzanite::{
    AppModel, ContainerLifetime, DockerBuild, EndpointSpec, EndpointTarget, EnvValue, HealthCheck,
    MountSource, ResourceKindSpec, ResourceLifecycle, ResourceSpec,
};

use super::{literal, Inputs};

pub(super) fn document(model: &AppModel, host: &Path, inputs: &Inputs) -> Result<Value> {
    let mut doc = json!({"name":format!("tanzanite-{}",crate::dcp::host_id(host)), "services":{}});
    let mut ports = BTreeMap::new();
    let mut checks = BTreeMap::new();
    for spec in &model.resources {
        let reserved = spec
            .endpoints
            .iter()
            .filter_map(|ep| match ep.target {
                EndpointTarget::Fixed(port) => Some(port),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let mut dynamic = (8080u16..=u16::MAX).filter(|port| !reserved.contains(port));
        for ep in &spec.endpoints {
            let port = match ep.target {
                EndpointTarget::Fixed(port) => port,
                EndpointTarget::Dynamic { .. } => {
                    dynamic.next().context("no free Compose target port")?
                }
            };
            ports.insert((spec.name.as_str(), ep.name.as_str()), (port, ep));
        }
    }
    let ctx = ContextData {
        model,
        host,
        inputs,
        ports,
    };
    for spec in &model.resources {
        if let Some(probe) = ctx.health_check(spec)? {
            checks.insert(spec.name.as_str(), probe);
        }
    }
    let manual = model.deferred_resources();
    let tasks = model
        .resources
        .iter()
        .filter(|r| model.is_pre_start_task(r))
        .map(|r| r.name.as_str())
        .collect::<Vec<_>>();
    for spec in &model.resources {
        let mut service = ctx.service(spec, &mut doc)?;
        if let Some(probe) = checks.get(spec.name.as_str()) {
            service["healthcheck"] = probe.clone();
        }
        if manual.contains(spec.name.as_str()) {
            service["profiles"] = json!(["manual"]);
        }
        if spec.replicas > 1 {
            service["deploy"] = json!({"replicas":spec.replicas});
        }
        let mut deps = BTreeMap::new();
        if let Some(previous) = tasks.iter().take_while(|task| **task != spec.name).last() {
            deps.insert(*previous, "service_completed_successfully");
        }
        for reference in &spec.wait_for_start {
            deps.insert(&reference.name, "service_started");
        }
        for reference in &spec.wait_for_ready {
            let condition = if checks.contains_key(reference.name.as_str()) {
                "service_healthy"
            } else {
                "service_started"
            };
            deps.insert(&reference.name, condition);
        }
        for ep in &spec.wait_for {
            deps.insert(&ep.resource, "service_healthy");
        }
        for task in &spec.wait_for_completion {
            deps.insert(&task.name, "service_completed_successfully");
        }
        for (name, condition) in deps {
            service["depends_on"][name] = json!({"condition":condition});
        }
        doc["services"][&spec.name] = service;
    }
    Ok(doc)
}

struct ContextData<'a> {
    model: &'a AppModel,
    host: &'a Path,
    inputs: &'a Inputs,
    ports: BTreeMap<(&'a str, &'a str), (u16, &'a EndpointSpec)>,
}

impl ContextData<'_> {
    fn service(&self, spec: &ResourceSpec, doc: &mut Value) -> Result<Value> {
        let mut svc = json!({});
        let args = match &spec.kind {
            ResourceKindSpec::Process { args, .. } => {
                if let Some(image) = &spec.publish_image {
                    svc["image"] = json!(literal(image));
                }
                if let Some(context) = &spec.publish_dockerfile {
                    svc["build"] = build(
                        self.host,
                        &DockerBuild {
                            context: context.clone(),
                            dockerfile: "Dockerfile".into(),
                            ..Default::default()
                        },
                    )?;
                }
                ensure!(
                    svc.get("image").is_some() || svc.get("build").is_some(),
                    "process '{}' needs publish_image() or publish_dockerfile() for Compose",
                    spec.name
                );
                args
            }
            ResourceKindSpec::Container { image, options } => {
                if let Some(settings) = &options.build {
                    svc["build"] = build(self.host, settings)?;
                } else {
                    svc["image"] = json!(literal(image));
                }
                if options.lifetime == ContainerLifetime::Persistent {
                    svc["restart"] = json!("unless-stopped");
                }
                if let Some(exe) = &options.entrypoint {
                    svc["entrypoint"] = json!([literal(exe)]);
                }
                let mut mounts = vec![];
                for m in &options.mounts {
                    let mut mount = json!({"target":literal(&m.target),"read_only":m.read_only});
                    match &m.source {
                        MountSource::Bind(path) => {
                            mount["type"] = json!("bind");
                            mount["source"] = json!(absolute(self.host, path)?);
                            mount["bind"] = json!({"create_host_path":false});
                        }
                        MountSource::Volume(name) | MountSource::ProjectVolume(name) => {
                            let scoped = matches!(m.source, MountSource::ProjectVolume(_));
                            let key = if scoped {
                                format!("project-{name}")
                            } else {
                                format!("named-{name}")
                            };
                            doc["volumes"][&key] = if scoped {
                                json!({})
                            } else {
                                json!({"name":name})
                            };
                            mount["type"] = json!("volume");
                            mount["source"] = json!(key);
                        }
                    }
                    mounts.push(mount);
                }
                if !mounts.is_empty() {
                    svc["volumes"] = json!(mounts);
                }
                if !options.init_sql.is_empty() {
                    let name = format!("{}-init", spec.name);
                    doc["configs"][&name] = json!({"content":literal(&options.init_sql)});
                    svc["configs"] = json!([{"source":name,"target":"/docker-entrypoint-initdb.d/10-tanzanite.sql"}]);
                }
                &options.args
            }
        };
        if !args.is_empty() {
            svc["command"] = json!(args.iter().map(|a| literal(a)).collect::<Vec<_>>());
        }
        let mut env = self.model.reference_env(spec)?;
        env.extend(spec.env.clone());
        for (name, value) in env {
            svc["environment"][name] = json!(self.resolve(&value)?);
        }
        let mut published = BTreeSet::new();
        for ep in &spec.endpoints {
            let port = self.ports[&(spec.name.as_str(), ep.name.as_str())].0;
            if let EndpointTarget::Dynamic { port_env } = &ep.target {
                svc["environment"][port_env] = json!(port.to_string());
            }
            published.insert(port);
        }
        if !published.is_empty() {
            svc["ports"] = Value::Array(
                published
                    .into_iter()
                    .map(|target| json!({"host_ip":"127.0.0.1","target":target,"protocol":"tcp"}))
                    .collect(),
            );
        }
        if spec.lifecycle == ResourceLifecycle::StartupTask {
            svc["restart"] = json!("no");
        }
        Ok(svc)
    }

    fn resolve(&self, value: &EnvValue) -> Result<String> {
        let mut result = String::new();
        for part in value.parts() {
            match part {
                EnvValue::Literal(s) => result.push_str(&literal(s)),
                EnvValue::Parameter(name) | EnvValue::UrlParameter(name) => {
                    let param = self
                        .model
                        .parameters
                        .iter()
                        .find(|p| &p.name == name)
                        .context("unknown parameter")?;
                    result.push_str(
                        &self
                            .inputs
                            .reference(param, matches!(part, EnvValue::UrlParameter(_))),
                    );
                }
                _ => {
                    let ep = part.endpoint().context("unexpected expression part")?;
                    let (port, endpoint) =
                        self.ports[&(ep.resource.as_str(), ep.endpoint.as_str())];
                    let host = &ep.resource;
                    match part {
                        EnvValue::Url(_) => {
                            result.push_str(&format!("{}://{host}:{port}", endpoint.scheme()))
                        }
                        EnvValue::Host(_) => result.push_str(host),
                        EnvValue::Port(_) => result.push_str(&port.to_string()),
                        _ => result.push_str(&format!("{host}:{port}")),
                    }
                }
            }
        }
        Ok(result)
    }

    fn health_check(&self, spec: &ResourceSpec) -> Result<Option<Value>> {
        let mut probes = BTreeSet::new();
        if let Some(cmd) = &spec.publish_health_check {
            probes.insert(format!("({cmd})"));
        } else {
            for check in &spec.health_checks {
                let Some(ep) = check.endpoint(spec) else {
                    bail!(
                        "custom health check on '{}' requires publish_health_check() for Compose",
                        spec.name
                    );
                };
                let (port, endpoint) = self.ports[&(spec.name.as_str(), ep)];
                let cmd = match check {
                    HealthCheck::Http { path, .. } => {
                        let scheme = if endpoint.scheme().eq_ignore_ascii_case("https") {
                            "https"
                        } else {
                            "http"
                        };
                        let url =
                            format!("{scheme}://127.0.0.1:{port}{}", path.replace('\'', "'\\''"));
                        format!("(curl -fsS '{url}' >/dev/null || wget -q -O /dev/null '{url}')")
                    }
                    _ => tcp_probe(port),
                };
                probes.insert(cmd);
            }
        }
        for ep in self
            .model
            .resources
            .iter()
            .flat_map(|s| &s.wait_for)
            .filter(|ep| ep.resource == spec.name)
        {
            if spec.publish_health_check.is_none() {
                probes.insert(tcp_probe(
                    self.ports[&(ep.resource.as_str(), ep.endpoint.as_str())].0,
                ));
            }
        }
        if probes.is_empty() {
            return Ok(None);
        }
        let policy = &spec.health_policy;
        let script = probes.into_iter().collect::<Vec<_>>().join(" && ");
        Ok(Some(json!({"test":["CMD-SHELL",literal(&script)],
            "interval":format!("{}ms",policy.interval.as_millis().max(1)),
            "timeout":format!("{}ms",policy.timeout.as_millis().max(1)),
            "retries":policy.retries.saturating_add(1),
            "start_period":"30s"
        })))
    }
}

fn tcp_probe(port: u16) -> String {
    format!("(nc -z 127.0.0.1 {port} || bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}')")
}

fn absolute(host: &Path, path: &Path) -> Result<String> {
    let path = host
        .join(path)
        .canonicalize()
        .with_context(|| format!("resolve Compose path '{}'", path.display()))?;
    let value = path.to_str().context("Compose paths must be UTF-8")?;
    #[cfg(windows)]
    let value = value.strip_prefix(r"\\?\").unwrap_or(value);
    Ok(literal(value))
}

fn build(host: &Path, spec: &DockerBuild) -> Result<Value> {
    let context = absolute(host, &spec.context)?;
    let file = host.join(&spec.context).join(&spec.dockerfile);
    ensure!(file.is_file(), "Dockerfile missing at '{}'", file.display());
    let dockerfile = spec
        .dockerfile
        .to_str()
        .context("Dockerfile path must be UTF-8")?;
    let mut config = json!({"context":context,"dockerfile":literal(dockerfile)});
    if let Some(stage) = &spec.stage {
        config["target"] = json!(literal(stage));
    }
    for (name, value) in &spec.args {
        config["args"][name] = json!(literal(value));
    }
    Ok(config)
}
