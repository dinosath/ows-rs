//! The protocol calls of the specification that are more than one HTTP request:
//! `mcp`, `a2a` and `asyncapi`.

pub(crate) mod a2a;
pub(crate) mod asyncapi;
pub(crate) mod mcp;

use std::collections::HashMap;
use std::sync::Arc;

use ows_core::{ExpressionContext, WorkflowError};
use serde_json::Value;

use crate::runtime::RuntimeInner;

/// JSON-RPC 2.0 over HTTP, where an answer may arrive as JSON or as
/// server-sent events.
struct Rpc<'a> {
    inner: &'a Arc<RuntimeInner>,
    client: &'a reqwest::Client,
    ctx: &'a ExpressionContext,
    uri: String,
    authentication: Option<Value>,
    headers: HashMap<String, String>,
    what: &'static str,
}

impl Rpc<'_> {
    /// Posts one message and returns the headers and messages of the reply.
    async fn post(
        &self,
        message: &Value,
    ) -> Result<(reqwest::header::HeaderMap, Vec<Value>), WorkflowError> {
        let mut request = self.client.post(&self.uri);
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        let request = request
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(message);
        let response = crate::auth::send(
            self.inner,
            self.client,
            request,
            self.authentication.as_ref(),
            self.ctx,
            self.what,
        )
        .await?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(crate::error::communication_error(
                status,
                format!("{} returned status {status}", self.what),
            ));
        }
        let headers = response.headers().clone();
        let events = headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        let body = response.text().await.map_err(|error| {
            crate::error::communication_error(500, format!("{} failed: {error}", self.what))
        })?;
        let messages = if events {
            parse_events(&body)
        } else {
            serde_json::from_str(&body).into_iter().collect()
        };
        Ok((headers, messages))
    }
}

/// The JSON payloads of a server-sent event stream.
fn parse_events(body: &str) -> Vec<Value> {
    body.replace("\r\n", "\n")
        .split("\n\n")
        .filter_map(|event| {
            let data: Vec<&str> = event
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(str::trim_start)
                .collect();
            serde_json::from_str(&data.join("\n")).ok()
        })
        .collect()
}

/// The `result` of a JSON-RPC response, or its error.
fn result_of(response: &Value, what: &str) -> Result<Value, WorkflowError> {
    if let Some(error) = response.get("error").filter(|error| !error.is_null()) {
        return Err(crate::error::communication_error(
            500,
            format!("{what} returned a JSON-RPC error: {error}"),
        ));
    }
    response
        .get("result")
        .cloned()
        .ok_or_else(|| crate::error::communication_error(500, format!("{what} returned no result")))
}

/// A call's `parameters`: an object with expressions inside, or one expression
/// that yields it.
fn parameters(
    inner: &Arc<RuntimeInner>,
    args: &HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<Option<Value>, WorkflowError> {
    args.get("parameters")
        .map(|value| crate::service::interpolate_value(inner, value, ctx))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_server_sent_events() {
        let body = "event: message\r\ndata: {\"a\":1}\r\n\r\n: ping\n\ndata: {\"b\":\ndata: 2}\n\n";
        assert_eq!(parse_events(body), [json!({"a": 1}), json!({"b": 2})]);
    }
}
