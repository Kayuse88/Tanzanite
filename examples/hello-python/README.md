# Hello Python

The Rust AppHost runs `web/server.py`. The server uses only the Python standard library and listens for HTTP requests on the port DCP passes in `PORT`. This example requires Rust, Python 3, and a Tanzanite CLI release. [Set up the Tanzanite CLI](../../README.md#run-a-packaged-release)

```sh
cd examples/hello-python
tanzanite run
```

If you extracted the release to `target/tanzanite-bin/` in the repository, run the CLI as `../../target/tanzanite-bin/tanzanite` from this directory.

In a second terminal, open the same directory and run `tanzanite ps`. Use the `http` address in the `web` row to send a request, then check the logs. The commands below use `127.0.0.1:51342` as an example.

```sh
curl http://127.0.0.1:51342/
tanzanite logs web
```

The response body is `Hello from Python!`, and the logs show `GET /`. Press Ctrl+C in the first terminal to end the session.

To use a **virtual environment**, run `python3 -m venv web/.venv` from the example directory. On Windows, use `python -m venv web\.venv`. The AppHost uses the virtual environment's interpreter directly the next time you run `tanzanite run`.

To run the server **as a module**, change the registration in `src/main.rs` as shown below. The AppHost runs `python -m server` from the `web` directory, so the server and endpoint work the same way.

```rust
app.add_python_module("web", "web", "server")?
    .listen_tcp("http", "PORT");
```
