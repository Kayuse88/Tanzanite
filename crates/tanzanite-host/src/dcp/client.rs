use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header, Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use tanzanite::{EndpointTarget, ResourceStatus};

const API: &str = "usvc-dev.developer.microsoft.com/v1";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Service,
    Endpoint,
    Container,
    Executable,
    Network,
    Tunnel,
}

impl Kind {
    fn collection(self) -> &'static str {
        match self {
            Self::Service => "services",
            Self::Endpoint => "endpoints",
            Self::Container => "containers",
            Self::Executable => "executables",
            Self::Network => "containernetworks",
            Self::Tunnel => "containernetworktunnelproxies",
        }
    }

    fn singular(self) -> &'static str {
        match self {
            Self::Service => "Service",
            Self::Endpoint => "Endpoint",
            Self::Container => "Container",
            Self::Executable => "Executable",
            Self::Network => "ContainerNetwork",
            Self::Tunnel => "ContainerNetworkTunnelProxy",
        }
    }
}

// DCP writes one selected cluster and one bearer token to this session's private kubeconfig.
#[derive(Deserialize)]
struct Kubeconfig {
    #[serde(rename = "current-context")]
    current_context: String,
    contexts: Vec<NamedContext>,
    clusters: Vec<NamedCluster>,
    users: Vec<NamedUser>,
}
#[derive(Deserialize)]
struct NamedContext {
    name: String,
    context: ContextRef,
}
#[derive(Deserialize)]
struct ContextRef {
    cluster: String,
    user: String,
}
#[derive(Deserialize)]
struct NamedCluster {
    name: String,
    cluster: Cluster,
}
#[derive(Deserialize)]
struct Cluster {
    server: String,
    #[serde(rename = "certificate-authority-data")]
    ca: String,
}
#[derive(Deserialize)]
struct NamedUser {
    name: String,
    user: User,
}
#[derive(Deserialize)]
struct User {
    token: String,
}

#[derive(Clone)]
pub struct DcpClient {
    http: Client,
    base: Url,
}
impl DcpClient {
    pub(crate) fn from_config(bytes: &[u8]) -> Result<Self> {
        let config: Kubeconfig = serde_yaml::from_slice(bytes).context("read DCP kubeconfig")?;
        let context = config
            .contexts
            .iter()
            .find(|c| c.name == config.current_context)
            .context("missing current context in DCP kubeconfig")?;
        let cluster = &config
            .clusters
            .iter()
            .find(|c| c.name == context.context.cluster)
            .context("missing DCP cluster")?
            .cluster;
        let token = &config
            .users
            .iter()
            .find(|u| u.name == context.context.user)
            .context("missing DCP user")?
            .user
            .token;
        ensure!(!token.is_empty(), "missing DCP bearer token");
        let base = Url::parse(&cluster.server)?;
        let host = base.host_str().context("missing DCP API host")?;
        let is_local = host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        ensure!(
            is_local && base.scheme() == "https",
            "expected a loopback HTTPS DCP API endpoint"
        );

        let cert = STANDARD.decode(&cluster.ca).context("decode DCP CA")?;
        let mut auth = header::HeaderValue::from_str(&format!("Bearer {token}"))?;
        auth.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, auth);
        let http = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_pem(&cert)?)
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(3))
            .build()?;
        Ok(Self { http, base })
    }

    fn url(&self, kind: Kind, name: Option<&str>, subresource: Option<&str>) -> Url {
        let mut url = self.base.clone();
        let mut path = url.path_segments_mut().expect("absolute HTTPS URL");
        path.clear().extend([
            "apis",
            "usvc-dev.developer.microsoft.com",
            "v1",
            kind.collection(),
        ]);
        if let Some(name) = name {
            path.push(name);
        }
        if let Some(sub) = subresource {
            path.push(sub);
        }
        drop(path);
        url
    }

    async fn send(request: RequestBuilder) -> Result<Response> {
        let response = request.send().await.context("send DCP API request")?;
        if !response.status().is_success() {
            let status = response.status();
            let path = response.url().path().to_owned();
            let text = tokio::time::timeout(Duration::from_secs(2), response.text())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            let detail: String = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["message"].as_str().map(String::from))
                .unwrap_or(text)
                .chars()
                .take(1024)
                .collect();
            bail!("DCP {path} returned {status}: {detail}");
        }
        Ok(response)
    }

    pub async fn list_versioned(&self, kind: Kind) -> Result<(Vec<Value>, String)> {
        #[derive(Deserialize)]
        struct Meta {
            #[serde(rename = "resourceVersion", default)]
            version: String,
        }
        #[derive(Deserialize)]
        struct List {
            items: Vec<Value>,
            metadata: Meta,
        }
        let response = Self::send(
            self.http
                .get(self.url(kind, None, None))
                .timeout(REQUEST_TIMEOUT),
        )
        .await?;
        let list: List = response.json().await.context("decode DCP resource list")?;
        Ok((list.items, list.metadata.version))
    }

    pub async fn list(&self, kind: Kind) -> Result<Vec<Value>> {
        Ok(self.list_versioned(kind).await?.0)
    }

    pub(super) async fn get(&self, kind: Kind, name: &str) -> Result<Option<Value>> {
        let res = self
            .http
            .get(self.url(kind, Some(name), None))
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        if res.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(res.error_for_status()?.json().await?))
    }

    // Watch and follow responses must be allowed to outlive a normal API request.
    pub async fn watch(&self, kind: Kind, resource_version: &str) -> Result<Response> {
        let req = self.http.get(self.url(kind, None, None)).query(&[
            ("watch", "true"),
            ("resourceVersion", resource_version),
            ("timeoutSeconds", "300"),
        ]);
        tokio::time::timeout(REQUEST_TIMEOUT, Self::send(req))
            .await
            .context("opening DCP watch")?
    }

    pub async fn log(
        &self,
        kind: Kind,
        name: &str,
        source: &str,
        follow: bool,
    ) -> Result<Response> {
        let req = self
            .http
            .get(self.url(kind, Some(name), Some("log")))
            .query(&[
                ("source", source),
                ("follow", if follow { "true" } else { "false" }),
            ]);
        tokio::time::timeout(REQUEST_TIMEOUT, Self::send(req))
            .await
            .context("opening DCP log stream")?
    }

    pub(super) async fn create(
        &self,
        kind: Kind,
        name: &str,
        producers: &[Value],
        spec: Value,
    ) -> Result<()> {
        let mut metadata = json!({"name":name});
        if !producers.is_empty() {
            metadata["annotations"] =
                json!({"service-producer": serde_json::to_string(&producers)?});
        }
        let body =
            json!({"apiVersion": API, "kind":kind.singular(),"metadata":metadata,"spec":spec});
        // A lost POST response is ambiguous. Let the caller observe the outcome
        // instead of retrying a create that could duplicate a workload.
        Self::send(
            self.http
                .post(self.url(kind, None, None))
                .timeout(REQUEST_TIMEOUT)
                .json(&body),
        )
        .await
        .with_context(|| format!("register {} {name}", kind.singular()))?;
        Ok(())
    }

    pub(crate) async fn stop_workload(&self, kind: Kind, name: &str) -> Result<()> {
        // Leave the workload registered so its last console output stays readable.
        Self::send(
            self.http
                .patch(self.url(kind, Some(name), None))
                .timeout(REQUEST_TIMEOUT)
                .header(header::CONTENT_TYPE, "application/json-patch+json")
                .json(&json!([{"op": "add", "path": "/spec/stop", "value": true}])),
        )
        .await
        .with_context(|| format!("stop {} {name}", kind.singular()))?;
        Ok(())
    }

    pub(crate) async fn delete_workload(&self, kind: Kind, name: &str) -> Result<()> {
        let response = self
            .http
            .delete(self.url(kind, Some(name), None))
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        if response.status() != StatusCode::NOT_FOUND {
            response
                .error_for_status()
                .with_context(|| format!("remove {} {name}", kind.singular()))?;
        }
        Ok(())
    }

    pub async fn create_service(&self, name: &str) -> Result<()> {
        self.create(
            Kind::Service,
            name,
            &[],
            json!({"protocol":"TCP","addressAllocationMode":"IPv4ZeroOne"}),
        )
        .await
    }

    pub async fn create_container(
        &self,
        name: &str,
        image: &str,
        ports: &[(String, u16)],
        env: &[(String, String)],
        network: Option<&str>,
    ) -> Result<()> {
        let mut published: Vec<_> = ports.iter().map(|(_, p)| *p).collect();
        published.sort_unstable();
        published.dedup();
        let bindings: Vec<_> = published
            .into_iter()
            .map(|p| json!({"containerPort":p,"hostIP":"127.0.0.1","protocol":"TCP"}))
            .collect();
        let producers: Vec<_> = ports
            .iter()
            .map(|(service, port)| json!({"serviceName":service,"port":port}))
            .collect();
        let mut spec = json!({"image":image,"mode":"session","ports":bindings,"env":env_vars(env)});
        if let Some(network) = network {
            spec["networks"] = json!([{"name": network, "aliases": [super::network::alias(name)]}]);
        }
        self.create(Kind::Container, name, &producers, spec).await
    }

    pub async fn create_executable(
        &self,
        name: &str,
        program: &Path,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
        ports: &[(String, EndpointTarget)],
    ) -> Result<()> {
        let args: Vec<_> = args.iter().map(|arg| literal(arg)).collect();
        let mut variables = env_vars(env);
        let mut producers = Vec::with_capacity(ports.len());
        for (service, target) in ports {
            let mut producer = json!({"serviceName":service, "address":"127.0.0.1"});
            match target {
                EndpointTarget::Fixed(port) => producer["port"] = json!(port),
                EndpointTarget::Dynamic { port_env } => {
                    ensure!(
                        !variables
                            .iter()
                            .any(|v| v["name"].as_str() == Some(port_env)),
                        "multiple values for environment variable {port_env} on {name}"
                    );
                    // DCP reserves the backend port for this executable + service. The
                    // public-facing Service has a separate address for its clients.
                    let quoted = serde_json::to_string(service)?;
                    let template = format!("{{{{- portForServing {quoted} -}}}}");
                    variables.push(json!({"name":port_env, "value":template}));
                }
            }
            producers.push(producer);
        }
        let spec = json!({
            "executablePath": program.to_str().context("DCP executable path must be UTF-8")?,
            "args": args, "workingDirectory": cwd.to_str().context("DCP working directory must be UTF-8")?,
            "mode": "session", "executionType": "Process", "env": variables
        });
        self.create(Kind::Executable, name, &producers, spec).await
    }

    #[cfg(test)]
    pub(super) async fn service_address(&self, name: &str) -> Result<Option<SocketAddr>> {
        match self.get(Kind::Service, name).await? {
            Some(svc) => effective_address(&svc),
            None => Ok(None),
        }
    }

    #[cfg(test)]
    pub(super) async fn backend_address(&self, service: &str) -> Result<Option<SocketAddr>> {
        for resource in self.list(Kind::Endpoint).await? {
            if resource
                .pointer("/spec/serviceName")
                .and_then(Value::as_str)
                == Some(service)
            {
                if let Some(address) = endpoint_address(&resource)? {
                    return Ok(Some(address));
                }
            }
        }
        Ok(None)
    }

    pub(crate) async fn execution(&self, new_status: Option<&str>) -> Result<Value> {
        let url = self.base.join("/admin/execution")?;
        let request = match new_status {
            Some(status) => self
                .http
                .request(Method::PATCH, url)
                .header(header::CONTENT_TYPE, "application/merge-patch+json")
                .json(&json!({"status":status,"shutdownResourceCleanup":"Full"})),
            None => self.http.get(url),
        };
        let response = Self::send(request.timeout(REQUEST_TIMEOUT)).await?;
        if response.status() == StatusCode::NO_CONTENT {
            // Repeating a transition already in progress returns no document.
            return Ok(json!({"status": new_status}));
        }
        Ok(response.json().await?)
    }
}

fn literal(text: &str) -> String {
    // DCP evaluates Go template actions in all arguments and env values.
    text.replace("{{", "{{\"{{\"}}")
}
fn env_vars(env: &[(String, String)]) -> Vec<Value> {
    env.iter()
        .map(|(key, value)| json!({"name":key,"value":literal(value)}))
        .collect()
}

fn socket(addr: &Value, port: &Value) -> Result<Option<SocketAddr>> {
    let (Some(addr), Some(port)) = (
        addr.as_str().filter(|s| !s.is_empty()),
        port.as_u64().filter(|p| *p > 0),
    ) else {
        return Ok(None);
    };
    let ip: IpAddr = if addr == "localhost" {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        addr.trim_matches(['[', ']'])
            .parse()
            .with_context(|| format!("invalid DCP IP address {addr}"))?
    };
    Ok(Some(SocketAddr::new(ip, port.try_into()?)))
}
pub fn effective_address(obj: &Value) -> Result<Option<SocketAddr>> {
    socket(
        &obj["status"]["effectiveAddress"],
        &obj["status"]["effectivePort"],
    )
}
pub fn endpoint_address(obj: &Value) -> Result<Option<SocketAddr>> {
    socket(&obj["spec"]["address"], &obj["spec"]["port"])
}

pub fn workload_status(kind: Kind, obj: &Value) -> Result<ResourceStatus> {
    let resource_kind = match kind {
        Kind::Container => "container",
        Kind::Executable => "process",
        _ => bail!("expected a DCP workload"),
    };
    let status = &obj["status"];
    let state = status["state"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Starting");
    let message = status["message"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            status["exitCode"]
                .as_i64()
                .filter(|code| *code >= 0)
                .map(|code| format!("exit code {code}"))
        });
    Ok(ResourceStatus {
        name: obj["metadata"]["name"]
            .as_str()
            .context("DCP resource is missing its name")?
            .to_owned(),
        kind: resource_kind.to_owned(),
        state: state.to_owned(),
        pid: status["pid"]
            .as_u64()
            .filter(|pid| *pid > 0 && state == "Running")
            .and_then(|pid| u32::try_from(pid).ok()),
        endpoints: Default::default(),
        message,
        health: None,
        health_message: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_process_does_not_advertise_a_reusable_pid() {
        let mut obj = json!({"metadata":{"name":"worker"}, "status":{"state":"Running","pid":12}});
        assert_eq!(
            workload_status(Kind::Executable, &obj).unwrap().pid,
            Some(12)
        );
        obj["status"]["state"] = json!("Finished");
        obj["status"]["exitCode"] = json!(2);
        let status = workload_status(Kind::Executable, &obj).unwrap();
        assert_eq!(status.pid, None);
        assert_eq!(status.message.as_deref(), Some("exit code 2"));
    }
}
