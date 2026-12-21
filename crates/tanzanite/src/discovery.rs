//! Read connection details injected by a Tanzanite Host.
//!
//! Use the name passed to `with_reference` or the consumer's local alias
//! from `with_reference_as`. These helpers read the same environment variables
//! that are available to non-Rust workloads.

use anyhow::{anyhow, Result};

pub(crate) fn service_key(service: &str, endpoint: &str) -> String {
    format!("services__{service}__{endpoint}__0")
}

pub(crate) fn connection_key(service: &str) -> String {
    format!("ConnectionStrings__{service}")
}

/// Read the URL of a named endpoint, for example `service_url("api", "http")`.
pub fn service_url(service: &str, endpoint: &str) -> Result<String> {
    read(service_key(service, endpoint))
}

/// Read the connection string exported by a referenced service.
pub fn connection_string(service: &str) -> Result<String> {
    read(connection_key(service))
}

fn read(key: String) -> Result<String> {
    // VarError::NotUnicode carries the original value, which may contain credentials.
    std::env::var(&key).map_err(|_| anyhow!("missing or invalid discovery variable '{key}'"))
}
