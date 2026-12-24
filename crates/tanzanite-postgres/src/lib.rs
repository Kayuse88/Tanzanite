//! Add PostgreSQL to a Tanzanite application.
//!
//! ```
//! use tanzanite::ResourceBuilder;
//! use tanzanite_postgres::PostgresExt;
//!
//! let host = ResourceBuilder::new();
//! let server = host.add_postgres("postgres").data_volume();
//! let data = server.add_database("orders");
//! host.add_process("api", "api").reference(data).wait(data);
//! host.validate().unwrap();
//! ```
use tanzanite::{expr, Container, DataStore, DatabaseServer, Parameter, Resource, ResourceBuilder};

/// Marker for the PostgreSQL container.
pub enum Postgres {}

impl DataStore for Postgres {
    const DATA_DIRECTORY: &'static str = "/var/lib/postgresql/data";
}

impl DatabaseServer for Postgres {
    const DATABASE_ENV: &'static str = "POSTGRES_DB";
    fn create_database(name: &str) -> String {
        format!(r#"CREATE DATABASE "{name}";"#)
    }
}

pub trait PostgresExt {
    /// Start PostgreSQL with a generated secret or the configured `<name>-password` input.
    fn add_postgres(&self, name: impl Into<String>) -> Resource<'_, Container<Postgres>>;
    /// Use a separately declared secret for authentication.
    fn add_postgres_password(
        &self,
        name: impl Into<String>,
        password: Parameter<'_>,
    ) -> Resource<'_, Container<Postgres>>;
}

impl PostgresExt for ResourceBuilder {
    fn add_postgres(&self, name: impl Into<String>) -> Resource<'_, Container<Postgres>> {
        let name = name.into();
        let password = self.add_secret(format!("{name}-password")).generate();
        self.add_postgres_password(name, password)
    }

    fn add_postgres_password(
        &self,
        name: impl Into<String>,
        password: Parameter<'_>,
    ) -> Resource<'_, Container<Postgres>> {
        let server = self
            .add_container(name, "postgres:17")
            .specialize::<Postgres>()
            .endpoint("postgres", 5432)
            .endpoint_scheme("postgres", "postgresql")
            .health_check("postgres", |ctx| async move {
                if matches!(probe(ctx.endpoints["postgres"]).await, Ok(true)) {
                    tanzanite::HealthReport::healthy()
                } else {
                    tanzanite::HealthReport::unhealthy("waiting for server handshake")
                }
            })
            .publish_health_check(
                r#"pg_isready -h 127.0.0.1 -U postgres -d "${POSTGRES_DB:-postgres}""#,
            )
            .data_password(password)
            .env("POSTGRES_PASSWORD", password);
        server.connection_string(expr!(
            "postgresql://postgres:",
            password.url_encoded(),
            "@",
            server.get_endpoint("postgres").address(),
            "/"
        ))
    }
}

// A port-forwarder can accept TCP before the image finishes initialization.
async fn probe(address: std::net::SocketAddr) -> std::io::Result<bool> {
    let mut stream = tokio::net::TcpStream::connect(address).await?;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // PostgreSQL SSLRequest. S and N both require a live postmaster.
    stream.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await?;
    Ok(matches!(stream.read_u8().await?, b'S' | b'N'))
}
