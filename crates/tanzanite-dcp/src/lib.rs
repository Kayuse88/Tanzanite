//! Local Microsoft Developer Control Plane adapter.
mod client;
mod session;

pub use client::{effective_address, endpoint_address, workload_status, DcpClient, Kind};
pub use session::{DcpSession, DcpStartCancelled, REQUIRED_DCP_VERSION};
