//! `call: mcp`: one Model Context Protocol request, over streamable HTTP or the
//! standard input and output of a server process.

use std::collections::HashMap;
use std::sync::Arc;

use ows_core::{ExpressionContext, WorkflowError};
use serde_json::{json, Value};

use super::{result_of, Rpc};
use crate::runtime::RuntimeInner;

const PROTOCOL_VERSION: &str = "2025-06-18";

pub(crate) async fn call(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    args: &HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    let request = run(inner, client, args, ctx);
    let Some(timeout) = args.get("timeout") else {
        return request.await;
    };
    let limit = serde_json::from_value(timeout.clone())
        .ok()
        .and_then(|duration| crate::ir::resolve_duration(&duration).ok().flatten())
        .ok_or_else(|| crate::error::semantic_error("mcp `timeout` is not a duration"))?;
    crate::platform::timeout(limit, request)
        .await
        .map_err(|_| crate::error::timeout_error())?
}

async fn run(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    args: &HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    let method = args
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| crate::error::semantic_error("mcp call requires a `method`"))?;
    let version = args
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(PROTOCOL_VERSION);
    let identity = args
        .get("client")
        .cloned()
        .unwrap_or_else(|| json!({"name": "ows", "version": env!("CARGO_PKG_VERSION")}));
    let initialize = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": version, "capabilities": {}, "clientInfo": identity},
    });
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let mut request = json!({"jsonrpc": "2.0", "id": 2, "method": method});
    if let Some(parameters) = super::parameters(inner, args, ctx)? {
        request["params"] = parameters;
    }

    let transport = args
        .get("transport")
        .ok_or_else(|| crate::error::semantic_error("mcp call requires a `transport`"))?;
    if let Some(stdio) = transport.get("stdio") {
        let stdio = crate::service::interpolate_value(inner, stdio, ctx)?;
        let command = stdio
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| crate::error::semantic_error("mcp stdio requires a `command`"))?;
        let arguments: Vec<String> = stdio
            .get("arguments")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let environment: HashMap<String, String> = stdio
            .get("environment")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        let replies = inner
            .process
            .converse(
                command,
                &arguments,
                &environment,
                &[initialize, initialized, request],
            )
            .await?;
        let [greeting, reply] = replies.as_slice() else {
            return Err(crate::error::communication_error(
                500,
                "mcp server did not answer both requests",
            ));
        };
        result_of(greeting, "mcp initialize")?;
        return result_of(reply, "mcp call");
    }

    let http = transport
        .get("http")
        .ok_or_else(|| crate::error::semantic_error("mcp transport needs `http` or `stdio`"))?;
    let endpoint = http
        .get("endpoint")
        .ok_or_else(|| crate::error::semantic_error("mcp http transport requires an `endpoint`"))?;
    let (uri, authentication) = crate::service::resolve_endpoint(endpoint, ctx, inner)?;
    crate::service::enforce_network_policy(inner, &uri)?;
    let mut rpc = Rpc {
        inner,
        client,
        ctx,
        uri,
        authentication,
        headers: crate::service::resolve_headers(http.get("headers"), ctx, inner)?,
        what: "mcp call",
    };

    let (headers, replies) = rpc.post(&initialize).await?;
    let greeting = result_of(answer(&replies, 1)?, "mcp initialize")?;
    if let Some(session) = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
    {
        rpc.headers
            .insert("mcp-session-id".into(), session.to_string());
    }
    let agreed = greeting
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(version);
    rpc.headers
        .insert("mcp-protocol-version".into(), agreed.to_string());
    rpc.post(&initialized).await?;
    let (_, replies) = rpc.post(&request).await?;
    result_of(answer(&replies, 2)?, "mcp call")
}

/// The response to the request with this id, among whatever else was streamed.
fn answer(replies: &[Value], id: u64) -> Result<&Value, WorkflowError> {
    replies
        .iter()
        .find(|reply| reply.get("id").and_then(Value::as_u64) == Some(id))
        .ok_or_else(|| {
            crate::error::communication_error(500, "mcp server sent no response to the request")
        })
}
