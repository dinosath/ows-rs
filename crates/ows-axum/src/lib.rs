#![doc = include_str!("../README.md")]
#![allow(clippy::result_large_err)]

pub mod binding;
pub mod dynamic;
pub mod executor;
pub mod instances;
pub mod loader;
mod mapping;
pub mod openapi;
pub mod problem;
pub mod registry;
pub mod router;

pub use binding::{
    extract_http_binding, workflow_enabled, BindingError, BindingRules, HttpEndpointBinding,
    DEFAULT_MAX_BODY_BYTES,
};
pub use dynamic::{DynamicWorkflowRouter, SyncReport};
pub use executor::{
    CancellationSignal, ExecutionRequest, ExecutionTrigger, RuntimeExecutor, WorkflowExecutor,
};
pub use instances::{
    InMemoryInstanceStore, InstanceFilter, InstanceRecord, InstanceStatus, InstanceStore,
};
pub use loader::{LoadReport, LoadedWorkflow, WatchHandle, WorkflowDirectoryLoader};
pub use mapping::HeaderPolicy;
pub use openapi::{generate_openapi, OpenApiInfo};
pub use problem::{ErrorMapping, Problem, WorkflowErrorResponse, PROBLEM_JSON};
pub use registry::{RegisteredWorkflow, RouterError, WorkflowSet};
pub use router::WorkflowRouterBuilder;
