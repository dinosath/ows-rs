//! `run` tasks as the specification describes them.

#![cfg(unix)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ows::process::TokioProcessRunner;
use ows::Runtime;
use ows_core::{ContainerSpec, ProcessResult, ProcessRunner};
use serde_json::{json, Value};

async fn run(task: &str) -> Result<Value, ows_core::WorkflowError> {
    let runtime = Runtime::builder()
        .with_process(Arc::new(TokioProcessRunner::new().allow_scripts()))
        .with_policy(ows_core::RuntimePolicy {
            allow_file_access: true,
            ..Default::default()
        })
        .build()
        .unwrap();
    let document = format!(
        "document:\n  dsl: '1.0.3'\n  namespace: default\n  name: run\n  version: '1.0.0'\n\
         do:\n  - it:\n      run:\n{task}"
    );
    let definition = ows_dsl::from_yaml(&document).unwrap();
    let workflow = runtime.register_definition(&definition).unwrap();
    runtime.run(workflow, json!({"who": "ada"})).await
}

fn scratch(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("ows-{name}-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

#[tokio::test]
async fn a_shell_command_line_is_read_by_a_shell() {
    let out = run("        shell:\n          command: echo hello\n          arguments: [there]\n")
        .await
        .unwrap();
    assert_eq!(out, "hello there\n");
}

#[tokio::test]
async fn a_process_that_is_not_awaited_still_runs() {
    let marker = scratch("unawaited");
    let out = run(&format!(
        "        shell:\n          command: sleep 0.2; touch {}\n        await: false\n",
        marker.display()
    ))
    .await
    .unwrap();
    // The task passes its input on without waiting.
    assert_eq!(out, json!({"who": "ada"}));
    assert!(!marker.exists());
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(marker.exists(), "the process never ran");
    let _ = std::fs::remove_file(marker);
}

#[tokio::test]
async fn a_script_is_read_from_its_source() {
    let script = scratch("source.sh");
    std::fs::write(&script, "echo from-a-file").unwrap();
    let out = run(&format!(
        "        script:\n          language: sh\n          source:\n            \
         endpoint: file://{}\n",
        script.display()
    ))
    .await
    .unwrap();
    assert_eq!(out, "from-a-file\n");
    let _ = std::fs::remove_file(script);
}

/// Keeps the containers it is asked for instead of running them.
#[derive(Default)]
struct Containers(std::sync::Mutex<Vec<ContainerSpec>>);

#[async_trait::async_trait]
impl ProcessRunner for Containers {
    async fn run_shell(
        &self,
        _: &str,
        _: &[String],
        _: &HashMap<String, String>,
        _: Option<String>,
    ) -> Result<ProcessResult, ows_core::WorkflowError> {
        unimplemented!()
    }

    async fn run_script(
        &self,
        _: &str,
        _: &str,
        _: &[String],
        _: &HashMap<String, String>,
        _: Option<String>,
    ) -> Result<ProcessResult, ows_core::WorkflowError> {
        unimplemented!()
    }

    async fn run_container(
        &self,
        _: &str,
        _: &[String],
        _: &HashMap<String, String>,
        _: Option<String>,
    ) -> Result<ProcessResult, ows_core::WorkflowError> {
        unimplemented!()
    }

    async fn run_container_spec(
        &self,
        spec: &ContainerSpec,
    ) -> Result<ProcessResult, ows_core::WorkflowError> {
        self.0.lock().unwrap().push(spec.clone());
        Ok(ProcessResult {
            code: Some(0),
            stdout: None,
            stderr: None,
        })
    }
}

#[tokio::test]
async fn a_container_lifetime_may_be_worked_out_as_it_runs() {
    let containers = Arc::new(Containers::default());
    let runtime = Runtime::builder()
        .with_process(containers.clone())
        .build()
        .unwrap();
    let definition = ows_dsl::from_yaml(
        "
document: { dsl: '1.0.3', namespace: default, name: box, version: '1.0.0' }
do:
  - it:
      run:
        container:
          image: alpine
          lifetime: { cleanup: eventually, after: '${ .keep }' }
",
    )
    .unwrap();
    let workflow = runtime.register_definition(&definition).unwrap();
    runtime
        .run(workflow, json!({"keep": "PT2M"}))
        .await
        .unwrap();
    assert_eq!(
        containers.0.lock().unwrap()[0].lifetime,
        Some(("eventually".to_string(), Some(Duration::from_secs(120))))
    );
}
