use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{bail, ensure, Context, Result};

use crate::{
    AppModel, EndpointRef, EndpointSpec, EndpointTarget, EnvValue, HealthCheck, HealthCheckContext,
    HealthReport, ResourceKindSpec, ResourceLifecycle, ResourceRef, ResourceSpec, ServiceReference,
};

/// A deferred process build that yields its executable path.
pub type ProcessPreparation = Pin<Box<dyn Future<Output = Result<PathBuf>> + Send>>;

/// Collects resource declarations and their deferred builds before a Host starts.
#[derive(Default)]
pub struct ResourceBuilder {
    model: AppModel,
    preparations: BTreeMap<String, ProcessPreparation>,
    // A scheme override can precede the declaration of its endpoint.
    pending_schemes: BTreeMap<EndpointRef, String>,
}

impl ResourceBuilder {
    pub fn new() -> Self {
        Self::default()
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
    /// The model exposes `program_hint` until the Host validates the model and polls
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
            references: Vec::new(),
            connection_string: None,
            wait_for: Vec::new(),
            wait_for_ready: Vec::new(),
            wait_for_completion: Vec::new(),
            health_checks: Vec::new(),
        });
        Resource {
            spec: self
                .model
                .resources
                .last_mut()
                .expect("just pushed a resource"),
            marker: PhantomData,
            pending_schemes: &mut self.pending_schemes,
        }
    }

    pub fn model(&self) -> &AppModel {
        &self.model
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(endpoint) = self.pending_schemes.keys().next() {
            bail!(
                "scheme override references unknown endpoint '{}.{}'",
                endpoint.resource,
                endpoint.endpoint
            );
        }
        validate(&self.model)
    }

    /// Return the model and pending builds. Call [`Self::validate`] before running them.
    pub fn into_parts(self) -> (AppModel, BTreeMap<String, ProcessPreparation>) {
        (self.model, self.preparations)
    }
}

pub enum Process {}
pub enum Container {}

pub struct Resource<'a, K> {
    marker: PhantomData<K>,
    spec: &'a mut ResourceSpec,
    pending_schemes: &'a mut BTreeMap<EndpointRef, String>,
}

impl Resource<'_, Process> {
    /// Run once and stop startup on a nonzero exit. Tasks without incoming or
    /// outgoing waits or service references run in order before services start.
    /// Other tasks can run after services become ready, for example to migrate a DB.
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
        self.add_endpoint(
            name.into(),
            EndpointTarget::Dynamic {
                port_env: port_env.into(),
            },
        )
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
        self.add_endpoint(name.into(), EndpointTarget::Fixed(port))
    }

    fn add_endpoint(&mut self, name: String, target: EndpointTarget) -> &mut Self {
        let endpoint = self.endpoint(&name);
        self.spec.endpoints.push(EndpointSpec {
            name,
            target,
            scheme: self.pending_schemes.remove(&endpoint),
        });
        self
    }

    /// Override the URL scheme for a named endpoint, before or after declaring it.
    /// This only affects URLs. The service must implement the protocol itself.
    pub fn with_endpoint_scheme(
        &mut self,
        endpoint: impl Into<String>,
        scheme: impl Into<String>,
    ) -> &mut Self {
        let endpoint = self.endpoint(endpoint);
        let scheme = scheme.into();
        if let Some(spec) = self
            .spec
            .endpoints
            .iter_mut()
            .find(|e| e.name == endpoint.endpoint)
        {
            spec.scheme = Some(scheme);
        } else {
            self.pending_schemes.insert(endpoint, scheme);
        }
        self
    }

    pub fn endpoint(&self, name: impl Into<String>) -> EndpointRef {
        EndpointRef {
            resource: self.spec.name.clone(),
            endpoint: name.into(),
        }
    }

    /// Capture a reference for another resource to import or wait on.
    pub fn resource_ref(&self) -> ResourceRef {
        self.spec.name.clone().into()
    }

    pub fn env(&mut self, name: impl Into<String>, value: impl Into<EnvValue>) -> &mut Self {
        self.spec.env.insert(name.into(), value.into());
        self
    }

    /// Import the service's connection string or all its endpoint URLs. Pass an
    /// [`EndpointRef`] to import just that URL, even if a connection string exists.
    /// Explicit [`Self::env`] values win. Add [`Self::wait_for`] separately for readiness.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    ///
    /// let mut app = ResourceBuilder::new();
    /// let api = app.add_process("catalog-api", "server")
    ///     .listen_tcp("http", "PORT").resource_ref();
    /// app.add_container("frontend", "web").with_reference(&api).wait_for(&api);
    /// app.validate()?;
    /// let model = app.model();
    /// let vars = model.reference_env(&model.resources[1])?;
    /// assert!(vars.contains_key("services__catalog-api__http__0"));
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn with_reference(&mut self, target: impl Into<ServiceReference>) -> &mut Self {
        let reference = target.into();
        if !self.spec.references.contains(&reference) {
            self.spec.references.push(reference);
        }
        self
    }

    /// Import a reference under an alias instead of the provider name.
    /// Use ASCII letters and digits with optional single `-` or `_` separators.
    pub fn with_reference_as(
        &mut self,
        target: impl Into<ServiceReference>,
        alias: impl Into<String>,
    ) -> &mut Self {
        let mut reference = target.into();
        reference.alias = Some(alias.into());
        self.with_reference(reference)
    }

    /// Export a literal or a value derived from this service's own endpoint.
    /// Consumers referencing the whole service receive `ConnectionStrings__<name>`.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    ///
    /// let mut app = ResourceBuilder::new();
    /// let mut db = app.add_container("db", "postgres:17");
    /// let sql = db.tcp("sql", 5432).with_endpoint_scheme("sql", "postgres").endpoint("sql");
    /// db.with_connection_string(sql.url());
    /// app.add_process("migrate", "migrate")
    ///     .run_to_completion().with_reference_as("db", "orders");
    /// app.validate()?;
    /// let model = app.model();
    /// let vars = model.reference_env(&model.resources[1])?;
    /// assert_eq!(vars["ConnectionStrings__orders"], sql.url());
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn with_connection_string(&mut self, value: impl Into<EnvValue>) -> &mut Self {
        self.spec.connection_string = Some(value.into());
        self
    }

    /// Wait for a specific backend port to accept TCP connections.
    pub fn wait_for_tcp(&mut self, endpoint: EndpointRef) -> &mut Self {
        self.spec.wait_for.push(endpoint);
        self
    }

    /// Wait for a service to be running and its configured health checks to pass.
    /// Passing an endpoint reference selects its owning service.
    pub fn wait_for(&mut self, service: impl Into<ResourceRef>) -> &mut Self {
        self.spec.wait_for_ready.push(service.into());
        self
    }

    /// Wait until a process marked with [`Resource::run_to_completion`] exits successfully.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    ///
    /// let mut app = ResourceBuilder::new();
    /// let db = app.add_process("db", "database")
    ///     .tcp("sql", 5432).with_tcp_health_check("sql").endpoint("sql");
    /// let migrate = app.add_process("migrate", "migrate")
    ///     .env("DB_ADDR", db.address()).wait_for(&db)
    ///     .run_to_completion().resource_ref();
    /// app.add_process("api", "api").wait_for_completion(migrate);
    /// app.validate()?;
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn wait_for_completion(&mut self, task: impl Into<ResourceRef>) -> &mut Self {
        self.spec.wait_for_completion.push(task.into());
        self
    }

    /// Check an HTTP path on the endpoint named `http` or the service's only endpoint.
    pub fn with_http_health_check(&mut self, path: impl Into<String>) -> &mut Self {
        self.spec.health_checks.push(HealthCheck::Http {
            endpoint: None,
            path: path.into(),
        });
        self
    }

    /// Check an HTTP path on a specific endpoint of this service.
    pub fn with_http_health_check_on(
        &mut self,
        endpoint: impl Into<String>,
        path: impl Into<String>,
    ) -> &mut Self {
        self.spec.health_checks.push(HealthCheck::Http {
            endpoint: Some(endpoint.into()),
            path: path.into(),
        });
        self
    }

    /// Check that the service accepts connections on the named TCP endpoint.
    pub fn with_tcp_health_check(&mut self, endpoint: impl Into<String>) -> &mut Self {
        self.spec.health_checks.push(HealthCheck::Tcp {
            endpoint: endpoint.into(),
        });
        self
    }

    /// Register an asynchronous service check returning a [`HealthReport`] or
    /// [`crate::HealthStatus`]. The Host supplies current backend addresses on each call.
    pub fn with_health_check<F, Fut>(&mut self, name: impl Into<String>, check: F) -> &mut Self
    where
        F: Fn(HealthCheckContext) -> Fut + Send + Sync + 'static,
        Fut: Future + Send + 'static,
        Fut::Output: Into<HealthReport>,
    {
        self.spec.health_checks.push(HealthCheck::Custom {
            name: name.into(),
            check: Arc::new(move |ctx| {
                let result = check(ctx);
                Box::pin(async move { result.await.into() })
            }),
        });
        self
    }
}

/// The unique service name used for an endpoint by the Host.
pub fn service_name(resource: &str, endpoint: &str) -> String {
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

fn valid_scheme(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|c| c.is_ascii_alphabetic())
        && bytes.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
}

pub(super) fn env_key(name: &str) -> String {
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
                resource.endpoints.is_empty() && resource.health_checks.is_empty()
                    && resource.connection_string.is_none(),
                "startup task '{name}' cannot publish endpoints, connection strings or health checks"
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
            ensure!(
                valid_scheme(ep.scheme()),
                "invalid URL scheme for endpoint '{name}.{}'",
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
        for check in &resource.health_checks {
            check.validate(resource)?;
        }
        resource.validate_connection_string()?;
    }
    for resource in &model.resources {
        model.reference_env(resource)?;
        for (references, required, method, target) in [
            (
                &resource.wait_for_ready,
                ResourceLifecycle::Service,
                "wait_for",
                "service",
            ),
            (
                &resource.wait_for_completion,
                ResourceLifecycle::StartupTask,
                "wait_for_completion",
                "startup task",
            ),
        ] {
            for reference in references {
                let dependency = resources.get(reference.name.as_str()).with_context(|| {
                    format!(
                        "'{}' references unknown resource '{}' in {method}",
                        resource.name, reference.name
                    )
                })?;
                ensure!(
                    dependency.lifecycle == required,
                    "{method} on '{}' requires a {target}, got '{}'",
                    resource.name,
                    reference.name
                );
            }
        }
        for reference in resource
            .wait_for
            .iter()
            .chain(resource.env.values().filter_map(EnvValue::endpoint))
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
    }
    // An address reference can be resolved as soon as a Service exists. Only explicit
    // waits participate in cycle detection.
    let mut done = BTreeSet::new();
    while done.len() < resources.len() {
        let before = done.len();
        for (name, resource) in &resources {
            if resource.wait_dependencies().all(|r| done.contains(r)) {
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

    #[test]
    fn address_references_do_not_impose_startup_order() {
        let mut app = ResourceBuilder::new();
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
        let mut app = ResourceBuilder::new();
        app.add_process("assets", "builder")
            .arg("build")
            .env("PROFILE", "local")
            .run_to_completion();
        app.validate().unwrap();
        assert_eq!(
            app.model().resources[0].lifecycle,
            ResourceLifecycle::StartupTask
        );
        assert!(app.model().is_pre_start_task(&app.model().resources[0]));
        app.add_process("web", "web").wait_for_completion("assets");
        app.validate().unwrap();
        assert!(!app.model().is_pre_start_task(&app.model().resources[0]));
    }

    #[test]
    fn tasks_can_reference_services_and_gate_other_tasks_and_services() {
        let mut app = ResourceBuilder::new();
        let db = app
            .add_container("db", "postgres")
            .tcp("sql", 5432)
            .with_tcp_health_check("sql")
            .endpoint("sql");
        let migrate = app
            .add_process("migrate", "migrate")
            .env("DB_ADDR", db.address())
            .wait_for(&db)
            .run_to_completion()
            .resource_ref();
        app.add_process("seed", "seed")
            .wait_for_completion(&migrate)
            .run_to_completion();
        app.add_process("api", "api")
            .wait_for(db)
            .wait_for_completion("seed");
        app.validate().unwrap();
        let resources = &app.model().resources;
        assert!(resources.iter().all(|r| !app.model().is_pre_start_task(r)));
        assert_eq!(resources[1].wait_for_ready, vec![ResourceRef::from("db")]);
        assert_eq!(resources[2].wait_for_completion, vec![migrate]);
        assert_eq!(
            resources[3].wait_dependencies().collect::<Vec<_>>(),
            ["db", "seed"]
        );
    }

    #[test]
    fn a_task_that_needs_only_an_address_or_tcp_still_waits_for_service_setup() {
        let mut app = ResourceBuilder::new();
        let api = app
            .add_process("api", "server")
            .listen_tcp("http", "PORT")
            .endpoint("http");
        app.add_process("config", "write")
            .env("API", api.address())
            .run_to_completion();
        app.add_process("ping", "probe")
            .wait_for_tcp(api)
            .run_to_completion();
        app.validate().unwrap();
        assert!(app
            .model()
            .resources
            .iter()
            .all(|r| !app.model().is_pre_start_task(r)));
    }

    #[test]
    fn startup_tasks_cannot_publish_endpoints_or_have_health_checks() {
        for case in ["port", "check"] {
            let mut app = ResourceBuilder::new();
            let mut task = app.add_process("build", "builder");
            task.run_to_completion();
            match case {
                "port" => task.listen_tcp("http", "PORT"),
                _ => task.with_health_check("custom", |_| async { HealthReport::healthy() }),
            };
            assert!(app
                .validate()
                .unwrap_err()
                .to_string()
                .contains("startup task 'build'"));
        }
    }

    #[test]
    fn resource_waits_validate_missing_targets_and_lifecycle() {
        for (completion, target, problem) in [
            (false, "ghost", "unknown resource"),
            (true, "ghost", "unknown resource"),
            (false, "build", "requires a service"),
            (true, "server", "requires a startup task"),
        ] {
            let mut app = ResourceBuilder::new();
            app.add_process("build", "build").run_to_completion();
            app.add_process("server", "server");
            let mut client = app.add_process("client", "client");
            if completion {
                client.wait_for_completion(target.to_owned());
            } else {
                client.wait_for(target);
            }
            let error = app.validate().unwrap_err().to_string();
            assert!(error.contains(problem) && error.contains(target), "{error}");
        }
    }

    #[test]
    fn detects_cycles_across_tcp_readiness_and_task_completion() {
        let mut app = ResourceBuilder::new();
        let db = app
            .add_process("db", "database")
            .tcp("sql", 5432)
            .wait_for("api")
            .endpoint("sql");
        let migration = app
            .add_process("migration", "migrate")
            .run_to_completion()
            .wait_for_tcp(db)
            .resource_ref();
        app.add_process("api", "server")
            .wait_for_completion(migration);
        let error = app.validate().unwrap_err().to_string();
        assert!(
            error.contains("cyclic") && error.contains("api, db, migration"),
            "{error}"
        );
    }

    #[test]
    fn rejects_wait_cycles_before_start() {
        let mut app = ResourceBuilder::new();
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
        let mut app = ResourceBuilder::new();
        app.add_process("foo", "a").tcp("bar-http", 4000);
        app.add_process("foo-bar", "b").tcp("http", 4001);
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("foo-bar-http"));
        let mut app = ResourceBuilder::new();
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
        let mut app = ResourceBuilder::new();
        app.add_process("api", "server")
            .listen_tcp("http", "HTTP_PORT");
        app.validate().unwrap();

        let mut app = ResourceBuilder::new();
        app.add_process("api", "server")
            .listen_tcp("http", "PORT")
            .env("PORT", "9000");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("already assigned"));

        let mut app = ResourceBuilder::new();
        app.add_process("api", "server")
            .listen_tcp("http", "PORT")
            .listen_tcp("admin", "PORT");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("already assigned"));

        let mut app = ResourceBuilder::new();
        app.add_process("api", "server")
            .listen_tcp("http", "BAD-NAME");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("invalid listening-port"));
    }

    #[test]
    fn containers_accept_endpoint_values_for_host_services() {
        let mut app = ResourceBuilder::new();
        let addr = app
            .add_process("host", "a")
            .tcp("http", 4000)
            .endpoint("http");
        app.add_container("client", "busybox")
            .env("ADDR", addr.address())
            .env("URL", addr.url())
            .env("HOST", addr.host())
            .env("PORT", addr.port());
        app.validate().unwrap();
    }
}
