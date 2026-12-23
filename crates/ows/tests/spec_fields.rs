//! Parts of the specification the SDK's models used to drop or reject, and the
//! ways of naming a function.

#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use ows::process::TokioProcessRunner;
use ows::Runtime;
use ows_core::{EventMessage, EventPublisher, RuntimePolicy};
use ows_events::InMemoryBroker;
use serde_json::{json, Value};

/// Lets a workflow read the files these tests write.
fn policy() -> RuntimePolicy {
    RuntimePolicy {
        allow_file_access: true,
        ..Default::default()
    }
}

fn runtime() -> Runtime {
    Runtime::builder()
        .with_policy(policy())
        .with_process(Arc::new(TokioProcessRunner::new().allow_scripts()))
        .with_secrets([("key", "raw-key")])
        .build()
        .unwrap()
}

fn document(rest: &str) -> String {
    format!(
        "document:\n  dsl: '1.0.3'\n  namespace: default\n  name: spec\n  version: '1.0.0'\n{rest}"
    )
}

async fn run(rest: &str) -> Result<Value, ows_core::WorkflowError> {
    let runtime = runtime();
    let definition = ows_dsl::from_yaml(&document(rest)).unwrap();
    let workflow = runtime.register_definition(&definition)?;
    runtime.run(workflow, json!({"who": "ada"})).await
}

/// A directory of this test's own, with `files` in it.
fn directory(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("ows-spec-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    root
}

#[tokio::test]
async fn run_returns_what_it_is_asked_for() {
    let task = |wanted: &str| {
        format!(
            "do:\n  - it:\n      run:\n        shell:\n          \
             command: echo out; echo err 1>&2; exit 0\n        return: {wanted}\n"
        )
    };
    assert_eq!(run(&task("stdout")).await.unwrap(), "out\n");
    assert_eq!(run(&task("stderr")).await.unwrap(), "err\n");
    assert_eq!(run(&task("code")).await.unwrap(), 0);
    assert_eq!(
        run(&task("all")).await.unwrap(),
        json!({"code": 0, "stdout": "out\n", "stderr": "err\n"})
    );
    assert_eq!(run(&task("none")).await.unwrap(), Value::Null);
    assert!(run(&task("everything")).await.is_err());
}

#[tokio::test]
async fn a_shell_command_takes_stdin_and_a_directory() {
    let root = directory("shell", &[("here", "")]);
    let out = run(&format!(
        "do:\n  - it:\n      run:\n        shell:\n          command: cat; ls\n          \
         stdin: ${{ .who }}\n          directory: {}\n",
        root.display()
    ))
    .await
    .unwrap();
    assert_eq!(out, "adahere\n");
}

#[tokio::test]
async fn named_script_arguments_are_variables() {
    let out = run(
        "do:\n  - it:\n      run:\n        script:\n          language: sh\n          \
         code: echo \"$greeting $name\"\n          arguments:\n            \
         greeting: \"it's\"\n            name: ${ .who }\n",
    )
    .await
    .unwrap();
    assert_eq!(out, "it's ada\n");
}

#[tokio::test]
async fn catch_then_redirects_the_flow() {
    let out = run("do:
  - attempt:
      try:
        - fail:
            raise:
              error: { type: https://example.com/e, status: 400 }
      catch:
        then: recover
  - skipped:
      set: { reached: skipped }
      then: end
  - recover:
      set: { reached: recover }
")
    .await
    .unwrap();
    assert_eq!(out, json!({"reached": "recover"}));
}

#[tokio::test]
async fn an_error_needs_no_title() {
    let error = run(
        "use:\n  errors:\n    nope: { type: https://example.com/e, status: 418 }\n\
         do:\n  - it:\n      raise:\n        error: nope\n",
    )
    .await
    .unwrap_err();
    assert_eq!(error.problem.status, 418);
}

#[tokio::test]
async fn durations_may_be_iso_8601_or_expressions() {
    let started = Instant::now();
    run("do:\n  - fixed:\n      wait: PT0.1S\n  - computed:\n      \
         wait: '${ {milliseconds: 100} }'\n")
    .await
    .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(200));

    let error = run(
        "do:\n  - slow:\n      timeout:\n        after: '${ \"PT0.05S\" }'\n      \
         wait: PT5S\n",
    )
    .await
    .unwrap_err();
    assert!(error.problem.type_.ends_with("/timeout"), "{error}");

    let started = Instant::now();
    let out = run("do:
  - attempt:
      try:
        - fail:
            raise:
              error: { type: https://example.com/e, status: 500 }
      catch:
        retry:
          delay: PT0.05S
          limit: { attempt: { count: 2 }, duration: PT5S }
          jitter: { from: PT0S, to: PT0.001S }
        do:
          - done: { set: { done: true } }
")
    .await
    .unwrap();
    assert_eq!(out, json!({"done": true}));
    assert!(started.elapsed() >= Duration::from_millis(100));
}

/// What a workflow scheduled on `test` events receives.
async fn scheduled(read: &str) -> Value {
    let broker = Arc::new(InMemoryBroker::new());
    let marker = std::env::temp_dir().join(format!("ows-read-{read}-{}", std::process::id()));
    let _ = std::fs::remove_file(&marker);
    let runtime = Runtime::builder()
        .with_process(Arc::new(TokioProcessRunner::new().allow_scripts()))
        .with_event_consumer(broker.clone())
        .build()
        .unwrap();
    let read_line = match read {
        "default" => String::new(),
        read => format!("  read: {read}\n"),
    };
    let definition = ows_dsl::from_yaml(&document(&format!(
        "schedule:\n  on:\n    one:\n      with: {{ type: test }}\n{read_line}do:\n  - it:\n      \
         run:\n        shell:\n          command: cat > {}\n          stdin: ${{ . }}\n",
        marker.display()
    )))
    .unwrap();
    runtime.register_definition(&definition).unwrap();
    let set = runtime.start_schedules().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    broker
        .publish(&EventMessage::new("1", "src", "test").with_data(json!({"n": 1})))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    set.cancel();
    let text = std::fs::read_to_string(&marker).unwrap();
    let _ = std::fs::remove_file(marker);
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn schedule_read_chooses_what_an_event_becomes() {
    assert_eq!(scheduled("default").await, json!([{"n": 1}]));
    let envelope = scheduled("envelope").await;
    assert_eq!(envelope[0]["type"], "test");
    assert_eq!(envelope[0]["data"], json!({"n": 1}));

    let error = run("schedule:\n  every: PT1H\n  read: data\ndo:\n  - it: { set: { a: 1 } }\n")
        .await
        .unwrap_err();
    assert!(error
        .problem
        .detail
        .unwrap_or_default()
        .contains("needs `on`"));
}

const GREET: &str = "input:
  schema:
    document:
      type: object
      required: [name]
run:
  script:
    language: sh
    code: echo \"hello $name\"
    arguments:
      name: ${ .name }
";

#[tokio::test]
async fn a_function_is_called_by_its_address() {
    let root = directory("url", &[("greet.yaml", GREET)]);
    let call = format!(
        "do:\n  - it:\n      call: file://{}/greet.yaml\n      with: {{ name: '${{ .who }}' }}\n",
        root.display()
    );
    assert_eq!(run(&call).await.unwrap(), "hello ada\n");
    // The function's own input schema applies.
    let call = format!(
        "do:\n  - it:\n      call: file://{}/greet.yaml\n",
        root.display()
    );
    assert!(run(&call).await.is_err());
}

#[tokio::test]
async fn a_function_is_called_from_a_catalog() {
    let root = directory("catalog", &[("functions/greet/1.0.0/function.yaml", GREET)]);
    let out = run(&format!(
        "use:\n  catalogs:\n    shared:\n      endpoint: file://{}\ndo:\n  - it:\n      \
         call: greet:1.0.0@shared\n      with: {{ name: grace }}\n",
        root.display()
    ))
    .await
    .unwrap();
    assert_eq!(out, "hello grace\n");

    let error = run("do:\n  - it:\n      call: greet:1.0.0@nowhere\n")
        .await
        .unwrap_err();
    assert!(error
        .problem
        .detail
        .unwrap_or_default()
        .contains("not declared"));
}

#[tokio::test]
async fn a_declared_function_may_be_any_task() {
    let out = run(
        "use:\n  functions:\n    double:\n      set: { n: '${ .n * 2 }' }\n\
         do:\n  - it:\n      call: double\n      with: { n: 4 }\n",
    )
    .await
    .unwrap();
    assert_eq!(out, json!({"n": 8}));

    let error = run("use:\n  functions:\n    again:\n      call: again\n\
         do:\n  - it:\n      call: again\n")
    .await;
    // A call that names no transport and nothing declared elsewhere is refused.
    assert!(error.is_err());
}

#[tokio::test]
async fn a_fetched_function_does_not_see_the_workflows_secrets() {
    let root = directory(
        "isolated",
        &[("peek.yaml", "set:\n  seen: ${ $secrets.key }\n")],
    );
    let out = run(&format!(
        "use:\n  secrets: [key]\ndo:\n  - it:\n      call: file://{}/peek.yaml\n",
        root.display()
    ))
    .await;
    match out {
        Ok(value) => assert_eq!(value["seen"], Value::Null, "{value}"),
        Err(error) => assert!(!error.to_string().contains("raw-key")),
    }
}

#[tokio::test]
async fn a_function_catalog_is_not_imported_as_a_document() {
    let root = directory(
        "resolved",
        &[("functions/greet/1.0.0/function.yaml", GREET)],
    );
    let runtime = Runtime::builder()
        .with_policy(policy())
        .with_process(Arc::new(TokioProcessRunner::new().allow_scripts()))
        .with_catalog_resolver(Arc::new(ows::catalog::FileCatalogResolver))
        .build()
        .unwrap();
    let definition = ows_dsl::from_yaml(&document(&format!(
        "use:\n  catalogs:\n    shared:\n      endpoint: file://{}\ndo:\n  - it:\n      \
         call: greet:1.0.0@shared\n      with: {{ name: grace }}\n",
        root.display()
    )))
    .unwrap();
    let workflow = runtime
        .register_definition_resolved(&definition)
        .await
        .unwrap();
    assert_eq!(
        runtime.run(workflow, json!({})).await.unwrap(),
        "hello grace\n"
    );
}

#[tokio::test]
async fn files_are_only_read_when_allowed() {
    let root = directory("denied", &[("greet.yaml", GREET)]);
    let runtime = Runtime::builder()
        .with_process(Arc::new(TokioProcessRunner::new().allow_scripts()))
        .build()
        .unwrap();
    let definition = ows_dsl::from_yaml(&document(&format!(
        "do:\n  - it:\n      call: file://{}/greet.yaml\n",
        root.display()
    )))
    .unwrap();
    let workflow = runtime.register_definition(&definition).unwrap();
    let error = runtime.run(workflow, json!({})).await.unwrap_err();
    assert_eq!(error.kind, ows_core::ErrorKind::Policy);
}

#[tokio::test]
async fn a_sub_workflow_version_defaults_to_the_latest() {
    let runtime = runtime();
    for version in ["1.0.0", "1.10.0", "1.2.0"] {
        let definition = ows_dsl::from_yaml(&format!(
            "document:\n  dsl: '1.0.3'\n  namespace: default\n  name: child\n  \
             version: '{version}'\ndo:\n  - it: {{ set: {{ version: '{version}' }} }}\n"
        ))
        .unwrap();
        runtime.register_definition(&definition).unwrap();
    }
    let parent = ows_dsl::from_yaml(&document(
        "do:\n  - it:\n      run:\n        workflow: { namespace: default, name: child }\n",
    ))
    .unwrap();
    let workflow = runtime.register_definition(&parent).unwrap();
    assert_eq!(
        runtime.run(workflow, json!({})).await.unwrap(),
        json!({"version": "1.10.0"})
    );
}

#[tokio::test]
async fn functions_come_from_the_runtimes_default_catalog() {
    let root = directory(
        "default-catalog",
        &[(
            "functions/hello/1.0.0/function.yaml",
            "set:\n  greeting: '${ \"hello \" + .name }'\n",
        )],
    );
    let call = "do:\n  - it:\n      call: hello:1.0.0@default\n      with: { name: '${ .who }' }\n";
    let definition = ows_dsl::from_yaml(&document(call)).unwrap();

    // The embedder's own catalog needs no leave to read files.
    let runtime = Runtime::builder()
        .with_default_catalog(format!("file://{}", root.display()))
        .build()
        .unwrap();
    let workflow = runtime.register_definition(&definition).unwrap();
    let output = runtime.run(workflow, json!({"who": "ada"})).await.unwrap();
    assert_eq!(output, json!({"greeting": "hello ada"}));

    // Without one there is nowhere to look.
    assert!(run(call).await.is_err());

    // A workflow's own `default` catalog takes its place, and reading that
    // one does need leave.
    let own = format!(
        "use:\n  catalogs:\n    default: {{ endpoint: 'file://{}' }}\n{call}",
        root.display()
    );
    let runtime = Runtime::builder()
        .with_default_catalog("file:///nowhere")
        .build()
        .unwrap();
    let workflow = runtime
        .register_definition(&ows_dsl::from_yaml(&document(&own)).unwrap())
        .unwrap();
    let denied = runtime.run(workflow, json!({"who": "ada"})).await;
    assert!(format!("{:?}", denied.unwrap_err()).contains("allow_file_access"));
}

/// The models are large and tasks nest, so an unoptimized build once ran out
/// of a 2 MB stack at a handful of levels.
#[test]
fn deeply_nested_tasks_parse_and_run_on_a_small_stack() {
    let mut task = "{ set: { done: true } }".to_string();
    for level in 0..14 {
        task = format!("{{ do: [ {{ n{level}: {task} }} ] }}");
    }
    let source = document(&format!("do:\n  - top: {task}\n"));
    let output = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let runtime = Runtime::new();
                    let definition = ows_dsl::from_yaml(&source).unwrap();
                    let workflow = runtime.register_definition(&definition).unwrap();
                    runtime.run(workflow, json!({})).await.unwrap()
                })
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(output, json!({"done": true}));
}
