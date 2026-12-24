//! Local Microsoft Developer Control Plane adapter.
mod bootstrap;
mod client;
mod container;
pub(crate) mod network;
#[cfg(test)]
mod pinned_dcp;
mod session;

pub(crate) use client::{effective_address, endpoint_address, workload_status, DcpClient, Kind};
pub(crate) use container::{host_id, prepare_initialization, ContainerRequest};
pub(crate) use session::{DcpSession, DcpStartCancelled};
