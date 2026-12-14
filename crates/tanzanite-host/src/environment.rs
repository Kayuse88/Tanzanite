//! Host launch defaults. Never modify the parent process's global environment.
use std::env;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tanzanite::{AppModel, EndpointTarget, ResourceKindSpec};
use tokio::process::Command;

pub(super) async fn workspace(host: &Path) -> Result<PathBuf> {
    if let Some(path) = env::var_os("TANZANITE_WORKSPACE").filter(|s| !s.is_empty()) {
        return PathBuf::from(path)
            .canonicalize()
            .context("resolve TANZANITE_WORKSPACE");
    }
    // Direct launches still need to be discoverable by CLI ps/logs from other
    // packages in this workspace. Standalone Hosts need not have Cargo installed.
    if host.join("Cargo.toml").is_file() {
        let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        if let Ok(output) = Command::new(cargo)
            .args(["locate-project", "--workspace", "--message-format", "plain"])
            .current_dir(host)
            .kill_on_drop(true)
            .output()
            .await
        {
            if output.status.success() {
                let manifest = std::str::from_utf8(&output.stdout)?.trim_end_matches(['\r', '\n']);
                if let Some(root) = Path::new(manifest).parent() {
                    return Ok(root.canonicalize()?);
                }
            }
        }
    }
    Ok(host.to_owned())
}

pub(super) fn configure_processes(
    model: &mut AppModel,
    run_id: &str,
    host: &Path,
    workspace: &Path,
    dashboard: Option<&str>,
    inherited: impl Fn(&str) -> bool,
) {
    const ENDPOINT: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";
    const PROTOCOL: &str = "OTEL_EXPORTER_OTLP_PROTOCOL";
    let host = host.to_string_lossy();
    let workspace = workspace.to_string_lossy();
    for resource in &mut model.resources {
        // Containers have a different filesystem and loopback network.
        if !matches!(resource.kind, ResourceKindSpec::Process { .. }) {
            continue;
        }
        let matches = |a: &str, b: &str| {
            if cfg!(windows) {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        };
        let supplied = |key: &str| {
            inherited(key)
                || resource.env.keys().any(|k| matches(k, key))
                || resource.endpoints.iter().any(|endpoint| {
                    matches!(&endpoint.target, EndpointTarget::Dynamic { port_env } if matches(port_env, key))
                })
        };
        // Preserve a custom collector and its protocol as a pair, including gRPC.
        let automatic = dashboard.is_some() && !supplied(ENDPOINT) && !supplied(PROTOCOL);
        let defaults = [
            ("TANZANITE_RUN_ID", Some(run_id)),
            ("TANZANITE_HOST_DIR", Some(host.as_ref())),
            ("TANZANITE_APPHOST_DIR", Some(host.as_ref())),
            ("TANZANITE_WORKSPACE", Some(workspace.as_ref())),
            ("TANZANITE_RESOURCE_NAME", Some(resource.name.as_str())),
            // The token only exists on the browser URL, never on this origin.
            ("TANZANITE_DASHBOARD_URL", dashboard),
            (
                "OTEL_SERVICE_NAME",
                dashboard.map(|_| resource.name.as_str()),
            ),
            (ENDPOINT, dashboard.filter(|_| automatic)),
            (PROTOCOL, automatic.then_some("http/protobuf")),
        ];
        let additions = defaults
            .into_iter()
            .filter_map(|(key, value)| {
                value
                    .filter(|_| !supplied(key))
                    .map(|v| (key.to_owned(), v.to_owned().into()))
            })
            .collect::<Vec<_>>();
        resource.env.extend(additions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EnvValue, Host};

    const ORIGIN: &str = "http://127.0.0.1:12345";

    fn configure(model: &mut AppModel, origin: Option<&str>, inherited: impl Fn(&str) -> bool) {
        configure_processes(
            model,
            "run",
            Path::new("host"),
            Path::new("workspace"),
            origin,
            inherited,
        );
    }

    #[test]
    fn disabled_dashboard_keeps_session_data_and_respects_resource_settings() {
        let mut app = Host::new();
        app.add_process("web", "web")
            .env("TANZANITE_RESOURCE_NAME", "custom")
            .listen_tcp("http", "TANZANITE_WORKSPACE");
        let mut model = app.model().clone();
        configure(&mut model, None, |_| false);
        let vars = &model.resources[0].env;
        assert!(
            matches!(&vars["TANZANITE_RESOURCE_NAME"], EnvValue::Literal(name) if name == "custom")
        );
        assert!(matches!(&vars["TANZANITE_RUN_ID"], EnvValue::Literal(id) if id == "run"));
        assert!(!vars.contains_key("TANZANITE_WORKSPACE"));
        assert!(!vars.contains_key("TANZANITE_DASHBOARD_URL"));
        assert!(!vars.keys().any(|k| k.starts_with("OTEL_")));
    }

    #[test]
    fn process_defaults_preserve_configured_exporters_and_port_variables() {
        let mut app = Host::new();
        app.add_process("web", "web");
        app.add_process("worker", "worker")
            .env("OTEL_SERVICE_NAME", "jobs")
            .env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4317");
        app.add_process("backend", "api")
            .env("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc");
        app.add_process("port", "test")
            .listen_tcp("http", "OTEL_SERVICE_NAME");
        app.add_container("cache", "redis");
        let mut model = app.model().clone();
        configure(&mut model, Some(ORIGIN), |_| false);
        fn literal(value: &EnvValue) -> &str {
            match value {
                EnvValue::Literal(v) => v,
                _ => panic!("expected literal"),
            }
        }
        let web = &model.resources[0].env;
        assert_eq!(literal(&web["OTEL_SERVICE_NAME"]), "web");
        assert_eq!(literal(&web["OTEL_EXPORTER_OTLP_ENDPOINT"]), ORIGIN);
        assert_eq!(
            literal(&web["OTEL_EXPORTER_OTLP_PROTOCOL"]),
            "http/protobuf"
        );
        let worker = &model.resources[1].env;
        assert_eq!(literal(&worker["OTEL_SERVICE_NAME"]), "jobs");
        assert_eq!(
            literal(&worker["OTEL_EXPORTER_OTLP_ENDPOINT"]),
            "http://collector:4317"
        );
        assert!(!worker.contains_key("OTEL_EXPORTER_OTLP_PROTOCOL"));
        assert!(!model.resources[2]
            .env
            .contains_key("OTEL_EXPORTER_OTLP_ENDPOINT"));
        assert!(!model.resources[3].env.contains_key("OTEL_SERVICE_NAME"));
        assert!(model.resources[4].env.is_empty());

        let mut inherited = app.model().clone();
        configure(&mut inherited, Some(ORIGIN), |key| {
            key != "OTEL_EXPORTER_OTLP_PROTOCOL"
        });
        assert!(!inherited.resources[0]
            .env
            .keys()
            .any(|key| key.starts_with("OTEL_")));
    }
}
