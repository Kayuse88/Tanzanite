//! Probe the serving process or container directly. The DCP proxy itself can
//! accept connections before its backend is listening.
use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use anyhow::Result;
use futures_util::{future, FutureExt};
use reqwest::{redirect, Client};
use tanzanite::{
    AppModel, HealthCheck, HealthCheckContext, HealthReport, HealthStatus, ResourceSpec,
};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::observe::Observation;

/// The Host owns these workers for the duration of the session, including
/// startup and resource commands. Dropping the set cancels in-flight probes.
pub(crate) fn start(
    model: &AppModel,
    observed: &Arc<Observation>,
    ca: Option<&[u8]>,
) -> Result<JoinSet<()>> {
    let mut workers = JoinSet::new();
    let mut checked = model
        .resources
        .iter()
        .filter(|r| !r.health_checks.is_empty())
        .peekable();
    if checked.peek().is_none() {
        return Ok(workers);
    }
    let http = http_client(ca)?;
    for spec in checked {
        let http = http.clone();
        let observed = observed.clone();
        let spec = spec.clone();
        workers.spawn(async move {
            loop {
                let reset = observed.health_reset(&spec.name);
                // Restart immediately, even during a slow probe or the interval
                // after a healthy report from the previous process.
                reset
                    .run_until_cancelled(monitor(&spec, &observed, &http, &reset))
                    .await;
            }
        });
    }
    Ok(workers)
}

async fn monitor(
    spec: &ResourceSpec,
    observed: &Observation,
    http: &Client,
    reset: &tokio_util::sync::CancellationToken,
) {
    let mut failures = 0u32;
    loop {
        if !observed
            .status(spec)
            .is_ok_and(|s| s.state.eq_ignore_ascii_case("running"))
        {
            observed.change_or_tick().await;
            continue;
        }
        let mut report = match contexts(spec, observed) {
            Some(instances) => worst(
                future::join_all(instances.iter().map(|ctx| check_all(spec, ctx, http))).await,
            ),
            None => HealthReport::unhealthy("Waiting for backend endpoint addresses"),
        };
        let interval = if report.status == HealthStatus::Healthy {
            failures = 0;
            spec.health_policy.interval
        } else {
            failures = failures.saturating_add(1);
            if failures <= spec.health_policy.retries {
                report.status = HealthStatus::Checking;
            }
            spec.health_policy.retry_interval
        };
        observed.record_health(&spec.name, reset, report);
        sleep(interval).await;
    }
}

fn http_client(ca: Option<&[u8]>) -> reqwest::Result<Client> {
    let mut builder = Client::builder();
    if let Some(pem) = ca {
        builder = builder.add_root_certificate(reqwest::Certificate::from_pem(pem)?);
    }
    builder
        .no_proxy()
        .redirect(redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .build()
}

fn contexts(spec: &ResourceSpec, observed: &Observation) -> Option<Vec<HealthCheckContext>> {
    let mut instances = spec
        .instances()
        .map(|resource| HealthCheckContext {
            resource,
            endpoints: BTreeMap::new(),
        })
        .collect::<Vec<_>>();
    for ep in &spec.endpoints {
        let addresses = observed.backends(spec, &ep.name).ok()?;
        if addresses.len() != instances.len() {
            return None;
        }
        for (ctx, address) in instances.iter_mut().zip(addresses) {
            ctx.endpoints.insert(ep.name.clone(), address);
        }
    }
    Some(instances)
}

async fn check_all(spec: &ResourceSpec, ctx: &HealthCheckContext, http: &Client) -> HealthReport {
    let reports = future::join_all(spec.health_checks.iter().map(|check| async move {
        let endpoint = check.endpoint(spec);
        let label = match check {
            HealthCheck::Tcp { .. } => format!("TCP {}", endpoint.unwrap()),
            HealthCheck::Http { .. } => format!("HTTP {}", endpoint.unwrap()),
            HealthCheck::Custom { name, .. } => name.clone(),
        };
        let probe = async {
            match check {
                HealthCheck::Tcp { endpoint } => {
                    match TcpStream::connect(ctx.endpoints[endpoint]).await {
                        Ok(_) => HealthReport::healthy(),
                        Err(_) => HealthReport::unhealthy("connection failed"),
                    }
                }
                HealthCheck::Http { path, .. } => {
                    let address = ctx.endpoints[endpoint.unwrap()];
                    // Never include the request URL, query, or response body in diagnostics.
                    let tls = spec.endpoints.iter().any(|ep| {
                        Some(ep.name.as_str()) == endpoint
                            && ep.scheme().eq_ignore_ascii_case("https")
                    });
                    let scheme = if tls { "https" } else { "http" };
                    match http.get(format!("{scheme}://{address}{path}")).send().await {
                        Ok(r) if r.status().is_success() => HealthReport::healthy(),
                        Ok(r) => HealthReport::unhealthy(format!("returned {}", r.status())),
                        Err(_) => HealthReport::unhealthy("request failed"),
                    }
                }
                HealthCheck::Custom { check, .. } => check(ctx.clone()).await,
            }
        };
        let mut report = match timeout(
            spec.health_policy.timeout,
            AssertUnwindSafe(probe).catch_unwind(),
        )
        .await
        {
            Ok(Ok(report)) => report,
            Ok(Err(_)) => HealthReport::unhealthy("check panicked"),
            Err(_) => HealthReport::unhealthy("check timed out"),
        };
        if report.status != HealthStatus::Healthy {
            report.message = Some(match report.message {
                Some(reason) => format!("{label}: {reason}"),
                None => label,
            });
        }
        report
    }))
    .await;
    worst(reports)
}

fn worst(reports: Vec<HealthReport>) -> HealthReport {
    // Only an entirely healthy set opens the readiness gate.
    reports
        .into_iter()
        .max_by_key(|r| match r.status {
            HealthStatus::Healthy => 0,
            HealthStatus::Checking => 1,
            HealthStatus::Degraded => 2,
            HealthStatus::Unhealthy => 3,
        })
        .unwrap_or_else(HealthReport::healthy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;

    #[tokio::test]
    async fn the_worst_check_supplies_the_status_and_reason() {
        let host = Host::new();
        host.add_process("worker", "run")
            .health_check("heartbeat", |_| async { HealthStatus::Healthy })
            .health_check("cache", |_| async { HealthReport::degraded("slow") })
            .health_check("queue", |_| async { HealthReport::unhealthy("offline") });
        let mut spec = host.model().resources.remove(0);
        let http = http_client(None).unwrap();
        let ctx = contexts(&spec, &Observation::default()).unwrap().remove(0);
        for expected in [
            HealthReport::unhealthy("queue: offline"),
            HealthReport::degraded("cache: slow"),
            HealthReport::healthy(),
        ] {
            assert_eq!(check_all(&spec, &ctx, &http).await, expected);
            spec.health_checks.pop();
        }
    }

    #[tokio::test]
    async fn a_hung_check_has_a_deadline() {
        let host = Host::new();
        host.add_process("worker", "run")
            .health_check("queue", |_| future::pending::<HealthReport>());
        let spec = &host.model().resources[0];
        let ctx = contexts(spec, &Observation::default()).unwrap().remove(0);
        let report = check_all(spec, &ctx, &http_client(None).unwrap()).await;
        assert_eq!(report, HealthReport::unhealthy("queue: check timed out"));
    }
}
