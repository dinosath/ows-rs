# OWS Workflow Playground

A GPUI editor and runner for Open Workflow Specification definitions, hosting
`crates/ows-gpui-editor`. One crate, two builds: a desktop app and a web app.
GitHub Pages deployment is handled by
`.github/workflows/playground-pages.yml`.

## Run locally

From the repository root:

```sh
# Desktop app (needs a display)
cargo run -p ows-playground

# Web app, served at http://127.0.0.1:8080/ows-rs/ (needs Trunk and the wasm target)
cargo install trunk --locked
rustup target add wasm32-unknown-unknown
cd playground && trunk serve --open false
```

Run `trunk` from inside the repository: `.cargo/config.toml` sets a compiler
flag the wasm build needs, and a `RUSTFLAGS` environment variable replaces it.

## How workflows run

Workflows are run by the `ows` runtime, the same one `ows-cli` uses, on a
thread of their own on the desktop and on the page's event loop on the web. The
playground adds:

- the n8n `core.*` nodes from `crates/ows-core-nodes`;
- JavaScript `run.script` tasks, whose `return` value is the task's output
  (other languages are not run);
- on the desktop, JavaScript runtime expressions (`evaluate.language: js`); the
  web app evaluates `jq` only;
- `echo` for `run.shell`; on the desktop other programs run once you start it
  with `OWS_PLAYGROUND_ALLOW_COMMANDS=1`;
- the workflows of the Examples menu, so `run.workflow` can call them.

What differs from running a workflow elsewhere:

- `listen` hears only what the workflow itself has emitted, then stops.
- AsyncAPI operations on anything but `http` are refused: there is no broker.
- Containers, gRPC and `file://` addresses are refused.
- In the browser, the target server has to allow cross-origin requests (CORS),
  and redirects are followed by the browser.

Use **Input** to enter the JSON value passed to a workflow. The playground does
not upload workflow definitions to a backend.

The Pages workflow publishes the project site at `/ows-rs/`. In the repository
settings, set **Pages → Build and deployment → Source** to **GitHub Actions**.
