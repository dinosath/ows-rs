//! Running the nodes as the `core.<name>` functions of an `ows` runtime.

use crate::{Host, Session, is_raw_parameter, run};
use ows::RuntimeBuilder;
use ows::service::{FunctionInvoker, FunctionRequest};
use ows_core::WorkflowError;
use serde_json::{Map, Value};
use std::sync::Arc;

/// Every function the nodes provide.
pub const NODES: &[&str] = &[
    "core.noop",
    "core.aggregate",
    "core.compareDatasets",
    "core.filter",
    "core.limit",
    "core.merge",
    "core.removeDuplicates",
    "core.renameKeys",
    "core.sort",
    "core.splitOut",
    "core.summarize",
    "core.dateTime",
    "core.totp",
    "core.crypto",
    "core.jwt",
    "core.html",
    "core.xml",
    "core.markdown",
    "core.rss",
    "core.compression",
    "core.convertToFile",
    "core.editImage",
    "core.extractFromFile",
    "core.readWriteFile",
    "core.aiTransform",
    "core.chat",
    "core.dataTable",
    "core.debugHelper",
    "core.evaluation",
    "core.executionData",
    "core.form",
    "core.guardrails",
    "core.respondToWebhook",
    "core.timeSaved",
    "core.ftp",
    "core.git",
    "core.ldap",
    "core.sendEmail",
    "core.ssh",
    "core.database",
    "core.mysql",
    "core.postgres",
    "core.sqlite",
    "core.mongodb",
    "core.redis",
    "core.microsoftSql",
    "core.oracle",
];

/// Adds every node to a runtime, sharing one session between them.
///
/// The nodes reach the network only as [`Session::with_network`] allows, run programs only after
/// [`Session::allowing_commands`], and keep files inside [`Session::with_files_in`].
#[must_use]
pub fn register(
    mut builder: RuntimeBuilder,
    session: Arc<Session>,
    host: Arc<dyn Host>,
) -> RuntimeBuilder {
    for name in NODES {
        let node = Node {
            name,
            session: session.clone(),
            host: host.clone(),
        };
        builder = builder.register_function(name, Arc::new(node));
    }
    builder
}

struct Node {
    name: &'static str,
    session: Arc<Session>,
    host: Arc<dyn Host>,
}

impl Node {
    // The runtime's own error type, which `FunctionInvoker` returns.
    #[allow(clippy::result_large_err)]
    async fn call(&self, request: FunctionRequest<'_>) -> Result<Value, WorkflowError> {
        let input = &request.context.input;
        let variables = request.context.as_variable_map();
        let with = Value::Object(request.args.into_iter().collect());
        let failed = |error: String| ows::error::runtime_error(error);
        #[allow(unused_mut)]
        let mut with = resolve_parameters(self.name, &with, input, &variables).map_err(failed)?;
        #[cfg(not(target_family = "wasm"))]
        if self.name == "core.database" {
            with[crate::VARIABLES] = Value::Object(variables.clone());
        }
        run(self.name, &with, input, &self.session, self.host.as_ref())
            .await
            .map_err(|error| {
                let database = self.name == "core.database";
                let mut error = failed(error);
                // What the database refuses (a duplicate, a missing row) is the caller's doing.
                if database {
                    error.problem.status = 400;
                }
                error
            })
    }
}

#[async_trait::async_trait]
impl FunctionInvoker for Node {
    fn evaluates_own_arguments(&self) -> bool {
        true
    }

    async fn invoke(&self, request: FunctionRequest<'_>) -> Result<Value, WorkflowError> {
        #[cfg(not(target_family = "wasm"))]
        return self.call(request).await;
        // A web page has one thread, which the runtime's `Send` bound cannot know.
        #[cfg(target_family = "wasm")]
        return send_wrapper::SendWrapper::new(self.call(request)).await;
    }
}

/// The parameters of a node, with expressions evaluated except where the parameter is code or a
/// condition of the node's own, which it evaluates for each item.
fn resolve_parameters(
    name: &str,
    with: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    let Value::Object(fields) = with else {
        return resolve_value(with, input, variables);
    };
    let mut resolved = Map::new();
    for (key, value) in fields {
        let value = if is_raw_parameter(name, key) {
            value.clone()
        } else {
            resolve_value(value, input, variables)?
        };
        resolved.insert(key.clone(), value);
    }
    Ok(Value::Object(resolved))
}

fn resolve_value(
    value: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    match value {
        Value::String(source)
            if source.trim_start().starts_with("${") && source.trim_end().ends_with('}') =>
        {
            let source = source.trim();
            let source = source
                .strip_prefix("${")
                .and_then(|source| source.strip_suffix('}'))
                .unwrap_or(source)
                .trim();
            let expression = ows_expressions::parse(source)
                .map_err(|error| format!("invalid expression `{source}`: {error}"))?;
            let mut variables = variables.clone();
            variables.insert("input".to_owned(), input.clone());
            ows_expressions::eval_single(&expression, input, &ows_expressions::Env::new(variables))
                .map_err(|error| error.to_string())
        }
        Value::Array(values) => values
            .iter()
            .map(|value| resolve_value(value, input, variables))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| {
                resolve_value(value, input, variables).map(|value| (key.clone(), value))
            })
            .collect::<Result<Map<String, Value>, _>>()
            .map(Value::Object),
        _ => Ok(value.clone()),
    }
}
