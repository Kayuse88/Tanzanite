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
        let resources = checked(response)
            .await?
            .json()
            .await
            .context("invalid Host resource list")?;
        active.push(ActiveSession {
            descriptor: session,
            resources,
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

impl ActiveSession {
    pub fn print_resources(&self) {
        println!("RUN {}", self.descriptor.run_id);
        println!(
            "{:<20} {:<12} {:<14} {:>7}  ENDPOINTS",
            "NAME", "KIND", "STATE", "PID"
        );
        for row in &self.resources {
            let endpoints = row
                .endpoints
                .iter()
                .map(|(name, address)| format!("{name}={address}"))
                .collect::<Vec<_>>()
                .join(", ");
            let pid = row.pid.map(|n| n.to_string()).unwrap_or_else(|| "-".into());
            println!(
                "{:<20} {:<12} {:<14} {:>7}  {}",
                row.name, row.kind, row.state, pid, endpoints
            );
            if let Some(message) = &row.message {
                println!("  {message}");
            }
        }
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
    fn resource_name_is_one_path_segment() {
        let address = "127.0.0.1:12345".parse().unwrap();
        let url = host_url(address, &["resources", "../stop?x#y", "start"]).unwrap();
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:12345/v1/resources/..%2Fstop%3Fx%23y/start"
        );
    }
}
