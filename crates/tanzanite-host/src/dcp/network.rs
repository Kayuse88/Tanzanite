//! Private DCP network for containers that exchange endpoint references.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tokio::time::sleep;
use uuid::Uuid;

use super::{DcpClient, Kind};

pub(crate) const NETWORK: &str = "tanzanite";
pub(crate) const HOST_ALIAS: &str = "host.tanzanite.internal";
const PROXY: &str = "tanzanite-host";

pub(crate) fn alias(resource: &str) -> String {
    format!("{resource}.dev.internal")
}

impl DcpClient {
    /// Forward only the dedicated ingest socket. No browser or control
    /// endpoint (including telemetry history) is reachable through this route.
    pub(crate) async fn collector_service(
        &self,
        name: &str,
        address: std::net::SocketAddr,
    ) -> Result<()> {
        self.create_service(name).await?;
        self.create(
            Kind::Endpoint,
            name,
            &[],
            json!({
                "serviceName":name,"address":address.ip().to_string(),
                "port":address.port(),"protocol":"TCP"
            }),
        )
        .await
    }

    pub(crate) async fn create_network(
        &self,
        run_id: Uuid,
        persistent_host: Option<&Path>,
    ) -> Result<()> {
        let id = persistent_host.map_or_else(|| run_id.to_string(), super::container::host_id);
        self.create(
            Kind::Network,
            NETWORK,
            &[],
            json!({
                "networkName": format!("tanzanite-{id}"), "ipv6": false,
                "persistent": persistent_host.is_some()
            }),
        )
        .await?;
        self.wait_running(Kind::Network, NETWORK).await?;
        Ok(())
    }

    async fn wait_running(&self, kind: Kind, name: &str) -> Result<Value> {
        loop {
            let object = self
                .get(kind, name)
                .await?
                .with_context(|| format!("DCP {kind:?} '{name}' disappeared"))?;
            let status = &object["status"];
            match status["state"].as_str() {
                Some("Running") => return Ok(object),
                Some("Failed" | "FailedToStart" | "NotFound" | "Removed") => {
                    bail!(
                        "DCP {kind:?} '{name}' failed: {}",
                        status["message"].as_str().unwrap_or("unknown error")
                    )
                }
                _ => sleep(Duration::from_millis(200)).await,
            }
        }
    }

    /// A single proxy multiplexes all referenced host services. Each target
    /// has its own proxyless client Service and DCP-assigned network port.
    pub(crate) async fn create_tunnels(
        &self,
        servers: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, u16>> {
        let mut tunnels = Vec::new();
        let mut clients = BTreeMap::new();
        for server in servers {
            let client = format!("tunnel-{}", Uuid::new_v4().simple());
            self.create(
                Kind::Service,
                &client,
                &[],
                json!({
                    "addressAllocationMode":"Proxyless", "protocol":"TCP"
                }),
            )
            .await?;
            tunnels.push(json!({
                "name":client,
                "serverServiceNamespace":"", "serverServiceName":server,
                "clientServiceNamespace":"", "clientServiceName":client
            }));
            clients.insert(client, server);
        }
        let mut spec = json!({
            "containerNetworkName":NETWORK, "aliases":[HOST_ALIAS], "tunnels":tunnels
        });
        if let Ok(image) = std::env::var("TANZANITE_TUNNEL_BASE_IMAGE") {
            spec["baseImage"] = json!(image);
        }
        self.create(Kind::Tunnel, PROXY, &[], spec).await?;
        loop {
            let proxy = self.wait_running(Kind::Tunnel, PROXY).await?;
            let mut ports = BTreeMap::new();
            for status in proxy["status"]["tunnelStatuses"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let Some(server) = status["name"].as_str().and_then(|n| clients.get(n)) else {
                    continue;
                };
                match status["state"].as_str() {
                    Some("Ready") => {
                        let port = status["clientProxyPort"]
                            .as_u64()
                            .and_then(|p| u16::try_from(p).ok())
                            .filter(|p| *p != 0)
                            .context("invalid DCP tunnel port")?;
                        ports.insert((*server).clone(), port);
                    }
                    Some("Failed") => bail!(
                        "DCP tunnel to '{server}' failed: {}",
                        status["errorMessage"].as_str().unwrap_or("unknown error")
                    ),
                    _ => {}
                }
            }
            if ports.len() == clients.len() {
                return Ok(ports);
            }
            sleep(Duration::from_millis(200)).await;
        }
    }
}
