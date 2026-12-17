//! The pluggable workflow executor hook.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use http::HeaderMap;
use ows::ir::CompiledWorkflow;
use ows::Runtime;
use ows_core::WorkflowError;
use serde_json::Value;
use tokio::sync::Notify;

/// How an execution was triggered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionTrigger {
    /// A custom route from `document.metadata.http`.
    CustomRoute {
        /// The HTTP method.
        method: String,
        /// The route path template.
        path: String,
    },
    /// The generic `/flow/exec/...` runner API.
    Runner,
}

/// A cooperative cancellation signal for an execution.
#[derive(Debug, Clone, Default)]
pub struct CancellationSignal {
    inner: Arc<(AtomicBool, Notify)>,
}

impl CancellationSignal {
    /// Creates a new, un-cancelled signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation.
    pub fn cancel(&self) {
        self.inner.0.store(true, Ordering::SeqCst);
        self.inner.1.notify_waiters();
    }

    /// Returns `true` once cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.inner.0.load(Ordering::SeqCst)
    }

    /// Resolves when cancellation is requested.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.inner.1.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// Everything an executor needs to run one workflow execution.
pub struct ExecutionRequest {
    /// The instance id handed out to the client (also used as the runtime
    /// execution id).
    pub instance_id: String,
    /// The compiled workflow.
    pub workflow: Arc<CompiledWorkflow>,
    /// The workflow input.
    pub input: Value,
    /// How the execution was triggered.
    pub trigger: ExecutionTrigger,
    /// The inbound request headers (unfiltered; useful for tenant / auth
    /// context). Empty for executions not tied to a request.
    pub headers: HeaderMap,
    /// Signalled when a client cancels the execution.
    pub cancellation: CancellationSignal,
}

/// Executes workflows on behalf of the HTTP layer.
///
/// Implement this to intercept executions, e.g. to log them to a database,
/// attach tenant context, or rewrite inputs/outputs. Delegate to
/// [`RuntimeExecutor`] for the actual run.
#[async_trait::async_trait]
pub trait WorkflowExecutor: Send + Sync + 'static {
    /// Runs the workflow to completion and returns its output.
    async fn execute(
        &self,
        runtime: &Runtime,
        request: ExecutionRequest,
    ) -> Result<Value, WorkflowError>;
}

/// The default executor: runs the workflow on the [`Runtime`] and honors
/// cancellation.
#[derive(Debug, Clone, Copy, Default)]
pub struct RuntimeExecutor;

#[async_trait::async_trait]
impl WorkflowExecutor for RuntimeExecutor {
    async fn execute(
        &self,
        runtime: &Runtime,
        request: ExecutionRequest,
    ) -> Result<Value, WorkflowError> {
        let handle = runtime
            .execute_with_id(request.workflow, request.input, request.instance_id.clone())
            .await?;
        let canceller = handle.canceller();
        let cancellation = request.cancellation.clone();
        tokio::select! {
            result = handle.wait() => result,
            _ = cancellation.cancelled() => {
                canceller.cancel();
                Err(WorkflowError::cancelled().with_execution(request.instance_id))
            }
        }
    }
}

#[async_trait::async_trait]
impl<F, Fut> WorkflowExecutor for F
where
    F: Fn(Runtime, ExecutionRequest) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<Value, WorkflowError>> + Send + 'static,
{
    async fn execute(
        &self,
        runtime: &Runtime,
        request: ExecutionRequest,
    ) -> Result<Value, WorkflowError> {
        (self)(runtime.clone(), request).await
    }
}
