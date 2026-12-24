use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use reqwest::{redirect::Policy, Client, Response, Url};
use tanzanite::{sessions_dir, ResourceStatus, SessionDescriptor};
use tokio::io::AsyncWriteExt;

pub struct ActiveSession {
    pub descriptor: SessionDescriptor,
    pub resources: Vec<ResourceStatus>,
    snapshot: serde_json::Value,
    client: Client,
}

fn host_url(address: SocketAddr, segments: &[&str]) -> Result<Url> {
    let mut url = Url::parse(&format!("http://{address}/v1"))?;
    url.path_segments_mut()
        .expect("HTTP URL supports path segments")
        .extend(segments);
    Ok(url)
}

pub async fn select(workspace: Option<&Path>, run: Option<&str>) -> Result<ActiveSession> {
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .build()?;
    let mut active = Vec::new();
    for entry in fs::read_dir(sessions_dir()?)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let file_id = path.file_stem().and_then(|stem| stem.to_str());
        if run.is_some() && file_id != run {
            continue;
        }
        let contents = match fs::read(&path) {
            Ok(data) => data,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
        };
        let session: SessionDescriptor = serde_json::from_slice(&contents)
            .with_context(|| format!("invalid session descriptor {}", path.display()))?;
        if workspace.is_some_and(|wanted| wanted != session.workspace) {
            continue;
        }
        if !session.address.ip().is_loopback() || file_id != Some(&session.run_id) {
            bail!("invalid Host address or run ID in {}", path.display());
        }
        // A hard exit can leave an old descriptor. Probe the authenticated Host
        // endpoint before offering a session for selection.
        let request = client
            .get(host_url(session.address, &["resources"])?)
            .bearer_auth(&session.token)
            .timeout(Duration::from_secs(4));
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) if run.is_none() && (err.is_connect() || err.is_timeout()) => continue,
            Err(err) => return Err(err).context("could not contact Host"),
        };
        // Another local server may have claimed a crashed session's old port.
        if run.is_none()
            && matches!(
                response.status(),
                reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::NOT_FOUND
            )
        {
            continue;
        }
        let snapshot: serde_json::Value = checked(response)
            .await?
            .json()
            .await
            .context("invalid Host resource list")?;
        active.push(ActiveSession {
            descriptor: session,
            resources: serde_json::from_value(snapshot.clone())
                .context("invalid resource details")?,
            snapshot,
            client: client.clone(),
        });
    }
    if active.is_empty() {
        if let Some(id) = run {
            bail!("no active Tanzanite session with run ID {id}");
        }
        bail!("no active Tanzanite session for this workspace");
    }
    if active.len() > 1 {
        let mut ids: Vec<_> = active
            .iter()
            .map(|s| s.descriptor.run_id.as_str())
            .collect();
        ids.sort_unstable();
        bail!(
            "multiple active sessions; select one with --run: {}",
            ids.join(", ")
        );
    }
    Ok(active.pop().unwrap())
}

async fn checked(response: Response) -> Result<Response> {
    let status = response.status();
    if !status.is_success() {
        let detail = response.text().await.unwrap_or_default();
        bail!("Host returned {status}: {}", detail.trim());
    }
    Ok(response)
}

fn resource_table(resources: &[ResourceStatus]) -> String {
    let show_health = resources.iter().any(|row| row.health.is_some());
    let mut lines = vec![format!(
        "{:<20} {:<12} {:<14} {:>7}  ENDPOINTS",
        "NAME", "KIND", "STATE", "PID"
    )];
    for row in resources {
        let mut endpoints = row
            .endpoints
            .iter()
            .map(|(name, address)| format!("{name}={address}"))
            .collect::<Vec<_>>()
            .join(", ");
        if show_health && endpoints.is_empty() {
            endpoints.push('-');
        }
        let pid = row.pid.map(|n| n.to_string()).unwrap_or_else(|| "-".into());
        lines.push(format!(
            "{:<20} {:<12} {:<14} {:>7}  {}",
            row.name, row.kind, row.state, pid, endpoints
        ));
    }

    // Keep the original columns and output for sessions without health checks.
    if show_health {
        let width = lines.iter().map(String::len).max().unwrap();
        lines[0] = format!("{:<width$}  HEALTH", lines[0]);
        for (line, row) in lines[1..].iter_mut().zip(resources) {
            let status = row
                .health
                .map(|h| format!("{h:?}"))
                .unwrap_or_else(|| "-".into());
            *line = format!("{line:<width$}  {status}");
        }
    }
    for (line, row) in lines[1..].iter_mut().zip(resources) {
        for message in row.message.iter().chain(&row.health_message) {
            line.push_str("\n  ");
            line.push_str(message);
        }
    }
    lines.join("\n")
}

impl ActiveSession {
    pub fn print_json(&self) -> Result<()> {
        println!("{}", serde_json::to_string_pretty(&self.snapshot)?);
        Ok(())
    }

    pub async fn post(&self, parts: &[&str], body: Option<String>) -> Result<()> {
        let request = self
            .client
            .post(host_url(self.descriptor.address, parts)?)
            .bearer_auth(&self.descriptor.token);
        let request = match body {
            Some(line) => request.body(line),
            None => request,
        };
        checked(request.send().await?).await?;
        Ok(())
    }

    pub fn print_resources(&self) {
        println!("RUN {}", self.descriptor.run_id);
        println!("{}", resource_table(&self.resources));
    }

    pub async fn control(&self, name: &str, action: &str) -> Result<()> {
        // The Host owns the resource timeout, which can exceed the session probe timeout.
        let response = self
            .client
            .post(host_url(
                self.descriptor.address,
                &["resources", name, action],
            )?)
            .bearer_auth(&self.descriptor.token)
            .send()
            .await
            .with_context(|| format!("could not {action} resource '{name}'"))?;
        checked(response).await?;
        Ok(())
    }

    pub async fn logs(&self, name: &str, follow: bool, source: &str) -> Result<()> {
        let response = self
            .client
            .get(host_url(self.descriptor.address, &["logs", name])?)
            .bearer_auth(&self.descriptor.token)
            .query(&[
                ("follow", if follow { "true" } else { "false" }),
                ("source", source),
            ])
            .send()
            .await
            .context("could not open Host logs")?;
        let mut response = checked(response).await?;
        let mut output = tokio::io::stdout();
        while let Some(bytes) = response.chunk().await? {
            match output.write_all(&bytes).await {
                Err(err) if err.kind() == ErrorKind::BrokenPipe => return Ok(()),
                result => result?,
            }
            output.flush().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_appends_health_only_when_reported_and_preserves_existing_columns() {
        let worker: ResourceStatus = serde_json::from_value(serde_json::json!({
            "name": "worker", "kind": "process", "state": "Running", "pid": 13, "endpoints": {}
        }))
        .unwrap();
        let original = resource_table(std::slice::from_ref(&worker));
        assert!(original.lines().next().unwrap().ends_with("  ENDPOINTS"));
        assert!(original.lines().nth(1).unwrap().ends_with("13  "));

        let api = ResourceStatus {
            name: "api".into(),
            endpoints: [("http".into(), "127.0.0.1:8000".into())].into(),
            health: Some(tanzanite::HealthStatus::Unhealthy),
            health_message: Some("HTTP 503".into()),
            ..worker.clone()
        };
        let table = resource_table(&[worker, api]);
        let mut lines = table.lines();
        assert!(lines.next().unwrap().ends_with("  HEALTH"));
        assert!(lines
            .next()
            .unwrap()
            .split_whitespace()
            .eq(["worker", "process", "Running", "13", "-", "-"]));
        assert!(lines.next().unwrap().split_whitespace().eq([
            "api",
            "process",
            "Running",
            "13",
            "http=127.0.0.1:8000",
            "Unhealthy"
        ]));
        assert_eq!(lines.next(), Some("  HTTP 503"));
    }

    #[test]
    fn resource_name_is_one_path_segment() {
        let address = "127.0.0.1:12345".parse().unwrap();
        let url = host_url(address, &["resources", "../stop?x#y", "start"]).unwrap();
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:12345/v1/resources/..%2Fstop%3Fx%23y/start"
        );
    }
}
