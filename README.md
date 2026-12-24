# Tanzanite

Tanzanite runs local development services from a Rust program called a *Host*. In the Host, you describe which processes and containers to start, which ports they need, and which services must be ready first. The CLI builds and runs the Host, which starts a Microsoft Developer Control Plane (DCP) session. From a second terminal, you can inspect the assigned addresses and stream each service's logs.

For example, a Rust API can wait for Redis and receive its connection address through an environment variable. A process-only Host can also run a single HTTP server, as in the walkthrough below.

## Install from crates.io

```sh
cargo install tanzanite-cli --locked
tanzanite --version
```

From a checkout, run the HTTP example from the workspace root. The Host starts the service and opens the local dashboard in your default browser.

```sh
cargo run -p hello-http
```

With the CLI installed, you can also use `tanzanite run --manifest-path examples/hello-http/Cargo.toml`. See the [standalone Host walkthrough](crates/README.md#run-your-first-host) for a new project.

Each Host uses Microsoft Developer Control Plane (DCP) **0.27.3**. An explicit `TANZANITE_DCP_PATH` takes priority, followed by the copy in a [packaged CLI](#run-a-packaged-release), then `dcp` on `PATH`. If none is available, the Host downloads the official package from NuGet on the first run for a [supported platform](#build-a-release-package). It verifies the pinned SHA-256, version and commit before use and reuses the verified package offline. Set `TANZANITE_DCP_AUTO_INSTALL=0` to prevent downloads. A configured or installed DCP with the wrong version produces an error.

For existing projects, see the migration steps for [0.3](crates/README.md#upgrade-from-03), [0.2](crates/README.md#upgrade-from-02) or [0.1](crates/README.md#upgrade-from-01). The CLI recognizes both `host/Cargo.toml` and `apphost/Cargo.toml`. Use `--manifest-path` to select a specific Host in a workspace with multiple candidates.

## Create a project

```sh
tanzanite doctor
tanzanite new storefront
cd storefront
tanzanite run
```

Run `tanzanite init` inside an existing Cargo binary package to add a Host. `tanzanite add postgres` adds a dependency to the Host manifest. See the [service integration guide](docs/services.md) for the HTTP, Redis and minimal templates, local SDK paths and test fixtures.

## Run a packaged release

The Hello HTTP example needs stable Rust and Cargo. Each platform package includes the CLI and DCP **0.27.3**. Download the archive and matching `.sha256` file for your [platform](#build-a-release-package) from [GitHub Releases](https://github.com/Kayuse88/tanzanite/releases). Verify the checksum before extracting the archive and running `tanzanite` (`tanzanite.exe` on Windows). For example, on Apple Silicon, run `shasum -a 256 -c tanzanite-aarch64-apple-darwin.tar.gz.sha256` in the download directory.

To build the package from a checkout, use Python 3 and the Rust toolchain for your platform. The following commands run from the repository root on Apple Silicon. For other platforms, choose a target from the [release target table](#build-a-release-package).

```sh
python3 scripts/package_cli.py --target aarch64-apple-darwin
mkdir -p target/tanzanite-bin
tar -xzf dist/tanzanite-aarch64-apple-darwin.tar.gz -C target/tanzanite-bin
./target/tanzanite-bin/tanzanite run --manifest-path examples/hello-http/Cargo.toml
```

Leave the Host running. In a second terminal at the repository root, list the resources.

```sh
./target/tanzanite-bin/tanzanite ps
```

Find the `http` endpoint in the `web` row. If it reads `http=127.0.0.1:51342`, use the commands below, replacing the example port with the one from your session.

```sh
curl http://127.0.0.1:51342/
./target/tanzanite-bin/tanzanite logs web
```

The response is `Hello from Tanzanite!`, and the server logs show `GET /`. Use `logs web --follow` to stream new output. If you have several runs in the workspace, pass `--run <id>` to `ps` or `logs`. Press Ctrl+C in the first terminal to stop the session. Containers explicitly configured as persistent can keep running.

## Control one resource

Once the Host prints `Application ready`, open **Resources** in the dashboard or use a second terminal. For the HTTP example, these commands control just `web`.

```sh
tanzanite stop web
tanzanite ps
tanzanite start web
tanzanite restart web
```

Use **Stop** or **Restart** for a running service and **Start** for a stopped or exited service. The CLI also works with `--no-dashboard`. Select a specific Host with `--manifest-path <path>` or a specific run with `--run <id>`.

The Host keeps the published endpoint addresses and leaves other resources running. Clients may see connection failures while a dependency is down. Start any stopped dependencies first. If you configure a resource with `.wait(service)`, the service must also be healthy before you can start or restart that resource. A restart uses the prepared executable and checks readiness again. It skips project builds and one-off startup tasks. Stopping a service keeps its last console output available until the next start.

Starting or restarting a container may recreate it. Use a [named volume or bind mount](#container-storage-and-lifetime) for files that must survive replacement.

## Local dashboard

The Host serves a [local dashboard](dashboard/README.md) on a dynamically assigned loopback port. Local service runs open a browser automatically. CI, SSH, Linux sessions without a display and runs containing only startup tasks skip the browser by default. The full **Dashboard** URL printed at startup includes a token for inspecting the session, controlling resources and stopping the Host. Keep it private. The dashboard shuts down with the Host.

| Command | Behavior |
| --- | --- |
| `tanzanite run` | Start the Host with the defaults above |
| `tanzanite run --no-open` | Keep the dashboard available without opening a browser |
| `tanzanite run --open` | Enable the dashboard and force the browser to open |
| `tanzanite run --no-dashboard` | Disable the dashboard and its OTLP receiver |

The Rust `tanzanite-host` package includes the compiled SvelteKit UI and the HTTP server. Running them requires no Node.js installation or separate dashboard package. Update the Host dependency in existing projects to get the automatic startup behavior.

### Direct launches and process environment

Running `host.run().await` directly uses the same dashboard and DCP defaults. Cargo supplies the package directory for `cargo run -p <package>`. When launching a binary directly in a debugger, use the Host project directory as the working directory or set `TANZANITE_HOST_DIR`. The Host discovers its Cargo workspace so the CLI can find the session for `ps` and `logs`.

The Host supplies local processes with `TANZANITE_RUN_ID`, `TANZANITE_RESOURCE_NAME`, `TANZANITE_HOST_DIR`, its compatibility alias `TANZANITE_APPHOST_DIR`, `TANZANITE_WORKSPACE` and the selected `TANZANITE_DCP_PATH`. With the dashboard enabled, processes also get the token-free `TANZANITE_DASHBOARD_URL`, `OTEL_SERVICE_NAME` and OTLP/HTTP exporter defaults. Explicit resource settings, listening-port variables and existing exporter settings take precedence. Use `.otel_protocol(OtlpProtocol::Grpc)` for the local gRPC receiver. Dockerfile workloads also get a dedicated telemetry tunnel by default. Opt in to that tunnel on an image-based container with `.otel()`.

To see structured logs, distributed traces and metrics, enable instrumentation and exporters in each service. See [OpenTelemetry configuration and limits](dashboard/README.md#send-opentelemetry).

## Define a Host

A Host is a Rust binary that depends on `tanzanite-host`. Use `add_process()` to register an executable and `add_container()` to register a container image. To register a Cargo project, add the `tanzanite-rust` dependency and import `RustAppExt`. This Host starts Redis and waits for it to accept connections before launching the API.

```rust
use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let host = Host::new();
    let cache = host
        .add_container("cache", "redis:7")
        .endpoint("redis", 6379)
        .tcp_health_check("redis");
    cache.connection_string(cache.get_endpoint("redis").address());

    host.add_rust_app("api", "../api/Cargo.toml")
        .http_endpoint("PORT")
        .reference(cache)
        .wait(cache)
        .http_health_check("/ping");

    host.build()?.run().await
}
```

With Docker or Podman running, launch this example using `tanzanite run --manifest-path examples/redis-api/host/Cargo.toml` from the repository root. Run `tanzanite ps` to find the API's `http` address. A request to `/ping` at that address returns `PONG` from Redis. [Redis API example](examples/redis-api)

`add_process()` and `add_container()` return copyable resource handles. You can keep several handles, configure them in any order and pass the same handle to multiple consumers. Both `reference(cache)` and `wait(cache)` above refer to a single container.

### Build and run

Use `host.run().await` as a shortcut for `host.build()?.run().await`. To inspect the validated model before starting services, split the last line of the example into two steps.

```rust
let app = host.build()?;
assert_eq!(app.model().resources.len(), 2);
app.run().await
```

`build()` consumes the Host, validates the declarations and returns an `Application`. Its `model()` method borrows the finalized declarations. During configuration, `host.model()` returns an owned snapshot that stays unchanged as you add resources. Compiling registered Cargo projects, opening the dashboard and starting DCP all wait until `run()`.

`tanzanite run` builds and launches the Host. Before starting DCP, the Host builds the projects registered with `add_rust_app()`. DCP launches the executable reported by Cargo directly, so `tanzanite ps` shows the service process PID. The Host resolves manifest paths relative to its working directory. By default, each service runs in the directory containing its manifest. To select a workspace member or binary, use an expression such as `host.add_rust_app("jobs", tanzanite_rust::RustApp::new("../Cargo.toml").package("backend").bin("worker"))`.

### Built-in data services

```rust
use tanzanite_host::Host;
use tanzanite_postgres::PostgresExt;
use tanzanite_redis::RedisExt;
use tanzanite_rust::RustAppExt;

let host = Host::new();
let cache = host.add_redis("cache");
let server = host.add_postgres("postgres").data_volume();
let database = server.add_database("appdb");
host.add_rust_app("api", "../api/Cargo.toml")
    .reference(cache).wait(cache)
    .reference(database).wait(database);
host.build()?.run().await
```

The API receives `ConnectionStrings__cache` and `ConnectionStrings__appdb`. The PostgreSQL and MySQL integrations create logical databases when their data directories are first initialized. All three integrations register protocol checks and generated secret inputs. See [Connect to data services](docs/services.md#connect-to-data-services) for password overrides, storage locations and MySQL.

### Container storage and lifetime

This Host uses a named volume for Redis data and reads an existing `redis.conf` file from the Host package directory. It leaves Redis running when the Host exits.

```rust
use tanzanite_host::{ContainerLifetime, Host};

let host = Host::new();
let cache = host.add_container("cache", "redis:7")
    .volume("myapp-redis-data", "/data")
    .bind_mount_read_only("redis.conf", "/etc/redis/redis.conf")
    .lifetime(ContainerLifetime::Persistent)
    .entrypoint("redis-server")
    .args(["/etc/redis/redis.conf", "--appendonly", "yes"])
    .endpoint("redis", 6379)
    .tcp_health_check("redis");
```

| Method | Behavior |
|---|---|
| `.volume(name, target)` | Create or reuse an engine volume under the exact name supplied. Use a project-specific name to avoid sharing data across projects. |
| `.bind_mount(source, target)` | Mount an existing file or directory. Relative sources resolve from the Host package directory at launch. Writes affect the host filesystem. |
| `.volume_read_only(name, target)` and `.bind_mount_read_only(source, target)` | Prevent writes through this mount. |
| `.entrypoint(executable)` | Override the image entrypoint with a single executable. |
| `.arg(value)` and `.args(values)` | Append literal arguments in order, preserving spaces. Supplying arguments replaces the image's default command. These methods also work on processes. |

Each mount needs a unique absolute container path below `/`. The builder validates mount targets, volume names and commands during `build()`. The Host checks bind sources before launching or replacing a container.

**Session** is the default lifetime. The container is removed when the Host exits. Named volumes and bind-mounted files survive with either lifetime.

**Persistent** keeps a running container available for reuse across Host sessions. The engine name is `tanzanite-<resource>-<host-id>`, where the ID comes from the canonical Host directory. A shared discovery network with a persistent member is also retained. DCP can recreate the container if its configuration changes. Published service addresses belong to the current Host session, so use `.reference()` or check `tanzanite ps` on each run.

Use `tanzanite stop cache` while the Host is running to stop Redis explicitly. After the Host exits, use Docker or Podman to manage leftover containers, networks and volumes.

### Build images, scale and control services

```rust
use tanzanite_host::ResourceEvent;

let api = host.add_dockerfile("api", "../api")
    .dockerfile("Dockerfile.dev")
    .build_arg("PROFILE", "dev")
    .http_endpoint(8080)
    .replicas(3)
    .explicit_start()
    .on(ResourceEvent::Ready, |ctx| async move {
        println!("{} is ready", ctx.status.name);
        Ok(())
    })
    .command("report", |ctx| async move {
        println!("{} replicas", ctx.replicas);
        Ok(())
    });
host.add_process("worker", "./worker").reference(api).wait_start(api);
```

Use `tanzanite start api` to launch all replicas. DCP balances connections through a shared address. Run `tanzanite ps --json` for replica states and commands, `tanzanite logs api-1` for one stream and `tanzanite command api report` to run the registered callback. For input on Unix, mark a single process `.interactive()` and use `tanzanite send <name> <line>` or the console. See [Control startup and lifetime](docs/services.md#control-startup-and-lifetime).

### Declare and retrieve endpoints

Use `.endpoint("redis", 6379)` to declare a named endpoint and `.get_endpoint("redis")` to get a reference to it. The number is the **target port** on which the service listens. DCP assigns a separate loopback address and host port for local clients.

| Endpoint name | Fixed target port for a process or container | DCP-assigned target port for a local process |
| --- | --- | --- |
| `http` | `.http_endpoint(8080)` | `.http_endpoint("PORT")` |
| `https` | `.https_endpoint(8443)` | `.https_endpoint("HTTPS_PORT")` |
| `sql` | `.endpoint("sql", 5432)` | `.endpoint("sql", "SQL_PORT")` |

A string target names the environment variable that receives the assigned port. The process must read that variable and listen on the supplied port. Existing calls to `.listen_tcp("sql", "SQL_PORT")` also work.

The HTTP and HTTPS helpers set the endpoint name to `http` or `https`, which determines the URL scheme. Other names default to `tcp`. For a custom name, use `.endpoint("admin", 8443).endpoint_scheme("admin", "https")`. The scheme controls discovery URLs and dashboard links. Use [`.dev_certificate()`](docs/services.md#use-local-https) to supply a session-local certificate and key. The service must load them and serve TLS itself.

### Service discovery and references

Use `.reference()` to pass connection details to a process, container or startup task. Use a separate [wait](#health-checks-and-startup-dependencies) when the consumer needs the service to be ready at launch. Services can reference each other without introducing a startup cycle.

```rust
let api = host.add_process("api", "./api")
    .http_endpoint("PORT")
    .http_health_check("/ready");

host.add_process("web", "./web")
    .reference(api)
    .wait(api);
```

The Host sets `services__api__http__0` on `web` to a URL such as `http://127.0.0.1:50123`. A Rust client with the `tanzanite` crate can read it with `tanzanite::discovery::service_url("api", "http")?`. The [Node.js example](examples/monorepo) uses `process.env.services__api__http__0`. The published address stays the same across service restarts within the run.

| Consumer configuration | Environment supplied by the Host |
| --- | --- |
| `.reference(api)` or `.reference("api")` | One `services__api__<endpoint>__0` URL per endpoint, unless the service exports a connection string. |
| `.reference(cache)` in the Redis example | Only `ConnectionStrings__cache`, read with `tanzanite::discovery::connection_string("cache")?`. A provider can export a literal, a parameter or an expression using its own endpoints. |
| `.reference(cache.get_endpoint("redis"))` | Only `services__cache__redis__0`, even when the service exports a connection string. |
| `.reference_as(cache.get_endpoint("redis"), "store")` | The same URL under `services__store__redis__0`. Aliases are local to the consumer. Use ASCII letters and digits with optional single `-` or `_` separators. |
| `.env("DB_ADDR", cache.get_endpoint("redis").address())` | A custom key containing `host:port`. Endpoint references also provide `.host()`, `.port()` and `.url()`. Explicit `.env()` settings take precedence over generated variables. |

Local processes receive a published loopback address. Containers reach other containers at `<resource>.dev.internal:<target-port>` and local processes through a DCP tunnel at `host.tanzanite.internal:<assigned-port>`. The Host creates a shared network for the participating containers only when a container consumes an endpoint. Treat those containers as peers on the same network. The first tunnel may require an image download and build.

The [logical URI resolver](docs/services.md#resolve-logical-http-urls) reads indexed addresses and rotates requests within a scheme. Enable `tanzanite`'s `http` feature for `discovery::HttpClient::new()?.get("https+http://api/products").await?`. Use `https` alone to require TLS.

### Parameters, secrets and reference expressions

Declare inputs once in the Host. Pass their handles to `.env()` or combine them with endpoint values using `expr!()`. This example reads `DB_PASSWORD` from the Host environment and gives both the database and the API the same password.

```rust
use tanzanite_host::{expr, Host};

let host = Host::new();
let user = host.add_parameter("db-user").default("app");
let password = host.add_secret("db-password").from_env("DB_PASSWORD");
let db = host.add_container("db", "postgres:17")
    .env("POSTGRES_USER", user)
    .env("POSTGRES_PASSWORD", password)
    .endpoint("sql", 5432)
    .tcp_health_check("sql");

let sql = db.get_endpoint("sql");
db.connection_string(expr!(
    "Host=", sql.host(), ";Port=", sql.port(),
    ";Username=", user, ";Password=", password,
));

host.add_process("api", "./api").reference(db).wait(db);
```

The API receives `ConnectionStrings__db`. A local process gets the published loopback address. A container on the discovery network gets `db.dev.internal` and port `5432`. Expressions may contain other expressions. They concatenate their parts literally. Choose values compatible with the target format or handle quoting and escaping for that format. For incremental assembly, use `ReferenceExpression::new().append("server=").append(sql.address())`.

| Declaration | First environment key | Fallback key |
|---|---|---|
| `host.add_parameter("db-user")` | `TANZANITE_PARAMETER_DB_USER` | `Parameters__db-user` |
| `host.add_secret("db-password")` | `TANZANITE_PARAMETER_DB_PASSWORD` | `Parameters__db-password` |
| `host.add_connection_string("orders")` | `TANZANITE_CONNECTION_STRING_ORDERS` | `ConnectionStrings__orders` |

`.from_env("KEY")` replaces both lookup keys. The Host validates names and references at `build()`, then reads every declared input once at the beginning of `run()`, before preparing projects or starting DCP. Missing inputs fail startup unless you choose one fallback.

- `.default("app")` supplies a literal if the source is absent. Keep credentials out of source code.
- `.optional()` supplies an empty string for an absent value. Secrets and external connection strings otherwise reject empty values.
- `.generate()` on a secret creates a URL-safe value from 32 random bytes if the source is absent. All consumers and restarts share it for that run. Ordinary generated parameters change on the next run. The built-in data integrations reuse generated credentials for persistent data. See [storage and credential scope](docs/services.md#connect-to-data-services).

To connect to an existing service, declare its connection string without starting another process or container.

```rust
let orders = host.add_connection_string("orders").from_env("ORDERS_DSN");
host.add_process("worker", "./worker")
    .reference_as(orders, "store");
```

The worker receives `ConnectionStrings__store`. An external connection has no workload to wait for. Use `.env("DATABASE_URL", orders)` to choose a different variable name.

**Secret handling.** The Host removes declared source keys from DCP's inherited environment and maps values to consumers explicitly. Tanzanite masks exact and URI-encoded secret and external connection string values as `***` in console output, startup task logs, status messages and dashboard telemetry text. This cannot cover fragments or application-specific encodings. The Host, build tools, container engine and workloads that receive the values can access plaintext. Avoid logging credentials and treat engine diagnostics as private.

### Health checks and startup dependencies

The [Redis example](examples/redis-api/host/src/main.rs) checks the Redis port and the API's `/ping` response. Run `tanzanite stop cache` to see the API stay **Running** while its health changes to **Unhealthy**. Run `tanzanite start cache` to restore it. The Resources page and `tanzanite ps` show the latest result and failure reason. The Host keeps checking after startup and leaves running dependents alone when a check fails.

| Host API | When the dependent can start |
| --- | --- |
| `.wait_tcp(endpoint)` | The named backend port accepts a TCP connection. This is a one-time check on each launch. |
| `.wait_start(service)` | Every instance is running, regardless of health. |
| `.wait(service)` | DCP reports the service running, its endpoints are published and every configured check is healthy. Without checks, only the running state and published endpoints are required. |
| `.wait_completion(task)` | A process marked with `.run_to_completion()` has exited with code 0. Failure stops startup and the Host cleans up the session. |

Pass a resource handle directly to `.wait()` or `.wait_completion()`. Resource names and owned references from `.resource_ref()` also work. Passing an endpoint to `.wait()` selects the owning service. Use `.wait_tcp()` to check only that endpoint. The Host validates wait targets and rejects cycles before building any registered projects.

For example, suppose `./migrate` and `./api` read the database address from `DB_ADDR`. The database process exposes an HTTP readiness endpoint in addition to its SQL port. This Host waits for database readiness, runs the migration once and starts the API only after migration succeeds.

```rust
let db = host.add_process("db", "./database")
    .endpoint("sql", 5432)
    .endpoint("admin", 8081)
    .endpoint_scheme("admin", "http")
    .http_health_check_on("admin", "/ready");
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

Standalone tasks such as builds still run in declaration order before services. A task that waits on a resource, consumes an endpoint address or is the target of `.wait_completion()` runs alongside the services according to its dependencies. Only explicit waits delay a dependent. An address reference by itself supplies configuration as soon as DCP allocates the address. Tasks cannot expose ports or declare health checks. Restarting a service reuses successful task results for the current session.

#### Configure a check

- `http_health_check("/health")` sends a GET to the endpoint named `http`, or to the only endpoint on the service. Use `http_health_check_on("admin", "/ready")` for another endpoint. HTTP 2xx responses pass. The Host skips redirects and proxies.
- `tcp_health_check("sql")` periodically opens a connection to the named backend port.
- `health_check(name, callback)` accepts an async callback returning `tanzanite_host::HealthStatus` or `tanzanite_host::HealthReport`. It receives the resource name and a map of backend socket addresses. Use nonblocking operations and keep credentials out of report messages.

```rust
use tanzanite_host::HealthReport;

host.add_process("worker", "./worker")
    .health_check("index", |_| async {
        if tokio::fs::try_exists("data/index.ready").await.unwrap_or(false) {
            HealthReport::healthy()
        } else {
            HealthReport::degraded("Waiting for the local index")
        }
    });
```

Checks run in parallel with a two-second timeout per check. Customize the policy per resource with `.health_interval(duration)`, `.health_timeout(duration)`, `.health_retry_interval(duration)` and `.health_retries(count)`. The Host repeats them two seconds after a healthy result and retries after 500 ms otherwise. **Checking**, **Degraded** and **Unhealthy** all block readiness. The Host prints `Application ready` after automatically started services reach readiness and their startup tasks succeed. Explicit-start services and their dependents can be brought up later. Checks run even with `--no-dashboard`.

### JavaScript apps

Add `tanzanite-javascript` to the Host to run a Node.js file directly or run a script from a project's `package.json`. Project paths are relative to the Host working directory. Both methods support `.http_endpoint()`, `.https_endpoint()`, `.env()`, `.arg()`, and `.wait_tcp()`.

```rust
use tanzanite_javascript::JavaScriptAppExt;

host.add_node_app("api", "../api", "server.mjs")?
    .http_endpoint("PORT");
host.add_javascript_app("frontend", "../frontend", "dev")?
    .http_endpoint("PORT");
```

Both methods use `node` from `PATH`. When you run a Node.js file directly, `tanzanite ps` shows the app's PID. Package scripts use `node --run` from Node.js 22 or later, and `ps` shows the script runner's PID. If you rely on work performed by npm's `prestart` or `poststart` hooks, include it explicitly in the target script. For projects with external dependencies, install them first with the project's package manager. [Node.js script execution rules](https://nodejs.org/api/cli.html#--run)

#### Bun and Yarn

Add `tanzanite-bun` or `tanzanite-yarn` to your Host dependencies to run package scripts with the project's package manager. Pass a directory containing `package.json` to run a script there, or select a workspace member as shown below. Install the project's dependencies before starting the Host.

```rust
use tanzanite_bun::{BunAppExt, BunWorkspace};
use tanzanite_yarn::{YarnAppExt, YarnWorkspace};

let web = BunWorkspace::new("../frontend").filter("@acme/web");
host.add_bun_script("web", web, "dev")?.http_endpoint("PORT");

let api = YarnWorkspace::new("../backend").package("@acme/api");
host.add_yarn_script("api", api, "start")?.http_endpoint("PORT");
```

- With **Bun**, chain `.filter()` calls to select packages by pattern. To run an installed binary, pass the package directory to `host.add_bun_exec("lint", "../frontend/packages/web", "eslint")?.arg(".")`. It uses `bun x --no-install`. [Bun workspace filters](https://bun.com/docs/pm/filter), [Bun executable options](https://bun.com/docs/pm/bunx)
- With **Yarn**, `.package()` selects one workspace by its exact package name for both `add_yarn_script()` and `add_yarn_exec()`. To run a project-pinned Yarn CLI, pass its path to `.executable()`, for example `.executable(".yarn/releases/yarn-4.10.3.cjs")`. [Yarn workspace commands](https://yarnpkg.com/cli/workspace)

### Python apps

Add `tanzanite-python` to the Host dependencies and import `PythonAppExt`. Use `add_python_app()` to run a file or `add_python_module()` to run a module with `python -m`. Both methods run in the project directory and accept ports, environment variables, and arguments in the same way as other process resources.

```rust
use tanzanite_python::PythonAppExt;

host.add_python_app("api", "../api", "server.py")?
    .http_endpoint("PORT");
host.add_python_module("jobs", "../backend", "workers.jobs")?
    .arg("--once");
```

By default, Tanzanite uses the interpreter in the project's `.venv`. If no virtual environment exists, it uses `python3` on Unix or `python.exe` on Windows from `PATH`. An explicitly configured interpreter takes precedence. On Unix, for example, you can pass `tanzanite_python::PythonProject::new("../api").interpreter("env/bin/python")` in place of the project directory. Relative interpreter paths resolve from that project directory. Install any package dependencies in the selected environment before running the app. [Python virtual environments and interpreters](https://docs.python.org/3/library/venv.html#how-venvs-work)

### Use pnpm and Turborepo in a monorepo

`tanzanite-pnpm` and `tanzanite-turbo` are independent Host integrations. Add the crates you need. pnpm selects a package in a workspace and runs a command in it. For example, you can select a Python service and run it with `pnpm exec python3 server.py`. Turborepo uses the repository's task graph and cache. [pnpm filtering](https://pnpm.io/filtering), [Turborepo task configuration](https://turborepo.dev/docs/reference/configuration)

| Host API | Purpose |
| --- | --- |
| `add_pnpm_script(name, workspace, script)` | Run a script in the selected package with `pnpm run` |
| `add_pnpm_exec(name, workspace, command)` | Invoke an executable in the selected package with `pnpm exec` |
| `add_turbo_build(name, workspace, task)` | Register a one-off Turbo task and return its handle for `wait_completion()` |
| `add_turbo_task(name, workspace, task)` | Register a long-running Turbo task, such as a dev server, as a process |

```rust
use tanzanite_pnpm::{PnpmAppExt, PnpmWorkspace};
use tanzanite_turbo::{TurboAppExt, TurboWorkspace};

let web = TurboWorkspace::new("..").filter("@tanzanite/web");
host.add_turbo_build("build-web", web.clone(), "build")?;

let package = PnpmWorkspace::new("..").filter("@tanzanite/api");
let python = if cfg!(windows) { "python.exe" } else { "python3" };
let api = host.add_pnpm_exec("api", package, python)?
    .arg("server.py")
    .http_endpoint("PORT");
host.add_turbo_task("web", web, "dev")?
    .http_endpoint("PORT")
    .reference(api)
    .wait_tcp(api.get_endpoint("http"));
```

The standalone `build-web` task runs before both services. To let the API start during the build, save the handle returned by `add_turbo_build(...)?` as `assets` and add `.wait_completion(assets)` to the web service.

Workspace paths are relative to the Host working directory. Both integrations support multiple calls to `.filter()` and pass the selectors to the respective tool unchanged. pnpm requires `pnpm-workspace.yaml`, and Turbo requires `turbo.json` or `turbo.jsonc`. Add `PORT` and `services__api__http__0` to the dev task's `passThroughEnv` so the web server receives its port and the API URL. Register each server that needs a port as its own Host resource with a package filter so you can inspect it individually with `ps` and `logs`. The PID belongs to the command DCP launches.

To register a one-off pnpm script, use `host.add_pnpm_script("lint", workspace, "lint")?.run_to_completion();`. This standalone task runs before services start. Use [startup dependencies](#health-checks-and-startup-dependencies) to run a task after a service becomes ready. If the Host defines only one-off tasks, it cleans up the session and exits after the last task finishes. [Example with a Python API and a Node.js web app](examples/monorepo/README.md)

#### Install dependencies once at the workspace root

On a fresh checkout, run `pnpm install --frozen-lockfile` once at the workspace root containing `pnpm-lock.yaml`. All services and subsequent `tanzanite run` sessions reuse that installation. Run the install command again at the workspace root when you add dependencies or update the lockfile.

Tanzanite disables pnpm's `verifyDepsBeforeRun` for direct `pnpm run` and `pnpm exec` calls and passes the setting to Turbo builds and dev servers. This skips per-package dependency checks and prevents automatic install attempts when dependencies are out of date. If a dependency is missing, the command may fail when it tries to find a module or executable. A `pnpm install` explicitly called by a package script still runs. [pnpm dependency checks before running scripts](https://pnpm.io/settings/build#verifydepsbeforerun)

Turbo 2.10 and later pass through `pnpm_config_verify_deps_before_run` by default, including in strict mode. For repositories using an earlier version, add this variable to `globalPassThroughEnv` in `turbo.json`. [Example configuration](examples/monorepo/turbo.json), [Turbo 2.10.0 default passthrough list](https://github.com/vercel/turborepo/blob/v2.10.0/crates/turborepo-env/src/lib.rs)

## Test and publish an application

- Add [`tanzanite-testing`](docs/services.md#write-integration-tests) for in-process DCP fixtures with status, logs, HTTP clients, controls and explicit teardown. `TestApp::start(host).await?` skips the browser and CLI registration.
- Run `tanzanite publish` to generate `artifacts/compose/compose.yaml` and `.env.example` without launching the application or resolving credentials. Processes require `.publish_image(...)` or `.publish_dockerfile(...)`.
- Check the generated configuration with `tanzanite deploy --dry-run`. Run `tanzanite deploy` to build and start the project in the selected Docker context. Use `tanzanite down` to remove the deployment and keep its data volumes. See the [Compose guide](docs/compose.md) for inputs, readiness and cleanup.

## Workspace

| Path | Purpose |
| --- | --- |
| `crates/tanzanite` | Application model, resource builder, validation, session types, and optional Cargo support |
| `crates/tanzanite-host` | Host runtime, DCP client, startup ordering, readiness checks, local session API and embedded dashboard |
| [`dashboard`](dashboard/README.md) | SvelteKit source and build tooling for the embedded dashboard |
| `crates/tanzanite-rust` | Optional integration that registers Cargo projects as Host processes |
| `crates/tanzanite-javascript` | Optional integration that registers Node.js files and `package.json` scripts |
| `crates/tanzanite-python` | Registers Python scripts and modules and selects their interpreters |
| `crates/tanzanite-pnpm` | pnpm workspace selectors and execution of package scripts and executables |
| `crates/tanzanite-bun` | Runs Bun package scripts with workspace filters and launches installed executables |
| `crates/tanzanite-yarn` | Runs Yarn scripts and commands in a project or a named workspace |
| `crates/tanzanite-turbo` | Registers Turborepo builds and dev server tasks |
| `crates/tanzanite-redis` | Authenticated Redis and data volumes |
| `crates/tanzanite-postgres`, `crates/tanzanite-mysql` | Database servers and logical databases |
| `crates/tanzanite-testing` | Integration tests against an isolated application |
| `crates/tanzanite-cli` | Project creation, diagnostics, resource control, Compose publication and deployment |
| [`examples/hello-http`](examples/hello-http/README.md) | Run an HTTP server without Docker and inspect its assigned address and request logs |
| [`examples/hello-javascript`](examples/hello-javascript/README.md) | Run a server using Node.js's built-in HTTP module through a package script |
| [`examples/hello-python`](examples/hello-python/README.md) | Run an HTTP server built with the Python standard library |
| [`examples/monorepo`](examples/monorepo/README.md) | Run a Python API with pnpm, then build the shared and web packages and start the dev server with Turbo |
| `examples/redis-api` | Run a Redis container and a Rust HTTP API |

## Build a release package

To build a release package on an Apple Silicon machine, run the command below from the repository root. You need Python 3, Cargo, and the corresponding Rust target and linker.

```sh
python3 scripts/package_cli.py --target aarch64-apple-darwin
```

The packaging script downloads version 17.0.0 of the Microsoft NuGet package for the target, as pinned in the lockfile. It verifies the package's SHA-256 checksum and checks the DCP version and commit listed in the SBOM. It embeds the platform-specific DCP binaries, helper executables, licenses, and notices in the CLI. The script produces `dist/tanzanite-<target>.tar.gz` and its corresponding `.sha256` file. The archive also includes the notices under `licenses/dcp/`. [DCP package lockfile](crates/tanzanite-host/dcp-packages.lock.json)

| Platform | Release targets |
| --- | --- |
| macOS | `aarch64-apple-darwin`, `x86_64-apple-darwin` |
| Linux (glibc) | `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-gnu` |
| Linux (musl) | `x86_64-unknown-linux-musl` |
| Windows | `aarch64-pc-windows-msvc`, `x86_64-pc-windows-msvc` |

Windows cross-compilation also supports the corresponding `*-pc-windows-gnullvm` targets.

## Publish a release

| Trigger | Workflow | What runs |
| --- | --- | --- |
| Pull request or push to `main` | [CI](.github/workflows/ci.yml) | Rust formatting, Clippy, workspace tests and Python packaging tests. The dashboard runs its checks, tests and build in parallel. |
| **Actions → Package and release Tanzanite → Run workflow** | [Package and release](.github/workflows/package.yml) | Release notes preview, workspace and packaging tests, a crates.io dry run, and a Host smoke test for each of the seven CLI archives. Nothing is published. |
| Push a stable version tag such as `v0.4.0` | [Package and release](.github/workflows/package.yml) | The same package checks, followed by publication to crates.io and GitHub Releases. |

### One-time setup

GitHub issues a [job token](https://docs.github.com/en/actions/concepts/security/github_token) for the release. The crates.io job uses [Trusted Publishing](https://crates.io/docs/trusted-publishing) to obtain a short-lived token. Leave repository and environment secrets empty for this workflow.

1. In [GitHub environments](https://github.com/Kayuse88/tanzanite/settings/environments), create `crates-io`. Under **Deployment branches and tags**, choose **Selected branches and tags**, add a **Tag** rule for `v*.*.*` and save it. To approve each release manually, enable **Required reviewers**. Limit who can create, move or delete release tags with a [tag ruleset](https://github.com/Kayuse88/tanzanite/settings/rules).
2. As a crate owner, open **Settings → Trusted Publishing** for each crate below. Add a publisher with these values. The environment field binds the publisher to the GitHub protection rules, so fill it in even though the form marks it optional.

| crates.io field | Value |
| --- | --- |
| Publisher | GitHub |
| Repository owner | `Kayuse88` |
| Repository name | `tanzanite` |
| Workflow filename | `package.yml` |
| Environment name | `crates-io` |

Crate settings for the [model](https://crates.io/crates/tanzanite/settings), [Host](https://crates.io/crates/tanzanite-host/settings), [CLI](https://crates.io/crates/tanzanite-cli/settings), [Rust](https://crates.io/crates/tanzanite-rust/settings), [JavaScript](https://crates.io/crates/tanzanite-javascript/settings), [Python](https://crates.io/crates/tanzanite-python/settings), [pnpm](https://crates.io/crates/tanzanite-pnpm/settings), [Bun](https://crates.io/crates/tanzanite-bun/settings), [Yarn](https://crates.io/crates/tanzanite-yarn/settings), [Turbo](https://crates.io/crates/tanzanite-turbo/settings), [Redis](https://crates.io/crates/tanzanite-redis/settings), [PostgreSQL](https://crates.io/crates/tanzanite-postgres/settings), [MySQL](https://crates.io/crates/tanzanite-mysql/settings) and [testing](https://crates.io/crates/tanzanite-testing/settings) packages. New crates need a first manual publication before registration.

### Write and preview release notes

Use [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/) for direct commits and PR titles. Write a user-facing summary such as `feat(cli): show resource ports` or `fix(dashboard): keep the selected resource after a refresh`. Run the packaging workflow manually to preview the result in the **Generate release notes** job summary.

- The [release workflow](.github/workflows/package.yml) groups `feat`, `fix`, `perf`, `docs` and `revert` by scope. Unscoped entries appear under **General**. Use `!` or a `BREAKING CHANGE:` footer for **Breaking changes**. A `refactor` appears only when breaking. Other types and plain subjects are omitted.
- The workflow reads first-parent history since the preceding stable `vMAJOR.MINOR.PATCH` tag, or the full first-parent history for the first release. For a regular merge, keep the conventional PR title in the default merge message. For a squash merge, use it as the commit subject. For a rebase, use conventional commit subjects. Only the first qualifying entry per PR in the rendered order appears.
- The inline `actions/github-script` step reads Git history directly and looks up merged PRs for qualifying commits. Each entry links to the PR and its author, or to the original commit for direct pushes. No per-release files or extra secrets are required.

### Release a version

Update the workspace version, internal dependency versions and `Cargo.lock` together. Include any [rebuilt dashboard assets](dashboard/README.md#verify-and-update-the-embedded-ui). From the reviewed commit on `main`, push a stable `vMAJOR.MINOR.PATCH` tag matching every publishable crate. For example, for version `0.4.0`, run

```sh
git tag -a v0.4.0 -m "Tanzanite v0.4.0"
git push origin refs/tags/v0.4.0
```

After all archives and checksums pass verification, the workflow publishes registered crates in dependency order. The final job creates a GitHub Release with generated notes and all 14 files only after every workspace crate is present on crates.io and matches the packaged checksum.

When a release adds new crates, the **Publish to crates.io** job lists the unregistered names and waits up to 15 minutes after publishing their existing dependencies. For the [first publication](https://crates.io/docs/trusted-publishing), use an authenticated Cargo client from a clean checkout of the exact tagged commit with the workflow's Rust version. Run `cargo publish --locked --registry crates-io -p <new-crate>` for each listed crate in dependency order. Keep the local credential out of repository secrets and configure Trusted Publishing for subsequent versions.

If an upload fails or first registration takes longer, use **Re-run failed jobs** on the original run. The crates.io job skips versions with identical checksums and stops on a yanked version or a checksum mismatch. Keep the original tag in place.

## Development settings and tests

Packaged releases work with the default settings. You can use the following settings for troubleshooting or building from source.

| Setting | Purpose |
| --- | --- |
| `TANZANITE_DCP_PATH` | Overrides DCP selection with an explicit executable path. |
| `TANZANITE_DCP_AUTO_INSTALL` | Set to `0` to prevent downloading DCP on a cache miss. Defaults to `1`. |
| `TANZANITE_CACHE_DIR` | Overrides the user-specific cache directory for the bundled DCP and the Host’s verified NuGet package. Defaults to `~/Library/Caches/tanzanite` on macOS, `$XDG_CACHE_HOME/tanzanite` or `~/.cache/tanzanite` on Linux, and `%LOCALAPPDATA%\tanzanite` on Windows. |
| `TANZANITE_DATA_DIR` | Sets the private, absolute data directory used for persistent generated integration credentials and initialization SQL for persistent containers. |
| `TANZANITE_RUNTIME_DIR` | Sets the user-specific absolute path for session registration files for running Hosts. |
| `TANZANITE_RESOURCE_TIMEOUT_SECS` | Sets the timeout for network setup, each service or dependency-linked task including waits, and each resource command. Defaults to 120 seconds per operation. Standalone pre-start tasks have no time limit. |
| `TANZANITE_TUNNEL_BASE_IMAGE` | Overrides the base image DCP uses to build its container-to-host tunnel client. Leave unset to use the DCP default. |
| `TANZANITE_DASHBOARD` | Set to `0` to disable the dashboard and its OTLP receiver. Defaults to `1`. |
| `TANZANITE_DASHBOARD_OPEN` | Set to `0` to suppress the browser or `1` to force it open. Unset uses [local dashboard defaults](#local-dashboard). CLI flags override environment settings. |

```sh
cargo test --workspace --locked
python3 -m unittest discover -s scripts
TANZANITE_TEST_ARCHIVE="$PWD/dist/tanzanite-aarch64-apple-darwin.tar.gz" \
  cargo test --locked -p tanzanite-cli --test bundle_smoke -- --ignored
```

The package smoke test uses a process-only Host to check startup, JSON status, custom commands, logs, stdin on Unix and shutdown. It also moves the CLI to another directory and runs it again to verify that it reuses the DCP cache.

With pnpm 12 and Turbo 2.10 or later, you can verify how many times dependencies are installed. The test counts actual install hook invocations in a temporary workspace while exercising direct commands, nested pnpm calls, Turbo builds, and Host restarts. The pnpm and Redis tests use the debug CLI built by Cargo by default. Set `TANZANITE_DCP_PATH` to use an installed DCP, or `TANZANITE_TEST_CLI` to test a packaged CLI instead. Turbo is resolved from `PATH` unless you supply `TANZANITE_TEST_TURBO`.

```sh
TANZANITE_DCP_PATH=/absolute/path/to/dcp TANZANITE_TEST_TURBO=/absolute/path/to/turbo \
  cargo test --locked -p tanzanite-cli --test pnpm_install -- --ignored
```

The Redis, container options and container discovery tests need a running container engine with `redis:7` already pulled. Set `TANZANITE_TEST_ENGINE` to the engine DCP is using so the tests can inspect the containers. The discovery test also builds a DCP tunnel client. For an offline build set `TANZANITE_TUNNEL_BASE_IMAGE=redis:7` to reuse the local image. For Docker Desktop, run the following commands.

```sh
docker pull redis:7
TANZANITE_TEST_CLI="$PWD/target/tanzanite-bin/tanzanite" TANZANITE_TEST_ENGINE=docker \
  cargo test --locked -p tanzanite-cli --test redis_e2e -- --ignored
TANZANITE_TEST_ENGINE=docker cargo test --locked -p tanzanite-host --test container_options -- --ignored
TANZANITE_TEST_ENGINE=docker cargo test --locked -p tanzanite-host --test container_discovery -- --ignored
```

Run the local DCP integration tests for process cleanup, startup tasks, environment injection, secret masking and dashboard lifecycle.

```sh
cargo test --locked -p tanzanite-host --lib dcp::pinned_dcp -- --ignored
cargo test --locked -p tanzanite-host --test startup_tasks --test environment --test health_dependencies -- --ignored
cargo test --locked -p tanzanite-host --test discovery -- --ignored
cargo test --locked -p tanzanite-cli --test dashboard -- --ignored
```

The testing crate also exercises replica traffic, interactive stdin on Unix, manual startup, TLS verification, Dockerfile builds and multiple logical databases. Pre-pull `redis:7`, `postgres:17`, `mysql:8.4` and `caddy:2-alpine` before running the container suite.

```sh
cargo test --locked -p tanzanite-testing --test session -- --ignored
cargo test --locked -p tanzanite-testing --test containers -- --ignored
cargo test --locked -p tanzanite-host --lib all_grpc_services -- --ignored
```

### Debug a CLI integration test

Build the test harness with debug symbols and copy the executable path printed by Cargo.

```sh
cargo test --locked -p tanzanite-cli --test pnpm_install --no-run
```

Launch that executable in your Rust debugger with arguments `--ignored --exact pnpm_and_turbo_reuse_one_workspace_install`. Set the same DCP and Turbo environment variables as in the Cargo command above. In LLDB, set a breakpoint where the test reads the installation log.

```text
rust-lldb -- /path/to/pnpm_install-test-binary --ignored --exact pnpm_and_turbo_reuse_one_workspace_install
(lldb) breakpoint set --name pnpm_install::log_lines
(lldb) run
(lldb) frame variable root name
```

The breakpoint shows the workspace path and the name of the log being checked. The CLI and Host are child processes. To step through their code, attach the debugger to the corresponding debug build. [pnpm test](crates/tanzanite-cli/tests/pnpm_install.rs) · [Host fixture](crates/tanzanite-cli/tests/fixtures/pnpm_host.rs)

## License

Tanzanite is licensed under the [MIT License](LICENSE). Packaged distributions include Microsoft's DCP license and third-party notices under `licenses/dcp/`.
