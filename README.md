# Tanzanite

Tanzanite runs local development services from a Rust program called a *Host*. In the Host, you describe which processes and containers to start, which ports they need, and which services must be ready first. The CLI builds and runs the Host, which starts a Microsoft Developer Control Plane (DCP) session. From a second terminal, you can inspect the assigned addresses and stream each service's logs.

For example, a Rust API can wait for Redis and receive its connection address through an environment variable. A process-only Host can also run a single HTTP server, as in the walkthrough below.

## Install from crates.io

```sh
cargo install tanzanite-cli --locked
tanzanite --version
```

The Cargo installation requires Microsoft Developer Control Plane (DCP) **0.27.3** to run a Host. Put `dcp` on your `PATH` or set `TANZANITE_DCP_PATH` to its absolute path. To get the CLI and DCP together, use a [platform package](#run-a-packaged-release).

Follow the [standalone Host walkthrough](crates/README.md#run-your-first-host) to start a new project. From a checkout, you can run the HTTP example with `tanzanite run --manifest-path examples/hello-http/Cargo.toml`.

For existing projects, follow the [0.1 migration steps](crates/README.md#upgrade-from-01). The CLI recognizes both `host/Cargo.toml` and `apphost/Cargo.toml`. Use `--manifest-path` to select a specific Host in a workspace with multiple candidates.

## Run a packaged release

The Hello HTTP example needs stable Rust and Cargo. Each platform package includes the CLI and DCP **0.27.3**. If you already have a package, extract it and use its `tanzanite` executable (`tanzanite.exe` on Windows).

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

The response is `Hello from Tanzanite!`, and the server logs show `GET /`. Use `logs web --follow` to stream new output. If you have several runs in the workspace, pass `--run <id>` to `ps` or `logs`. Press Ctrl+C in the first terminal to stop the session and its resources.

## Local dashboard

Each Host starts a [local dashboard](dashboard/README.md) on its own loopback port. Open the full **Dashboard** URL printed at startup to see live resources, their dependencies, console output and OpenTelemetry data. Keep that URL private. Its session token lets the browser inspect and stop the Host. The dashboard shuts down with the Host.

Use `--open` to launch the default browser or `--no-dashboard` to skip the dashboard and its telemetry receiver. The two flags are mutually exclusive.

```sh
tanzanite run --open --manifest-path examples/hello-http/Cargo.toml
tanzanite run --no-dashboard --manifest-path examples/hello-http/Cargo.toml
```

The Rust `tanzanite-host` package includes the compiled SvelteKit UI and the HTTP server. Running them requires no Node.js installation or separate dashboard package. Existing projects need a version of `tanzanite-host` that includes the dashboard.

When debugging the Host binary directly, use its project directory as the working directory and provide DCP through `TANZANITE_DCP_PATH` or `PATH`. The dashboard starts from `host.run().await`. Set `TANZANITE_DASHBOARD_OPEN=1` in the IDE run configuration to open a browser automatically.

For local processes, the Host supplies the OpenTelemetry service name and OTLP/HTTP exporter defaults. Existing exporter settings take precedence. To see structured logs, distributed traces and metrics, enable instrumentation and exporters in each service. See [OpenTelemetry configuration and limits](dashboard/README.md#send-opentelemetry).

## Define a Host

A Host is a Rust binary that depends on `tanzanite-host`. Use `add_process()` to register an executable and `add_container()` to register a container image. To register a Cargo project, add the `tanzanite-rust` dependency and import `RustAppExt`. This Host starts Redis and waits for it to accept connections before launching the API.

```rust
use anyhow::Result;
use tanzanite_host::Host;
use tanzanite_rust::RustAppExt;

#[tokio::main]
async fn main() -> Result<()> {
    let mut host = Host::new();
    let redis = host
        .add_container("cache", "redis:7")
        .tcp("redis", 6379)
        .endpoint("redis");
    host.add_rust_app("api", "../api/Cargo.toml")
        .listen_tcp("http", "PORT")
        .env("REDIS_ADDR", redis.address())
        .wait_for_tcp(redis);
    host.run().await
}
```

With Docker or Podman running, launch this example using `tanzanite run --manifest-path examples/redis-api/host/Cargo.toml` from the repository root. Run `tanzanite ps` to find the API's `http` address. A request to `/ping` at that address returns `PONG` from Redis. [Redis API example](examples/redis-api)

`tanzanite run` builds and launches the Host. Before starting DCP, the Host builds the projects registered with `add_rust_app()`. DCP launches the executable reported by Cargo directly, so `tanzanite ps` shows the service process PID. The Host resolves manifest paths relative to its working directory. By default, each service runs in the directory containing its manifest. To select a workspace member or binary, use an expression such as `host.add_rust_app("jobs", tanzanite_rust::RustApp::new("../Cargo.toml").package("backend").bin("worker"))`.

The number in `.tcp(name, port)` is the **target port** on which the service listens. DCP assigns a separate loopback address and host port for clients. When you use `.listen_tcp("http", "PORT")` for a local process, DCP also assigns its listening port and passes it to the process as `PORT`. The call `.env(key, endpoint.address())` passes the address once it is available. The call `.wait_for_tcp(endpoint)` delays process registration until the backend accepts TCP connections. Currently, only host processes can receive endpoint address references through environment variables. You can pass `OTEL_SERVICE_NAME` and `OTEL_EXPORTER_OTLP_ENDPOINT` to instrumented services through the same `.env()` API.

### JavaScript apps

Add `tanzanite-javascript` to the Host to run a Node.js file directly or run a script from a project's `package.json`. Project paths are relative to the Host working directory. Both methods support `.listen_tcp()`, `.env()`, `.arg()`, and `.wait_for_tcp()`.

```rust
use tanzanite_javascript::JavaScriptAppExt;

host.add_node_app("api", "../api", "server.mjs")?
    .listen_tcp("http", "PORT");
host.add_javascript_app("frontend", "../frontend", "dev")?
    .listen_tcp("http", "PORT");
```

Both methods use `node` from `PATH`. When you run a Node.js file directly, `tanzanite ps` shows the app's PID. Package scripts use `node --run` from Node.js 22 or later, and `ps` shows the script runner's PID. If you rely on work performed by npm's `prestart` or `poststart` hooks, include it explicitly in the target script. For projects with external dependencies, install them first with the project's package manager. [Node.js script execution rules](https://nodejs.org/api/cli.html#--run)

#### Bun and Yarn

Add `tanzanite-bun` or `tanzanite-yarn` to your Host dependencies to run package scripts with the project's package manager. Pass a directory containing `package.json` to run a script there, or select a workspace member as shown below. Install the project's dependencies before starting the Host.

```rust
use tanzanite_bun::{BunAppExt, BunWorkspace};
use tanzanite_yarn::{YarnAppExt, YarnWorkspace};

let web = BunWorkspace::new("../frontend").filter("@acme/web");
host.add_bun_script("web", web, "dev")?.listen_tcp("http", "PORT");

let api = YarnWorkspace::new("../backend").package("@acme/api");
host.add_yarn_script("api", api, "start")?.listen_tcp("http", "PORT");
```

- With **Bun**, chain `.filter()` calls to select packages by pattern. To run an installed binary, pass the package directory to `host.add_bun_exec("lint", "../frontend/packages/web", "eslint")?.arg(".")`. It uses `bun x --no-install`. [Bun workspace filters](https://bun.com/docs/pm/filter), [Bun executable options](https://bun.com/docs/pm/bunx)
- With **Yarn**, `.package()` selects one workspace by its exact package name for both `add_yarn_script()` and `add_yarn_exec()`. To run a project-pinned Yarn CLI, pass its path to `.executable()`, for example `.executable(".yarn/releases/yarn-4.10.3.cjs")`. [Yarn workspace commands](https://yarnpkg.com/cli/workspace)

### Python apps

Add `tanzanite-python` to the Host dependencies and import `PythonAppExt`. Use `add_python_app()` to run a file or `add_python_module()` to run a module with `python -m`. Both methods run in the project directory and accept ports, environment variables, and arguments in the same way as other process resources.

```rust
use tanzanite_python::PythonAppExt;

host.add_python_app("api", "../api", "server.py")?
    .listen_tcp("http", "PORT");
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
| `add_turbo_build(name, workspace, task)` | Run a Turbo task before services start and check its exit code |
| `add_turbo_task(name, workspace, task)` | Register a long-running Turbo task, such as a dev server, as a process |

```rust
use tanzanite_pnpm::{PnpmAppExt, PnpmWorkspace};
use tanzanite_turbo::{TurboAppExt, TurboWorkspace};

let web = TurboWorkspace::new("..").filter("@tanzanite/web");
host.add_turbo_build("build-web", web.clone(), "build")?;
host.add_turbo_task("web", web, "dev")?.listen_tcp("http", "PORT");

let api = PnpmWorkspace::new("..").filter("@tanzanite/api");
let python = if cfg!(windows) { "python.exe" } else { "python3" };
host.add_pnpm_exec("api", api, python)?.arg("server.py").listen_tcp("http", "PORT");
```

Workspace paths are relative to the Host working directory. Both integrations support multiple calls to `.filter()` and pass the selectors to the respective tool unchanged. pnpm requires `pnpm-workspace.yaml`, and Turbo requires `turbo.json` or `turbo.jsonc`. To pass the DCP-assigned `PORT` to a Turbo dev task, add it to that task's `passThroughEnv`. Register each server that needs a port as its own Host resource with a package filter so you can inspect it individually with `ps` and `logs`. The PID belongs to the command DCP launches.

To register a one-off pnpm script, use `host.add_pnpm_script("lint", workspace, "lint")?.run_to_completion();`. The Host runs one-off tasks in declaration order and starts services after all of them succeed. If the Host defines only one-off tasks, it cleans up the session and exits after the last task finishes. [Example with a Python API and a Node.js web app](examples/monorepo/README.md)

#### Install dependencies once at the workspace root

On a fresh checkout, run `pnpm install --frozen-lockfile` once at the workspace root containing `pnpm-lock.yaml`. All services and subsequent `tanzanite run` sessions reuse that installation. Run the install command again at the workspace root when you add dependencies or update the lockfile.

Tanzanite disables pnpm's `verifyDepsBeforeRun` for direct `pnpm run` and `pnpm exec` calls and passes the setting to Turbo builds and dev servers. This skips per-package dependency checks and prevents automatic install attempts when dependencies are out of date. If a dependency is missing, the command may fail when it tries to find a module or executable. A `pnpm install` explicitly called by a package script still runs. [pnpm dependency checks before running scripts](https://pnpm.io/settings/build#verifydepsbeforerun)

Turbo 2.10 and later pass through `pnpm_config_verify_deps_before_run` by default, including in strict mode. For repositories using an earlier version, add this variable to `globalPassThroughEnv` in `turbo.json`. [Example configuration](examples/monorepo/turbo.json), [Turbo 2.10.0 default passthrough list](https://github.com/vercel/turborepo/blob/v2.10.0/crates/turborepo-env/src/lib.rs)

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
| `crates/tanzanite-cli` | Cargo builds, Host execution, and the `run`, `ps`, and `logs` commands |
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

The packaging script downloads version 17.0.0 of the Microsoft NuGet package for the target, as pinned in the lockfile. It verifies the package's SHA-256 checksum and checks the DCP version and commit listed in the SBOM. It embeds the platform-specific DCP binaries, helper executables, licenses, and notices in the CLI. The script produces `dist/tanzanite-<target>.tar.gz` and its corresponding `.sha256` file. The archive also includes the notices under `licenses/dcp/`. [DCP package lockfile](scripts/dcp-packages.lock.json)

| Platform | Release targets |
| --- | --- |
| macOS | `aarch64-apple-darwin`, `x86_64-apple-darwin` |
| Linux (glibc) | `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-gnu` |
| Linux (musl) | `x86_64-unknown-linux-musl` |
| Windows | `aarch64-pc-windows-msvc`, `x86_64-pc-windows-msvc` |

Windows cross-compilation also supports the corresponding `*-pc-windows-gnullvm` targets. The packaging workflow builds release packages in native environments and verifies that a Host runs. It runs on tags, manual dispatch, and packaging-related pull requests. [Packaging workflow](.github/workflows/package.yml)

## Development settings and tests

Packaged releases work with the default settings. You can use the following settings for troubleshooting or building from source.

| Setting | Purpose |
| --- | --- |
| `TANZANITE_DCP_PATH` | Overrides DCP selection with an explicit path. A development CLI built with plain `cargo build` uses this value or finds `dcp` on `PATH`. |
| `TANZANITE_CACHE_DIR` | Overrides the user-specific cache directory where the bundled DCP is extracted. Defaults to `~/Library/Caches/tanzanite` on macOS, `$XDG_CACHE_HOME/tanzanite` or `~/.cache/tanzanite` on Linux, and `%LOCALAPPDATA%\tanzanite` on Windows. |
| `TANZANITE_RUNTIME_DIR` | Sets the user-specific absolute path for session registration files for running Hosts. |
| `TANZANITE_RESOURCE_TIMEOUT_SECS` | Sets the resource startup timeout. Defaults to 120 seconds. |
| `TANZANITE_DASHBOARD` | Set to `0` to disable the dashboard and its OTLP receiver. Defaults to `1`. |
| `TANZANITE_DASHBOARD_OPEN` | Set to `1` to open the browser when the dashboard starts. Defaults to `0`. Explicit CLI flags override these environment settings. |

```sh
cargo test --workspace --locked
python3 -m unittest discover -s scripts
TANZANITE_TEST_ARCHIVE="$PWD/dist/tanzanite-aarch64-apple-darwin.tar.gz" \
  cargo test --locked -p tanzanite-cli --test bundle_smoke -- --ignored
```

The package smoke test uses a process-only Host to check startup, status, logs, and shutdown. It also moves the CLI to another directory and runs it again to verify that it reuses the DCP cache.

With pnpm 12 and Turbo 2.10 or later, you can verify how many times dependencies are installed. The test counts actual install hook invocations in a temporary workspace while exercising direct commands, nested pnpm calls, Turbo builds, and Host restarts. The pnpm and Redis tests use the debug CLI built by Cargo by default. Set `TANZANITE_DCP_PATH` to use an installed DCP, or `TANZANITE_TEST_CLI` to test a packaged CLI instead. Turbo is resolved from `PATH` unless you supply `TANZANITE_TEST_TURBO`.

```sh
TANZANITE_DCP_PATH=/absolute/path/to/dcp TANZANITE_TEST_TURBO=/absolute/path/to/turbo \
  cargo test --locked -p tanzanite-cli --test pnpm_install -- --ignored
```

The Redis integration test needs a running container engine with `redis:7` already pulled. Set `TANZANITE_TEST_ENGINE` to the engine DCP is using so the test can inspect the image and check container cleanup. For Docker Desktop, run the following commands.

```sh
docker pull redis:7
TANZANITE_TEST_CLI="$PWD/target/tanzanite-bin/tanzanite" TANZANITE_TEST_ENGINE=docker \
  cargo test --locked -p tanzanite-cli --test redis_e2e -- --ignored
```

Use a DCP 0.27.3 binary to test the DCP adapter, one-off task ordering and failure handling, and the embedded dashboard's lifecycle.

```sh
TANZANITE_DCP_PATH=/absolute/path/to/dcp cargo test --locked -p tanzanite-host --lib dcp::pinned_dcp -- --ignored
TANZANITE_DCP_PATH=/absolute/path/to/dcp cargo test --locked -p tanzanite-host --test startup_tasks -- --ignored
TANZANITE_DCP_PATH=/absolute/path/to/dcp cargo test --locked -p tanzanite-cli --test dashboard -- --ignored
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
