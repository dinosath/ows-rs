//! Authors CRUD over HTTP, one workflow per endpoint.
//!
//! ```sh
//! cargo run -p ows-axum --example authors_crud
//! ```
//!
//! Then, in another terminal:
//!
//! ```sh
//! # Custom routes (document.metadata.http)
//! curl -s localhost:3000/api/authors
//! curl -si -X POST localhost:3000/api/authors \
//!      -H 'content-type: application/json' \
//!      -d '{"name":"Ursula K. Le Guin","email":"ursula@example.com"}'
//! curl -s localhost:3000/api/authors/1
//! curl -s -X PUT localhost:3000/api/authors/1 \
//!      -H 'content-type: application/json' \
//!      -d '{"name":"Ursula Le Guin","email":"ursula@example.com"}'
//! curl -si -X DELETE localhost:3000/api/authors/1
//! curl -s localhost:3000/api/authors/1          # 404 application/problem+json
//!
//! # Generic runner
//! curl -s localhost:3000/flow/definitions
//! curl -s -H 'accept: application/yaml' localhost:3000/flow/definitions/cms/authors-create
//! curl -s -X POST 'localhost:3000/flow/exec/cms/authors-create?wait=true' \
//!      -d '{"name":"N. K. Jemisin","email":"nk@example.com"}'
//! curl -s -X POST localhost:3000/flow/exec/cms/authors-list      # 202 + instanceId
//! curl -s localhost:3000/flow/instances/<instanceId>
//! curl -s localhost:3000/flow/instances/cms/authors-list
//!
//! # OpenAPI 3.1
//! curl -s localhost:3000/openapi.json
//! ```
//!
//! Set `OWS_WATCH=1` to hot-reload the workflow directory while the server
//! runs (edit a YAML file under `examples/authors_crud/workflows`).

mod authors;

use std::path::PathBuf;
use std::time::Duration;

use ows_axum::{WorkflowDirectoryLoader, WorkflowRouterBuilder};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let store = authors::AuthorStore::new();
    let runtime = store.runtime();

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/authors_crud/workflows");
    let loader = WorkflowDirectoryLoader::new(&dir).watch_interval(Duration::from_secs(2));
    let report = loader.load();
    for (path, error) in &report.errors {
        tracing::warn!(path = %path.display(), %error, "skipped workflow file");
    }

    let dynamic = WorkflowRouterBuilder::from_runtime(runtime)
        .workflows(report.definitions())
        .required_prefix("/api/")
        .build_dynamic()?;

    let _watch = std::env::var_os("OWS_WATCH").map(|_| loader.watch(dynamic.clone()));

    let app = dynamic.router();
    let addr = std::env::var("OWS_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("authors CRUD listening on http://{addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
