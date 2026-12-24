mod bundle;
mod project;
mod scaffold;
mod session;
mod tools;

use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use tokio::process::Command;

#[derive(Parser)]
#[command(
    name = "tanzanite",
    version,
    about = "Run a local Tanzanite Host and manage its resources"
)]
struct Cli {
    /// Cargo manifest of the Host package or workspace
    #[arg(long, global = true, value_name = "PATH")]
    manifest_path: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Create a project with a runnable Host
    New {
        path: PathBuf,
        #[command(flatten)]
        options: scaffold::Options,
    },
    /// Add a Host to an existing directory or Cargo package
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[command(flatten)]
        options: scaffold::Options,
    },
    /// Add a Tanzanite integration crate to the Host manifest
    Add {
        integration: String,
        #[arg(long)]
        sdk_path: Option<PathBuf>,
    },
    /// Check local toolchains, DCP and the container runtime
    Doctor,
    /// Export a Compose project without starting resources
    Publish(tools::PublishOptions),
    /// Export and start the Compose project
    Deploy {
        #[command(flatten)]
        options: tools::PublishOptions,
        /// Validate Compose configuration without creating workloads
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove a deployed Compose project while keeping data volumes
    Down {
        /// Directory containing the generated Compose project
        #[arg(short, long, default_value = "artifacts/compose")]
        output: PathBuf,
    },
    /// Invoke a named Host command
    Command {
        #[command(flatten)]
        target: ResourceTarget,
        command: String,
    },
    /// Send one line to an interactive process
    Send {
        #[command(flatten)]
        target: ResourceTarget,
        line: String,
    },
    /// Build the Host package and run a local DCP session
    Run(RunOptions),
    /// Show resource state, process IDs and allocated endpoints
    Ps {
        /// Print machine-readable resource details, commands and replica states
        #[arg(long)]
        json: bool,
        /// Select a specific run ID
        #[arg(long)]
        run: Option<String>,
    },
    /// Read a resource's console output
    Logs {
        #[command(flatten)]
        target: ResourceTarget,
        /// Continue streaming new output
        #[arg(short, long)]
        follow: bool,
        /// Console output stream
        #[arg(long, value_enum, default_value = "stdout")]
        source: Source,
    },
    /// Start a stopped service in a running Host
    ///
    /// Containers may be recreated. Use volumes or bind mounts to keep data.
    Start(ResourceTarget),
    /// Stop one service and leave the Host running
    Stop(ResourceTarget),
    /// Restart one service in a running Host
    ///
    /// Containers may be recreated. Use volumes or bind mounts to keep data.
    Restart(ResourceTarget),
}

#[derive(Args)]
struct ResourceTarget {
    /// Resource name as declared in the Host
    resource: String,
    /// Select a specific run ID
    #[arg(long)]
    run: Option<String>,
}

#[derive(Args)]
struct RunOptions {
    /// Host binary target (defaults to the package's default-run)
    #[arg(long)]
    bin: Option<String>,
    /// Force the local dashboard to open in the default browser
    #[arg(long, conflicts_with_all = ["no_dashboard", "no_open"])]
    open: bool,
    /// Skip opening the browser without changing dashboard availability
    #[arg(long)]
    no_open: bool,
    /// Run without the local dashboard
    #[arg(long)]
    no_dashboard: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum Source {
    Stdout,
    Stderr,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    match execute(cli).await {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("tanzanite: {error:#}");
            std::process::exit(1);
        }
    }
}

async fn execute(cli: Cli) -> Result<i32> {
    let manifest = cli.manifest_path.as_deref();
    match cli.command {
        Action::Run(options) => run(manifest, options).await,
        Action::Ps { run, json } => {
            let session = current_session(manifest, run.as_deref()).await?;
            if json {
                session.print_json()?;
            } else {
                session.print_resources();
            }
            Ok(0)
        }
        Action::New { path, options } => {
            scaffold::create(&path, true, options)?;
            Ok(0)
        }
        Action::Init { path, options } => {
            scaffold::create(&path, false, options)?;
            Ok(0)
        }
        Action::Add {
            integration,
            sdk_path,
        } => {
            scaffold::add(manifest, &integration, sdk_path.as_deref()).await?;
            Ok(0)
        }
        Action::Doctor => tools::doctor().await,
        Action::Publish(options) => tools::publish(manifest, options, "publish").await,
        Action::Deploy { options, dry_run } => {
            tools::publish(
                manifest,
                options,
                if dry_run { "validate" } else { "deploy" },
            )
            .await
        }
        Action::Down { output } => tools::down(&output).await,
        Action::Command { target, command } => {
            current_session(manifest, target.run.as_deref())
                .await?
                .post(&["resources", &target.resource, "commands", &command], None)
                .await?;
            Ok(0)
        }
        Action::Send { target, line } => {
            current_session(manifest, target.run.as_deref())
                .await?
                .post(&["resources", &target.resource, "input"], Some(line))
                .await?;
            Ok(0)
        }
        Action::Logs {
            target,
            follow,
            source,
        } => {
            let session = current_session(manifest, target.run.as_deref()).await?;
            let source = match source {
                Source::Stdout => "stdout",
                Source::Stderr => "stderr",
            };
            session.logs(&target.resource, follow, source).await?;
            Ok(0)
        }
        Action::Start(target) => control(manifest, target, "start").await,
        Action::Stop(target) => control(manifest, target, "stop").await,
        Action::Restart(target) => control(manifest, target, "restart").await,
    }
}

async fn control(manifest: Option<&Path>, target: ResourceTarget, action: &str) -> Result<i32> {
    let session = current_session(manifest, target.run.as_deref()).await?;
    session.control(&target.resource, action).await?;
    println!("{}", target.resource);
    Ok(0)
}

async fn current_session(
    manifest: Option<&Path>,
    run: Option<&str>,
) -> Result<session::ActiveSession> {
    let workspace = if run.is_some() && manifest.is_none() {
        None
    } else {
        let path = project::locate_manifest(manifest)?;
        Some(project::workspace_root(&path).await?)
    };
    session::select(workspace.as_deref(), run).await
}

async fn run(manifest: Option<&Path>, options: RunOptions) -> Result<i32> {
    let shutdown = termination();
    tokio::pin!(shutdown);
    let host = tokio::select! {
        biased;
        signal = &mut shutdown => return Ok(signal?),
        host = project::build(manifest, options.bin.as_deref()) => host?,
    };
    let id = uuid::Uuid::new_v4().to_string();
    let mut command = Command::new(&host.executable);
    if options.open {
        command
            .env("TANZANITE_DASHBOARD", "1")
            .env("TANZANITE_DASHBOARD_OPEN", "1");
    } else if options.no_dashboard {
        command
            .env("TANZANITE_DASHBOARD", "0")
            .env("TANZANITE_DASHBOARD_OPEN", "0");
    } else if options.no_open {
        command.env("TANZANITE_DASHBOARD_OPEN", "0");
    }
    match bundle::dcp_path()? {
        Some(path) => {
            command.env("TANZANITE_DCP_PATH", path);
        }
        None => {
            command.env_remove("TANZANITE_DCP_PATH");
        }
    }
    command
        .current_dir(&host.directory)
        .env_remove("TANZANITE_PUBLISH_DIR")
        .env_remove("TANZANITE_PUBLISH_MODE")
        .env("TANZANITE_RUN_ID", &id)
        .env("TANZANITE_HOST_DIR", &host.directory)
        // Keep the original variable for projects written against the 0.1 CLI.
        .env("TANZANITE_APPHOST_DIR", &host.directory)
        .env("TANZANITE_WORKSPACE", &host.workspace)
        .env("TANZANITE_CLI_PARENT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    // Keep terminal signals on the CLI. Closing the inherited pipe requests
    // graceful shutdown even before the Host has published its local API.
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
    let mut child = command
        .spawn()
        .with_context(|| format!("could not launch {}", host.executable.display()))?;
    let liveness = child.stdin.take().context("missing Host control pipe")?;
    eprintln!("Tanzanite run {id}");
    let status = tokio::select! {
        result = child.wait() => result?,
        signal = &mut shutdown => {
            signal?;
            drop(liveness);
            child.wait().await?
        },
    };
    Ok(exit_code(status))
}

fn exit_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal().map_or(1, |signal| 128 + signal)
    }
    #[cfg(not(unix))]
    {
        1
    }
}

#[cfg(unix)]
async fn termination() -> io::Result<i32> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = interrupt.recv() => Ok(130),
        _ = terminate.recv() => Ok(143),
    }
}

#[cfg(windows)]
async fn termination() -> io::Result<i32> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    let mut ctrl_break = tokio::signal::windows::ctrl_break()?;
    tokio::select! {
        _ = interrupt.recv() => Ok(130),
        _ = ctrl_break.recv() => Ok(130),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_commands_require_one_resource_and_accept_session_selectors() {
        for action in ["start", "stop", "restart"] {
            assert!(Cli::try_parse_from(["tanzanite", action]).is_err());
            assert!(Cli::try_parse_from(["tanzanite", action, "api", "cache"]).is_err());
            let cli = Cli::try_parse_from([
                "tanzanite",
                action,
                "api",
                "--run",
                "my-run",
                "--manifest-path",
                "host/Cargo.toml",
            ])
            .unwrap();
            assert_eq!(
                cli.manifest_path.as_deref(),
                Some(Path::new("host/Cargo.toml"))
            );
            let target = match cli.command {
                Action::Start(target) | Action::Stop(target) | Action::Restart(target) => target,
                _ => panic!("expected a service command"),
            };
            assert_eq!(target.resource, "api");
            assert_eq!(target.run.as_deref(), Some("my-run"));
        }
    }
}
