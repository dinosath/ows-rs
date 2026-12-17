//! Hot reload via `DynamicWorkflowRouter` and the directory loader/watcher.

mod common;

use std::time::Duration;

use common::{call, echo, get, workflow};
use http::{Method, StatusCode};
use ows_axum::{RouterError, WorkflowDirectoryLoader, WorkflowRouterBuilder};

fn disabled(name: &str, path: &str) -> ows::dsl_models::WorkflowDefinition {
    workflow(&format!(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: {name}
  version: '1.0.0'
  metadata:
    enabled: false
    http: {{ path: '{path}', method: GET }}
do:
  - a: {{ set: {{ ok: true }} }}
"#
    ))
}

#[tokio::test]
async fn atomic_hot_reload() {
    let dynamic = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .build_dynamic()
        .unwrap();
    let app = dynamic.router();
    assert_eq!(get(&app, "/a").await.status, StatusCode::NOT_FOUND);

    // Add a route.
    let report = dynamic.sync([echo("a", "GET", "/a", "")]).unwrap();
    assert_eq!((report.workflows, report.routes), (1, 1));
    assert_eq!(get(&app, "/a").await.status, StatusCode::OK);

    // Move it: old path 404, new path 200.
    dynamic.sync([echo("a", "GET", "/b", "")]).unwrap();
    assert_eq!(get(&app, "/a").await.status, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/b").await.status, StatusCode::OK);

    // Disable it.
    dynamic.sync([disabled("a", "/b")]).unwrap();
    assert_eq!(get(&app, "/b").await.status, StatusCode::NOT_FOUND);
    assert_eq!(dynamic.workflows().len(), 1);

    // A conflicting sync fails and keeps the previous routes.
    dynamic.sync([echo("a", "GET", "/b", "")]).unwrap();
    let err = dynamic
        .sync([echo("a", "GET", "/c", ""), echo("b", "GET", "/c", "")])
        .unwrap_err();
    assert!(matches!(err, RouterError::Binding(_)));
    assert_eq!(get(&app, "/b").await.status, StatusCode::OK);
    assert_eq!(get(&app, "/c").await.status, StatusCode::NOT_FOUND);

    // The runner sees the current set too, and records survive reloads.
    let r = call(&app, Method::POST, "/flow/exec/test/a?wait=true", None).await;
    assert_eq!(r.status, StatusCode::OK);
    dynamic.sync([echo("z", "GET", "/z", "")]).unwrap();
    let r = get(&app, "/flow/instances/test/a").await;
    assert_eq!(r.json().as_array().unwrap().len(), 4);
    let r = call(&app, Method::POST, "/flow/exec/test/a?wait=true", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn in_flight_requests_survive_a_swap() {
    let slow = workflow(
        r#"
document:
  dsl: '1.0.0'
  namespace: test
  name: slow
  version: '1.0.0'
  metadata:
    http: { path: /slow, method: GET }
do:
  - wait: { wait: { milliseconds: 200 } }
  - done: { set: { done: true } }
"#,
    );
    let dynamic = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflow(slow)
        .build_dynamic()
        .unwrap();
    let app = dynamic.router();
    let in_flight = tokio::spawn({
        let app = app.clone();
        async move { get(&app, "/slow").await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    dynamic.sync(Vec::new()).unwrap();
    let r = in_flight.await.unwrap();
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["done"], true);
    assert_eq!(get(&app, "/slow").await.status, StatusCode::NOT_FOUND);
}

fn yaml(name: &str, path: &str) -> String {
    format!(
        r#"document:
  dsl: '1.0.0'
  namespace: test
  name: {name}
  version: '1.0.0'
  metadata:
    http: {{ path: '{path}', method: GET }}
do:
  - a: {{ set: {{ name: {name} }} }}
"#
    )
}

#[test]
fn loader_recurses_and_skips_malformed_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("nested/deeper")).unwrap();
    std::fs::write(root.join("a.yaml"), yaml("a", "/a")).unwrap();
    std::fs::write(root.join("nested/b.yml"), yaml("b", "/b")).unwrap();
    let json = serde_json::to_string(
        &serde_yaml::from_str::<serde_json::Value>(&yaml("c", "/c")).unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("nested/deeper/c.json"), json).unwrap();
    std::fs::write(root.join("nested/broken.yaml"), "document: [unterminated").unwrap();
    std::fs::write(root.join("README.md"), "# not a workflow").unwrap();
    std::fs::write(root.join(".hidden.yaml"), yaml("h", "/h")).unwrap();

    let report = WorkflowDirectoryLoader::new(root).load();
    let mut names: Vec<_> = report
        .workflows
        .iter()
        .map(|w| w.definition.document.name.clone())
        .collect();
    names.sort();
    assert_eq!(names, ["a", "b", "c"]);
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].0.ends_with("broken.yaml"));
}

#[cfg(unix)]
#[test]
fn loader_symlinks() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(
        outside.path().join("linked.yaml"),
        yaml("linked", "/linked"),
    )
    .unwrap();
    std::fs::create_dir(outside.path().join("subdir")).unwrap();
    std::fs::write(outside.path().join("subdir/sub.yaml"), yaml("sub", "/sub")).unwrap();

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("real.yaml"), yaml("real", "/real")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("linked.yaml"),
        dir.path().join("linked.yaml"),
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.path().join("subdir"), dir.path().join("subdir")).unwrap();

    let names = |follow: bool| {
        let mut n: Vec<_> = WorkflowDirectoryLoader::new(dir.path())
            .follow_symlinks(follow)
            .load()
            .workflows
            .into_iter()
            .map(|w| w.definition.document.name)
            .collect();
        n.sort();
        n
    };
    assert_eq!(names(false), ["real"]);
    assert_eq!(names(true), ["linked", "real", "sub"]);
}

#[tokio::test]
async fn watcher_reloads_on_change() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.yaml"), yaml("a", "/a")).unwrap();

    let loader = WorkflowDirectoryLoader::new(dir.path()).watch_interval(Duration::from_millis(20));
    let dynamic = WorkflowRouterBuilder::from_runtime(ows::Runtime::new())
        .workflows(loader.load().definitions())
        .build_dynamic()
        .unwrap();
    let app = dynamic.router();
    let _watch = loader.clone().watch(dynamic.clone());
    assert_eq!(get(&app, "/a").await.status, StatusCode::OK);

    async fn eventually(app: &axum::Router, path: &str, status: StatusCode) {
        for _ in 0..200 {
            if get(app, path).await.status == status {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{path} never returned {status}");
    }

    // New file.
    std::fs::write(dir.path().join("b.yaml"), yaml("b", "/b")).unwrap();
    eventually(&app, "/b", StatusCode::OK).await;

    // A malformed file is skipped without dropping the others.
    std::fs::write(dir.path().join("broken.yaml"), "document: [").unwrap();
    std::fs::write(dir.path().join("c.yaml"), yaml("c", "/c")).unwrap();
    eventually(&app, "/c", StatusCode::OK).await;
    assert_eq!(get(&app, "/a").await.status, StatusCode::OK);

    // A conflicting file is rejected and the previous routes stay active.
    std::fs::write(dir.path().join("dup.yaml"), yaml("dup", "/a")).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(get(&app, "/a").await.json()["name"], "a");
    std::fs::remove_file(dir.path().join("dup.yaml")).unwrap();

    // Removal.
    std::fs::remove_file(dir.path().join("b.yaml")).unwrap();
    eventually(&app, "/b", StatusCode::NOT_FOUND).await;
    assert_eq!(get(&app, "/a").await.status, StatusCode::OK);
}
