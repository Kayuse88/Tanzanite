# Service integration guide

## Start a Host

```sh
tanzanite doctor
tanzanite new storefront
cd storefront
tanzanite run --no-open
```

The default `http` template creates a standalone `host/` and a Rust `web/` service with a Dockerfile. Other options are `--template redis` for an authenticated Redis server with persistent data and `--template minimal` for a single startup task. Use `tanzanite init` in an existing Cargo binary package to register that application without changing its source or manifest. An existing `host/` directory is left alone.

`tanzanite add redis` adds the integration to the Host manifest. The supported names are `redis`, `postgres`, `mysql`, `rust`, `javascript`, `python`, `bun`, `pnpm`, `yarn`, `turbo` and `testing`. Testing goes in `[dev-dependencies]`. Add your resource declaration in `host/src/main.rs`. Use `--manifest-path` to disambiguate multiple Hosts. For local SDK development, pass `--sdk-path /path/to/tanzanite` to `new`, `init` and `add`.

## Connect to data services

```rust
use tanzanite_host::Host;
use tanzanite_mysql::MySqlExt;
use tanzanite_postgres::PostgresExt;
use tanzanite_redis::RedisExt;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let host = Host::new();
    let cache = host.add_redis("cache");
    let postgres = host.add_postgres("pg").data_volume();
    let orders = postgres.add_database("orders");
    let inventory = host.add_mysql("mysql").add_database("inventory");

    host.add_rust_app("api", "../api/Cargo.toml")
        .http_endpoint("PORT")
        .reference(cache).wait(cache)
        .reference(orders).wait(orders)
        .reference(inventory).wait(inventory);
    host.build()?.run().await
}
```

| Integration | Default image | Named port | Data directory | URI user |
| --- | --- | --- | --- | --- |
| Redis | `redis:7` | `redis` on 6379 | `/data` | `default` |
| PostgreSQL | `postgres:17` | `postgres` on 5432 | `/var/lib/postgresql/data` | `postgres` |
| MySQL | `mysql:8.4` | `mysql` on 3306 | `/var/lib/mysql` | `root` |

The API gets `ConnectionStrings__cache`, `ConnectionStrings__orders` and `ConnectionStrings__inventory`. Use `tanzanite::discovery::connection_string("orders")?` in Rust. The Host escapes passwords for the URI and uses the address visible to each consumer. Waiting on a logical database waits for the parent server's protocol probe. This verifies that the server is listening. Test application credentials and schema access separately.

The first `add_database` sets the server image's database variable. Extra names produce initialization SQL for the image. Both mechanisms run on initial creation of the data directory. Adding another name to an existing volume requires a migration. Each name must be a valid identifier of up to 63 ASCII letters and digits with single hyphen or underscore separators. Use `.reference_as(orders, "store")` for a different consumer key. Use `.data_volume_named("orders-data")` to select an exact volume name.

The default secret for `pg` is `pg-password`. Set `TANZANITE_PARAMETER_PG_PASSWORD` or `Parameters__pg-password` to supply it, or use a dedicated secret.

```rust
let password = host.add_secret("orders-login").from_env("ORDERS_PASSWORD");
let pg = host.add_postgres_password("pg", password).data_volume();
```

`add_mysql_password` and `add_redis_password` work the same way. Absent an override, the built-in integrations generate a random password. A writable mount or persistent container enables per-Host reuse of the generated value. The Host stores it in a private file under `TANZANITE_DATA_DIR/credentials`, keyed by the canonical Host directory and parameter name. The default data root is `$XDG_DATA_HOME/tanzanite` or `~/.local/share/tanzanite` on Unix, and `%LOCALAPPDATA%\tanzanite` on Windows. Back up or supply credentials separately before moving a Host or sharing a named volume. Deleting the credential file does not reset a database password.

These images and admin credentials are for local development. For production or a shared database, provision least-privilege credentials separately and use `add_connection_string`.

## Control startup and lifetime

```rust
use std::time::Duration;
use tanzanite_host::{OtlpProtocol, ResourceEvent};

let worker = host.add_process("worker", "./worker")
    .http_endpoint("PORT")
    .replicas(3)
    .explicit_start()
    .http_health_check("/ready")
    .health_interval(Duration::from_secs(5))
    .health_timeout(Duration::from_secs(1))
    .health_retry_interval(Duration::from_millis(300))
    .health_retries(2)
    .otel_protocol(OtlpProtocol::Grpc)
    .on(ResourceEvent::Ready, |ctx| async move {
        println!("{} is ready", ctx.status.name);
        Ok(())
    })
    .command("report", |ctx| async move {
        println!("{} instances", ctx.replicas);
        Ok(())
    });
host.add_process("consumer", "./consumer").reference(worker).wait_start(worker);
```

```sh
tanzanite ps --json
tanzanite start worker
tanzanite logs worker-1 --follow
tanzanite command worker report
tanzanite restart worker
```

- `explicit_start()` leaves a service stopped until a Start request. Dependent resources wait without consuming their startup timeout. Independent services proceed. `wait_start()` requires every instance to be running. `wait()` also checks health and published endpoints. `wait_completion()` applies to one-off tasks.
- DCP assigns a single published address per endpoint and balances connections across instances. Replicated processes need dynamic port variables. Use `TANZANITE_REPLICA_INDEX` (zero based) or `TANZANITE_INSTANCE_NAME` (e.g. `worker-1`) to identify a replica. The Host runs the health probes against all instances. Group logs label each line with the instance name. Use `tanzanite logs worker-1` for an individual stream. Stop, Start and Restart apply to the group. Built-in data stores, persistent containers and startup tasks cannot be replicated.
- A failed check enters `Checking` for the configured retry count. Only a successful set of checks allows dependent workloads to start.
- Register hooks for `Starting`, `Started`, `Ready`, `Stopping`, `Stopped` or `Completed`. The Host invokes them in declaration order per logical resource. `Completed` follows a successful startup task. Shutdown detaches persistent containers. Callbacks should finish within the resource timeout.
- Commands accept an authenticated request for a registered name and run in the Host. A service accepts one operation at a time. A command has access to its status snapshot. Keep secrets out of diagnostics. Choose a lowercase DNS label distinct from `start`, `stop` and `restart`.
- On Unix, `host.add_process("echo", "cat").interactive()` enables stdin for that one service. Use the console or `tanzanite send echo "hello"` to write one UTF-8 line of at most 511 bytes. This is a line-oriented pipe. Terminal control sequences, interactive containers and PTYs are outside its scope. Enable it only for programs you trust with input from the dashboard and CLI.

## Resolve logical HTTP URLs

Enable the `http` feature on the **consumer's** `tanzanite` dependency.

```toml
[dependencies]
tanzanite = { version = "0.4", features = ["http"] }
```

```rust
let client = tanzanite::discovery::HttpClient::new()?;
let response = client.get("https+http://catalog/products?limit=10").await?;
```

A consumer that calls `.reference(catalog)` can address it through its logical name. `https+http` permits fallback to HTTP if the HTTPS endpoint is absent or unreachable. A certificate verification failure ends the request. Use `https` alone when encrypted transport is required. The resolver reads indexed `services__catalog__https__0`, `services__catalog__https__1`, etc., rotates candidates within each scheme, and keeps the path and query. A regular HTTP error response is returned immediately. Use `service_urls`, `resolve` or `resolve_all` to integrate another client. `Resolver::from_pairs` accepts explicit configuration for tests. DCP replicas typically share one public address.

To select one endpoint by name, use the [Aspire named endpoint syntax](https://aspire.dev/fundamentals/service-discovery/#named-endpoints). For example, declare `.endpoint("admin", "ADMIN_PORT").endpoint_scheme("admin", "https")` on the `catalog` process and reference `catalog.get_endpoint("admin")` from the consumer. The URI `https://_admin.catalog/health` selects `services__catalog__admin__0`. The resolver never substitutes the default HTTPS endpoint for a missing named endpoint.

## Use local HTTPS

```rust
let catalog = host.add_process("catalog", "./catalog")
    .https_endpoint("HTTPS_PORT")
    .dev_certificate()
    .http_health_check("/health");
host.add_process("api", "./api").reference(catalog).wait(catalog);
```

The server must load the PEM paths in `TANZANITE_TLS_CERT` and `TANZANITE_TLS_KEY` and serve HTTPS on the assigned port. The Host generates a local CA and a separate private key for each opted-in server. Only the server gets that key. Consumers referencing a certificate-enabled server receive `TANZANITE_CA_CERT` and a default `NODE_EXTRA_CA_CERTS`. Health checks, `discovery::HttpClient` and `TestApp` use this CA. Other clients must configure their own trust explicitly.

Certificates last at most seven days. Files are scoped to the session, including read-only container mounts. The container receives read-only mounts for its own TLS files under `/run/tanzanite`. The Host keeps the files under a private session directory. A persistent container cannot use a session-only certificate. The Host leaves operating system and browser trust stores unchanged.

## Write integration tests

Add `tanzanite-testing` as a dev dependency. Build a fresh Host for each test. The background API runs DCP with isolated controls, skips browser startup and keeps the process's signal handlers intact.

```rust
use tanzanite_testing::{Host, TestApp};

#[tokio::test]
async fn health() -> anyhow::Result<()> {
    let host = Host::new();
    host.add_process("api", "./api")
        .http_endpoint("PORT")
        .http_health_check("/health");
    let app = TestApp::start(host).await?;
    let result = app.get("api", "/health").await;
    app.shutdown().await?;
    assert!(result?.status().is_success());
    Ok(())
}
```

Use `TestApp::launch(application)` for a prebuilt model. The `get` helper selects the `https` endpoint when available and otherwise uses `http`. `status`, `resources`, `endpoint`, `logs`, `command`, `start_resource`, `stop_resource` and `restart_resource` use the live application. `wait("api", Duration::from_secs(10))` waits for readiness after a manual start. The in-process `app.connection_string("orders")?` resolves a service, an external connection string or a uniquely named logical database to a local client URI. For duplicate database names, use `app.database_connection_string("pg", "orders")?`. Keep these values out of test logs because they include credentials. Dropping the fixture requests cancellation. Await `shutdown()` to verify DCP cleanup before the runtime exits.
