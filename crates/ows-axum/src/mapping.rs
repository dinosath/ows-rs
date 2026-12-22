//! Request → workflow input and workflow output → HTTP response mapping.

use std::collections::BTreeMap;

use axum::body::Body;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use serde_json::{Map, Value};

use crate::problem::Problem;

/// Which inbound headers are forwarded in the `include_request` envelope.
///
/// By default every header is forwarded except credentials
/// (`authorization`, `cookie`, `proxy-authorization`, `x-api-key`, ...).
/// Allow-listing a header forwards it even if it is denied by default.
#[derive(Debug, Clone)]
pub struct HeaderPolicy {
    denied: Vec<String>,
    allowed: Vec<String>,
}

impl Default for HeaderPolicy {
    fn default() -> Self {
        Self {
            denied: [
                "authorization",
                "proxy-authorization",
                "cookie",
                "set-cookie",
                "x-api-key",
                "x-auth-token",
                "x-csrf-token",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            allowed: Vec::new(),
        }
    }
}

impl HeaderPolicy {
    /// Forwards the given headers even if they are sensitive by default
    /// (e.g. a webhook signature carried in `authorization`).
    pub fn allow(mut self, headers: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.allowed
            .extend(headers.into_iter().map(|h| h.into().to_ascii_lowercase()));
        self
    }

    /// Strips the given headers in addition to the defaults.
    pub fn deny(mut self, headers: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.denied
            .extend(headers.into_iter().map(|h| h.into().to_ascii_lowercase()));
        self
    }

    /// Returns `true` if the header should be forwarded.
    pub fn forwards(&self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        self.allowed.contains(&name) || !self.denied.contains(&name)
    }

    pub(crate) fn to_json(&self, headers: &HeaderMap) -> Value {
        let mut out = Map::new();
        for name in headers.keys() {
            if !self.forwards(name.as_str()) {
                continue;
            }
            let values: Vec<String> = headers
                .get_all(name)
                .iter()
                .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
                .collect();
            out.insert(name.as_str().to_string(), Value::String(values.join(", ")));
        }
        Value::Object(out)
    }
}

/// Reads a request body, enforcing `limit` (413 when exceeded).
pub(crate) async fn read_body(
    headers: &HeaderMap,
    body: Body,
    limit: usize,
) -> Result<Bytes, Problem> {
    if let Some(len) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
    {
        if len > limit as u64 {
            return Err(Problem::payload_too_large(limit));
        }
    }
    match Limited::new(body, limit).collect().await {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(e) if e.downcast_ref::<LengthLimitError>().is_some() => {
            Err(Problem::payload_too_large(limit))
        }
        Err(e) => Err(Problem::bad_request(format!(
            "failed to read request body: {e}"
        ))),
    }
}

fn content_type(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        })
}

fn is_json_type(ct: &str) -> bool {
    ct == "application/json" || ct.ends_with("+json")
}

/// Parses a request body as JSON (or URL-encoded form data).
///
/// An empty body yields `None`.
pub(crate) fn parse_body(headers: &HeaderMap, bytes: &[u8]) -> Result<Option<Value>, Problem> {
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(None);
    }
    match content_type(headers).as_deref() {
        Some("application/x-www-form-urlencoded") => Ok(Some(form_to_json(bytes))),
        Some(ct) if is_json_type(ct) => parse_json(bytes).map(Some),
        None => parse_json(bytes).map(Some),
        Some(ct) => Err(Problem::unsupported_media_type(ct)),
    }
}

fn parse_json(bytes: &[u8]) -> Result<Value, Problem> {
    serde_json::from_slice(bytes)
        .map_err(|e| Problem::bad_request(format!("request body is not valid JSON: {e}")))
}

/// Converts `a=1&b=2&b=3` into `{"a":"1","b":["2","3"]}`.
pub(crate) fn form_to_json(bytes: &[u8]) -> Value {
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, v) in url::form_urlencoded::parse(bytes) {
        grouped
            .entry(k.into_owned())
            .or_default()
            .push(v.into_owned());
    }
    let mut out = Map::new();
    for (k, mut values) in grouped {
        let v = if values.len() == 1 {
            Value::String(values.remove(0))
        } else {
            Value::Array(values.into_iter().map(Value::String).collect())
        };
        out.insert(k, v);
    }
    Value::Object(out)
}

/// The decoded parts of an inbound request.
pub(crate) struct InboundRequest {
    pub method: Method,
    pub path: String,
    pub raw_query: Option<String>,
    pub headers: HeaderMap,
    pub path_params: Vec<(String, String)>,
    pub body: Bytes,
}

impl InboundRequest {
    fn query_json(&self) -> Value {
        self.raw_query
            .as_deref()
            .map(|q| form_to_json(q.as_bytes()))
            .unwrap_or_else(|| Value::Object(Map::new()))
    }

    fn params_json(&self) -> Map<String, Value> {
        self.path_params
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect()
    }

    /// Builds the flat workflow input: query → body → path params (path
    /// params win, so `{id}` cannot be spoofed by the body).
    pub fn flat_input(&self) -> Result<Value, Problem> {
        let body = parse_body(&self.headers, &self.body)?;
        let Value::Object(query) = self.query_json() else {
            unreachable!("query is always an object")
        };
        let params = self.params_json();
        match body {
            Some(Value::Object(body)) => {
                let mut merged = query;
                merged.extend(body);
                merged.extend(params);
                Ok(Value::Object(merged))
            }
            None => {
                let mut merged = query;
                merged.extend(params);
                Ok(Value::Object(merged))
            }
            Some(other) if query.is_empty() && params.is_empty() => Ok(other),
            Some(_) => Err(Problem::bad_request(
                "a non-object JSON body cannot be merged with path or query parameters",
            )),
        }
    }

    /// Builds the `{ "request": { ... } }` envelope.
    pub fn envelope_input(&self, policy: &HeaderPolicy) -> Result<Value, Problem> {
        let body = match parse_body(&self.headers, &self.body) {
            Ok(v) => v.unwrap_or(Value::Null),
            // Webhooks may post arbitrary payloads: keep non-JSON bodies as text.
            Err(p) if p.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                Value::String(String::from_utf8_lossy(&self.body).into_owned())
            }
            Err(p) => return Err(p),
        };
        Ok(serde_json::json!({
            "request": {
                "method": self.method.as_str(),
                "path": self.path,
                "params": Value::Object(self.params_json()),
                "query": self.raw_query.clone().unwrap_or_default(),
                "queryParams": self.query_json(),
                "headers": policy.to_json(&self.headers),
                "body": body,
                "rawBody": String::from_utf8_lossy(&self.body),
            }
        }))
    }
}

/// Response headers a workflow may not set.
const BLOCKED_RESPONSE_HEADERS: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "trailers",
    "transfer-encoding",
    "upgrade",
    "content-length",
    "host",
];

/// Converts a workflow output into a response.
///
/// If the output is `{ "httpResponse": { "status", "headers", "body" } }`
/// the envelope is honored; otherwise the output is returned as JSON with
/// `200 OK`.
pub(crate) fn output_to_response(output: Value, method: &Method) -> Response {
    let envelope = match output {
        Value::Object(mut map) if matches!(map.get("httpResponse"), Some(Value::Object(_))) => {
            match map.remove("httpResponse") {
                Some(Value::Object(env)) => env,
                _ => unreachable!(),
            }
        }
        other => return json_response(StatusCode::OK, &other),
    };

    let status = match envelope.get("status") {
        None | Some(Value::Null) => StatusCode::OK,
        Some(v) => match v
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .and_then(|n| StatusCode::from_u16(n).ok())
        {
            Some(s) => s,
            None => {
                tracing::warn!(status = %v, "workflow httpResponse has an invalid status");
                return Problem::internal("the workflow produced an invalid HTTP status")
                    .into_response();
            }
        },
    };

    let mut headers = HeaderMap::new();
    if let Some(Value::Object(h)) = envelope.get("headers") {
        for (k, v) in h {
            let lower = k.to_ascii_lowercase();
            if BLOCKED_RESPONSE_HEADERS.contains(&lower.as_str()) {
                tracing::debug!(header = %k, "dropping hop-by-hop header from workflow response");
                continue;
            }
            let value = match v {
                Value::String(s) => s.clone(),
                Value::Null => continue,
                other => other.to_string(),
            };
            match (
                HeaderName::from_bytes(lower.as_bytes()),
                HeaderValue::from_str(&value),
            ) {
                (Ok(n), Ok(v)) => {
                    headers.append(n, v);
                }
                _ => tracing::debug!(header = %k, "dropping invalid header from workflow response"),
            }
        }
    }

    let no_body = status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED
        || status.is_informational()
        || method == Method::HEAD;
    let body = envelope.get("body").cloned().unwrap_or(Value::Null);

    let mut response = if no_body {
        headers.remove(header::CONTENT_TYPE);
        Response::new(Body::empty())
    } else {
        let declared = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_ascii_lowercase());
        match (&declared, body) {
            (_, Value::Null) if !envelope.contains_key("body") => Response::new(Body::empty()),
            (Some(ct), Value::String(s)) if !is_json_type(ct.split(';').next().unwrap_or("")) => {
                Response::new(Body::from(s))
            }
            (Some(_), other) => {
                Response::new(Body::from(serde_json::to_vec(&other).unwrap_or_default()))
            }
            (None, other) => {
                headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                Response::new(Body::from(serde_json::to_vec(&other).unwrap_or_default()))
            }
        }
    };
    *response.status_mut() = status;
    response.headers_mut().extend(headers);
    response
}

/// A JSON response.
pub(crate) fn json_response(status: StatusCode, value: &Value) -> Response {
    let mut response = (status, serde_json::to_vec(value).unwrap_or_default()).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inbound(
        body: &str,
        ct: Option<&str>,
        query: Option<&str>,
        params: &[(&str, &str)],
    ) -> InboundRequest {
        let mut headers = HeaderMap::new();
        if let Some(ct) = ct {
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(ct).unwrap());
        }
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer x"));
        headers.insert("x-signature", HeaderValue::from_static("sig"));
        InboundRequest {
            method: Method::PUT,
            path: "/api/authors/42".into(),
            raw_query: query.map(String::from),
            headers,
            path_params: params
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: Bytes::from(body.to_string()),
        }
    }

    #[test]
    fn flat_merge_order() {
        let r = inbound(
            r#"{"id":"evil","name":"n","page":"body"}"#,
            Some("application/json"),
            Some("page=1&tag=a&tag=b"),
            &[("id", "42")],
        );
        let v = r.flat_input().unwrap();
        assert_eq!(v["id"], "42");
        assert_eq!(v["name"], "n");
        assert_eq!(v["page"], "body");
        assert_eq!(v["tag"], serde_json::json!(["a", "b"]));
    }

    #[test]
    fn flat_non_object_body() {
        let r = inbound("[1,2]", None, None, &[]);
        assert_eq!(r.flat_input().unwrap(), serde_json::json!([1, 2]));
        let r = inbound("[1,2]", None, None, &[("id", "1")]);
        assert_eq!(
            r.flat_input().unwrap_err().status(),
            StatusCode::BAD_REQUEST
        );
        let r = inbound("", None, None, &[]);
        assert_eq!(r.flat_input().unwrap(), serde_json::json!({}));
        let r = inbound("hello", Some("text/plain"), None, &[]);
        assert_eq!(
            r.flat_input().unwrap_err().status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
    }

    #[test]
    fn envelope_strips_sensitive_headers() {
        let r = inbound(
            "a=1",
            Some("application/x-www-form-urlencoded"),
            Some("x=1"),
            &[("id", "42")],
        );
        let v = r.envelope_input(&HeaderPolicy::default()).unwrap();
        assert!(v["request"]["headers"].get("authorization").is_none());
        assert_eq!(v["request"]["headers"]["x-signature"], "sig");
        assert_eq!(v["request"]["body"]["a"], "1");
        assert_eq!(v["request"]["query"], "x=1");
        assert_eq!(v["request"]["queryParams"]["x"], "1");
        let v = r
            .envelope_input(&HeaderPolicy::default().allow(["Authorization"]))
            .unwrap();
        assert_eq!(v["request"]["headers"]["authorization"], "Bearer x");
    }
}
