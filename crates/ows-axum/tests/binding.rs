//! Binding extraction, validation and conflict detection.

mod common;

use common::{echo, workflow};
use ows_axum::{extract_http_binding, BindingError, RouterError, WorkflowRouterBuilder};

fn with_http(http: &str) -> ows::dsl_models::WorkflowDefinition {
    workflow(&format!(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: wf
  version: '1.0.0'
  metadata:
{http}
do:
  - a: {{ set: {{ ok: true }} }}
"#
    ))
}

#[test]
fn no_binding_is_none() {
    let def = workflow(
        r#"
document: { dsl: '1.0.0', namespace: test, name: wf, version: '1.0.0' }
do:
  - a: { set: { ok: true } }
"#,
    );
    assert_eq!(extract_http_binding(&def).unwrap(), None);
}

#[test]
fn valid_binding_with_defaults() {
    let b = extract_http_binding(&with_http(
        "    http: { path: '/api/authors/{id}', method: get }",
    ))
    .unwrap()
    .unwrap();
    assert_eq!(b.method, http::Method::GET);
    assert_eq!(b.path, "/api/authors/{id}");
    assert_eq!(b.path_params, vec!["id".to_string()]);
    assert_eq!(b.max_body_bytes, ows_axum::DEFAULT_MAX_BODY_BYTES);
    assert!(!b.include_request);
    assert_eq!(b.visibility, None);
}

#[test]
fn all_options() {
    let b = extract_http_binding(&with_http(
        "    http: { path: '/hooks/{*rest}', method: Patch, max_body_bytes: 10, include_request: true, visibility: authenticated }",
    ))
    .unwrap()
    .unwrap();
    assert_eq!(b.method, http::Method::PATCH);
    assert_eq!(b.max_body_bytes, 10);
    assert!(b.include_request);
    assert_eq!(b.visibility.as_deref(), Some("authenticated"));
    assert_eq!(b.path_params, vec!["rest".to_string()]);
}

#[test]
fn methods() {
    for m in ["get", "POST", "put", "Patch", "delete", "HEAD", "options"] {
        let def = with_http(&format!("    http: {{ path: /x, method: {m} }}"));
        assert!(extract_http_binding(&def).unwrap().is_some(), "{m}");
    }
    for m in ["TRACE", "CONNECT", "FETCH", "''"] {
        let def = with_http(&format!("    http: {{ path: /x, method: {m} }}"));
        assert!(
            matches!(
                extract_http_binding(&def),
                Err(BindingError::InvalidMethod { .. })
            ),
            "{m}"
        );
    }
}

#[test]
fn invalid_paths() {
    for p in [
        "''",
        "api/authors",
        "/api?x=1",
        "/api#frag",
        "/api/:id",
        "/api/{id",
        "/api/{}",
        "/api/{1id}",
        "/api/x{id}",
        "/api//x",
        "/api/{id}/{id}",
        "/api/{*rest}/more",
    ] {
        let def = with_http(&format!("    http: {{ path: \"{p}\", method: GET }}"));
        assert!(
            matches!(
                extract_http_binding(&def),
                Err(BindingError::InvalidPath { .. })
            ),
            "{p} should be rejected"
        );
    }
}

#[test]
fn missing_fields_and_bad_types() {
    for http in [
        "    http: { method: GET }",
        "    http: { path: /x }",
        "    http: { path: 1, method: GET }",
        "    http: { path: /x, method: GET, max_body_bytes: -1 }",
        "    http: { path: /x, method: GET, include_request: 'yes' }",
        "    http: 'GET /x'",
    ] {
        assert!(
            matches!(
                extract_http_binding(&with_http(http)),
                Err(BindingError::InvalidBinding { .. })
            ),
            "{http}"
        );
    }
}

#[test]
fn enabled_flag() {
    let def = with_http("    enabled: false\n    http: { path: /x, method: GET }");
    assert!(!ows_axum::workflow_enabled(&def).unwrap());
    // The binding is still extracted; the router decides not to expose it.
    assert!(extract_http_binding(&def).unwrap().is_some());

    let def = with_http("    enabled: 'no'\n    http: { path: /x, method: GET }");
    assert!(matches!(
        extract_http_binding(&def),
        Err(BindingError::InvalidEnabled { .. })
    ));
    let err = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(def)
        .build()
        .unwrap_err();
    assert!(matches!(
        err,
        RouterError::Binding(BindingError::InvalidEnabled { .. })
    ));
}

#[tokio::test]
async fn disabled_workflows_are_not_routed() {
    let def = with_http("    enabled: false\n    http: { path: /x, method: GET }");
    let app = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(def)
        .build()
        .unwrap();
    assert_eq!(common::get(&app, "/x").await.status, 404);
    let defs = common::get(&app, "/flow/definitions").await.json();
    assert_eq!(defs[0]["enabled"], false);
    let r = common::call(
        &app,
        http::Method::POST,
        "/flow/exec/test/wf?wait=true",
        None,
    )
    .await;
    assert_eq!(r.status, 409);
    assert_eq!(r.content_type(), "application/problem+json");
}

#[test]
fn required_prefix_and_reserved_paths() {
    let build = |def, prefix: Option<&str>, reserved: &[&str]| {
        let mut b = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
            .workflow(def)
            .reserved_paths(reserved.iter().copied());
        if let Some(p) = prefix {
            b = b.required_prefix(p);
        }
        b.build()
    };
    let not_allowed = |r: Result<axum::Router, RouterError>| {
        matches!(
            r,
            Err(RouterError::Binding(BindingError::PathNotAllowed { .. }))
        )
    };

    assert!(build(echo("a", "GET", "/api/x", ""), Some("/api/"), &[]).is_ok());
    assert!(not_allowed(build(
        echo("a", "GET", "/other", ""),
        Some("/api/"),
        &[]
    )));
    assert!(not_allowed(build(
        echo("a", "GET", "/admin", ""),
        None,
        &["/admin"]
    )));
    assert!(not_allowed(build(
        echo("a", "GET", "/admin/users", ""),
        None,
        &["/admin"]
    )));
    assert!(build(echo("a", "GET", "/administrator", ""), None, &["/admin"]).is_ok());
    // The runner prefix and OpenAPI path are reserved automatically.
    assert!(not_allowed(build(
        echo("a", "GET", "/flow/x", ""),
        None,
        &[]
    )));
    assert!(not_allowed(build(
        echo("a", "GET", "/openapi.json", ""),
        None,
        &[]
    )));
    // ... unless the runner is disabled.
    assert!(WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("a", "GET", "/flow/x", ""))
        .runner(false)
        .health(false)
        .build()
        .is_ok());
}

#[test]
fn duplicate_routes_conflict() {
    let err = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("a", "GET", "/items/{id}", ""))
        .workflow(echo("b", "get", "/items/{key}", ""))
        .build()
        .unwrap_err();
    match err {
        RouterError::Binding(BindingError::Conflict {
            method, workflows, ..
        }) => {
            assert_eq!(method, "GET");
            assert_eq!(workflows, ["test/a/1.0.0", "test/b/1.0.0"]);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Same shape, different methods, different param names: Axum can't route it.
    let err = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("a", "GET", "/items/{id}", ""))
        .workflow(echo("b", "PUT", "/items/{key}", ""))
        .build()
        .unwrap_err();
    assert!(matches!(
        err,
        RouterError::Binding(BindingError::Conflict { .. })
    ));

    // A disabled duplicate does not conflict.
    let disabled = workflow(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: b
  version: '1.0.0'
  metadata:
    enabled: false
    http: { path: '/items/{id}', method: GET }
do:
  - a: { set: { ok: true } }
"#,
    );
    assert!(WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("a", "GET", "/items/{id}", ""))
        .workflow(disabled)
        .build()
        .is_ok());

    // Same method + path in different methods is fine.
    assert!(WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("a", "GET", "/items/{id}", ""))
        .workflow(echo("b", "DELETE", "/items/{id}", ""))
        .build()
        .is_ok());
}

#[test]
fn duplicate_workflow_identity() {
    let err = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(echo("a", "GET", "/a", ""))
        .workflow(echo("a", "GET", "/b", ""))
        .build()
        .unwrap_err();
    assert!(matches!(err, RouterError::DuplicateWorkflow(_)));
}
