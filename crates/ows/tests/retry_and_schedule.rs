//! Retry limits, and durations given by runtime expressions.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ows::service::{FunctionInvoker, FunctionRequest};
use ows::Runtime;
use ows_core::WorkflowError;
use serde_json::{json, Value};

/// Fails a set number of times, then answers; every call after the first can
/// be made to hang.
#[derive(Default)]
struct Flaky {
    calls: AtomicUsize,
    failures: usize,
    hang_after_first: bool,
}

#[async_trait::async_trait]
impl FunctionInvoker for Flaky {
    async fn invoke(&self, _req: FunctionRequest<'_>) -> Result<Value, WorkflowError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.hang_after_first && call > 0 {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        if call < self.failures {
            return Err(WorkflowError::timeout(None));
        }
        Ok(json!(call))
    }
}

/// Runs a `try` around one call with `retry` as its policy, and gives the
/// outcome with the number of calls made.
async fn attempt(flaky: Flaky, retry: &str) -> (Result<Value, WorkflowError>, usize) {
    let flaky = Arc::new(flaky);
    let runtime = Runtime::builder()
        .register_function("flaky", flaky.clone())
        .build()
        .unwrap();
    let source = format!(
        "
document: {{ dsl: '1.0.3', namespace: test, name: retry, version: '0.1.0' }}
do:
  - it:
      try:
        - call: {{ call: flaky }}
      catch:
        retry: {retry}
"
    );
    let workflow = runtime
        .register_definition(&ows_dsl::from_yaml(&source).unwrap())
        .unwrap();
    let input = json!({"wait": "PT0.01S", "tries": {"milliseconds": 20}});
    let output = runtime.run(workflow, input).await;
    let calls = flaky.calls.load(Ordering::SeqCst);
    (output, calls)
}

fn failing(failures: usize) -> Flaky {
    Flaky {
        failures,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_policy_without_a_limit_retries_until_it_succeeds() {
    let (output, calls) = attempt(failing(5), "{ delay: { milliseconds: 1 } }").await;
    assert_eq!(calls, 6);
    assert_eq!(output.unwrap(), json!(5));
}

#[tokio::test]
async fn delays_and_limits_can_be_runtime_expressions() {
    let started = Instant::now();
    let (output, calls) = attempt(
        failing(2),
        "{ delay: '${ $input.wait }', limit: { attempt: { count: 3, duration: '${ .tries }' } }, \
         jitter: { from: '${ $input.wait }', to: { milliseconds: 12 } } }",
    )
    .await;
    assert_eq!(calls, 3);
    assert_eq!(output.unwrap(), json!(2));
    assert!(started.elapsed() >= Duration::from_millis(40));
}

#[tokio::test]
async fn limit_duration_stops_the_retries() {
    let (output, calls) = attempt(
        failing(usize::MAX),
        "{ delay: { milliseconds: 40 }, limit: { duration: '${ \"PT0.1S\" }' } }",
    )
    .await;
    // What was caught is handled once no more time is left to retry.
    assert!(output.is_ok());
    assert!((2..=4).contains(&calls), "{calls} calls");
}

#[tokio::test]
async fn an_attempt_that_takes_too_long_is_cut_off() {
    let started = Instant::now();
    let flaky = Flaky {
        failures: 1,
        hang_after_first: true,
        ..Default::default()
    };
    let (_, calls) = attempt(
        flaky,
        "{ limit: { attempt: { count: 2, duration: { milliseconds: 30 } } } }",
    )
    .await;
    assert_eq!(calls, 3);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn a_schedule_interval_can_be_a_runtime_expression() {
    let start = |interval: &str| {
        let runtime = Runtime::new();
        let source = format!(
            "
document: {{ dsl: '1.0.3', namespace: test, name: often, version: '0.1.0' }}
schedule: {{ every: '{interval}' }}
do:
  - it: {{ set: {{ ran: true }} }}
"
        );
        runtime
            .register_definition(&ows_dsl::from_yaml(&source).unwrap())
            .unwrap();
        async move { runtime.start_schedules().await }
    };

    let schedules = start("${ \"PT0.01S\" }").await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(schedules.triggered() >= 2);
    schedules.cancel();

    for bad in ["${ \"soon\" }", "${ {seconds: 0} }"] {
        assert!(start(bad).await.is_err(), "{bad}");
    }
}

#[tokio::test]
async fn the_workflow_timeout_may_be_worked_out_from_the_input() {
    let runtime = Runtime::builder().build().unwrap();
    let definition = ows_dsl::from_yaml(
        "
document: { dsl: '1.0.3', namespace: test, name: limited, version: '0.1.0' }
timeout: { after: '${ .limit }' }
do:
  - pause: { wait: { milliseconds: 100 } }
  - done: { set: { done: true } }
",
    )
    .unwrap();
    let workflow = runtime.register_definition(&definition).unwrap();

    let out = runtime
        .run(workflow.clone(), json!({"limit": "PT5S"}))
        .await;
    assert_eq!(out.unwrap(), json!({"done": true}));

    let error = runtime
        .run(workflow.clone(), json!({"limit": {"milliseconds": 10}}))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ows_core::ErrorKind::Timeout);

    let error = runtime
        .run(workflow, json!({"limit": "soon"}))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ows_core::ErrorKind::Expression);
}
