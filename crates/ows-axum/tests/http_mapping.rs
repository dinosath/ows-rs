//! Request/response mapping on custom routes, runner control endpoints and
//! executor interception.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use common::{call, echo, get, send, workflow};
use http::{Method, Request, StatusCode};
use ows_axum::{
    ExecutionRequest, ExecutionTrigger, RuntimeExecutor, WorkflowExecutor, WorkflowRouterBuilder,
};
use serde_json::{json, Value};

fn app(defs: Vec<ows::dsl_models::WorkflowDefinition>) -> axum::Router {
    WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflows(defs)
        .build()
        .unwrap()
}

#[tokio::test]
async fn include_request_envelope() {
    let app = app(vec![echo(
        "hook",
        "POST",
        "/hooks/{source}",
        "      include_request: true",
    )]);
    let r = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/hooks/github?delivery=1&tag=a&tag=b")
            .header("content-type", "application/json")
            .header("authorization", "Bearer secret")
            .header("cookie", "session=1")
            .header("x-hub-signature-256", "sha256=abc")
            .body(Body::from(r#"{"action":"opened"}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let req = &r.json()["input"]["request"];
    assert_eq!(req["method"], "POST");
    assert_eq!(req["path"], "/hooks/github");
    assert_eq!(req["params"], json!({ "source": "github" }));
    assert_eq!(req["query"], "delivery=1&tag=a&tag=b");
    assert_eq!(
        req["queryParams"],
        json!({ "delivery": "1", "tag": ["a", "b"] })
    );
    assert_eq!(req["body"], json!({ "action": "opened" }));
    assert_eq!(req["rawBody"], r#"{"action":"opened"}"#);
    assert_eq!(req["headers"]["x-hub-signature-256"], "sha256=abc");
    assert!(req["headers"].get("authorization").is_none());
    assert!(req["headers"].get("cookie").is_none());
}

#[tokio::test]
async fn header_policy_allowlist() {
    let app = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("hook", "POST", "/hook", "      include_request: true"))
        .header_policy(ows_axum::HeaderPolicy::default().allow(["authorization"]))
        .build()
        .unwrap();
    let r = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/hook")
            .header("authorization", "Bearer t")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        r.json()["input"]["request"]["headers"]["authorization"],
        "Bearer t"
    );
    assert_eq!(r.json()["input"]["request"]["body"], Value::Null);
}

#[tokio::test]
async fn flat_input_merging_and_form_bodies() {
    let app = app(vec![echo("put", "PUT", "/items/{id}", "")]);
    let r = send(
        &app,
        Request::builder()
            .method("PUT")
            .uri("/items/42?source=query&page=2")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("id=spoofed&name=Ursula+Le+Guin&source=body"))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        r.json()["input"],
        json!({ "id": "42", "name": "Ursula Le Guin", "source": "body", "page": "2" })
    );

    let r = send(
        &app,
        Request::builder()
            .method("PUT")
            .uri("/items/1")
            .header("content-type", "application/json")
            .body(Body::from("{not json"))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.content_type(), "application/problem+json");

    let r = send(
        &app,
        Request::builder()
            .method("PUT")
            .uri("/items/1")
            .header("content-type", "text/plain")
            .body(Body::from("hello"))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn non_object_body_passes_through_without_params() {
    let app = app(vec![echo("arr", "POST", "/arr", "")]);
    let r = call(&app, Method::POST, "/arr", Some(json!([1, 2, 3]))).await;
    assert_eq!(r.json()["input"], json!([1, 2, 3]));
}

#[tokio::test]
async fn oversized_body_is_413() {
    let app = app(vec![echo(
        "small",
        "POST",
        "/small",
        "      max_body_bytes: 16",
    )]);
    let r = call(
        &app,
        Method::POST,
        "/small",
        Some(json!({ "text": "this body is definitely longer than sixteen bytes" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r.content_type(), "application/problem+json");

    // Without a content-length header (streamed body) the limit still applies.
    let stream = futures_body(b"0123456789abcdefghijklmnop".to_vec());
    let r = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/small")
            .body(stream)
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);

    let r = call(&app, Method::POST, "/small", Some(json!({ "a": 1 }))).await;
    assert_eq!(r.status, StatusCode::OK);
}

fn futures_body(bytes: Vec<u8>) -> Body {
    let chunks: Vec<Result<bytes::Bytes, std::io::Error>> = bytes
        .chunks(4)
        .map(|c| Ok(bytes::Bytes::copy_from_slice(c)))
        .collect();
    Body::from_stream(tokio_stream_iter(chunks))
}

fn tokio_stream_iter(
    items: Vec<Result<bytes::Bytes, std::io::Error>>,
) -> impl futures_core_stream::Stream<Item = Result<bytes::Bytes, std::io::Error>> {
    futures_core_stream::iter(items)
}

/// A tiny `Stream` implementation so the tests need no extra crates.
mod futures_core_stream {
    pub use futures_core::Stream;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    pub struct Iter<I>(I);

    impl<I: Iterator + Unpin> Stream for Iter<I> {
        type Item = I::Item;
        fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<I::Item>> {
            Poll::Ready(self.0.next())
        }
    }

    pub fn iter<T>(items: Vec<T>) -> Iter<std::vec::IntoIter<T>> {
        Iter(items.into_iter())
    }
}

#[tokio::test]
async fn wrong_method_and_unknown_path() {
    let app = app(vec![echo("only-get", "GET", "/only", "")]);
    assert_eq!(
        call(&app, Method::POST, "/only", None).await.status,
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(get(&app, "/nope").await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn html_and_custom_responses() {
    let html = workflow(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: page
  version: '1.0.0'
  metadata:
    http: { path: '/hello/{name}', method: GET }
do:
  - render:
      set:
        html: '${ "<h1>Hello, " + .name + "</h1>" }'
      output:
        as: |-
          ${ { httpResponse: {
                 status: 200,
                 headers: {
                   "content-type": "text/html; charset=utf-8",
                   "x-powered-by": "ows",
                   "transfer-encoding": "chunked",
                   "connection": "close"
                 },
                 body: .html } } }
"#,
    );
    let teapot = workflow(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: teapot
  version: '1.0.0'
  metadata:
    http: { path: /teapot, method: GET }
do:
  - brew:
      set:
        httpResponse:
          status: 418
          body: { short: true }
"#,
    );
    let app = app(vec![html, teapot]);
    let r = get(&app, "/hello/Ursula").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.content_type(), "text/html; charset=utf-8");
    assert_eq!(r.text(), "<h1>Hello, Ursula</h1>");
    assert_eq!(r.headers.get("x-powered-by").unwrap(), "ows");
    assert!(r.headers.get("transfer-encoding").is_none());
    assert!(r.headers.get("connection").is_none());

    let r = get(&app, "/teapot").await;
    assert_eq!(r.status.as_u16(), 418);
    assert_eq!(r.content_type(), "application/json");
    assert_eq!(r.json(), json!({ "short": true }));
}

#[tokio::test]
async fn raised_errors_become_problem_json() {
    let wf = workflow(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: raise
  version: '1.0.0'
  metadata:
    http: { path: '/raise/{status}', method: GET }
do:
  - fail:
      raise:
        error:
          type: https://example.com/errors/teapot
          status: 422
          title: Unprocessable
          detail: nope
"#,
    );
    let app = app(vec![wf]);
    let r = get(&app, "/raise/x").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.content_type(), "application/problem+json");
    let p = r.json();
    assert_eq!(p["title"], "Unprocessable");
    assert_eq!(p["detail"], "nope");
    // The instance id is a top-level RFC 9457 extension member.
    let id = p["instanceId"].as_str().expect("instanceId extension");
    let record = get(&app, &format!("/flow/instances/{id}")).await.json();
    assert_eq!(record["status"], "faulted");
    assert_eq!(record["error"]["status"], 422);
}

#[tokio::test]
async fn timeouts_map_to_504() {
    let wf = workflow(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: slow
  version: '1.0.0'
  metadata:
    http: { path: /slow, method: GET }
timeout:
  after: { milliseconds: 20 }
do:
  - wait:
      wait: { seconds: 5 }
"#,
    );
    let app = app(vec![wf]);
    let r = get(&app, "/slow").await;
    assert_eq!(r.status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(r.content_type(), "application/problem+json");
}

fn slow_workflow() -> ows::dsl_models::WorkflowDefinition {
    workflow(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: slow
  version: '1.0.0'
do:
  - wait:
      wait: { seconds: 30 }
"#,
    )
}

async fn wait_for_status(app: &axum::Router, id: &str, status: &str) -> Value {
    for _ in 0..200 {
        let r = get(app, &format!("/flow/instances/{id}")).await.json();
        if r["status"] == status {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("instance {id} never reached {status}");
}

#[tokio::test]
async fn cancel_running_execution() {
    let app = app(vec![slow_workflow()]);
    let r = call(&app, Method::POST, "/flow/exec/test/slow?wait=false", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let id = r.json()["instanceId"].as_str().unwrap().to_string();

    // Wrong workflow → 404.
    let r = call(
        &app,
        Method::POST,
        &format!("/flow/exec/test/other/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = call(
        &app,
        Method::POST,
        &format!("/flow/exec/test/slow/1.0.0/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let record = wait_for_status(&app, &id, "cancelled").await;
    assert!(record["completedAt"].is_string());

    // Cancelling again → 409.
    let r = call(
        &app,
        Method::POST,
        &format!("/flow/exec/test/slow/{id}/cancel"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // Suspend / resume are not supported by the runtime yet.
    for action in ["suspend", "resume"] {
        let r = call(
            &app,
            Method::POST,
            &format!("/flow/exec/test/slow/{id}/{action}"),
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(r.content_type(), "application/problem+json");
    }
}

#[tokio::test]
async fn latest_semver_is_selected() {
    let v = |version: &str| {
        workflow(&format!(
            r#"
document: {{ dsl: '1.0.0', namespace: test, name: ver, version: '{version}' }}
do:
  - a: {{ set: {{ version: '{version}' }} }}
"#
        ))
    };
    let app = app(vec![v("1.9.0"), v("1.10.0"), v("1.2.0")]);
    let r = call(&app, Method::POST, "/flow/exec/test/ver/sync", None).await;
    assert_eq!(r.json()["version"], "1.10.0");
    let r = call(
        &app,
        Method::POST,
        "/flow/exec/test/ver/1.2.0?wait=true",
        None,
    )
    .await;
    assert_eq!(r.json()["version"], "1.2.0");
    let r = get(&app, "/flow/definitions/test/ver").await;
    assert_eq!(r.json()["document"]["version"], "1.10.0");
}

#[tokio::test]
async fn default_wait_and_prefix_are_configurable() {
    let app = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("e", "POST", "/e", ""))
        .runner_prefix("/q/flow")
        .default_wait(true)
        .openapi(None)
        .build()
        .unwrap();
    let r = call(
        &app,
        Method::POST,
        "/q/flow/exec/test/e",
        Some(json!({ "x": 1 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["input"], json!({ "x": 1 }));
    assert_eq!(get(&app, "/q/flow/health").await.status, StatusCode::OK);
    assert_eq!(
        get(&app, "/flow/health").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, "/openapi.json").await.status,
        StatusCode::NOT_FOUND
    );

    let only_custom = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("e", "POST", "/e", ""))
        .runner(false)
        .build()
        .unwrap();
    assert_eq!(
        call(
            &only_custom,
            Method::POST,
            "/flow/exec/test/e?wait=true",
            None
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&only_custom, Method::POST, "/e", None).await.status,
        StatusCode::OK
    );

    let only_runner = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("e", "POST", "/e", ""))
        .custom_routes(false)
        .build()
        .unwrap();
    assert_eq!(
        call(&only_runner, Method::POST, "/e", None).await.status,
        StatusCode::NOT_FOUND
    );
}

/// A host-side executor that records executions, injects tenant context from
/// a header and post-processes the output.
#[derive(Clone, Default)]
struct AuditingExecutor {
    log: Arc<Mutex<Vec<(String, String, ExecutionTrigger)>>>,
}

#[async_trait::async_trait]
impl WorkflowExecutor for AuditingExecutor {
    async fn execute(
        &self,
        runtime: &ows::Runtime,
        mut request: ExecutionRequest,
    ) -> Result<Value, ows_core::WorkflowError> {
        let tenant = request
            .headers
            .get("x-tenant")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("none")
            .to_string();
        self.log.lock().unwrap().push((
            request.instance_id.clone(),
            request.workflow.id.key(),
            request.trigger.clone(),
        ));
        if let Value::Object(map) = &mut request.input {
            map.insert("tenant".into(), json!(tenant));
        }
        let mut output = RuntimeExecutor.execute(runtime, request).await?;
        output["audited"] = json!(true);
        Ok(output)
    }
}

#[tokio::test]
async fn custom_executor_intercepts_executions() {
    let executor = AuditingExecutor::default();
    let app = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("e", "POST", "/e", ""))
        .executor(executor.clone())
        .build()
        .unwrap();

    let r = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/e")
            .header("content-type", "application/json")
            .header("x-tenant", "acme")
            .body(Body::from(r#"{"a":1}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({ "input": { "a": 1, "tenant": "acme" }, "audited": true })
    );

    let r = call(
        &app,
        Method::POST,
        "/flow/exec/test/e/sync",
        Some(json!({})),
    )
    .await;
    assert_eq!(r.json()["audited"], true);

    let log = executor.log.lock().unwrap().clone();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].1, "test/e/1.0.0");
    assert_eq!(
        log[0].2,
        ExecutionTrigger::CustomRoute {
            method: "POST".into(),
            path: "/e".into()
        }
    );
    assert_eq!(log[1].2, ExecutionTrigger::Runner);

    // Closures work as executors too.
    let app = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("e", "POST", "/e", ""))
        .executor(|_runtime: ows::Runtime, req: ExecutionRequest| async move {
            Ok(json!({ "intercepted": req.workflow.id.name }))
        })
        .build()
        .unwrap();
    let r = call(&app, Method::POST, "/e", None).await;
    assert_eq!(r.json(), json!({ "intercepted": "e" }));
}
