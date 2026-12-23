//! Being told about tasks as they run, such as to show an execution trace.

use ows_core::WorkflowError;
use serde_json::Value;

/// A task as it starts.
#[derive(Debug, Clone, Copy)]
pub struct TaskStart<'a> {
    /// Told apart from every other task run by this runtime.
    pub id: u64,
    /// The task's name.
    pub name: &'a str,
    /// Where the task is in its workflow.
    pub reference: &'a str,
    /// The task's raw input.
    pub input: &'a Value,
}

/// Told about every task, those nested in other tasks included. A task that is
/// cancelled may start without finishing.
pub trait TaskObserver: Send + Sync {
    /// A task is about to run.
    fn task_started(&self, task: TaskStart<'_>);

    /// The task with this `id` has ended.
    fn task_finished(&self, id: u64, output: Result<&Value, &WorkflowError>);
}
