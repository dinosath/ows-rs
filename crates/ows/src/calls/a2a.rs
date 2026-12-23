//! `call: a2a`: one Agent2Agent request, to a server or to the agent that an
//! AgentCard describes.

use std::collections::HashMap;
use std::sync::Arc;

use ows_core::{ExpressionContext, WorkflowError};
use serde_json::{json, Value};

use super::{result_of, Rpc};
use crate::runtime::RuntimeInner;

pub(crate) async fn call(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    args: &HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    let method = args
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| crate::error::semantic_error("a2a call requires a `method`"))?;

    // The card wins over `server` when both are given.
    let (uri, authentication) = if let Some(card) = args.get("agentCard") {
        let endpoint = card
            .get("endpoint")
            .ok_or_else(|| crate::error::semantic_error("`agentCard` requires an `endpoint`"))?;
        let (location, authentication) = crate::service::resolve_endpoint(endpoint, ctx, inner)?;
        crate::service::enforce_network_policy(inner, &location)?;
        let response = crate::auth::send(
            inner,
            client,
            client.get(&location),
            authentication.as_ref(),
            ctx,
            "fetching the agent card",
        )
        .await?;
        let status = response.status().as_u16();
        let card: Value = response.json().await.map_err(|error| {
            crate::error::communication_error(status, format!("invalid agent card: {error}"))
        })?;
        let url = card
            .get("url")
            .or_else(|| card.pointer("/supportedInterfaces/0/url"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                crate::error::communication_error(status, "the agent card names no `url`")
            })?;
        (url.to_string(), authentication)
    } else {
        let server = args.get("server").ok_or_else(|| {
            crate::error::semantic_error("a2a call requires a `server` or an `agentCard`")
        })?;
        crate::service::resolve_endpoint(server, ctx, inner)?
    };
    crate::service::enforce_network_policy(inner, &uri)?;

    let mut request = json!({"jsonrpc": "2.0", "id": 1, "method": method});
    if let Some(parameters) = super::parameters(inner, args, ctx)? {
        request["params"] = parameters;
    }
    let rpc = Rpc {
        inner,
        client,
        ctx,
        uri,
        authentication,
        headers: HashMap::new(),
        what: "a2a call",
    };
    let (_, replies) = rpc.post(&request).await?;
    if matches!(method, "message/stream" | "tasks/resubscribe") {
        let events = replies
            .iter()
            .map(|reply| result_of(reply, "a2a call"))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(Value::Array(events));
    }
    let reply = replies.first().ok_or_else(|| {
        crate::error::communication_error(500, "a2a server sent no JSON-RPC response")
    })?;
    result_of(reply, "a2a call")
}
