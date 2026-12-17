//! The compiled set of workflows served by one router, plus the shared
//! execution machinery.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use http::HeaderMap;
use ows::dsl_models::WorkflowDefinition;
use ows::ir::CompiledWorkflow;
use ows::Runtime;
use ows_core::WorkflowError;
use serde_json::{json, Value};

use crate::binding::{self, BindingError, BindingRules, HttpEndpointBinding};
use crate::executor::{CancellationSignal, ExecutionRequest, ExecutionTrigger, WorkflowExecutor};
use crate::instances::{InstanceRecord, InstanceStatus, InstanceStore};
use crate::mapping::HeaderPolicy;
use crate::problem::ErrorMapping;

/// A workflow known to the router.
#[derive(Clone)]
pub struct RegisteredWorkflow {
    /// The source definition.
    pub definition: Arc<WorkflowDefinition>,
    /// The compiled workflow registered in the runtime.
    pub compiled: Arc<CompiledWorkflow>,
    /// `document.metadata.enabled`.
    pub enabled: bool,
    /// The custom route, if declared.
    pub binding: Option<HttpEndpointBinding>,
}

impl RegisteredWorkflow {
    /// The workflow namespace.
    pub fn namespace(&self) -> &str {
        &self.definition.document.namespace
    }
    /// The workflow name.
    pub fn name(&self) -> &str {
        &self.definition.document.name
    }
    /// The workflow version.
    pub fn version(&self) -> &str {
        &self.definition.document.version
    }

    /// A summary used by the definitions listing.
    pub fn summary_json(&self) -> Value {
        let doc = &self.definition.document;
        json!({
            "namespace": doc.namespace,
            "name": doc.name,
            "version": doc.version,
            "title": doc.title,
            "summary": doc.summary,
            "enabled": self.enabled,
            "http": self.binding,
        })
    }
}

/// An error raised while building or syncing a router.
#[derive(Debug, Clone, thiserror::Error)]
pub enum RouterError {
    /// A binding is invalid or conflicts with another.
    #[error(transparent)]
    Binding(#[from] BindingError),
    /// A workflow failed to compile.
    #[error("workflow `{workflow}` failed to compile: {detail}")]
    Compile {
        /// The workflow key.
        workflow: String,
        /// The compile error detail.
        detail: String,
    },
    /// The same `namespace/name/version` was supplied twice.
    #[error("workflow `{0}` is defined more than once")]
    DuplicateWorkflow(String),
}

/// The compiled, immutable set of workflows behind one router.
#[derive(Default, Clone)]
pub struct WorkflowSet {
    by_name: BTreeMap<(String, String), Vec<RegisteredWorkflow>>,
}

impl WorkflowSet {
    /// Validates, compiles and registers the definitions.
    pub(crate) fn build(
        runtime: &Runtime,
        definitions: &[WorkflowDefinition],
        rules: &BindingRules,
    ) -> Result<Self, RouterError> {
        // Validate everything before touching the runtime.
        let mut staged = Vec::with_capacity(definitions.len());
        let mut seen = std::collections::HashSet::new();
        for def in definitions {
            let id = binding::id_of(def);
            if !seen.insert(id.key()) {
                return Err(RouterError::DuplicateWorkflow(id.key()));
            }
            let enabled = binding::workflow_enabled(def)?;
            let http = binding::extract_http_binding(def)?;
            if let (true, Some(b)) = (enabled, &http) {
                rules.check(b)?;
            }
            staged.push((def, enabled, http));
        }
        binding::detect_conflicts(
            staged
                .iter()
                .filter(|(_, enabled, _)| *enabled)
                .filter_map(|(_, _, b)| b.as_ref()),
        )?;

        let mut compiled = Vec::with_capacity(staged.len());
        for (def, enabled, http) in staged {
            // Registering also makes the workflow callable from `run: workflow`
            // tasks and resumable via `Runtime::resume`.
            let workflow = runtime
                .register_definition(def)
                .map_err(|e| RouterError::Compile {
                    workflow: binding::id_of(def).key(),
                    detail: e
                        .problem
                        .detail
                        .clone()
                        .unwrap_or_else(|| e.problem.title.clone()),
                })?;
            compiled.push((def, enabled, http, workflow));
        }

        let mut set = WorkflowSet::default();
        for (def, enabled, http, workflow) in compiled {
            let wf = RegisteredWorkflow {
                definition: Arc::new(def.clone()),
                compiled: workflow,
                enabled,
                binding: http,
            };
            set.by_name
                .entry((wf.namespace().to_string(), wf.name().to_string()))
                .or_default()
                .push(wf);
        }
        for versions in set.by_name.values_mut() {
            versions.sort_by(|a, b| compare_versions(a.version(), b.version()));
        }
        Ok(set)
    }

    /// All workflows, ordered by namespace, name and ascending version.
    pub fn iter(&self) -> impl Iterator<Item = &RegisteredWorkflow> {
        self.by_name.values().flatten()
    }

    /// The number of workflows.
    pub fn len(&self) -> usize {
        self.by_name.values().map(Vec::len).sum()
    }

    /// Returns `true` if there are no workflows.
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// Looks up a workflow; `version: None` selects the highest semver.
    pub fn get(
        &self,
        namespace: &str,
        name: &str,
        version: Option<&str>,
    ) -> Option<&RegisteredWorkflow> {
        let versions = self
            .by_name
            .get(&(namespace.to_string(), name.to_string()))?;
        match version {
            Some(v) => versions.iter().find(|w| w.version() == v),
            None => versions.last(),
        }
    }

    /// Like [`WorkflowSet::get`] but, for the latest version, prefers the
    /// highest *enabled* version.
    pub fn get_executable(
        &self,
        namespace: &str,
        name: &str,
        version: Option<&str>,
    ) -> Option<&RegisteredWorkflow> {
        if version.is_some() {
            return self.get(namespace, name, version);
        }
        let versions = self
            .by_name
            .get(&(namespace.to_string(), name.to_string()))?;
        versions
            .iter()
            .rev()
            .find(|w| w.enabled)
            .or_else(|| versions.last())
    }
}

/// Compares versions by semver precedence, falling back to string order.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        (Ok(_), Err(_)) => std::cmp::Ordering::Greater,
        (Err(_), Ok(_)) => std::cmp::Ordering::Less,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// State shared by every router built from one builder (and preserved across
/// dynamic reloads).
pub(crate) struct Shared {
    pub runtime: Runtime,
    pub executor: Arc<dyn WorkflowExecutor>,
    pub instances: Arc<dyn InstanceStore>,
    pub active: Mutex<HashMap<String, CancellationSignal>>,
    pub errors: ErrorMapping,
    pub header_policy: HeaderPolicy,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl Shared {
    /// Starts an execution in the background and records it. The returned
    /// join handle resolves with the result; the execution keeps running if
    /// the handle is dropped (e.g. when a client disconnects).
    pub fn start(
        self: &Arc<Self>,
        workflow: &RegisteredWorkflow,
        input: Value,
        trigger: ExecutionTrigger,
        headers: HeaderMap,
    ) -> (
        String,
        tokio::task::JoinHandle<Result<Value, WorkflowError>>,
    ) {
        let instance_id = uuid::Uuid::new_v4().to_string();
        let cancellation = CancellationSignal::new();
        let mut record = InstanceRecord {
            instance_id: instance_id.clone(),
            namespace: workflow.namespace().to_string(),
            name: workflow.name().to_string(),
            version: workflow.version().to_string(),
            status: InstanceStatus::Running,
            trigger: match trigger {
                ExecutionTrigger::CustomRoute { .. } => "http".into(),
                ExecutionTrigger::Runner => "runner".into(),
            },
            input: input.clone(),
            output: None,
            error: None,
            started_at: now(),
            completed_at: None,
        };
        self.instances.put(record.clone());
        self.active
            .lock()
            .unwrap()
            .insert(instance_id.clone(), cancellation.clone());

        let request = ExecutionRequest {
            instance_id: instance_id.clone(),
            workflow: workflow.compiled.clone(),
            input,
            trigger,
            headers,
            cancellation: cancellation.clone(),
        };
        let shared = self.clone();
        let handle = tokio::spawn(async move {
            let result = shared
                .executor
                .execute(&shared.runtime, request)
                .await
                .map_err(|mut e| {
                    // Correlate the problem response with the instance record.
                    e.execution_id
                        .get_or_insert_with(|| record.instance_id.clone());
                    e
                });
            match &result {
                Ok(output) => {
                    record.status = InstanceStatus::Completed;
                    record.output = Some(output.clone());
                }
                Err(e) => {
                    record.status = if cancellation.is_cancelled()
                        || e.kind == ows_core::ErrorKind::Cancelled
                    {
                        InstanceStatus::Cancelled
                    } else {
                        InstanceStatus::Faulted
                    };
                    record.error = Some(shared.errors.problem(e).0.to_value());
                }
            }
            record.completed_at = Some(now());
            shared.instances.put(record.clone());
            shared.active.lock().unwrap().remove(&record.instance_id);
            result
        });
        (instance_id, handle)
    }

    /// Requests cancellation of a running execution.
    pub fn cancel(&self, instance_id: &str) -> bool {
        match self.active.lock().unwrap().get(instance_id) {
            Some(signal) => {
                signal.cancel();
                true
            }
            None => false,
        }
    }
}

/// Awaits a started execution, flattening join errors.
pub(crate) async fn join(
    handle: tokio::task::JoinHandle<Result<Value, WorkflowError>>,
) -> Result<Value, WorkflowError> {
    match handle.await {
        Ok(r) => r,
        Err(e) => Err(WorkflowError::new(
            ows_core::ErrorKind::Runtime,
            ows_core::ProblemDetails::standard(ows_core::StandardErrorType::Runtime)
                .with_detail(format!("execution task failed: {e}")),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn semver_ordering() {
        assert_eq!(compare_versions("1.10.0", "1.9.0"), Ordering::Greater);
        assert_eq!(compare_versions("1.0.0", "1.0.0-alpha"), Ordering::Greater);
        assert_eq!(compare_versions("1.0.0", "latest"), Ordering::Greater);
    }
}
