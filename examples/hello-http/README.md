# Hello HTTP

The Host registers a separate Rust HTTP server package with `add_rust_app("web", "web/Cargo.toml")`. DCP assigns a listening port, passes it to the server as `PORT`, and exposes the address clients can connect to as the `http` endpoint. This example requires Rust and runs without Docker. From the repository root, run the Host directly.

```sh
cargo run -p hello-http
```

The Host prepares DCP on first use and opens the dashboard. It waits for `GET /health` to succeed before printing `Application ready`. Look for **Healthy** next to **Running** on the Resources page or in `tanzanite ps`. Click the `web` endpoint to see `Hello from Tanzanite!`, then check **Console logs** for `GET /`. Set `TANZANITE_DASHBOARD_OPEN=0` to keep the dashboard accessible without opening a browser.

To use an installed CLI instead, run the Host from the example directory. If you extracted the release to `target/tanzanite-bin/` in the repository, replace `tanzanite` in the command below with `../../target/tanzanite-bin/tanzanite`. [Set up the Tanzanite CLI](../../README.md#run-a-packaged-release)

```sh
cd examples/hello-http
tanzanite run
```

In a second terminal, open the same example directory and check the server address.

```sh
tanzanite ps
```

If the `ENDPOINTS` column for `web` shows `http=127.0.0.1:51342`, run the commands below to send a request and check the logs. The port number can change between runs.

```sh
curl http://127.0.0.1:51342/
tanzanite logs web
```

The response body is `Hello from Tanzanite!`, and the logs show the `GET /` request. Press Ctrl+C in the first terminal to stop both the Host and the server.
