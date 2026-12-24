# Tanzanite

Tanzanite runs local services from a Rust program called a *Host*. Define processes, containers, ports, and startup dependencies in Rust. Use the `tanzanite` CLI to run the Host, inspect assigned addresses, and stream logs.

## Install the CLI

```sh
cargo install tanzanite-cli --locked
tanzanite --version
```

The Host needs Microsoft Developer Control Plane (DCP) **0.27.3**. To use an installed copy, set `TANZANITE_DCP_PATH` or put `dcp` on your `PATH`. On supported platforms, the Host can download the pinned package from NuGet, verify it and cache it for offline use. Set `TANZANITE_DCP_AUTO_INSTALL=0` to prevent downloads. The [platform packages](https://github.com/Kayuse88/tanzanite#build-a-release-package) include DCP and its helpers.

## Run your first Host

With stable Rust installed, create a new project.

```sh
cargo new host
cd host
cargo add tanzanite-host@0.4 anyhow
cargo add tokio@1 --features macros,rt-multi-thread
```

Replace `src/main.rs` with this one-off task. It runs the Rust compiler's version check and exits when the command finishes.

```rust
use tanzanite_host::Host;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let host = Host::new();
    host.add_process("rust-version", "rustc")
        .arg("--version")
        .run_to_completion();
    host.run().await
}
```

Run `tanzanite run` in the project directory. For a long-running service, try [Hello HTTP](https://github.com/Kayuse88/tanzanite/tree/main/examples/hello-http) and use `tanzanite ps` and `tanzanite logs web` from another terminal.

`host.run().await` is shorthand for `host.build()?.run().await`. To inspect the configuration first, use `let app = host.build()?;` and read `app.model()`. Building consumes the Host and returns a validated `Application`. The application prepares executables and starts DCP when you call `app.run().await`.

The dashboard opens automatically for local services. Use `tanzanite run --no-open` to skip the browser or `--no-dashboard` to disable the dashboard and telemetry receiver.

After startup, use the dashboard’s **Resources** list or run `tanzanite stop web`, `tanzanite start web` or `tanzanite restart web` to control one service. Other services keep running and published addresses stay the same. One-off tasks are excluded. Starting or restarting a container can recreate it. Use a named volume or bind mount to keep data.

## Configure a container

```rust
host.add_container("cache", "redis:7")
    .volume("myapp-redis-data", "/data")
    .entrypoint("redis-server")
    .args(["--appendonly", "yes"])
    .endpoint("redis", 6379);
```

The default `Session` lifetime removes the container when the Host exits and keeps the named volume. Add `.lifetime(tanzanite_host::ContainerLifetime::Persistent)` to leave the container running for reuse. Use `.bind_mount()` or `.bind_mount_read_only()` to mount an existing file or directory from the Host. See [container storage and lifetime](https://github.com/Kayuse88/tanzanite#container-storage-and-lifetime).

## Discover a service

`add_process` returns a copyable resource handle. Use `.reference(api)` to pass the API's URL to the consumer. Add `.wait(api)` if the consumer needs the API to be ready at startup.

```rust
let api = host.add_process("api", "./api")
    .http_endpoint("PORT")
    .http_health_check("/ready");
host.add_process("web", "./web")
    .reference(api)
    .wait(api);
```

`http_endpoint("PORT")` passes a DCP-assigned listening port to the local API in `PORT`. For fixed ports, use `http_endpoint(8080)` or `https_endpoint(8443)` on a process or container. HTTPS requires the service to configure TLS. Use `api.get_endpoint("http")` to reference just the HTTP endpoint.

The Host sets `services__api__http__0` on `web`. Rust clients can use `tanzanite::discovery::service_url("api", "http")?` to read the URL. See [service discovery and references](https://github.com/Kayuse88/tanzanite#service-discovery-and-references) for connection strings, aliases and container networking.

## Parameters and secrets

```rust
use tanzanite_host::expr;

let user = host.add_parameter("db-user").default("app");
let password = host.add_secret("db-password").from_env("DB_PASSWORD");
let db = host.add_container("db", "postgres:17")
    .env("POSTGRES_USER", user)
    .env("POSTGRES_PASSWORD", password)
    .endpoint("sql", 5432);
let sql = db.get_endpoint("sql");
db.connection_string(expr!(
    "Host=", sql.host(), ";Port=", sql.port(),
    ";Username=", user, ";Password=", password,
));
host.add_process("worker", "./worker").reference(db);
```

Supply `DB_PASSWORD` to the Host. It resolves inputs at startup and builds `ConnectionStrings__db` for the worker's network. Expressions join values literally. Use `host.add_connection_string("orders")` for an existing database or `host.add_secret("key").generate()` for a per-run secret. See [parameters, secrets and reference expressions](https://github.com/Kayuse88/tanzanite#parameters-secrets-and-reference-expressions) for lookup rules and masking limits.

## Wait for services and tasks

The Host checks service health during startup and throughout the session. In this example the migration receives the database address and waits for its TCP check. Only a successful migration allows the API to start. The API exposes its own HTTP check.

```rust
let db = host.add_process("db", "./database")
    .endpoint("sql", 5432)
    .tcp_health_check("sql");
let sql = db.get_endpoint("sql");
let migration = host.add_process("migrate", "./migrate")
    .env("DB_ADDR", sql.address())
    .wait(db)
    .run_to_completion();
host.add_process("api", "./api")
    .env("DB_ADDR", sql.address())
    .http_endpoint("PORT")
    .http_health_check("/health")
    .wait(db)
    .wait_completion(migration);
```

Use the Resources page or `tanzanite ps` to see health separately from process state. See [health checks and startup dependencies](https://github.com/Kayuse88/tanzanite#health-checks-and-startup-dependencies) for custom checks, timeouts and task ordering.

## Choose an integration

Add the crates you need alongside `tanzanite-host`. Keep the Host and its integrations on the same release line, for example `cargo add tanzanite-rust@0.4`.

| Crate | What it runs |
| --- | --- |
| `tanzanite-rust` | Binaries built from Cargo projects |
| `tanzanite-javascript` | Node.js files and package scripts |
| `tanzanite-python` | Python files and modules |
| `tanzanite-bun`, `tanzanite-pnpm`, `tanzanite-yarn` | Package scripts and workspace commands |
| `tanzanite-turbo` | Turborepo builds and development servers |
| `tanzanite-redis` | `RedisExt::add_redis` with authentication and readiness |
| `tanzanite-postgres` | `PostgresExt::add_postgres` with logical databases |
| `tanzanite-mysql` | `MySqlExt::add_mysql` with logical databases |
| `tanzanite-testing` | `TestApp` for in-process Host integration tests |

For more examples, see the [project guide](https://github.com/Kayuse88/tanzanite#readme).

## Build an integration

Depend on `tanzanite` for the application model and implement an extension trait on `tanzanite::ResourceBuilder`. A `tanzanite_host::Host` gives you access to those methods and runs the application through DCP. Enable the optional `cargo` feature on `tanzanite` if your integration builds Cargo projects.

Use `&self` on registration methods so callers can hold several resource handles at once. Return the handle from `add_process` or `add_process_with` after configuring it. During configuration, `ResourceBuilder::model()` returns an owned snapshot. After `Host::build()`, `Application::model()` borrows the validated model.

## Upgrade from 0.3

Update the Host, CLI and integration crates together to 0.4. Start a project with `tanzanite new storefront`, or use `tanzanite init` in an existing Cargo package. [The integration guide](https://github.com/Kayuse88/tanzanite/blob/main/docs/services.md) covers `add_dockerfile`, replicas, lifecycle events, service discovery and session certificates. Use [Docker Compose publication](https://github.com/Kayuse88/tanzanite/blob/main/docs/compose.md) for container deployment.

If you construct model structs directly, account for the new lifecycle, deployment and integration fields. Exhaustive matches must cover `EnvValue::UrlParameter` and `MountSource::ProjectVolume`. Existing builder calls continue to work. HTTP probes now use TLS when the endpoint scheme is `https`.

## Upgrade from 0.2

Update the CLI, Host and integration crates to 0.3 together. Existing `host.run().await` calls still work.

| In 0.2 | In 0.3 |
| --- | --- |
| `.tcp("sql", 5432)` | `.endpoint("sql", 5432)` |
| `db.endpoint("sql")` | `db.get_endpoint("sql")` |
| `.wait_for_tcp(sql)` | `.wait_tcp(sql)` |

Resource configuration methods return copyable handles. If you maintain an integration, use `&self` to register resources and account for the owned snapshot returned by `ResourceBuilder::model()`. The Turbo integration now returns the build task handle from `add_turbo_build()`.

## Upgrade from 0.1

Replace `tanzanite-apphost` with `tanzanite-host` and update `use tanzanite_apphost::AppHost` to `use tanzanite_host::Host`. Change `AppHost::new()` to `Host::new()` and follow the [0.2 migration steps](#upgrade-from-02). The CLI recognizes both `host/` and the older `apphost/` directory.

## License

MIT License

Copyright (c) 2026 Yunseok Kang

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
