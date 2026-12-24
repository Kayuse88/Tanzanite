//! Model processes, containers, and endpoints for a Tanzanite Host.
//!
//! Integrations implement extension traits on [`ResourceBuilder`]. This keeps
//! resource declarations independent of the Host runtime and DCP.
//!
//! ```
//! use tanzanite::ResourceBuilder;
//!
//! let app = ResourceBuilder::new();
//! app.add_container("cache", "redis:7").endpoint("redis", 6379);
//! app.validate()?;
//! # Ok::<(), anyhow::Error>(())
//! ```

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

mod builder;
#[doc(hidden)]
pub mod cache;
#[cfg(feature = "cargo")]
pub mod cargo;
mod container;
pub mod discovery;
mod expression;
mod health;
mod parameter;
mod reference;
mod session;
pub use builder::{
    service_name, Container, Process, ProcessPreparation, Resource, ResourceBuilder,
};
pub use container::{ContainerLifetime, ContainerMount, ContainerOptions, MountSource};
pub use expression::ReferenceExpression;
pub use health::{HealthCheck, HealthCheckContext, HealthReport, HealthStatus};
pub use parameter::{Parameter, ParameterKind, ParameterSpec};
pub use reference::ServiceReference;
pub use session::{host_path, runtime_dir, sessions_dir};

#[derive(Clone, Debug, Default)]
pub struct AppModel {
    pub resources: Vec<ResourceSpec>,
    /// Inputs resolved by the Host once per run, before any workloads launch.
    pub parameters: Vec<ParameterSpec>,
}

impl AppModel {
    /// Standalone tasks retain their declaration order before service startup.
    /// A task in the dependency graph only blocks its explicit dependents.
    pub fn is_pre_start_task(&self, task: &ResourceSpec) -> bool {
        task.lifecycle == ResourceLifecycle::StartupTask
            && task.wait_dependencies().next().is_none()
            && task.references.iter().all(|reference| {
                self.parameters.iter().any(|p| {
                    p.kind == ParameterKind::ConnectionString && p.name == reference.resource
                })
            })
            && task
                .env
                .values()
                .flat_map(EnvValue::endpoints)
                .next()
                .is_none()
            && !self.resources.iter().any(|r| {
                r.wait_for_completion
                    .iter()
                    .any(|dependency| dependency.name == task.name)
            })
    }
}

#[derive(Clone, Debug)]
pub struct ResourceSpec {
    pub name: String,
    pub kind: ResourceKindSpec,
    pub lifecycle: ResourceLifecycle,
    pub endpoints: Vec<EndpointSpec>,
    pub env: BTreeMap<String, EnvValue>,
    /// Configuration imported from other services, independent of readiness waits.
    pub references: Vec<ServiceReference>,
    /// Value exported to consumers of this service in place of its endpoint URLs.
    pub connection_string: Option<EnvValue>,
    /// Endpoints that must accept TCP connections, set by [`Resource::wait_tcp`].
    pub wait_for: Vec<EndpointRef>,
    /// Services that must be ready, set by [`Resource::wait`].
    pub wait_for_ready: Vec<ResourceRef>,
    /// Tasks that must exit successfully, set by [`Resource::wait_completion`].
    pub wait_for_completion: Vec<ResourceRef>,
    pub health_checks: Vec<HealthCheck>,
}

impl ResourceSpec {
    /// Whether the container can stay running after the Host exits.
    pub fn is_persistent_container(&self) -> bool {
        matches!(&self.kind, ResourceKindSpec::Container { options, .. }
            if options.lifetime == ContainerLifetime::Persistent)
    }

    /// The resources that gate launch. Address injection alone does not impose an order.
    pub fn wait_dependencies(&self) -> impl Iterator<Item = &str> {
        self.wait_for.iter().map(|e| e.resource.as_str()).chain(
            self.wait_for_ready
                .iter()
                .chain(&self.wait_for_completion)
                .map(|r| r.name.as_str()),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceLifecycle {
    Service,
    /// Run once and require a successful exit during startup.
    StartupTask,
}

#[derive(Clone, Debug)]
pub enum ResourceKindSpec {
    Process {
        program: PathBuf,
        args: Vec<String>,
        cwd: Option<PathBuf>,
    },
    Container {
        image: String,
        options: ContainerOptions,
    },
}

#[derive(Clone, Debug)]
pub struct EndpointSpec {
    pub name: String,
    pub target: EndpointTarget,
    /// Optional override. Use [`Self::scheme`] to include the inferred default.
    pub scheme: Option<String>,
}

impl EndpointSpec {
    /// URL scheme for service discovery. Only `http` and `https` infer a web scheme.
    pub fn scheme(&self) -> &str {
        self.scheme.as_deref().unwrap_or(match self.name.as_str() {
            "http" => "http",
            "https" => "https",
            _ => "tcp",
        })
    }
}

/// The backend port for a published endpoint. A number is a fixed target port.
/// On a process, a string names the environment variable for a DCP-assigned port.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EndpointTarget {
    Fixed(u16),
    Dynamic { port_env: String },
}

impl From<u16> for EndpointTarget {
    fn from(port: u16) -> Self {
        Self::Fixed(port)
    }
}

impl From<String> for EndpointTarget {
    fn from(port_env: String) -> Self {
        Self::Dynamic { port_env }
    }
}

impl From<&str> for EndpointTarget {
    fn from(port_env: &str) -> Self {
        port_env.to_owned().into()
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EndpointRef {
    pub resource: String,
    pub endpoint: String,
}

impl EndpointRef {
    /// The address visible to the consumer, including the port.
    pub fn address(&self) -> EnvValue {
        EnvValue::Address(self.clone())
    }

    /// The endpoint URL, including its [scheme](EndpointSpec::scheme) and port.
    pub fn url(&self) -> EnvValue {
        EnvValue::Url(self.clone())
    }

    /// The hostname or IP address visible to the consumer, without a port.
    pub fn host(&self) -> EnvValue {
        EnvValue::Host(self.clone())
    }

    /// The port number visible to the consumer.
    pub fn port(&self) -> EnvValue {
        EnvValue::Port(self.clone())
    }
}

/// An owned resource reference that can be passed to other resource builders.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResourceRef {
    pub name: String,
}

impl From<String> for ResourceRef {
    fn from(name: String) -> Self {
        Self { name }
    }
}

impl From<&str> for ResourceRef {
    fn from(name: &str) -> Self {
        name.to_owned().into()
    }
}

impl From<&ResourceRef> for ResourceRef {
    fn from(resource: &ResourceRef) -> Self {
        resource.clone()
    }
}

impl From<EndpointRef> for ResourceRef {
    fn from(endpoint: EndpointRef) -> Self {
        endpoint.resource.into()
    }
}

impl From<&EndpointRef> for ResourceRef {
    fn from(endpoint: &EndpointRef) -> Self {
        endpoint.resource.clone().into()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvValue {
    Literal(String),
    /// The name of a declared input. Its runtime value stays outside the model.
    Parameter(String),
    Expression(ReferenceExpression),
    Address(EndpointRef),
    Url(EndpointRef),
    Host(EndpointRef),
    Port(EndpointRef),
}

impl EnvValue {
    /// The endpoint of a direct projection. Use [`Self::endpoints`] for expressions.
    pub fn endpoint(&self) -> Option<&EndpointRef> {
        match self {
            Self::Literal(_) | Self::Parameter(_) | Self::Expression(_) => None,
            Self::Address(e) | Self::Url(e) | Self::Host(e) | Self::Port(e) => Some(e),
        }
    }

    /// Iterate the literal, parameter and endpoint parts in declaration order.
    pub fn parts(&self) -> impl Iterator<Item = &Self> {
        match self {
            Self::Expression(expression) => expression.parts(),
            value => std::slice::from_ref(value),
        }
        .iter()
    }

    /// All referenced endpoints, including those within an expression.
    pub fn endpoints(&self) -> impl Iterator<Item = &EndpointRef> {
        self.parts().filter_map(Self::endpoint)
    }
}

impl From<String> for EnvValue {
    fn from(value: String) -> Self {
        Self::Literal(value)
    }
}

impl From<&str> for EnvValue {
    fn from(value: &str) -> Self {
        Self::Literal(value.to_owned())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceStatus {
    pub name: String,
    pub kind: String,
    pub state: String,
    pub pid: Option<u32>,
    pub endpoints: BTreeMap<String, String>,
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_message: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SessionDescriptor {
    pub run_id: String,
    pub workspace: PathBuf,
    pub address: SocketAddr,
    pub token: String,
    pub pid: u32,
}
