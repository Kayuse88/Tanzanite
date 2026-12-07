//! Declare a local application and run its resources in an isolated DCP session.

mod control;
mod observe;
mod runtime;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::marker::PhantomData;
use std::path::PathBuf;

use anyhow::{bail, ensure, Result};
use futures_util::future::BoxFuture;
pub use tanzanite_core::{AppModel, EndpointRef, EnvValue};
use tanzanite_core::{
    EndpointSpec, EndpointTarget, ResourceKindSpec, ResourceLifecycle, ResourceSpec,
};

pub struct AppHost {
    model: AppModel,
    preparations: BTreeMap<String, BoxFuture<'static, Result<PathBuf>>>,
}

impl Default for AppHost {
    fn default() -> Self {
        Self::new()
    }
}

impl AppHost {
    pub fn new() -> Self {
        Self {
            model: AppModel {
                resources: Vec::new(),
            },
            preparations: BTreeMap::new(),
        }
    }

    /// Register a process that can be launched directly.
    pub fn add_process(
        &mut self,
        name: impl Into<String>,
        program: impl Into<PathBuf>,
    ) -> Resource<'_, Process> {
        self.add(
            name.into(),
            ResourceKindSpec::Process {
                program: program.into(),
                args: Vec::new(),
                cwd: None,
            },
        )
    }

    /// Register a process whose executable is prepared at startup by an integration.
    ///
    /// The model exposes `program_hint` until `run` validates the model and polls
    /// the preparations. The returned executable path is relative to the process's
    /// working directory unless absolute. The executable itself is launched by DCP.
    /// A shutdown request or preparation error drops outstanding futures. A
    /// preparation that starts a child process should arrange to stop it on drop.
    pub fn add_process_with(
        &mut self,
        name: impl Into<String>,
        program_hint: impl Into<PathBuf>,
        prepare: impl Future<Output = Result<PathBuf>> + Send + 'static,
    ) -> Resource<'_, Process> {
        let name = name.into();
        self.preparations.insert(name.clone(), Box::pin(prepare));
        self.add_process(name, program_hint)
    }

    #[deprecated(note = "use add_process")]
    pub fn process(
        &mut self,
        name: impl Into<String>,
        program: impl Into<PathBuf>,
    ) -> Resource<'_, Process> {
        self.add_process(name, program)
    }

    /// Register a container from an image.
    pub fn add_container(
        &mut self,
        name: impl Into<String>,
        image: impl Into<String>,
    ) -> Resource<'_, Container> {
        self.add(
            name.into(),
            ResourceKindSpec::Container {
                image: image.into(),
            },
        )
    }

    #[deprecated(note = "use add_container")]
    pub fn container(
        &mut self,
        name: impl Into<String>,
        image: impl Into<String>,
    ) -> Resource<'_, Container> {
        self.add_container(name, image)
    }

    fn add<K>(&mut self, name: String, kind: ResourceKindSpec) -> Resource<'_, K> {
        self.model.resources.push(ResourceSpec {
            name,
            kind,
            lifecycle: ResourceLifecycle::Service,
            endpoints: Vec::new(),
            env: BTreeMap::new(),
            wait_for: Vec::new(),
        });
        Resource {
            spec: self
                .model
                .resources
                .last_mut()
                .expect("just pushed a resource"),
            marker: PhantomData,
        }
    }

    pub fn model(&self) -> &AppModel {
        &self.model
    }

    pub fn validate(&self) -> Result<()> {
        validate(&self.model)
    }

    pub async fn run(self) -> Result<()> {
        self.validate()?;
        runtime::run(self).await
    }
}

pub enum Process {}
pub enum Container {}

pub struct Resource<'a, K> {
    marker: PhantomData<K>,
    spec: &'a mut ResourceSpec,
}

impl Resource<'_, Process> {
    /// Run this process once before services start. Startup tasks run in
    /// declaration order and can use literal environment variables. A nonzero
    /// exit stops startup. A task-only AppHost exits after the final task.
    pub fn run_to_completion(&mut self) -> &mut Self {
        self.spec.lifecycle = ResourceLifecycle::StartupTask;
        self
    }

    /// Publish a TCP endpoint and inject the chosen backend listening port into the process.
    pub fn listen_tcp(
        &mut self,
        name: impl Into<String>,
        port_env: impl Into<String>,
    ) -> &mut Self {
        self.spec.endpoints.push(EndpointSpec {
            name: name.into(),
            target: EndpointTarget::Dynamic {
                port_env: port_env.into(),
            },
        });
        self
    }

    pub fn arg(&mut self, value: impl Into<String>) -> &mut Self {
        if let ResourceKindSpec::Process { args, .. } = &mut self.spec.kind {
            args.push(value.into());
        }
        self
    }

    pub fn cwd(&mut self, value: impl Into<PathBuf>) -> &mut Self {
        if let ResourceKindSpec::Process { cwd, .. } = &mut self.spec.kind {
            *cwd = Some(value.into());
        }
        self
    }
}

impl<K> Resource<'_, K> {
    pub fn tcp(&mut self, name: impl Into<String>, port: u16) -> &mut Self {
        self.spec.endpoints.push(EndpointSpec {
            name: name.into(),
            target: EndpointTarget::Fixed(port),
        });
        self
    }

    pub fn endpoint(&self, name: impl Into<String>) -> EndpointRef {
        EndpointRef {
            resource: self.spec.name.clone(),
            endpoint: name.into(),
        }
    }

    pub fn env(&mut self, name: impl Into<String>, value: impl Into<EnvValue>) -> &mut Self {
        self.spec.env.insert(name.into(), value.into());
        self
    }

    pub fn wait_for_tcp(&mut self, endpoint: EndpointRef) -> &mut Self {
        self.spec.wait_for.push(endpoint);
        self
    }
}

pub(crate) fn service_name(resource: &str, endpoint: &str) -> String {
    format!("{resource}-{endpoint}")
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn env_key(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_uppercase()
    } else {
        name.to_owned()
    }
}

fn validate(model: &AppModel) -> Result<()> {
    ensure!(!model.resources.is_empty(), "declare at least one resource");
    let mut resources = BTreeMap::new();
    let mut services = BTreeSet::new();
    for resource in &model.resources {
        let name = resource.name.as_str();
        ensure!(
            valid_name(name),
            "invalid resource name '{name}': use a lowercase DNS label"
        );
        ensure!(
            resources.insert(name, resource).is_none(),
            "duplicate resource '{name}'"
        );
        if resource.lifecycle == ResourceLifecycle::StartupTask {
            ensure!(
                resource.endpoints.is_empty() && resource.wait_for.is_empty()
                    && resource.env.values().all(|v| matches!(v, EnvValue::Literal(_))),
                "startup task '{name}' runs before services and cannot publish, wait for, or reference an endpoint"
            );
        }
        match &resource.kind {
            ResourceKindSpec::Container { image } => {
                ensure!(!image.trim().is_empty(), "empty image for '{name}'")
            }
            ResourceKindSpec::Process { program, .. } => ensure!(
                !program.as_os_str().is_empty(),
                "empty program for '{name}'"
            ),
        }
        let mut env_keys = resource
            .env
            .keys()
            .map(|key| env_key(key))
            .collect::<BTreeSet<_>>();
        for ep in &resource.endpoints {
            ensure!(
                valid_name(&ep.name) && !matches!(ep.target, EndpointTarget::Fixed(0)),
                "invalid TCP endpoint '{name}.{}'",
                ep.name
            );
            if let EndpointTarget::Dynamic { port_env } = &ep.target {
                ensure!(
                    matches!(resource.kind, ResourceKindSpec::Process { .. }),
                    "dynamic serving ports require a process resource"
                );
                let mut chars = port_env.bytes();
                ensure!(
                    chars
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_'),
                    "invalid listening-port environment variable '{port_env}' on '{name}'"
                );
                ensure!(env_keys.insert(env_key(port_env)), "listening-port environment variable '{port_env}' is already assigned on '{name}'");
            }
            let service = service_name(name, &ep.name);
            ensure!(
                services.insert(service.clone()),
                "duplicate DCP service name '{service}'"
            );
        }
        for key in resource.env.keys() {
            ensure!(
                !key.is_empty() && !key.contains(['=', '\0']),
                "invalid environment key on '{name}'"
            );
        }
    }
    for resource in &model.resources {
        for reference in resource
            .wait_for
            .iter()
            .chain(resource.env.values().filter_map(|v| match v {
                EnvValue::Address(r) => Some(r),
                _ => None,
            }))
        {
            let endpoint = resources
                .get(reference.resource.as_str())
                .and_then(|target| {
                    target
                        .endpoints
                        .iter()
                        .find(|e| e.name == reference.endpoint)
                });
            ensure!(
                endpoint.is_some(),
                "'{}' references unknown endpoint '{}.{}'",
                resource.name,
                reference.resource,
                reference.endpoint
            );
        }
        if matches!(resource.kind, ResourceKindSpec::Container { .. })
            && resource
                .env
                .values()
                .any(|v| matches!(v, EnvValue::Address(_)))
        {
            bail!("container '{}' cannot consume a host-loopback endpoint address; endpoint environment references currently support process consumers", resource.name);
        }
    }
    // An address reference can be resolved as soon as a Service exists. Only explicit
    // readiness edges participate in cycle detection.
    let mut done = BTreeSet::new();
    while done.len() < resources.len() {
        let before = done.len();
        for (name, resource) in &resources {
            if resource
                .wait_for
                .iter()
                .all(|e| done.contains(e.resource.as_str()))
            {
                done.insert(*name);
            }
        }
        if done.len() == before {
            let blocked: Vec<_> = resources
                .keys()
                .copied()
                .filter(|name| !done.contains(name))
                .collect();
            bail!("cyclic readiness dependency blocks {}", blocked.join(", "));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(resource: &str, endpoint: &str) -> EndpointRef {
        EndpointRef {
            resource: resource.into(),
            endpoint: endpoint.into(),
        }
    }

    #[tokio::test]
    async fn invalid_model_never_polls_preparation() {
        let mut app = AppHost::new();
        app.add_process_with("duplicate", "input.manifest", async {
            panic!("invalid model began preparing an executable")
        });
        app.add_process("duplicate", "other");
        assert!(app
            .run()
            .await
            .unwrap_err()
            .to_string()
            .contains("duplicate resource"));
    }

    #[tokio::test]
    async fn failed_preparation_identifies_resource_and_preserves_cause() {
        let mut app = AppHost::new();
        app.add_process_with("worker", "input.manifest", async {
            bail!("compiler failed")
        });
        let error = app.run().await.unwrap_err();
        assert!(error.to_string().contains("preparing process 'worker'"));
        assert_eq!(error.root_cause().to_string(), "compiler failed");
    }

    #[test]
    fn address_references_do_not_impose_startup_order() {
        let mut app = AppHost::new();
        app.add_process("first", "a")
            .tcp("web", 4000)
            .env("OTHER", endpoint("second", "web").address());
        app.add_process("second", "b")
            .tcp("web", 4001)
            .wait_for_tcp(endpoint("first", "web"))
            .env("OTHER", endpoint("first", "web").address());
        app.validate().unwrap();
    }

    #[test]
    fn startup_tasks_support_arguments_and_literal_environment() {
        let mut app = AppHost::new();
        app.add_process("assets", "builder")
            .arg("build")
            .env("PROFILE", "local")
            .run_to_completion();
        app.validate().unwrap();
        assert_eq!(
            app.model().resources[0].lifecycle,
            ResourceLifecycle::StartupTask
        );
    }

    #[test]
    fn startup_tasks_reject_service_dependencies_and_ports_before_launch() {
        for case in ["port", "address", "wait"] {
            let mut app = AppHost::new();
            let api = app
                .add_process("api", "server")
                .listen_tcp("http", "PORT")
                .endpoint("http");
            let mut task = app.add_process("build", "builder");
            task.run_to_completion();
            match case {
                "port" => task.listen_tcp("http", "PORT"),
                "address" => task.env("API", api.address()),
                _ => task.wait_for_tcp(api),
            };
            assert!(app
                .validate()
                .unwrap_err()
                .to_string()
                .contains("startup task 'build'"));
        }
    }

    #[test]
    fn rejects_wait_cycles_before_start() {
        let mut app = AppHost::new();
        app.add_process("first", "a")
            .tcp("web", 4000)
            .wait_for_tcp(endpoint("second", "web"));
        app.add_process("second", "b")
            .tcp("web", 4001)
            .wait_for_tcp(endpoint("first", "web"));
        assert!(app.validate().unwrap_err().to_string().contains("cyclic"));
    }

    #[test]
    fn rejects_colliding_names_and_unresolved_endpoints() {
        let mut app = AppHost::new();
        app.add_process("foo", "a").tcp("bar-http", 4000);
        app.add_process("foo-bar", "b").tcp("http", 4001);
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("foo-bar-http"));
        let mut app = AppHost::new();
        app.add_process("foo", "a")
            .wait_for_tcp(endpoint("foo", "missing"));
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("foo.missing"));
    }

    #[test]
    fn validates_dynamic_listening_ports() {
        let mut app = AppHost::new();
        app.add_process("api", "server")
            .listen_tcp("http", "HTTP_PORT");
        app.validate().unwrap();

        let mut app = AppHost::new();
        app.add_process("api", "server")
            .listen_tcp("http", "PORT")
            .env("PORT", "9000");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("already assigned"));

        let mut app = AppHost::new();
        app.add_process("api", "server")
            .listen_tcp("http", "PORT")
            .listen_tcp("admin", "PORT");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("already assigned"));

        let mut app = AppHost::new();
        app.add_process("api", "server")
            .listen_tcp("http", "BAD-NAME");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("invalid listening-port"));
    }

    #[test]
    fn rejects_host_address_in_container_environment() {
        let mut app = AppHost::new();
        let addr = app
            .add_process("host", "a")
            .tcp("http", 4000)
            .endpoint("http");
        app.add_container("client", "busybox")
            .env("ADDR", addr.address());
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("host-loopback"));
    }
}
