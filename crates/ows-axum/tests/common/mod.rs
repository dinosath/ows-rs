#![allow(dead_code)]

use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

pub struct TestResponse {
    pub status: StatusCode,
    pub headers: http::HeaderMap,
    pub body: bytes::Bytes,
}

impl TestResponse {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "body is not JSON ({e}): {}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn content_type(&self) -> String {
        self.headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }
}

pub async fn send(app: &Router, req: Request<Body>) -> TestResponse {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    TestResponse {
        status,
        headers,
        body,
    }
}

pub async fn call(app: &Router, method: Method, uri: &str, body: Option<Value>) -> TestResponse {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&v).unwrap())
        }
        None => Body::empty(),
    };
    send(app, builder.body(body).unwrap()).await
}

pub async fn get(app: &Router, uri: &str) -> TestResponse {
    call(app, Method::GET, uri, None).await
}

pub fn workflow(yaml: &str) -> ows::dsl_models::WorkflowDefinition {
    ows_dsl::from_yaml(yaml).expect("valid workflow")
}

/// A minimal workflow that echoes its input, bound to `method path`.
pub fn echo(
    name: &str,
    method: &str,
    path: &str,
    extra_http: &str,
) -> ows::dsl_models::WorkflowDefinition {
    workflow(&format!(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: {name}
  version: '1.0.0'
  metadata:
    http:
      path: '{path}'
      method: {method}
{extra_http}
do:
  - echo:
      set:
        input: ${{ . }}
"#
    ))
}
