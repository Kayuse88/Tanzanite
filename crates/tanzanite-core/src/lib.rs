//! Application declarations and the types shared by local session clients.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

mod session;
pub use session::{runtime_dir, sessions_dir};

#[derive(Clone, Debug, Default)]
pub struct AppModel {
    pub resources: Vec<ResourceSpec>,
}

#[derive(Clone, Debug)]
pub struct ResourceSpec {
    pub name: String,
    pub kind: ResourceKindSpec,
    pub lifecycle: ResourceLifecycle,
    pub endpoints: Vec<EndpointSpec>,
    pub env: BTreeMap<String, EnvValue>,
    pub wait_for: Vec<EndpointRef>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceLifecycle {
    Service,
    /// Run once in declaration order before any services start.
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
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SessionDescriptor {
    pub run_id: String,
    pub workspace: PathBuf,
    pub address: SocketAddr,
    pub token: String,
    pub pid: u32,
}
