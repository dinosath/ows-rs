//! Shared pieces of the authors CRUD example: an in-memory `authors.store`
//! function and the five workflow definitions.
//!
//! This module is used both by the runnable example (`main.rs`) and by the
//! crate's integration tests (`tests/authors_crud.rs`).

#![allow(dead_code, clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ows::dsl_models::WorkflowDefinition;
use ows::service::{FunctionInvoker, FunctionRequest};
use ows_core::{ErrorKind, ProblemDetails, WorkflowError};
use serde_json::{json, Map, Value};

/// The name the store is registered under (`call: authors.store`).
pub const STORE_FUNCTION: &str = "authors.store";

/// The five workflow definitions, as YAML sources.
pub const WORKFLOWS: &[(&str, &str)] = &[
    (
        "authors-create.yaml",
        include_str!("workflows/authors-create.yaml"),
    ),
    (
        "authors-list.yaml",
        include_str!("workflows/authors-list.yaml"),
    ),
    (
        "authors-read.yaml",
        include_str!("workflows/authors-read.yaml"),
    ),
    (
        "authors-update.yaml",
        include_str!("workflows/authors-update.yaml"),
    ),
    (
        "authors-delete.yaml",
        include_str!("workflows/authors-delete.yaml"),
    ),
];

/// Parses the five workflow definitions.
pub fn definitions() -> Vec<WorkflowDefinition> {
    WORKFLOWS
        .iter()
        .map(|(file, yaml)| {
            ows_dsl::from_yaml(yaml).unwrap_or_else(|e| panic!("{file} is invalid: {e}"))
        })
        .collect()
}

/// A thread-safe, in-memory author store exposed as a workflow function.
///
/// Arguments: `operation` (`create` | `list` | `read` | `update` | `delete`),
/// `id` and `author` as needed. Unknown ids fault with a 404 problem.
#[derive(Default, Clone)]
pub struct AuthorStore {
    inner: Arc<Mutex<Store>>,
}

#[derive(Default)]
struct Store {
    next_id: u64,
    authors: BTreeMap<u64, Value>,
}

impl AuthorStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a runtime with the store registered as `authors.store`.
    pub fn runtime(&self) -> ows::Runtime {
        ows::Runtime::builder()
            .register_function(STORE_FUNCTION, Arc::new(self.clone()))
            .build()
            .expect("valid runtime")
    }
}

fn not_found(id: &str) -> WorkflowError {
    WorkflowError::new(
        ErrorKind::Fault,
        ProblemDetails::new(
            "https://example.com/problems/author-not-found",
            "Author Not Found",
            404,
        )
        .with_detail(format!("no author with id `{id}`")),
    )
}

fn bad_request(detail: &str) -> WorkflowError {
    WorkflowError::new(
        ErrorKind::Fault,
        ProblemDetails::new(
            "https://example.com/problems/bad-request",
            "Bad Request",
            400,
        )
        .with_detail(detail),
    )
}

/// Keeps the known author fields, dropping nulls.
fn sanitize(author: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(Value::Object(map)) = author {
        for key in ["name", "email", "bio"] {
            match map.get(key) {
                None | Some(Value::Null) => {}
                Some(v) => {
                    out.insert(key.to_string(), v.clone());
                }
            }
        }
    }
    out
}

fn id_arg(req: &FunctionRequest<'_>) -> Result<(String, Option<u64>), WorkflowError> {
    let raw = match req.args.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return Err(bad_request("`id` is required")),
    };
    let parsed = raw.parse::<u64>().ok();
    Ok((raw, parsed))
}

#[async_trait::async_trait]
impl FunctionInvoker for AuthorStore {
    async fn invoke(&self, req: FunctionRequest<'_>) -> Result<Value, WorkflowError> {
        let operation = req
            .args
            .get("operation")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut store = self.inner.lock().unwrap();
        match operation.as_str() {
            "create" => {
                store.next_id += 1;
                let id = store.next_id;
                let mut author = Map::new();
                author.insert("id".into(), json!(id.to_string()));
                author.extend(sanitize(req.args.get("author")));
                let author = Value::Object(author);
                store.authors.insert(id, author.clone());
                Ok(author)
            }
            "list" => Ok(Value::Array(store.authors.values().cloned().collect())),
            "read" => {
                let (raw, id) = id_arg(&req)?;
                id.and_then(|id| store.authors.get(&id).cloned())
                    .ok_or_else(|| not_found(&raw))
            }
            "update" => {
                let (raw, id) = id_arg(&req)?;
                let Some(slot) = id.and_then(|id| store.authors.get_mut(&id)) else {
                    return Err(not_found(&raw));
                };
                let mut author = Map::new();
                author.insert("id".into(), json!(raw));
                author.extend(sanitize(req.args.get("author")));
                *slot = Value::Object(author);
                Ok(slot.clone())
            }
            "delete" => {
                let (raw, id) = id_arg(&req)?;
                id.and_then(|id| store.authors.remove(&id))
                    .map(|_| json!({ "deleted": raw }))
                    .ok_or_else(|| not_found(&raw))
            }
            other => Err(bad_request(&format!("unknown operation `{other}`"))),
        }
    }
}
