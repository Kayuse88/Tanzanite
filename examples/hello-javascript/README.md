# Hello JavaScript

The Rust AppHost runs the `start` script from `web/package.json` with `node --run start`. The example uses the built-in Node.js HTTP module. It requires Rust, Node.js 22 or later, and a Tanzanite CLI release. [Set up the Tanzanite CLI](../../README.md#run-a-packaged-release)

```sh
cd examples/hello-javascript
tanzanite run
```

If you extracted the release to `target/tanzanite-bin/` in the repository, run the CLI as `../../target/tanzanite-bin/tanzanite` from this directory.

In a second terminal, open the same directory and run `tanzanite ps`. Use the `http` address in the `web` row to send a request, then check the logs. The commands below use `127.0.0.1:51342` as an example.

```sh
curl http://127.0.0.1:51342/
tanzanite logs web
```

The response is `Hello from JavaScript!`, and the logs show `GET /`. Press Ctrl+C in the first terminal to end the session.

To launch the same server directly from its entry point, change the registration in `src/main.rs` as shown below. In both cases, DCP assigns a listening port and passes it to the server in `PORT`.

```rust
app.add_node_app("web", "web", "server.mjs")?
    .listen_tcp("http", "PORT");
```
