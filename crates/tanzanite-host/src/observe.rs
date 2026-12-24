use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::dcp::{effective_address, endpoint_address, workload_status, DcpClient, Kind};
use anyhow::{bail, Context, Result};
use futures_util::TryStreamExt;
use serde_json::Value;
use tanzanite::{
    AppModel, HealthReport, HealthStatus, ResourceKindSpec, ResourceLifecycle, ResourceSpec,
    ResourceStatus,
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio_util::io::StreamReader;
use tokio_util::sync::CancellationToken;

use tanzanite::service_name;

pub(crate) fn kind(spec: &ResourceSpec) -> Kind {
    match spec.kind {
        ResourceKindSpec::Process { .. } => Kind::Executable,
        ResourceKindSpec::Container { .. } => Kind::Container,
    }
}

pub(crate) fn terminal(state: &str) -> bool {
    matches!(
        state.to_ascii_lowercase().as_str(),
        "finished"
            | "exited"
            | "failed"
            | "failedtostart"
            | "terminated"
            | "notfound"
            | "unknown"
            | "stopped"
    )
}

#[derive(Default)]
pub(crate) struct Observation {
    // Each resource kind has exactly one writer, which replaces its full snapshot
    // after a disconnect before applying further watch events.
    objects: RwLock<BTreeMap<Kind, BTreeMap<String, Value>>>,
    health: RwLock<BTreeMap<String, HealthSnapshot>>,
    completed: RwLock<BTreeSet<String>>,
    changed: Notify,
}

#[derive(Default)]
struct HealthSnapshot {
    reset: CancellationToken,
    report: Option<HealthReport>,
}

impl Observation {
    pub(crate) fn start(self: &Arc<Self>, client: &DcpClient, model: &AppModel) -> JoinSet<()> {
        let mut tasks = JoinSet::new();
        let mut kinds: std::collections::BTreeSet<_> = model.resources.iter().map(kind).collect();
        if model
            .resources
            .iter()
            .any(|r| !r.endpoints.is_empty() || crate::environment::container_otel(r))
        {
            kinds.extend([Kind::Service, Kind::Endpoint]);
        }
        for kind in kinds {
            let store = self.clone();
            let client = client.clone();
            tasks.spawn(async move {
                let mut delay = Duration::from_millis(150);
                loop {
                    if let Err(error) = store.observe(&client, kind).await {
                        eprintln!("DCP {kind:?} watch interrupted: {error:#}");
                        delay = (delay * 2).min(Duration::from_secs(3));
                    } else {
                        delay = Duration::from_millis(150);
                    }
                    tokio::time::sleep(delay).await;
                }
            });
        }
        tasks
    }

    async fn observe(&self, client: &DcpClient, kind: Kind) -> Result<()> {
        let (list, version) = client.list_versioned(kind).await?;
        let mut by_name = BTreeMap::new();
        for obj in list {
            by_name.insert(name(&obj)?.to_owned(), obj);
        }
        self.objects.write().unwrap().insert(kind, by_name);
        self.changed.notify_waiters();

        let response = client.watch(kind, &version).await?;
        let bytes = response.bytes_stream().map_err(io::Error::other);
        let mut lines = BufReader::new(StreamReader::new(bytes)).lines();
        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            let event: Value = serde_json::from_str(&line)?;
            let object = &event["object"];
            match event["type"].as_str() {
                Some("ADDED" | "MODIFIED") => {
                    self.objects
                        .write()
                        .unwrap()
                        .entry(kind)
                        .or_default()
                        .insert(name(object)?.to_owned(), object.clone());
                }
                Some("DELETED") => {
                    self.objects
                        .write()
                        .unwrap()
                        .entry(kind)
                        .or_default()
                        .remove(name(object)?);
                }
                Some("BOOKMARK") => continue,
                Some("ERROR") => bail!("watch returned {}", object["reason"]),
                _ => bail!("invalid watch event"),
            }
            self.changed.notify_waiters();
        }
        Ok(())
    }

    pub(crate) async fn change_or_tick(&self) {
        // TCP readiness can change without a DCP object changing.
        let _ = tokio::time::timeout(Duration::from_millis(200), self.changed.notified()).await;
    }

    pub(crate) fn health_reset(&self, name: &str) -> CancellationToken {
        self.health
            .write()
            .unwrap()
            .entry(name.to_owned())
            .or_default()
            .reset
            .clone()
    }

    pub(crate) fn reset_health(&self, name: &str) {
        if let Some(snapshot) = self.health.write().unwrap().remove(name) {
            snapshot.reset.cancel();
            self.changed.notify_waiters();
        }
    }

    pub(crate) fn record_health(
        &self,
        name: &str,
        reset: &CancellationToken,
        report: HealthReport,
    ) {
        let mut health = self.health.write().unwrap();
        // A response from before a restart cannot satisfy the new workload's readiness.
        if reset.is_cancelled() {
            return;
        }
        let snapshot = health.get_mut(name).expect("active health monitor");
        if snapshot.report.as_ref() != Some(&report) {
            snapshot.report = Some(report);
            self.changed.notify_waiters();
        }
    }

    pub(crate) fn front(&self, service: &str) -> Result<Option<SocketAddr>> {
        let objects = self.objects.read().unwrap();
        match objects
            .get(&Kind::Service)
            .and_then(|services| services.get(service))
        {
            Some(obj) => effective_address(obj),
            None => Ok(None),
        }
    }

    /// Return the advertised backends in the same order as spec.instances().
    /// Each port must belong to the right workload, even when a service has
    /// more than nine replicas or stale objects are disappearing on restart.
    pub(crate) fn backends(&self, spec: &ResourceSpec, endpoint: &str) -> Result<Vec<SocketAddr>> {
        let service = service_name(&spec.name, endpoint);
        let objects = self.objects.read().unwrap();
        let mut addresses = BTreeMap::new();
        if let Some(endpoints) = objects.get(&Kind::Endpoint) {
            for obj in endpoints.values() {
                if obj.pointer("/spec/serviceName").and_then(Value::as_str) != Some(&service) {
                    continue;
                }
                let Some(addr) = endpoint_address(obj)? else {
                    continue;
                };
                let owner = if spec.replicas == 1 {
                    spec.name.as_str()
                } else {
                    obj.pointer("/metadata/ownerReferences/0/name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                };
                if addresses.insert(owner, addr).is_some() {
                    return Ok(Vec::new());
                }
            }
        }
        Ok(spec
            .instances()
            .filter_map(|instance| addresses.remove(instance.as_str()))
            .collect())
    }

    pub(crate) fn registered(&self, spec: &ResourceSpec) -> bool {
        self.objects
            .read()
            .unwrap()
            .get(&kind(spec))
            .is_some_and(|items| spec.instances().any(|name| items.contains_key(&name)))
    }

    pub(crate) fn instances(&self, spec: &ResourceSpec) -> Result<Vec<ResourceStatus>> {
        let kind = kind(spec);
        let objects = self.objects.read().unwrap();
        spec.instances()
            .map(|name| {
                let obj = objects.get(&kind).and_then(|v| v.get(&name));
                let mut status = match obj {
                    Some(obj) => workload_status(kind, obj)?,
                    None => ResourceStatus {
                        name,
                        kind: if kind == Kind::Executable {
                            "process"
                        } else {
                            "container"
                        }
                        .into(),
                        state: "Pending".into(),
                        pid: None,
                        endpoints: BTreeMap::new(),
                        message: None,
                        health: None,
                        health_message: None,
                    },
                };
                if spec.lifecycle == ResourceLifecycle::StartupTask {
                    status.kind = "task".into();
                } else if obj.is_some_and(|obj| obj["spec"]["stop"] == true)
                    && terminal(&status.state)
                {
                    status.state = "Stopped".into();
                    status.message = None;
                }
                Ok(status)
            })
            .collect()
    }

    pub(crate) fn status(&self, spec: &ResourceSpec) -> Result<ResourceStatus> {
        // A failed replica defeats readiness. During partial startup prefer a
        // pending state over a healthy sibling, regardless of registration order.
        let mut status = self
            .instances(spec)?
            .into_iter()
            .max_by_key(|s| {
                if terminal(&s.state) {
                    2
                } else if s.state.eq_ignore_ascii_case("running") {
                    0
                } else {
                    1
                }
            })
            .expect("validated replica count");
        if spec.replicas > 1 {
            status.name.clone_from(&spec.name);
            status.pid = None;
        }
        let objects = self.objects.read().unwrap();
        if !spec.health_checks.is_empty() && status.state.eq_ignore_ascii_case("running") {
            let health = self.health.read().unwrap();
            let report = health.get(&spec.name).and_then(|h| h.report.as_ref());
            status.health = Some(report.map_or(HealthStatus::Checking, |r| r.status));
            status.health_message = report.and_then(|r| r.message.clone());
        }
        if let Some(services) = objects.get(&Kind::Service) {
            for ep in &spec.endpoints {
                if let Some(obj) = services.get(&service_name(&spec.name, &ep.name)) {
                    if let Some(addr) = effective_address(obj)? {
                        status.endpoints.insert(ep.name.clone(), addr.to_string());
                    }
                }
            }
        }
        Ok(status)
    }

    pub(crate) fn task_finished(&self, name: &str) -> Result<bool> {
        let objects = self.objects.read().unwrap();
        let object = objects
            .get(&Kind::Executable)
            .and_then(|items| items.get(name));
        match object {
            Some(object) => task_finished(&object["status"]),
            None => Ok(false),
        }
    }

    // Publish success only after the task's output has been drained. Its
    // dependents can reuse this result on restart even if DCP drops the object.
    pub(crate) fn mark_completed(&self, name: &str) {
        self.completed.write().unwrap().insert(name.to_string());
        self.changed.notify_waiters();
    }

    pub(crate) fn completed(&self, name: &str) -> bool {
        self.completed.read().unwrap().contains(name)
    }
}

fn task_finished(status: &Value) -> Result<bool> {
    let state = status["state"].as_str().unwrap_or("");
    match state.to_ascii_lowercase().as_str() {
        "finished" | "exited" if status["exitCode"].as_i64() == Some(0) => Ok(true),
        "finished" | "exited" | "failed" | "failedtostart" | "terminated" | "notfound"
        | "unknown" => {
            let code = status["exitCode"]
                .as_i64()
                .map_or_else(|| "unavailable".to_owned(), |v| v.to_string());
            bail!(
                "{state} (exit code {code}) {}",
                status["message"].as_str().unwrap_or_default()
            )
        }
        _ => Ok(false),
    }
}

fn name(obj: &Value) -> Result<&str> {
    obj.pointer("/metadata/name")
        .and_then(Value::as_str)
        .context("missing DCP object name")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_late_result_from_a_previous_workload_cannot_restore_health() {
        let host = crate::Host::new();
        host.add_process("api", "server")
            .health_check("warmup", |_| async { HealthStatus::Healthy });
        let spec = &host.model().resources[0];
        let observed = Observation::default();
        let status = || observed.status(spec).unwrap();
        assert_eq!(status().health, None);
        observed
            .objects
            .write()
            .unwrap()
            .entry(Kind::Executable)
            .or_default()
            .insert(
                "api".into(),
                json!({"metadata":{"name":"api"}, "status":{"state":"Running"}}),
            );
        let old = observed.health_reset("api");
        observed.record_health("api", &old, HealthReport::healthy());
        assert_eq!(status().health, Some(HealthStatus::Healthy));
        observed.reset_health("api");
        assert!(old.is_cancelled());
        let current = observed.health_reset("api");
        observed.record_health("api", &old, HealthReport::healthy());
        assert_eq!(status().health, Some(HealthStatus::Checking));
        observed.record_health("api", &current, HealthReport::degraded("warming up"));
        assert_eq!(status().health, Some(HealthStatus::Degraded));
        assert_eq!(status().health_message.as_deref(), Some("warming up"));
    }

    #[test]
    fn backend_assignments_follow_instance_identity_across_ports() {
        let host = crate::Host::new();
        host.add_process("api", "server")
            .replicas(12)
            .http_endpoint("PORT")
            .https_endpoint("TLS_PORT");
        let spec = &host.model().resources[0];
        let observed = Observation::default();
        for (name, base) in [("http", 3000), ("https", 5000)] {
            let service = service_name("api", name);
            for (i, owner) in spec.instances().enumerate() {
                observed
                    .objects
                    .write()
                    .unwrap()
                    .entry(Kind::Endpoint)
                    .or_default()
                    .insert(
                        format!("{service}-{i}"),
                        json!({
                            "metadata":{"ownerReferences":[{"name":owner}]},
                            "spec":{"serviceName":service,"address":"127.0.0.1","port":base + i}
                        }),
                    );
            }
            let ports = observed
                .backends(spec, name)
                .unwrap()
                .into_iter()
                .map(|addr| usize::from(addr.port()))
                .collect::<Vec<_>>();
            assert_eq!(ports, (base..base + 12).collect::<Vec<_>>());
        }
    }

    #[test]
    fn intentional_stops_are_distinct_from_failed_exits() {
        let host = crate::Host::new();
        host.add_container("cache", "redis:7");
        let spec = &host.model().resources[0];
        let observed = Observation::default();
        for (stop, state, expected) in [
            (false, "Exited", "Exited"),
            (true, "Stopping", "Stopping"),
            (true, "Exited", "Stopped"),
        ] {
            observed
                .objects
                .write()
                .unwrap()
                .entry(Kind::Container)
                .or_default()
                .insert(
                    spec.name.clone(),
                    json!({
                        "metadata": {"name": "cache"}, "spec": {"stop": stop},
                        "status": {"state": state, "exitCode": 137}
                    }),
                );
            let status = observed.status(spec).unwrap();
            assert_eq!(status.state, expected);
            assert_eq!(status.message.is_none(), expected == "Stopped");
        }
    }

    #[test]
    fn startup_task_requires_a_successful_terminal_exit() {
        assert!(!task_finished(&json!({"state": "Running", "exitCode": 0})).unwrap());
        assert!(task_finished(&json!({"state": "Finished", "exitCode": 0})).unwrap());
        assert!(task_finished(&json!({"state": "Finished", "exitCode": 7}))
            .unwrap_err()
            .to_string()
            .contains("exit code 7"));
        assert!(task_finished(&json!({"state": "Finished"})).is_err());
        assert!(task_finished(&json!({"state": "FailedToStart", "exitCode": 0})).is_err());
    }
}
