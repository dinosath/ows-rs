//! The `core.*` nodes behind a route: a runtime with them registered is served like any other.

mod common;

use axum::body::Body;
use common::send;
use http::{Method, Request, StatusCode};
use ows_axum::WorkflowRouterBuilder;
use serde_json::json;
use std::sync::Arc;

const WORKFLOW: &str = r#"
document:
  dsl: "1.0.3"
  namespace: test
  name: people
  version: "0.1.0"
  metadata:
    http: { method: POST, path: /people }
do:
  - create:
      call: core.sqlite
      with: { operation: executeQuery, query: "CREATE TABLE IF NOT EXISTS people (name TEXT)" }
  - add:
      call: core.sqlite
      with: { operation: executeQuery, query: "INSERT INTO people VALUES ($1) RETURNING name", options: { queryReplacement: "={{ $json.name }}" } }
      input: { from: "${ $workflow.input }" }
"#;

#[tokio::test]
async fn a_route_runs_nodes() {
    let folder = tempfile::tempdir().unwrap();
    let session = ows_core_nodes::Session::default().with_files_in(folder.path().to_owned());
    let runtime = ows_core_nodes::register(
        ows::Runtime::builder(),
        Arc::new(session),
        Arc::new(ows_core_nodes::host::Headless::default()),
    )
    .build()
    .unwrap();
    let definition = ows_dsl::from_bytes(WORKFLOW.as_bytes()).unwrap();
    let app = WorkflowRouterBuilder::from_runtime(runtime)
        .workflow(definition)
        .build()
        .unwrap();
    let response = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/people")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"name": "Ada"}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json(), json!([{ "name": "Ada" }]));
}
