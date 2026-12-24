//! Read connection details injected by a Tanzanite Host.
//!
//! Use the name passed to `reference` or the consumer's local alias
//! from `reference_as`. These helpers read the same environment variables
//! that are available to non-Rust workloads.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{anyhow, Result};
use url::Url;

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

/// Encode a URI component without changing RFC 3986 unreserved bytes.
pub fn encode_component(value: &str) -> String {
    const COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(value, COMPONENT).to_string()
}

type Route = (String, String);
type Rotation = (Route, String);

/// A snapshot of indexed service-discovery variables. Clones share round-robin
/// cursors. Recreate it to pick up an externally changed configuration.
#[derive(Clone, Default)]
pub struct Resolver {
    routes: Arc<BTreeMap<Route, BTreeMap<u32, String>>>,
    next: Arc<Mutex<BTreeMap<Rotation, usize>>>,
}

impl Resolver {
    pub fn from_env() -> Self {
        Self::from_pairs(std::env::vars_os().filter_map(|(k, v)| {
            let key = k.into_string().ok()?;
            key.starts_with("services__")
                .then(|| (key, v.into_string().unwrap_or_default()))
        }))
    }

    /// Load discovery configuration without modifying process-wide variables.
    pub fn from_pairs(
        pairs: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        let mut routes = BTreeMap::<_, BTreeMap<u32, String>>::new();
        for (key, value) in pairs {
            let key = key.into();
            let Some(route) = key.strip_prefix("services__") else {
                continue;
            };
            let mut parts = route.split("__");
            if let (Some(name), Some(ep), Some(index), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                if let Ok(index) = index.parse() {
                    routes
                        .entry((name.to_ascii_lowercase(), ep.to_ascii_lowercase()))
                        .or_default()
                        .insert(index, value.into());
                }
            }
        }
        Self {
            routes: Arc::new(routes),
            ..Default::default()
        }
    }

    /// Read every address in numeric index order, including sparse indices.
    pub fn urls(&self, service: &str, endpoint: &str) -> Result<Vec<String>> {
        self.routes
            .get(&(service.to_ascii_lowercase(), endpoint.to_ascii_lowercase()))
            .map(|v| v.values().cloned().collect())
            .ok_or_else(|| anyhow!("no discovery addresses for '{service}.{endpoint}'"))
    }

    /// Resolve a logical URI such as `https+http://catalog/products?limit=1`.
    /// Use `https://_admin.catalog/health` to select the named `admin` endpoint.
    /// Alternatives are tried in scheme order, rotating within each endpoint and scheme.
    pub fn resolve_all(&self, logical: &str) -> Result<Vec<String>> {
        let url = Url::parse(logical).map_err(|_| anyhow!("invalid logical service URI"))?;
        // Validate the original authority as a pair of logical labels. URL
        // parsing normalizes numeric hosts and discards explicit default ports.
        let authority = logical
            .split_once("://")
            .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
            .ok_or_else(|| anyhow!("missing logical service name"))?
            .to_ascii_lowercase();
        let (named, service) = match authority.strip_prefix('_') {
            Some(host) => {
                let (endpoint, service) = host
                    .split_once('.')
                    .ok_or_else(|| anyhow!("expected _endpoint.service"))?;
                anyhow::ensure!(
                    crate::builder::valid_name(endpoint),
                    "invalid logical endpoint name"
                );
                (Some(endpoint), service)
            }
            None => (None, authority.as_str()),
        };
        anyhow::ensure!(
            crate::builder::valid_name(service) || crate::parameter::valid_segment(service),
            "expected a logical service name without credentials or port"
        );
        let mut results = Vec::new();
        for scheme in url.scheme().split('+') {
            let key = (service.to_owned(), named.unwrap_or(scheme).to_owned());
            let Some(addresses) = self.routes.get(&key) else {
                continue;
            };
            let mut group = Vec::new();
            for raw in addresses.values() {
                let Ok(mut base) = Url::parse(raw) else {
                    continue;
                };
                if base.scheme() != scheme
                    || base.host_str().is_none()
                    || !base.username().is_empty()
                    || base.password().is_some()
                {
                    continue;
                }
                let path = format!(
                    "{}/{}",
                    base.path().trim_end_matches('/'),
                    url.path().trim_start_matches('/')
                );
                base.set_path(&path);
                base.set_query(url.query());
                base.set_fragment(url.fragment());
                group.push(String::from(base));
            }
            if !group.is_empty() {
                let mut cursors = self.next.lock().unwrap();
                let next = cursors.entry((key, scheme.to_owned())).or_default();
                let len = group.len();
                group.rotate_left(*next % len);
                *next = (*next + 1) % len;
                results.extend(group);
            }
        }
        anyhow::ensure!(
            !results.is_empty(),
            "no matching endpoint for service '{service}'"
        );
        Ok(results)
    }

    pub fn resolve(&self, logical: &str) -> Result<String> {
        Ok(self.resolve_all(logical)?.remove(0))
    }
}

fn resolver() -> &'static Resolver {
    static RESOLVER: OnceLock<Resolver> = OnceLock::new();
    RESOLVER.get_or_init(Resolver::from_env)
}

pub fn service_urls(service: &str, endpoint: &str) -> Result<Vec<String>> {
    resolver().urls(service, endpoint)
}

pub fn resolve(logical: &str) -> Result<String> {
    resolver().resolve(logical)
}

pub fn resolve_all(logical: &str) -> Result<Vec<String>> {
    resolver().resolve_all(logical)
}

/// An HTTP client for logical GET requests. Only explicit alternatives are
/// considered. An HTTP error response is returned to the caller without replay.
#[cfg(feature = "http")]
#[derive(Clone)]
pub struct HttpClient {
    client: reqwest::Client,
    resolver: Resolver,
}

#[cfg(feature = "http")]
impl HttpClient {
    pub fn new() -> Result<Self> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(3))
            .timeout(std::time::Duration::from_secs(30));
        if let Some(path) = std::env::var_os("TANZANITE_CA_CERT") {
            let cert = reqwest::Certificate::from_pem(&std::fs::read(path)?)?;
            builder = builder.add_root_certificate(cert);
        }
        Ok(Self::from_parts(Resolver::from_env(), builder.build()?))
    }

    pub fn from_parts(resolver: Resolver, client: reqwest::Client) -> Self {
        Self { resolver, client }
    }

    pub async fn get(&self, logical: &str) -> Result<reqwest::Response> {
        let mut last = None;
        for url in self.resolver.resolve_all(logical)? {
            match self.client.get(url).send().await {
                Ok(response) => return Ok(response),
                Err(error) if unreachable(&error) => last = Some(error.without_url()),
                Err(error) => return Err(error.without_url().into()),
            }
        }
        Err(last.expect("nonempty resolver result").into())
    }
}

// A TLS handshake failure is also a reqwest connection error. Only transport
// failures known to precede a request may cause a fallback to another scheme.
#[cfg(feature = "http")]
fn unreachable(error: &reqwest::Error) -> bool {
    use std::error::Error;
    use std::io::ErrorKind;

    if !error.is_connect() {
        return false;
    }
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return matches!(
                io.kind(),
                ErrorKind::ConnectionRefused
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::HostUnreachable
                    | ErrorKind::AddrNotAvailable
                    | ErrorKind::TimedOut
            );
        }
        source = cause.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_routes_keep_schemes_separate_and_never_cross_endpoints() -> Result<()> {
        let resolver = Resolver::from_pairs([
            ("services__catalog__admin__0", "https://a:8443/admin"),
            ("services__catalog__admin__1", "http://plain:8080"),
            ("services__catalog__admin__2", "https://b:8443/admin"),
            ("services__catalog__https__0", "https://public"),
            ("services__api--v2__http__0", "http://service"),
        ]);
        let uri = "https+http://_Admin.Catalog/health?v=1";
        assert_eq!(
            resolver.resolve_all(uri)?,
            [
                "https://a:8443/admin/health?v=1",
                "https://b:8443/admin/health?v=1",
                "http://plain:8080/health?v=1"
            ]
        );
        assert_eq!(resolver.resolve(uri)?, "https://b:8443/admin/health?v=1");
        assert_eq!(resolver.resolve("https://catalog")?, "https://public/");
        assert_eq!(resolver.resolve("http://api--v2/")?, "http://service/");
        for invalid in [
            "https://_missing.catalog",
            "https://_admin",
            "https://_.catalog",
            "https://catalog:443",
            "https://_admin.catalog.extra",
            "https://_admin.catalog:443",
        ] {
            assert!(resolver.resolve(invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn indexed_discovery_preserves_paths_and_rotates_within_each_scheme() -> Result<()> {
        let r = Resolver::from_pairs([
            ("services__api__http__10", "http://b:3000"),
            ("services__api__http__1", "http://a:3000/root"),
            ("services__api__https__2", "https://secure:4000"),
            ("services__api__https__3", "http://downgrade"),
        ]);
        assert_eq!(
            r.urls("api", "http")?,
            ["http://a:3000/root", "http://b:3000"]
        );
        assert_eq!(
            r.resolve_all("https+http://api/a%20file?k=v")?,
            [
                "https://secure:4000/a%20file?k=v",
                "http://a:3000/root/a%20file?k=v",
                "http://b:3000/a%20file?k=v"
            ]
        );
        assert_eq!(r.clone().resolve("http://api/")?, "http://b:3000/");
        assert!(r.resolve("https://unknown").is_err());
        assert!(r.resolve("https://user:secret@api/").is_err());
        assert_eq!(encode_component("p@/ :%-_~"), "p%40%2F%20%3A%25-_~");
        Ok(())
    }
}
