//! # ows
//!
//! The execution engine for the Open Workflow Specification. This crate is
//! library-first: it loads OWS definitions (via `ows-dsl` on top of the
//! official SDK), validates, compiles to an executable IR, and executes
//! workflows asynchronously with support for expressions, tasks, events,
//! scheduling, retries, timeouts, cancellation and observability.
//!
//! The execution engine is independent of HTTP frameworks, databases, message
//! brokers and cloud providers; those are adapters behind the core traits.
#![allow(clippy::result_large_err)]

#[cfg(feature = "http")]
mod auth;
#[cfg(feature = "http")]
mod calls;
pub mod catalog;
pub mod compile;
pub mod engine;
pub mod error;
#[cfg(feature = "grpc-native")]
pub mod grpc;
pub mod ir;
mod language;
pub mod observer;
mod platform;
pub mod process;
pub mod runtime;
pub mod schedule;
pub mod service;
pub mod tasks;

pub use ows_dsl::workflow_id;
pub use ows_dsl::Workflow;
pub use ows_dsl::WorkflowId;
#[cfg(not(target_family = "wasm"))]
pub use process::TokioProcessRunner;
pub use runtime::{ExecutionCanceller, ExecutionHandle, Runtime, RuntimeBuilder, WorkflowInput};
pub use schedule::ScheduleSet;

/// Re-exports of the official SDK models, used throughout the runtime.
pub mod dsl_models {
    pub use serverless_workflow_core::models::authentication::*;
    pub use serverless_workflow_core::models::catalog::*;
    pub use serverless_workflow_core::models::duration::*;
    pub use serverless_workflow_core::models::error::*;
    pub use serverless_workflow_core::models::event::*;
    pub use serverless_workflow_core::models::extension::*;
    pub use serverless_workflow_core::models::input::*;
    pub use serverless_workflow_core::models::map::*;
    pub use serverless_workflow_core::models::output::*;
    pub use serverless_workflow_core::models::resource::*;
    pub use serverless_workflow_core::models::retry::*;
    pub use serverless_workflow_core::models::schema::*;
    pub use serverless_workflow_core::models::task::*;
    pub use serverless_workflow_core::models::timeout::*;
    pub use serverless_workflow_core::models::workflow::*;
}
