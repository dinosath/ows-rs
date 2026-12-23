//! `call: mcp` and `call: a2a`: JSON-RPC over HTTP to a tool server or an agent.

use crate::runner::{HttpResponse, send_request};
use http::Method;
use serde_json::{Value, json};

fn endpoint(with: &Value) -> Result<&str, String> {
    with["endpoint"]
        .as_str()
        .or_else(|| with["endpoint"]["uri"].as_str())
        .filter(|endpoint| !endpoint.trim().is_empty())
        .ok_or_else(|| "missing `endpoint`".to_owned())
}

fn headers(with: &Value) -> Vec<(String, String)> {
    let mut headers = vec![
        ("Content-Type".to_owned(), "application/json".to_owned()),
        (
            "Accept".to_owned(),
            "application/json, text/event-stream".to_owned(),
        ),
    ];
    for (key, value) in with["headers"].as_object().into_iter().flatten() {
        let value = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
        headers.push((key.clone(), value));
    }
    headers
}

/// The result of request `id` in a response, which is JSON or a stream of events.
fn result(response: &HttpResponse, id: u64) -> Result<Value, String> {
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "the server returned status {}: {}",
            response.status, response.text
        ));
    }
    let message = if response.content_type.contains("text/event-stream") {
        response
            .text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
            .find(|message| message["id"].as_u64() == Some(id))
            .ok_or("the event stream held no answer")?
    } else {
        serde_json::from_str::<Value>(&response.text)
            .map_err(|error| format!("the answer is not JSON-RPC: {error}"))?
    };
    if let Some(error) = message.get("error").filter(|error| !error.is_null()) {
        return Err(format!(
            "the server answered with an error: {}",
            error["message"].as_str().unwrap_or(&error.to_string())
        ));
    }
    Ok(message["result"].clone())
}

/// Calls one tool on an MCP server over streamable HTTP and returns the text it answered.
pub(crate) async fn call_mcp(with: &Value) -> Result<Value, String> {
    let endpoint = endpoint(with)?;
    let tool = with["tool"]
        .as_str()
        .filter(|tool| !tool.is_empty())
        .ok_or("an MCP call needs a `tool`")?;
    let mut headers = headers(with);
    let post = async |headers: &[(String, String)], message: Value| {
        send_request(
            Method::POST,
            endpoint,
            headers.to_vec(),
            Some(message.to_string()),
        )
        .await
    };

    let version = "2025-06-18";
    let initialized = post(
        &headers,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": version,
            "capabilities": {},
            "clientInfo": {"name": "ows-playground", "version": env!("CARGO_PKG_VERSION")},
        }}),
    )
    .await?;
    let negotiated = result(&initialized, 1)?["protocolVersion"]
        .as_str()
        .unwrap_or(version)
        .to_owned();
    headers.push(("MCP-Protocol-Version".to_owned(), negotiated));
    if let Some(session) = initialized.session {
        headers.push(("Mcp-Session-Id".to_owned(), session));
    }
    post(
        &headers,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await?;

    let arguments = match &with["arguments"] {
        Value::Null => json!({}),
        arguments => arguments.clone(),
    };
    let answer = post(
        &headers,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}),
    )
    .await?;
    let answer = result(&answer, 2)?;
    let text: Vec<&str> = answer["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|content| content["text"].as_str())
        .collect();
    if answer["isError"].as_bool() == Some(true) {
        return Err(format!("the tool `{tool}` failed: {}", text.join("\n")));
    }
    Ok(if text.is_empty() {
        answer.clone()
    } else {
        Value::String(text.join("\n"))
    })
}

/// Sends a request to an agent with the Agent2Agent protocol.
pub(crate) async fn call_a2a(with: &Value) -> Result<Value, String> {
    let endpoint = endpoint(with)?;
    let method = with["method"]
        .as_str()
        .filter(|method| !method.is_empty())
        .unwrap_or("message/send");
    let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": with["params"]});
    let response = send_request(
        Method::POST,
        endpoint,
        headers(with),
        Some(message.to_string()),
    )
    .await?;
    result(&response, 1)
}
