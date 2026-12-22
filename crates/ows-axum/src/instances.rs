//! Records of executions started through the HTTP layer.
//!
//! `ows_core::ExecutionStore` persists engine checkpoints but has no listing
//! API, so the HTTP layer keeps its own [`InstanceStore`] of executions it
//! started. The instance id equals the runtime execution id, so records can be
//! correlated with the configured `ExecutionStore`.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The status of an execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceStatus {
    /// The execution is running.
    Running,
    /// The execution completed successfully.
    Completed,
    /// The execution failed.
    Faulted,
    /// The execution was cancelled.
    Cancelled,
}

impl InstanceStatus {
    /// Returns `true` for terminal statuses.
    pub fn is_terminal(self) -> bool {
        !matches!(self, InstanceStatus::Running)
    }

    /// The lowercase string form.
    pub fn as_str(self) -> &'static str {
        match self {
            InstanceStatus::Running => "running",
            InstanceStatus::Completed => "completed",
            InstanceStatus::Faulted => "faulted",
            InstanceStatus::Cancelled => "cancelled",
        }
    }
}

/// A recorded execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceRecord {
    /// The instance (execution) id.
    pub instance_id: String,
    /// The workflow namespace.
    pub namespace: String,
    /// The workflow name.
    pub name: String,
    /// The workflow version.
    pub version: String,
    /// The current status.
    pub status: InstanceStatus,
    /// `"http"` for custom routes, `"runner"` for the generic API.
    pub trigger: String,
    /// The workflow input.
    pub input: Value,
    /// The workflow output, once completed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    /// The problem details, if faulted or cancelled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    /// RFC 3339 start time.
    pub started_at: String,
    /// RFC 3339 end time, once terminal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

/// Filters for [`InstanceStore::list`].
#[derive(Debug, Clone, Default, Deserialize)]
pub struct InstanceFilter {
    /// Only this namespace.
    pub namespace: Option<String>,
    /// Only this workflow name.
    pub name: Option<String>,
    /// Only this version.
    pub version: Option<String>,
    /// Only this status.
    pub status: Option<InstanceStatus>,
}

impl InstanceFilter {
    /// Returns `true` if the record matches.
    pub fn matches(&self, r: &InstanceRecord) -> bool {
        self.namespace.as_ref().is_none_or(|v| *v == r.namespace)
            && self.name.as_ref().is_none_or(|v| *v == r.name)
            && self.version.as_ref().is_none_or(|v| *v == r.version)
            && self.status.is_none_or(|v| v == r.status)
    }
}

/// Stores execution records. Implement it to persist records in a database.
pub trait InstanceStore: Send + Sync + 'static {
    /// Inserts or replaces a record.
    fn put(&self, record: InstanceRecord);
    /// Loads a record.
    fn get(&self, instance_id: &str) -> Option<InstanceRecord>;
    /// Lists records matching the filter, oldest first.
    fn list(&self, filter: &InstanceFilter) -> Vec<InstanceRecord>;
}

/// An in-memory, bounded [`InstanceStore`]. When full, the oldest terminal
/// records are evicted first.
#[derive(Debug)]
pub struct InMemoryInstanceStore {
    capacity: usize,
    inner: Mutex<(HashMap<String, InstanceRecord>, VecDeque<String>)>,
}

impl Default for InMemoryInstanceStore {
    fn default() -> Self {
        Self::with_capacity(10_000)
    }
}

impl InMemoryInstanceStore {
    /// Creates a store that keeps at most `capacity` records.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            inner: Mutex::new((HashMap::new(), VecDeque::new())),
        }
    }
}

impl InstanceStore for InMemoryInstanceStore {
    fn put(&self, record: InstanceRecord) {
        let mut guard = self.inner.lock().unwrap();
        let (records, order) = &mut *guard;
        if !records.contains_key(&record.instance_id) {
            order.push_back(record.instance_id.clone());
        }
        records.insert(record.instance_id.clone(), record);
        while records.len() > self.capacity {
            let victim = order
                .iter()
                .position(|id| records.get(id).is_some_and(|r| r.status.is_terminal()))
                .unwrap_or(0);
            if let Some(id) = order.remove(victim) {
                records.remove(&id);
            }
        }
    }

    fn get(&self, instance_id: &str) -> Option<InstanceRecord> {
        self.inner.lock().unwrap().0.get(instance_id).cloned()
    }

    fn list(&self, filter: &InstanceFilter) -> Vec<InstanceRecord> {
        let guard = self.inner.lock().unwrap();
        let (records, order) = &*guard;
        order
            .iter()
            .filter_map(|id| records.get(id))
            .filter(|r| filter.matches(r))
            .cloned()
            .collect()
    }
}
