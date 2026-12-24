# Tanzanite dashboard

Each Host serves its own SvelteKit dashboard on a dynamically assigned loopback port. Run a Host with the [Tanzanite CLI](../README.md#run-a-packaged-release) and open the **Dashboard** URL printed in the terminal. From the repository root, this example opens the browser automatically.

```sh
cargo run -p hello-http
```

Local service runs open the browser by default. Use `tanzanite run --no-open` or `TANZANITE_DASHBOARD_OPEN=0` to suppress the browser. Use `tanzanite run --no-dashboard` to skip the dashboard and its OpenTelemetry receiver. The dashboard is embedded in `tanzanite-host`. Running it requires no Node.js installation.

Treat the printed URL as a credential. Its fragment contains a separate dashboard token that lets the browser read the session, control individual resources and stop the Host. The page removes the fragment and saves the token in tab-scoped session storage for reloads. To open a fresh tab, use the full URL from the terminal. Each new run gets its own URL.

## Inspect a session

- Choose a resource to see its status, endpoints, PID and dependencies. The graph shows readiness and completion waits, endpoint references and services imported with `.reference()` or `.reference_as()`. Drag to pan, use the zoom controls, and select the percentage to fit the graph. **Export Mermaid** downloads the visible topology without paths, arguments or credentials.
- Open or copy a local HTTP or HTTPS URL from the resource details. Links use the scheme set by `.endpoint_scheme()` when present. Other endpoints copy the address and port.
- For services with periodic health checks, the list and graph show the latest result separately from the process state. A service can be **Running** and **Unhealthy** at the same time. Use **Filter** to select a health status, then open resource details to see the reason when available. Services without checks have no health label.
- After the Host is ready, use **Actions** in the resource list or open a resource’s details from the list or graph. **Stop** and **Restart** affect only the selected service. **Start** brings back a stopped or exited service. Startup tasks run once and have no controls. If a Host registers custom commands, open the resource details to run one. Each operation reserves the resource until it finishes.
- Services keep their published addresses. Other services keep running and may see connection failures while a dependency is down. Starting or restarting a container may recreate it and discard data outside its mounts. The dashboard asks for confirmation first.
- Resource details show the container **Lifetime**. Ending the Host session removes session containers and leaves running persistent containers available for reuse. Use **Stop** on a persistent container to stop it explicitly.
- Open **Console logs** to follow stdout or stderr. Select an individual replica or the combined stream. Unix processes declared with `.interactive()` also accept single-line input. Pause updates to read a snapshot. Download the visible results or use **⌘ K** or **Ctrl K** to jump to a resource or page.
- Use **Session actions** in the header to export the current resource list and telemetry window as JSON or stop the whole session after confirmation. The snapshot excludes raw console output. Export anything you need before stopping.
- **Overview** shows request statistics when traces arrive. Otherwise, it shows running resources, endpoint count and uptime. P95 is the nearest-rank 95th percentile of observed trace duration. A trace counts as failed if any span reports an error. Resource activity bars show span and structured log counts relative to that resource’s peak.

The Host masks exact values of declared secrets and external connection strings in console streams, status messages and telemetry text. Partial values and transformed strings can still appear. Keep credentials out of logs and telemetry. See [secret handling](../README.md#parameters-secrets-and-reference-expressions).

## Send OpenTelemetry

Enable OpenTelemetry instrumentation and SDK exporters in your workloads. The Host sets `OTEL_SERVICE_NAME` to the resource name for local processes that have no service name configured. If neither exporter variable is already set, it supplies `OTEL_EXPORTER_OTLP_ENDPOINT` with the dashboard origin and `OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf`. Existing environment values take precedence. **Settings** shows an example for the current session.

The receiver accepts OTLP/HTTP JSON or Protobuf with optional gzip at `/v1/logs`, `/v1/traces` and `/v1/metrics`. Requests are limited to 4 MiB before and after decompression. The receiver accepts local telemetry without the browser token. Keep the service on loopback in a trusted development environment. Use `.otel_protocol(OtlpProtocol::Grpc)` for the dedicated OTLP/gRPC collector. Both transports record logs, traces and metrics in the same history. Dockerfile resources automatically use the collector through a private DCP tunnel. Use `.otel()` to opt other containers in, or `.otel_protocol(OtlpProtocol::Disabled)` to skip automatic exporter configuration. The tunnel exposes only telemetry ingestion.

The Metrics page shows a histogram’s latest distribution on the count chart, alongside the count and mean time series. Each distribution supports up to 512 buckets. An export can contain at most 32,768 buckets in total. The Host keeps up to 2,000 records per signal in memory until shutdown and evicts older metrics as needed to keep at most 32,768 buckets. The dashboard shows up to an hour of data, including services that use custom names. Resource-specific filters match the resource name against `service.name`. Missing spans or evicted records can affect trace summaries.

## Develop the UI

Use Node.js 22.18+ on the 22.x line or Node.js 24+ and npm. Run these commands in `dashboard/`.

```sh
npm ci
npm run dev
```

Open the URL printed by Vite, normally [127.0.0.1:5180](http://127.0.0.1:5180). The development server runs a simulated **storefront** session. Sample endpoints copy their addresses. Live sessions only appear in the embedded dashboard.

## Verify and update the embedded UI

```sh
npm run check
npm test
npm run embed
```

`npm run build` generates the static client in `build/`. Its HTML includes the JavaScript, styles, fonts and logo. `npm run embed` runs this build, compresses the HTML and writes it alongside third-party notices in [dashboard-dist](../crates/tanzanite-host/dashboard-dist/). Commit both generated files with UI changes. Rebuild and run the Host to test against live resources and telemetry.
