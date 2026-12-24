use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{bail, ensure, Context, Result};

use crate::{
    AppModel, ContainerLifetime, ContainerMount, ContainerOptions, EndpointRef, EndpointSpec,
    EndpointTarget, EnvValue, HealthCheck, HealthCheckContext, HealthReport, MountSource,
    ParameterSpec, ResourceKindSpec, ResourceLifecycle, ResourceRef, ResourceSpec,
    ServiceReference,
};

/// A deferred process build that yields its executable path.
pub type ProcessPreparation = Pin<Box<dyn Future<Output = Result<PathBuf>> + Send>>;

/// Collects resource declarations and their deferred builds before a Host starts.
#[derive(Default)]
pub struct ResourceBuilder {
    draft: Mutex<AppDraft>,
}

#[derive(Default)]
struct AppDraft {
    model: AppModel,
    preparations: BTreeMap<String, ProcessPreparation>,
    // A scheme override can precede the declaration of its endpoint.
    pending_schemes: BTreeMap<(ResourceId, String), String>,
}

// Resources are append-only. Existing handles stay valid when the Vec grows.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
struct ResourceId(usize);

impl ResourceBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn draft(&self) -> MutexGuard<'_, AppDraft> {
        self.draft.lock().expect("resource builder lock poisoned")
    }

    pub(super) fn edit_parameters<T>(&self, apply: impl FnOnce(&mut Vec<ParameterSpec>) -> T) -> T {
        apply(&mut self.draft().model.parameters)
    }

    /// Register a process that can be launched directly.
    pub fn add_process(
        &self,
        name: impl Into<String>,
        program: impl Into<PathBuf>,
    ) -> Resource<'_, Process> {
        self.register_process(name.into(), program.into(), None)
    }

    /// Register a process whose executable is prepared at startup by an integration.
    ///
    /// The model exposes `program_hint` until the Host validates the model and polls
    /// the preparations. The returned executable path is relative to the process's
    /// working directory unless absolute. The executable itself is launched by DCP.
    /// A shutdown request or preparation error drops outstanding futures. A
    /// preparation that starts a child process should arrange to stop it on drop.
    pub fn add_process_with(
        &self,
        name: impl Into<String>,
        program_hint: impl Into<PathBuf>,
        prepare: impl Future<Output = Result<PathBuf>> + Send + 'static,
    ) -> Resource<'_, Process> {
        self.register_process(name.into(), program_hint.into(), Some(Box::pin(prepare)))
    }

    fn register_process(
        &self,
        name: String,
        program: PathBuf,
        prepare: Option<ProcessPreparation>,
    ) -> Resource<'_, Process> {
        self.add(
            name,
            ResourceKindSpec::Process {
                program,
                args: Vec::new(),
                cwd: None,
            },
            prepare,
        )
    }

    #[deprecated(note = "use add_process")]
    pub fn process(
        &self,
        name: impl Into<String>,
        program: impl Into<PathBuf>,
    ) -> Resource<'_, Process> {
        self.add_process(name, program)
    }

    /// Register a container from an image.
    pub fn add_container(
        &self,
        name: impl Into<String>,
        image: impl Into<String>,
    ) -> Resource<'_, Container> {
        self.add(
            name.into(),
            ResourceKindSpec::Container {
                image: image.into(),
                options: ContainerOptions::default(),
            },
            None,
        )
    }

    #[deprecated(note = "use add_container")]
    pub fn container(
        &self,
        name: impl Into<String>,
        image: impl Into<String>,
    ) -> Resource<'_, Container> {
        self.add_container(name, image)
    }

    fn add<K>(
        &self,
        name: String,
        kind: ResourceKindSpec,
        prepare: Option<ProcessPreparation>,
    ) -> Resource<'_, K> {
        let mut draft = self.draft();
        let id = ResourceId(draft.model.resources.len());
        if let Some(prepare) = prepare {
            draft.preparations.insert(name.clone(), prepare);
        }
        draft.model.resources.push(ResourceSpec {
            name,
            kind,
            lifecycle: ResourceLifecycle::Service,
            explicit_start: false,
            interactive: false,
            replicas: 1,
            wait_for_start: Vec::new(),
            hooks: Vec::new(),
            commands: Vec::new(),
            health_policy: crate::HealthPolicy::default(),
            dev_certificate: false,
            otlp: None,
            publish_image: None,
            publish_dockerfile: None,
            publish_health_check: None,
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
            builder: self,
            id,
            marker: PhantomData,
        }
    }

    /// Snapshot the current configuration. Subsequent edits do not change the snapshot.
    pub fn model(&self) -> AppModel {
        self.draft().model.clone()
    }

    pub fn validate(&self) -> Result<()> {
        let draft = self.draft();
        if let Some((id, endpoint)) = draft.pending_schemes.keys().next() {
            bail!(
                "scheme override references unknown endpoint '{}.{endpoint}'",
                draft.model.resources[id.0].name
            );
        }
        validate(&draft.model)
    }

    /// Return the model and pending builds. Call [`Self::validate`] before running them.
    pub fn into_parts(self) -> (AppModel, BTreeMap<String, ProcessPreparation>) {
        let draft = self
            .draft
            .into_inner()
            .expect("resource builder lock poisoned");
        (draft.model, draft.preparations)
    }
}

pub enum Process {}
/// Marker for an image-based workload, optionally specialized by an integration.
pub struct Container<T = ()>(PhantomData<T>);

/// A copyable handle to a resource registered with a [`ResourceBuilder`].
///
/// Each configuration method updates the same declaration and returns its handle.
/// Pass handles directly to [`Self::reference`], [`Self::wait`] or
/// [`Self::wait_completion`]. The handle borrows the builder until its last use.
pub struct Resource<'a, K> {
    builder: &'a ResourceBuilder,
    id: ResourceId,
    marker: PhantomData<K>,
}

// The resource kind is only a marker and need not implement Copy.
impl<K> Copy for Resource<'_, K> {}

impl<K> Clone for Resource<'_, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K> From<Resource<'_, K>> for ResourceRef {
    fn from(resource: Resource<'_, K>) -> Self {
        resource.resource_ref()
    }
}

impl<K> From<&Resource<'_, K>> for ResourceRef {
    fn from(resource: &Resource<'_, K>) -> Self {
        resource.resource_ref()
    }
}

impl<K> From<Resource<'_, K>> for ServiceReference {
    fn from(resource: Resource<'_, K>) -> Self {
        resource.resource_ref().into()
    }
}

impl<K> From<&Resource<'_, K>> for ServiceReference {
    fn from(resource: &Resource<'_, K>) -> Self {
        resource.resource_ref().into()
    }
}

impl Resource<'_, Process> {
    /// Accept individual lines on stdin from the authenticated console.
    /// Available for a single long-running process on Unix.
    pub fn interactive(self) -> Self {
        self.update(|spec| spec.interactive = true)
    }

    /// Use a pre-built image for this process when publishing to Docker Compose.
    pub fn publish_image(self, image: impl Into<String>) -> Self {
        let image = image.into();
        self.update(|r| r.publish_image = Some(image))
    }

    /// Build the Dockerfile in this context when publishing a host process.
    /// The image supplies the executable and must listen on the injected port.
    pub fn publish_dockerfile(self, context: impl Into<PathBuf>) -> Self {
        let context = context.into();
        self.update(|r| r.publish_dockerfile = Some(context))
    }

    /// Run once and stop startup on a nonzero exit. Tasks without incoming or
    /// outgoing waits or service references run in order before services start.
    /// Other tasks can run after services become ready, for example to migrate a DB.
    pub fn run_to_completion(self) -> Self {
        self.update(|spec| spec.lifecycle = ResourceLifecycle::StartupTask)
    }

    /// Publish a TCP endpoint and inject the chosen backend listening port into the process.
    /// Equivalent to `.endpoint(name, port_env)` with a string target.
    pub fn listen_tcp(self, name: impl Into<String>, port_env: impl Into<String>) -> Self {
        self.endpoint(name, port_env.into())
    }

    pub fn cwd(self, value: impl Into<PathBuf>) -> Self {
        let value = value.into();
        self.update(|spec| {
            if let ResourceKindSpec::Process { cwd, .. } = &mut spec.kind {
                *cwd = Some(value);
            }
        })
    }
}

impl<'a> Resource<'a, Container> {
    /// Attach an integration's marker without changing the underlying declaration.
    pub fn specialize<T>(self) -> Resource<'a, Container<T>> {
        Resource {
            builder: self.builder,
            id: self.id,
            marker: PhantomData,
        }
    }
}

impl<T> Resource<'_, Container<T>> {
    pub(crate) fn configure(self, apply: impl FnOnce(&mut ContainerOptions)) -> Self {
        self.update(|spec| {
            if let ResourceKindSpec::Container { options, .. } = &mut spec.kind {
                apply(options);
            }
        })
    }

    fn mount(self, source: MountSource, target: String, read_only: bool) -> Self {
        self.configure(|options| {
            options.mounts.push(ContainerMount {
                source,
                target,
                read_only,
            });
        })
    }

    /// Mount a named volume at an absolute path inside the container.
    /// The volume can be reused across Host sessions with either lifetime.
    ///
    /// ```
    /// use tanzanite::{ContainerLifetime, ResourceBuilder};
    ///
    /// let app = ResourceBuilder::new();
    /// app.add_container("cache", "redis:7")
    ///     .volume("redis-data", "/data")
    ///     .lifetime(ContainerLifetime::Persistent)
    ///     .entrypoint("redis-server")
    ///     .args(["--appendonly", "yes"]);
    /// app.validate()?;
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn volume(self, name: impl Into<String>, target: impl Into<String>) -> Self {
        self.mount(MountSource::Volume(name.into()), target.into(), false)
    }

    /// Mount a named volume read-only inside the container.
    pub fn volume_read_only(self, name: impl Into<String>, target: impl Into<String>) -> Self {
        self.mount(MountSource::Volume(name.into()), target.into(), true)
    }

    /// Mount a host file or directory at an absolute path inside the container.
    /// Writes from the container affect the host. Use [`Self::bind_mount_read_only`]
    /// for configuration files that only need to be read.
    pub fn bind_mount(self, source: impl Into<PathBuf>, target: impl Into<String>) -> Self {
        self.mount(MountSource::Bind(source.into()), target.into(), false)
    }

    /// Bind a host file or directory read-only inside the container.
    pub fn bind_mount_read_only(
        self,
        source: impl Into<PathBuf>,
        target: impl Into<String>,
    ) -> Self {
        self.mount(MountSource::Bind(source.into()), target.into(), true)
    }

    /// Set the container lifetime. The default is [`ContainerLifetime::Session`].
    pub fn lifetime(self, lifetime: ContainerLifetime) -> Self {
        self.configure(|options| options.lifetime = lifetime)
    }

    /// Override the image's entrypoint with a single executable.
    /// Pass its arguments separately using [`Self::arg`] and [`Self::args`].
    pub fn entrypoint(self, executable: impl Into<String>) -> Self {
        let executable = executable.into();
        self.configure(|options| options.entrypoint = Some(executable))
    }
}

impl<K> Resource<'_, K> {
    // Convert arguments before acquiring the lock. A reference to another
    // resource can read the very same draft while resolving its name.
    pub(crate) fn update(self, apply: impl FnOnce(&mut ResourceSpec)) -> Self {
        apply(&mut self.builder.draft().model.resources[self.id.0]);
        self
    }

    pub(crate) fn inspect<R>(&self, read: impl FnOnce(&ResourceSpec) -> R) -> R {
        read(&self.builder.draft().model.resources[self.id.0])
    }

    /// Supply a per-run TLS certificate, key and CA for this HTTPS server.
    pub fn dev_certificate(self) -> Self {
        self.update(|r| r.dev_certificate = true)
    }

    /// Route OTLP over HTTP to the local dashboard, including from containers.
    pub fn otel(self) -> Self {
        self.otel_protocol(crate::OtlpProtocol::Http)
    }

    /// Select an OTLP transport or disable automatic telemetry configuration.
    pub fn otel_protocol(self, protocol: crate::OtlpProtocol) -> Self {
        self.update(|r| r.otlp = Some(protocol))
    }

    /// Override the Docker Compose health check with an in-container shell command.
    pub fn publish_health_check(self, command: impl Into<String>) -> Self {
        let command = command.into();
        self.update(|r| r.publish_health_check = Some(command))
    }

    /// Append one literal argument. See [`Self::args`] to append several.
    pub fn arg(self, value: impl Into<String>) -> Self {
        self.args([value])
    }

    /// Append arguments in order without shell splitting. For a container,
    /// supplying arguments overrides the image's default command (`CMD`).
    pub fn args(self, values: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let values: Vec<_> = values.into_iter().map(Into::into).collect();
        self.update(|spec| {
            let args = match &mut spec.kind {
                ResourceKindSpec::Process { args, .. } => args,
                ResourceKindSpec::Container { options, .. } => &mut options.args,
            };
            args.extend(values);
        })
    }

    /// Publish a named TCP endpoint. Pass a fixed target port for a container
    /// or process, or a port environment variable for a local process.
    /// Use [`Self::get_endpoint`] to reference the endpoint from another resource.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    ///
    /// let app = ResourceBuilder::new();
    /// let cache = app.add_container("cache", "redis:7").endpoint("redis", 6379);
    /// let redis = cache.get_endpoint("redis");
    /// app.add_process("api", "./api")
    ///     .http_endpoint("PORT")
    ///     .https_endpoint("HTTPS_PORT")
    ///     .env("CACHE_ADDR", redis.address())
    ///     .wait_tcp(redis);
    /// app.validate()?;
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn endpoint(self, name: impl Into<String>, target: impl Into<EndpointTarget>) -> Self {
        let name = name.into();
        let target = target.into();
        let mut draft = self.builder.draft();
        let scheme = draft.pending_schemes.remove(&(self.id, name.clone()));
        draft.model.resources[self.id.0]
            .endpoints
            .push(EndpointSpec {
                name,
                target,
                scheme,
            });
        self
    }

    /// Publish the `http` endpoint, e.g. `.http_endpoint(8080)` or `.http_endpoint("PORT")`.
    pub fn http_endpoint(self, target: impl Into<EndpointTarget>) -> Self {
        self.endpoint("http", target)
    }

    /// Publish the `https` endpoint, e.g. `.https_endpoint(8443)` or
    /// `.https_endpoint("HTTPS_PORT")`. The service must provide TLS.
    pub fn https_endpoint(self, target: impl Into<EndpointTarget>) -> Self {
        self.endpoint("https", target)
    }

    /// Override the URL scheme for a named endpoint, before or after declaring it.
    /// This only affects URLs. The service must implement the protocol itself.
    pub fn endpoint_scheme(self, endpoint: impl Into<String>, scheme: impl Into<String>) -> Self {
        let endpoint = endpoint.into();
        let scheme = scheme.into();
        let mut draft = self.builder.draft();
        if let Some(spec) = draft.model.resources[self.id.0]
            .endpoints
            .iter_mut()
            .find(|e| e.name == endpoint)
        {
            spec.scheme = Some(scheme);
        } else {
            draft.pending_schemes.insert((self.id, endpoint), scheme);
        }
        self
    }

    /// Get a symbolic reference to a named endpoint. The builder validates
    /// references when the model is finalized, so declarations may follow uses.
    pub fn get_endpoint(&self, name: impl Into<String>) -> EndpointRef {
        EndpointRef {
            resource: self.resource_ref().name,
            endpoint: name.into(),
        }
    }

    /// Capture an owned reference when the name needs to outlive the builder.
    /// For references and waits within the same builder, pass this handle directly.
    pub fn resource_ref(&self) -> ResourceRef {
        self.builder.draft().model.resources[self.id.0]
            .name
            .clone()
            .into()
    }

    pub fn env(self, name: impl Into<String>, value: impl Into<EnvValue>) -> Self {
        let name = name.into();
        let value = value.into();
        self.update(|spec| {
            spec.env.insert(name, value);
        })
    }

    /// Import an external connection string, a service's connection string or all
    /// its endpoint URLs. Pass an [`EndpointRef`] to import just that URL.
    /// Explicit [`Self::env`] values win. Add [`Self::wait`] separately for readiness.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    ///
    /// let app = ResourceBuilder::new();
    /// let api = app.add_process("catalog-api", "server")
    ///     .http_endpoint("PORT");
    /// app.add_container("frontend", "web").reference(api).wait(api);
    /// app.validate()?;
    /// let model = app.model();
    /// let vars = model.reference_env(&model.resources[1])?;
    /// assert!(vars.contains_key("services__catalog-api__http__0"));
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn reference(self, target: impl Into<ServiceReference>) -> Self {
        let reference = target.into();
        self.update(|spec| {
            if !spec.references.contains(&reference) {
                spec.references.push(reference);
            }
        })
    }

    /// Import a reference under an alias instead of the provider name.
    /// Use ASCII letters and digits with optional single `-` or `_` separators.
    pub fn reference_as(
        self,
        target: impl Into<ServiceReference>,
        alias: impl Into<String>,
    ) -> Self {
        let mut reference = target.into();
        reference.alias = Some(alias.into());
        self.reference(reference)
    }

    /// Export a literal, a parameter, or an expression using this service's own endpoints.
    /// Consumers referencing the whole service receive `ConnectionStrings__<name>`.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    ///
    /// let app = ResourceBuilder::new();
    /// let db = app.add_container("db", "postgres:17");
    /// let sql = db.endpoint("sql", 5432)
    ///     .endpoint_scheme("sql", "postgres")
    ///     .get_endpoint("sql");
    /// db.connection_string(sql.url());
    /// app.add_process("migrate", "migrate")
    ///     .run_to_completion().reference_as(db, "orders");
    /// app.validate()?;
    /// let model = app.model();
    /// let vars = model.reference_env(&model.resources[1])?;
    /// assert_eq!(vars["ConnectionStrings__orders"], sql.url());
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn connection_string(self, value: impl Into<EnvValue>) -> Self {
        let value = value.into();
        self.update(|spec| spec.connection_string = Some(value))
    }

    /// Wait for a specific backend port to accept TCP connections.
    pub fn wait_tcp(self, endpoint: EndpointRef) -> Self {
        self.update(|spec| spec.wait_for.push(endpoint))
    }

    /// Wait for a service to be running and its configured health checks to pass.
    /// Passing an endpoint reference selects its owning service.
    pub fn wait(self, service: impl Into<ResourceRef>) -> Self {
        let service = service.into();
        self.update(|spec| spec.wait_for_ready.push(service))
    }

    /// Wait until a process marked with [`Resource::run_to_completion`] exits successfully.
    ///
    /// ```
    /// use tanzanite::ResourceBuilder;
    ///
    /// let app = ResourceBuilder::new();
    /// let db = app.add_process("db", "database")
    ///     .endpoint("sql", 5432).tcp_health_check("sql");
    /// let migrate = app.add_process("migrate", "migrate")
    ///     .env("DB_ADDR", db.get_endpoint("sql").address()).wait(db)
    ///     .run_to_completion();
    /// app.add_process("api", "api").wait_completion(migrate);
    /// app.validate()?;
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn wait_completion(self, task: impl Into<ResourceRef>) -> Self {
        let task = task.into();
        self.update(|spec| spec.wait_for_completion.push(task))
    }

    /// Check an HTTP path on the endpoint named `http` or the service's only endpoint.
    pub fn http_health_check(self, path: impl Into<String>) -> Self {
        self.add_health_check(HealthCheck::Http {
            endpoint: None,
            path: path.into(),
        })
    }

    /// Check an HTTP path on a specific endpoint of this service.
    pub fn http_health_check_on(
        self,
        endpoint: impl Into<String>,
        path: impl Into<String>,
    ) -> Self {
        self.add_health_check(HealthCheck::Http {
            endpoint: Some(endpoint.into()),
            path: path.into(),
        })
    }

    /// Check that the service accepts connections on the named TCP endpoint.
    pub fn tcp_health_check(self, endpoint: impl Into<String>) -> Self {
        self.add_health_check(HealthCheck::Tcp {
            endpoint: endpoint.into(),
        })
    }

    /// Register an asynchronous service check returning a [`HealthReport`] or
    /// [`crate::HealthStatus`]. The Host supplies current backend addresses on each call.
    pub fn health_check<F, Fut>(self, name: impl Into<String>, check: F) -> Self
    where
        F: Fn(HealthCheckContext) -> Fut + Send + Sync + 'static,
        Fut: Future + Send + 'static,
        Fut::Output: Into<HealthReport>,
    {
        self.add_health_check(HealthCheck::Custom {
            name: name.into(),
            check: Arc::new(move |ctx| {
                let result = check(ctx);
                Box::pin(async move { result.await.into() })
            }),
        })
    }

    fn add_health_check(self, check: HealthCheck) -> Self {
        self.update(|spec| spec.health_checks.push(check))
    }
}

/// The unique service name used for an endpoint by the Host.
pub fn service_name(resource: &str, endpoint: &str) -> String {
    format!("{resource}-{endpoint}")
}

pub(crate) fn valid_name(value: &str) -> bool {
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
    model.validate_parameters()?;
    let mut resources = BTreeMap::new();
    let mut services = BTreeSet::new();
    // Reserve logical group names too. An instance must never shadow a
    // different group in e.g. the console or the CLI.
    let mut instances = model
        .resources
        .iter()
        .filter(|r| r.replicas > 1)
        .map(|r| r.name.clone())
        .collect::<BTreeSet<_>>();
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
        resource.validate_lifecycle()?;
        for instance in resource.instances() {
            ensure!(valid_name(&instance), "invalid replica name '{instance}'");
            ensure!(
                instances.insert(instance.clone()),
                "duplicate workload name '{instance}'"
            );
        }
        if resource.dev_certificate {
            ensure!(
                resource
                    .endpoints
                    .iter()
                    .any(|ep| ep.scheme().eq_ignore_ascii_case("https")),
                "dev_certificate() on '{name}' requires an HTTPS endpoint"
            );
            ensure!(
                !resource.is_persistent_container(),
                "session certificate cannot outlive the Host on '{name}'"
            );
        }
        if let Some(cmd) = &resource.publish_health_check {
            ensure!(
                !cmd.trim().is_empty() && !cmd.contains('\0'),
                "invalid publish health check for '{name}'"
            );
        }
        if let Some(image) = &resource.publish_image {
            ensure!(
                !image.trim().is_empty() && !image.contains('\0'),
                "invalid publish image for '{name}'"
            );
        }
        if resource.lifecycle == ResourceLifecycle::StartupTask {
            ensure!(
                resource.endpoints.is_empty() && resource.health_checks.is_empty()
                    && resource.connection_string.is_none(),
                "startup task '{name}' cannot publish endpoints, connection strings or health checks"
            );
        }
        match &resource.kind {
            ResourceKindSpec::Container { image, options } => {
                ensure!(!image.trim().is_empty(), "empty image for '{name}'");
                options.validate(name)?;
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
        if resource.replicas > 1 {
            for reserved in ["TANZANITE_INSTANCE_NAME", "TANZANITE_REPLICA_INDEX"] {
                ensure!(
                    env_keys.insert(env_key(reserved)),
                    "environment variable '{reserved}' is reserved for replicas of '{name}'"
                );
            }
        }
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
                    "container endpoint '{name}.{}' requires a fixed target port",
                    ep.name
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
                "wait()",
                "service",
            ),
            (
                &resource.wait_for_start,
                ResourceLifecycle::Service,
                "wait_start()",
                "service",
            ),
            (
                &resource.wait_for_completion,
                ResourceLifecycle::StartupTask,
                "wait_completion()",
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
            .chain(resource.env.values().flat_map(EnvValue::endpoints))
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
    fn copied_handles_edit_one_declaration_after_the_model_grows() {
        let app = ResourceBuilder::new();
        let api = app
            .add_process("api", "server")
            .endpoint_scheme("admin", "https");
        let same_api = api;
        let before = app.model();

        for index in 0..32 {
            app.add_process(format!("worker-{index}"), "worker")
                .reference(api)
                .wait(api);
        }
        same_api.listen_tcp("admin", "PORT");
        api.tcp_health_check("admin");
        app.validate().unwrap();

        assert_eq!(before.resources.len(), 1);
        assert!(before.resources[0].endpoints.is_empty());
        let (model, _) = app.into_parts();
        assert_eq!(model.resources.len(), 33);
        assert_eq!(model.resources[0].endpoints[0].scheme(), "https");
        assert_eq!(model.resources[0].health_checks.len(), 1);
        for worker in &model.resources[1..] {
            assert_eq!(worker.references, [ServiceReference::from("api")]);
            assert_eq!(worker.wait_for_ready, [ResourceRef::from("api")]);
            assert_eq!(
                model.reference_env(worker).unwrap()["services__api__admin__0"],
                endpoint("api", "admin").url()
            );
        }
    }

    #[test]
    fn borrowed_handles_and_owned_names_remain_interchangeable() {
        let app = ResourceBuilder::new();
        let db = app.add_container("db", "postgres").endpoint("sql", 5432);
        let borrowed = &db;
        let owned = db.resource_ref();
        let migration = app
            .add_process("migration", "migrate")
            .reference(borrowed)
            .reference(&owned)
            .wait(borrowed)
            .run_to_completion();
        app.add_process("api", "api")
            .reference_as(db, "store")
            .wait_completion(migration);
        app.validate().unwrap();
        let model = app.model();
        assert_eq!(
            model.resources[1].references,
            [ServiceReference::from("db")]
        );
        assert_eq!(model.resources[1].wait_for_ready, [owned]);
        assert_eq!(
            model.resources[2].wait_for_completion,
            [migration.resource_ref()]
        );
        assert_eq!(
            model.reference_env(&model.resources[2]).unwrap()["services__store__sql__0"],
            db.get_endpoint("sql").url()
        );
    }

    #[test]
    fn address_references_do_not_impose_startup_order() {
        let app = ResourceBuilder::new();
        app.add_process("first", "a")
            .endpoint("web", 4000)
            .env("OTHER", endpoint("second", "web").address());
        app.add_process("second", "b")
            .endpoint("web", 4001)
            .wait_tcp(endpoint("first", "web"))
            .env("OTHER", endpoint("first", "web").address());
        app.validate().unwrap();
    }

    #[test]
    fn startup_tasks_support_arguments_and_literal_environment() {
        let app = ResourceBuilder::new();
        app.add_process("assets", "builder")
            .arg("build")
            .env("PROFILE", "local")
            .run_to_completion();
        app.validate().unwrap();
        let model = app.model();
        assert_eq!(model.resources[0].lifecycle, ResourceLifecycle::StartupTask);
        assert!(model.is_pre_start_task(&model.resources[0]));
        app.add_process("web", "web").wait_completion("assets");
        app.validate().unwrap();
        let updated = app.model();
        assert!(!updated.is_pre_start_task(&updated.resources[0]));
    }

    #[test]
    fn tasks_can_reference_services_and_gate_other_tasks_and_services() {
        let app = ResourceBuilder::new();
        let db = app
            .add_container("db", "postgres")
            .endpoint("sql", 5432)
            .tcp_health_check("sql")
            .get_endpoint("sql");
        let migrate = app
            .add_process("migrate", "migrate")
            .env("DB_ADDR", db.address())
            .wait(&db)
            .run_to_completion()
            .resource_ref();
        app.add_process("seed", "seed")
            .wait_completion(&migrate)
            .run_to_completion();
        app.add_process("api", "api")
            .wait(db)
            .wait_completion("seed");
        app.validate().unwrap();
        let model = app.model();
        let resources = &model.resources;
        assert!(resources.iter().all(|r| !model.is_pre_start_task(r)));
        assert_eq!(resources[1].wait_for_ready, vec![ResourceRef::from("db")]);
        assert_eq!(resources[2].wait_for_completion, vec![migrate]);
        assert_eq!(
            resources[3].wait_dependencies().collect::<Vec<_>>(),
            ["db", "seed"]
        );
    }

    #[test]
    fn a_task_that_needs_only_an_address_or_tcp_still_waits_for_service_setup() {
        let app = ResourceBuilder::new();
        let api = app
            .add_process("api", "server")
            .http_endpoint("PORT")
            .get_endpoint("http");
        app.add_process("config", "write")
            .env("API", api.address())
            .run_to_completion();
        app.add_process("ping", "probe")
            .wait_tcp(api)
            .run_to_completion();
        app.validate().unwrap();
        let model = app.model();
        assert!(model.resources.iter().all(|r| !model.is_pre_start_task(r)));
    }

    #[test]
    fn startup_tasks_cannot_publish_endpoints_or_have_health_checks() {
        for case in ["port", "check"] {
            let app = ResourceBuilder::new();
            let task = app.add_process("build", "builder");
            task.run_to_completion();
            match case {
                "port" => task.http_endpoint("PORT"),
                _ => task.health_check("custom", |_| async { HealthReport::healthy() }),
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
            let app = ResourceBuilder::new();
            app.add_process("build", "build").run_to_completion();
            app.add_process("server", "server");
            let client = app.add_process("client", "client");
            if completion {
                client.wait_completion(target.to_owned());
            } else {
                client.wait(target);
            }
            let error = app.validate().unwrap_err().to_string();
            let method = if completion {
                "wait_completion()"
            } else {
                "wait()"
            };
            assert!(
                error.contains(method) && error.contains(problem) && error.contains(target),
                "{error}"
            );
        }
    }

    #[test]
    fn detects_cycles_across_tcp_readiness_and_task_completion() {
        let app = ResourceBuilder::new();
        let db = app
            .add_process("db", "database")
            .endpoint("sql", 5432)
            .wait("api")
            .get_endpoint("sql");
        let migration = app
            .add_process("migration", "migrate")
            .run_to_completion()
            .wait_tcp(db);
        app.add_process("api", "server").wait_completion(migration);
        let error = app.validate().unwrap_err().to_string();
        assert!(
            error.contains("cyclic") && error.contains("api, db, migration"),
            "{error}"
        );
    }

    #[test]
    fn rejects_wait_cycles_before_start() {
        let app = ResourceBuilder::new();
        app.add_process("first", "a")
            .endpoint("web", 4000)
            .wait_tcp(endpoint("second", "web"));
        app.add_process("second", "b")
            .endpoint("web", 4001)
            .wait_tcp(endpoint("first", "web"));
        assert!(app.validate().unwrap_err().to_string().contains("cyclic"));
    }

    #[test]
    fn rejects_colliding_names_and_unresolved_endpoints() {
        let app = ResourceBuilder::new();
        app.add_process("foo", "a").endpoint("bar-http", 4000);
        app.add_process("foo-bar", "b").http_endpoint(4001);
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("foo-bar-http"));
        let app = ResourceBuilder::new();
        app.add_process("foo", "a")
            .wait_tcp(endpoint("foo", "missing"));
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("foo.missing"));
    }

    #[test]
    fn endpoint_references_can_precede_fixed_and_dynamic_declarations() {
        let app = ResourceBuilder::new();
        let api = app.add_process("api", "server");
        let secure = api.get_endpoint("https");
        app.add_process("client", "client").reference(&secure);
        api.http_endpoint("HTTP_PORT")
            .https_endpoint("HTTPS_PORT".to_owned())
            .endpoint("admin", 9000);
        app.validate().unwrap();
        let model = app.model();
        let endpoints = &model.resources[0].endpoints;
        assert_eq!(endpoints.len(), 3);
        for (ep, scheme, env) in [
            (&endpoints[0], "http", "HTTP_PORT"),
            (&endpoints[1], "https", "HTTPS_PORT"),
        ] {
            assert_eq!(ep.name, scheme);
            assert_eq!(ep.scheme(), scheme);
            assert_eq!(
                ep.target,
                EndpointTarget::Dynamic {
                    port_env: env.into()
                }
            );
        }
        assert_eq!(endpoints[2].target, EndpointTarget::Fixed(9000));
        assert_eq!(
            model.reference_env(&model.resources[1]).unwrap(),
            BTreeMap::from([("services__api__https__0".into(), secure.url())])
        );
    }

    #[test]
    fn web_endpoints_share_target_and_name_validation() {
        let app = ResourceBuilder::new();
        app.add_container("web", "web").https_endpoint("PORT");
        let error = app.validate().unwrap_err().to_string();
        assert!(error.contains("web.https") && error.contains("fixed target port"));

        let app = ResourceBuilder::new();
        app.add_process("web", "web").http_endpoint(0);
        assert!(app.validate().unwrap_err().to_string().contains("web.http"));

        let app = ResourceBuilder::new();
        app.add_process("web", "web")
            .endpoint("https", 443)
            .https_endpoint("HTTPS_PORT");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("web-https"));
    }

    #[test]
    fn validates_dynamic_listening_ports() {
        let app = ResourceBuilder::new();
        app.add_process("api", "server")
            .http_endpoint("PORT")
            .env("PORT", "9000");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("already assigned"));

        let app = ResourceBuilder::new();
        app.add_process("api", "server")
            .http_endpoint("PORT")
            .listen_tcp("admin", "PORT");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("already assigned"));

        let app = ResourceBuilder::new();
        app.add_process("api", "server").http_endpoint("BAD-NAME");
        assert!(app
            .validate()
            .unwrap_err()
            .to_string()
            .contains("invalid listening-port"));
    }

    #[test]
    fn containers_accept_endpoint_values_for_host_services() {
        let app = ResourceBuilder::new();
        let addr = app
            .add_process("host", "a")
            .http_endpoint(4000)
            .get_endpoint("http");
        app.add_container("client", "busybox")
            .env("ADDR", addr.address())
            .env("URL", addr.url())
            .env("HOST", addr.host())
            .env("PORT", addr.port());
        app.validate().unwrap();
    }
}
