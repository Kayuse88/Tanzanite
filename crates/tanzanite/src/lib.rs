//! Model processes, containers, and endpoints for a Tanzanite Host.
//!
//! Integrations implement extension traits on [`ResourceBuilder`]. This keeps
//! resource declarations independent of the Host runtime and DCP.
//!
//! ```
//! use tanzanite::ResourceBuilder;
//!
//! let mut app = ResourceBuilder::new();
//! app.add_container("cache", "redis:7").tcp("redis", 6379);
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
mod health;
mod session;
pub use builder::{
    service_name, Container, Process, ProcessPreparation, Resource, ResourceBuilder,
};
pub use health::{HealthCheck, HealthCheckContext, HealthReport, HealthStatus};
pub use session::{host_path, runtime_dir, sessions_dir};

#[derive(Clone, Debug, Default)]
pub struct AppModel {
    pub resources: Vec<ResourceSpec>,
}

impl AppModel {
    /// Standalone tasks retain their declaration order before service startup.
    /// A task in the dependency graph only blocks its explicit dependents.
    pub fn is_pre_start_task(&self, task: &ResourceSpec) -> bool {
        task.lifecycle == ResourceLifecycle::StartupTask
            && task.wait_dependencies().next().is_none()
            && task.env.values().all(|v| matches!(v, EnvValue::Literal(_)))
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
    /// Endpoints that must accept TCP connections before launch.
    pub wait_for: Vec<EndpointRef>,
    pub wait_for_ready: Vec<ResourceRef>,
    pub wait_for_completion: Vec<ResourceRef>,
    pub health_checks: Vec<HealthCheck>,
}

impl ResourceSpec {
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
    },
}

#[derive(Clone, Debug)]
pub struct EndpointSpec {
    pub name: String,
    pub target: EndpointTarget,
}

#[derive(Clone, Debug)]
pub enum EndpointTarget {
    Fixed(u16),
    Dynamic { port_env: String },
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EndpointRef {
    pub resource: String,
    pub endpoint: String,
}

impl EndpointRef {
    pub fn address(&self) -> EnvValue {
        EnvValue::Address(self.clone())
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

#[derive(Clone, Debug)]
pub enum EnvValue {
    Literal(String),
    Address(EndpointRef),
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
