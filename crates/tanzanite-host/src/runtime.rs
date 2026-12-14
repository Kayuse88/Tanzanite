use std::env;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::dcp::{DcpClient, DcpSession, DcpStartCancelled, Kind};
use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::future;
use tanzanite::{
    AppModel, EndpointTarget, EnvValue, ResourceKindSpec, ResourceLifecycle, ResourceSpec,
    SessionDescriptor,
};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::control::{router, Action, Api, Controls, Registration};
use crate::dashboard::Dashboard;
use crate::observe::{kind, terminal, Observation};
use crate::Host;
use tanzanite::service_name;

pub(crate) async fn run(app: Host) -> Result<()> {
    let run_id = match env::var("TANZANITE_RUN_ID") {
        Ok(id) => Uuid::parse_str(&id).context("invalid TANZANITE_RUN_ID")?,
        Err(_) => Uuid::new_v4(),
    };
    let current = tanzanite::host_path(".")?
        .canonicalize()
        .context("resolve Host directory")?;
    let workspace = crate::environment::workspace(&current).await?;
    let deadline = env::var("TANZANITE_RESOURCE_TIMEOUT_SECS")
        .ok()
        .map(|s| s.parse::<u64>())
        .transpose()
        .context("invalid resource startup timeout")?
        .unwrap_or(120);
    ensure!(deadline > 0, "resource startup timeout must be positive");
    let deadline = Duration::from_secs(deadline);

    let stop = CancellationToken::new();
    let mut signals = signals(stop.clone())?;
    let mut model = tokio::select! {
        biased;
        _ = stop.cancelled() => return Ok(()),
        result = prepare(app, &current) => result?,
    };

    let dashboard = Dashboard::bind(&model).await?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let descriptor = SessionDescriptor {
        run_id: run_id.to_string(),
        workspace,
        address: listener.local_addr()?,
        token: Uuid::new_v4().to_string(),
        pid: std::process::id(),
    };
    crate::environment::configure_processes(
        &mut model,
        &descriptor.run_id,
        &current,
        &descriptor.workspace,
        dashboard.as_ref().map(Dashboard::origin),
        |key| env::var_os(key).is_some(),
    );
    let mut directory_builder = tempfile::Builder::new();
    directory_builder.prefix("tanzanite-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        directory_builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let directory = directory_builder.tempdir()?;
    let needs_containers = model
        .resources
        .iter()
        .any(|r| matches!(r.kind, ResourceKindSpec::Container { .. }));
    let mut dcp = match DcpSession::start_cancelable(
        &directory.path().join("dcp"),
        needs_containers,
        stop.cancelled(),
    )
    .await
    {
        Ok(session) => session,
        Err(error) if error.is::<DcpStartCancelled>() => return Ok(()),
        Err(error) => {
            if directory.path().join("dcp.log").is_file() {
                let path = directory.keep().join("dcp.log");
                return Err(error.context(format!("DCP diagnostics at {}", path.display())));
            }
            return Err(error);
        }
    };
    let client = dcp.client();
    let mut registration = None;
    let observed = Arc::new(Observation::default());
    let model = Arc::new(model);

    let execution = async {
        let _watches = observed.start(&client, &model);
        let api = Api {
            client: client.clone(),
            model: model.clone(),
            observed: observed.clone(),
            controls: Arc::new(Controls::default()),
            stop: stop.clone(),
        };
        let router = router(api.clone(), &descriptor.token);
        registration = Some(Registration::publish(&descriptor)?);
        eprintln!("Tanzanite session {run_id}");
        let dashboard_server = async {
            match dashboard {
                Some(server) => server.serve(api.clone(), &descriptor).await,
                None => future::pending().await,
            }
        };
        let server = async {
            axum::serve(listener, router)
                .await
                .context("Host control server stopped")
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => Ok(()),
            result = dashboard_server => result,
            result = run_resources(&api, &current, deadline) => result,
            result = server => result,
            result = monitor(&mut dcp) => result,
            signal = signals.join_next() => match signal {
                Some(Ok(Ok(()))) => Ok(()),
                Some(Ok(Err(error))) => Err(error),
                Some(Err(error)) => Err(error.into()),
                None => Err(anyhow!("shutdown signal handlers stopped")),
            }
        }
    }
    .await;

    stop.cancel();
    let cleanup = dcp.shutdown().await;
    drop(registration);
    if let Err(error) = cleanup {
        let path = directory.keep();
        let message = format!(
            "DCP cleanup could not be confirmed: {error:#}; session directory {}",
            path.display()
        );
        return match execution {
            Ok(()) => Err(anyhow!(message)),
            Err(original) => Err(anyhow!("{original:#}\n{message}")),
        };
    }
    if execution.is_err() && directory.path().join("dcp.log").is_file() {
        let path = directory.keep().join("dcp.log");
        return execution.context(format!(
            "session failed; DCP diagnostics at {}",
            path.display()
        ));
    }
    execution
}

async fn prepare(host: Host, current: &Path) -> Result<AppModel> {
    let (mut model, mut preparations) = host.builder.into_parts();
    let jobs = model.resources.iter_mut().filter_map(|resource| {
        let ResourceKindSpec::Process { program, cwd, .. } = &mut resource.kind else {
            return None;
        };
        let preparation = preparations.remove(&resource.name)?;
        let name = &resource.name;
        Some(async move {
            let artifact = preparation
                .await
                .with_context(|| format!("preparing process '{name}'"))?;
            let directory = cwd
                .as_ref()
                .map_or_else(|| current.to_owned(), |path| current.join(path));
            *program = resolve_program(&directory.join(artifact), &directory)
                .with_context(|| format!("resolving prepared executable for process '{name}'"))?;
            Ok::<(), anyhow::Error>(())
        })
    });
    future::try_join_all(jobs).await?;
    Ok(model)
}

async fn monitor(session: &mut DcpSession) -> Result<()> {
    loop {
        if let Some(status) = session.try_exit()? {
            bail!("DCP exited unexpectedly ({status})");
        }
        sleep(Duration::from_millis(200)).await;
    }
}

fn signals(stop: CancellationToken) -> Result<tokio::task::JoinSet<Result<()>>> {
    let mut tasks = tokio::task::JoinSet::new();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        for kind in [SignalKind::interrupt(), SignalKind::terminate()] {
            let mut signal = signal(kind)?;
            let stop = stop.clone();
            tasks.spawn(async move {
                signal.recv().await.context("signal stream closed")?;
                stop.cancel();
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    {
        let stop = stop.clone();
        tasks.spawn(async move {
            tokio::signal::ctrl_c().await?;
            stop.cancel();
            Ok(())
        });
    }
    if env::var("TANZANITE_CLI_PARENT").as_deref() == Ok("1") {
        // A blocking stdin read on the Tokio blocking pool prevents runtime shutdown
        // when Host exits before the parent closes the pipe.
        std::thread::Builder::new()
            .name("tanzanite-parent".into())
            .spawn(move || {
                let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
                stop.cancel();
            })?;
    }
    Ok(tasks)
}

async fn run_resources(api: &Api, current: &Path, deadline: Duration) -> Result<()> {
    let (model, client, observed) = (&api.model, &api.client, &api.observed);
    for task in model
        .resources
        .iter()
        .filter(|r| r.lifecycle == ResourceLifecycle::StartupTask)
    {
        eprintln!("Running startup task '{}'", task.name);
        launch_one(task, client, observed, current, None)
            .await
            .with_context(|| format!("running startup task '{}'", task.name))?;
    }
    let services = model
        .resources
        .iter()
        .flat_map(|r| r.endpoints.iter().map(|e| service_name(&r.name, &e.name)))
        .collect::<Vec<_>>();
    timeout(
        deadline,
        future::try_join_all(services.iter().map(|name| client.create_service(name))),
    )
    .await
    .context("timed out creating DCP services")??;
    let resources = model
        .resources
        .iter()
        .filter(|r| r.lifecycle == ResourceLifecycle::Service);
    future::try_join_all(resources.clone().map(|r| async move {
        timeout(deadline, launch_one(r, client, observed, current, None))
            .await
            .with_context(|| format!("timed out starting resource '{}'", r.name))?
            .with_context(|| format!("starting resource '{}'", r.name))
    }))
    .await?;

    // The Host owns in-flight commands. Disconnecting an HTTP client cannot
    // interrupt a restart, and shutdown drops all workers before DCP cleanup.
    let workers = resources
        .map(|spec| {
            let mut commands = api.controls.register(&spec.name);
            async move {
                while let Some(command) = commands.recv().await {
                    let operation = apply_action(command.action, spec, api, current);
                    let result = timeout(deadline, operation).await.unwrap_or_else(|_| {
                        Err(anyhow!("timed out after {}s", deadline.as_secs()))
                    });
                    api.controls.finish(&spec.name, result.is_ok());
                    let _ = command.reply.send(result);
                }
            }
        })
        .collect::<Vec<_>>();
    if !workers.is_empty() {
        eprintln!("Application ready");
        future::join_all(workers).await;
    }
    Ok(())
}

async fn apply_action(
    action: Action,
    spec: &ResourceSpec,
    api: &Api,
    current: &Path,
) -> Result<()> {
    let (client, observed) = (&api.client, &api.observed);
    if action == Action::Stop {
        client.stop_workload(kind(spec), &spec.name).await?;
        while observed.registered(spec) && !terminal(&observed.status(spec)?.state) {
            observed.change_or_tick().await;
        }
        return Ok(());
    }
    // Fail before replacing a working service if a required dependency has
    // been stopped. The usual TCP probe below still checks real readiness.
    for reference in &spec.wait_for {
        let dependency = api
            .model
            .resources
            .iter()
            .find(|r| r.name == reference.resource)
            .expect("validated dependency");
        if !observed
            .status(dependency)?
            .state
            .eq_ignore_ascii_case("running")
        {
            bail!("start '{}' first", dependency.name);
        }
    }
    launch_one(spec, client, observed, current, Some(action)).await
}

async fn launch_one(
    spec: &ResourceSpec,
    client: &DcpClient,
    observed: &Observation,
    current: &Path,
    action: Option<Action>,
) -> Result<()> {
    for reference in &spec.wait_for {
        let service = service_name(&reference.resource, &reference.endpoint);
        loop {
            if let Some(addr) = observed.back(&service)? {
                if matches!(
                    timeout(Duration::from_secs(1), TcpStream::connect(addr)).await,
                    Ok(Ok(_))
                ) {
                    break;
                }
            }
            observed.change_or_tick().await;
        }
    }
    let mut env_vars = Vec::with_capacity(spec.env.len());
    for (key, value) in &spec.env {
        let value = match value {
            EnvValue::Literal(value) => value.clone(),
            EnvValue::Address(e) => {
                let service = service_name(&e.resource, &e.endpoint);
                loop {
                    if let Some(addr) = observed.front(&service)? {
                        break addr.to_string();
                    }
                    observed.change_or_tick().await;
                }
            }
        };
        env_vars.push((key.clone(), value));
    }
    // Preserve the DCP Services and their public addresses. Only remove the
    // previous workload after its replacement's inputs have been validated.
    let remove_previous = async {
        if action.is_some() && observed.registered(spec) {
            if action == Some(Action::Start) {
                ensure!(
                    terminal(&observed.status(spec)?.state),
                    "resource is no longer stopped"
                );
            }
            client.delete_workload(kind(spec), &spec.name).await?;
            // Drain the old status before waiting for this name to run again.
            while observed.registered(spec) {
                observed.change_or_tick().await;
            }
        }
        Ok::<(), anyhow::Error>(())
    };
    match &spec.kind {
        ResourceKindSpec::Container { image } => {
            let ports = spec
                .endpoints
                .iter()
                .map(|e| match e.target {
                    EndpointTarget::Fixed(port) => Ok((service_name(&spec.name, &e.name), port)),
                    EndpointTarget::Dynamic { .. } => bail!("container target ports must be fixed"),
                })
                .collect::<Result<Vec<_>>>()?;
            remove_previous.await?;
            client
                .create_container(&spec.name, image, &ports, &env_vars)
                .await?
        }
        ResourceKindSpec::Process { program, args, cwd } => {
            let ports = spec
                .endpoints
                .iter()
                .map(|e| (service_name(&spec.name, &e.name), e.target.clone()))
                .collect::<Vec<_>>();
            let cwd = cwd
                .as_ref()
                .map_or_else(|| current.to_owned(), |path| current.join(path));
            ensure!(
                cwd.is_dir(),
                "working directory for '{}' is unavailable",
                spec.name
            );
            let program = resolve_program(program, &cwd)
                .with_context(|| format!("executable for '{}' is unavailable", spec.name))?;
            remove_previous.await?;
            client
                .create_executable(&spec.name, &program, args, &cwd, &env_vars, &ports)
                .await?;
        }
    }
    if spec.lifecycle == ResourceLifecycle::StartupTask {
        let result = loop {
            match observed.task_finished(&spec.name) {
                Ok(false) => observed.change_or_tick().await,
                result => break result,
            }
        };
        // DCP removes console logs during cleanup, including on a build-only run.
        for source in ["stdout", "stderr"] {
            if let Err(error) = print_task_output(client, &spec.name, source).await {
                eprintln!("Reading {} {source}: {error:#}", spec.name);
            }
        }
        return result.map(|_| ());
    }
    loop {
        let status = observed.status(spec)?;
        match status.state.to_ascii_lowercase().as_str() {
            "running" if status.endpoints.len() == spec.endpoints.len() => return Ok(()),
            state if terminal(state) => bail!(
                "{}: {}",
                status.state,
                status
                    .message
                    .as_deref()
                    .unwrap_or("resource exited before becoming ready")
            ),
            _ => observed.change_or_tick().await,
        }
    }
}

async fn print_task_output(client: &DcpClient, name: &str, source: &str) -> Result<()> {
    let mut response = client.log(Kind::Executable, name, source, false).await?;
    let mut stderr = tokio::io::stderr();
    while let Some(chunk) = response.chunk().await? {
        stderr.write_all(&chunk).await?;
    }
    Ok(())
}

pub(crate) fn resolve_program(program: &Path, cwd: &Path) -> Result<PathBuf> {
    let explicit = program.components().count() != 1 || program.is_absolute();
    let dirs = if explicit {
        vec![cwd.to_owned()]
    } else {
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|dir| cwd.join(dir))
            .collect()
    };
    for dir in dirs {
        let candidate = dir.join(program);
        if executable_file(&candidate) {
            // Keep the invocation path. Symlinks can select the program's behavior
            // (e.g. a virtualenv Python or one command of a multicall binary).
            return Ok(candidate);
        }
        #[cfg(windows)]
        if candidate.extension().is_none() {
            for ext in env::var("PATHEXT")
                .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
                .split(';')
            {
                let candidate = candidate.with_extension(ext.trim_start_matches('.'));
                if executable_file(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    bail!(
        "executable '{}' not found or not executable (working directory {})",
        program.display(),
        cwd.display()
    )
}

fn executable_file(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relative_artifact_uses_working_directory_and_keeps_process_configuration() {
        let executable = std::env::current_exe().unwrap();
        let file = PathBuf::from(executable.file_name().unwrap());
        let mut app = Host::new();
        app.add_process_with("web", "input.manifest", async move { Ok(file) })
            .cwd(executable.parent().unwrap())
            .arg("--serve")
            .listen_tcp("http", "PORT");
        let model = prepare(app, &std::env::current_dir().unwrap())
            .await
            .unwrap();
        let spec = &model.resources[0];
        let ResourceKindSpec::Process { program, args, .. } = &spec.kind else {
            panic!("expected process")
        };
        assert_eq!(program, &executable);
        assert_eq!(args, &["--serve"]);
        assert_eq!(spec.endpoints[0].name, "http");
    }

    #[cfg(unix)]
    #[test]
    fn keeps_invocation_path_of_symlinked_executable() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("custom-shell");
        std::os::unix::fs::symlink("/bin/sh", &alias).unwrap();
        let resolved = resolve_program(Path::new("./custom-shell"), dir.path()).unwrap();
        assert_eq!(resolved, alias);
    }
}
