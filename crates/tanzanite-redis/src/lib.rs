//! Add Redis to a Tanzanite application.
//!
//! ```
//! use tanzanite::ResourceBuilder;
//! use tanzanite_redis::RedisExt;
//!
//! let host = ResourceBuilder::new();
//! let server = host.add_redis("redis").data_volume();
//! let data = server;
//! host.add_process("api", "api").reference(data).wait(data);
//! host.validate().unwrap();
//! ```
use tanzanite::{expr, Container, DataStore, Parameter, Resource, ResourceBuilder};

/// Marker for the Redis container.
pub enum Redis {}

impl DataStore for Redis {
    const DATA_DIRECTORY: &'static str = "/data";
}

pub trait RedisExt {
    /// Start Redis with a generated secret or the configured `<name>-password` input.
    fn add_redis(&self, name: impl Into<String>) -> Resource<'_, Container<Redis>>;
    /// Use a separately declared secret for authentication.
    fn add_redis_password(
        &self,
        name: impl Into<String>,
        password: Parameter<'_>,
    ) -> Resource<'_, Container<Redis>>;
}

impl RedisExt for ResourceBuilder {
    fn add_redis(&self, name: impl Into<String>) -> Resource<'_, Container<Redis>> {
        let name = name.into();
        let password = self.add_secret(format!("{name}-password")).generate();
        self.add_redis_password(name, password)
    }

    fn add_redis_password(
        &self,
        name: impl Into<String>,
        password: Parameter<'_>,
    ) -> Resource<'_, Container<Redis>> {
        let server = self
            .add_container(name, "redis:7")
            .specialize::<Redis>()
            .endpoint("redis", 6379)
            .endpoint_scheme("redis", "redis")
            .health_check("redis", |ctx| async move {
                if matches!(probe(ctx.endpoints["redis"]).await, Ok(true)) {
                    tanzanite::HealthReport::healthy()
                } else {
                    tanzanite::HealthReport::unhealthy("waiting for server handshake")
                }
            })
            .publish_health_check(
                r#"REDISCLI_AUTH="$REDIS_PASSWORD" redis-cli ping | grep -q PONG"#,
            )
            .data_password(password)
            .env("REDIS_PASSWORD", password)
            // Only the variable name is stored in the model and engine command.
            // Pass the expanded value as one argument to the image's normal entrypoint.
            .args([
                "sh",
                "-ec",
                r#"exec docker-entrypoint.sh redis-server --requirepass "$REDIS_PASSWORD""#,
            ]);
        server.connection_string(expr!(
            "redis://default:",
            password.url_encoded(),
            "@",
            server.get_endpoint("redis").address(),
            "/0"
        ))
    }
}

// A port-forwarder can accept TCP before the image finishes initialization.
async fn probe(address: std::net::SocketAddr) -> std::io::Result<bool> {
    let mut stream = tokio::net::TcpStream::connect(address).await?;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    stream.write_all(b"*1\r\n$4\r\nPING\r\n").await?;
    let mut reply = [0u8; 7];
    stream.read_exact(&mut reply).await?;
    Ok(&reply == b"+PONG\r\n" || &reply == b"-NOAUTH")
}
