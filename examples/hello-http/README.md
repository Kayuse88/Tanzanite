# Hello HTTP

The AppHost registers a separate Rust HTTP server package with `add_rust_app("web", "web/Cargo.toml")`. DCP assigns a listening port, passes it to the server as `PORT`, and exposes the address clients can connect to as the `http` endpoint. This example requires Rust and a Tanzanite CLI release and runs without Docker.

From the repository root, change to the example directory and run the AppHost. If you extracted the release to `target/tanzanite-bin/` in the repository, replace `tanzanite` in the command below with `../../target/tanzanite-bin/tanzanite`. [Set up the Tanzanite CLI](../../README.md#run-a-packaged-release)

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

The response body is `Hello from Tanzanite!`, and the logs show the `GET /` request. Press Ctrl+C in the first terminal to stop both the AppHost and the server.
