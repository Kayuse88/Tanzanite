# Monorepo with pnpm and Turborepo

In this example, `web` reads a message from the built shared package and calls a Python API. A single response lets you verify the Turbo build order, pnpm package selection, and the connection between the two services.

This example requires a Tanzanite CLI release, Rust, Node.js 22 or later, Python 3, and pnpm 12.18.0. On Windows, make sure `pnpm.exe` and `python.exe` are on `PATH`. pnpm installs Turbo from the example's development dependencies. [Set up the Tanzanite CLI](../../README.md#run-a-packaged-release)

```sh
cd examples/monorepo
pnpm install --frozen-lockfile
tanzanite run
```

The initial install serves all three packages. To restart with the same dependencies, run `tanzanite run` again. Each pnpm resource and the Turbo tasks `shared#build`, `web#build`, and `web#dev` use the installed dependencies. When the dependencies change, update the installation from this directory.

In a second terminal, open the same directory to check the resource status and build logs.

```sh
tanzanite ps
tanzanite logs build-web
```

`build-web` shows `Finished`, while `api` and `web` show `Running`. Open the `http` address from the `web` row in a browser to see `Tanzanite web: Hello from Python`. Press Ctrl+C in the first terminal to end the session.

| Resource | Host configuration and behavior |
| --- | --- |
| `build-web` | `add_turbo_build` runs the `build` task for `@tanzanite/web`. Turbo builds `shared` first because of `dependsOn: ["^build"]` and the `workspace:*` dependency. Declaring `dist/**` as the output lets Turbo reuse the cached build on later runs. |
| `api` | `add_pnpm_exec` selects `@tanzanite/api` and runs `server.py` from the package directory. `package.json` provides the pnpm package name, and the service uses the Python standard library. |
| `web` | The Host uses `with_reference(api)` to provide the full URL. The call to `wait_for_tcp(api.endpoint("http"))` delays the `dev` task for `@tanzanite/web` until the API accepts TCP connections. The `passThroughEnv` setting in `turbo.json` lets Node.js receive `PORT` and `services__api__http__0`. |

The Host controls how packages run and connect. The Turbo configuration controls task dependencies, caching, and environment variable forwarding. ([Host source](host/src/main.rs), [Turbo configuration](turbo.json))
