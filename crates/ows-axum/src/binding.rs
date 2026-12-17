//! Custom HTTP route bindings declared in `document.metadata.http`.
//!
//! A workflow opts into a custom route by declaring:
//!
//! ```yaml
//! document:
//!   dsl: '1.0.0'
//!   namespace: cms
//!   name: authors-read
//!   version: '1.0.0'
//!   metadata:
//!     enabled: true            # optional, default true
//!     http:
//!       path: /api/authors/{id}
//!       method: GET
//!       max_body_bytes: 1048576  # optional, default 2 MiB
//!       include_request: false   # optional, default false
//!       visibility: public       # optional hint for host middleware
//! ```
//!
//! `ows-dsl` lifts `document.metadata` into the SDK's root-level
//! [`WorkflowDefinition::metadata`] map when parsing, so both locations are
//! read from there.

use std::collections::{BTreeSet, HashMap};

use http::Method;
use ows::dsl_models::WorkflowDefinition;
use ows_dsl::WorkflowId;
use serde::Serialize;
use serde_json::Value;

/// The default maximum request body size for custom routes (2 MiB).
pub const DEFAULT_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// The HTTP methods a workflow may bind to.
pub const SUPPORTED_METHODS: &[&str] =
    &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// A validated custom HTTP route for a workflow.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpEndpointBinding {
    /// The workflow namespace.
    pub namespace: String,
    /// The workflow name.
    pub name: String,
    /// The workflow version.
    pub version: String,
    /// The Axum 0.8 route path (e.g. `/api/authors/{id}`).
    pub path: String,
    /// The HTTP method (upper case).
    #[serde(serialize_with = "serialize_method")]
    pub method: Method,
    /// The maximum accepted request body size in bytes.
    pub max_body_bytes: usize,
    /// Whether the raw request envelope is passed instead of flat input.
    pub include_request: bool,
    /// An optional visibility / auth hint (enforced by host middleware).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    /// The path parameter names, in order.
    pub path_params: Vec<String>,
}

fn serialize_method<S: serde::Serializer>(m: &Method, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(m.as_str())
}

impl HttpEndpointBinding {
    /// The path with every parameter name erased (`/a/{}/b`), used to detect
    /// routes Axum would consider identical.
    pub fn normalized_path(&self) -> String {
        normalize_path(&self.path)
    }

    /// The workflow `namespace/name/version` key.
    pub fn workflow_key(&self) -> String {
        format!("{}/{}/{}", self.namespace, self.name, self.version)
    }
}

/// An error raised while extracting or validating a binding.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BindingError {
    /// `document.metadata.enabled` is present but not a boolean.
    #[error("workflow `{workflow}`: `metadata.enabled` must be a boolean")]
    InvalidEnabled {
        /// The workflow key.
        workflow: String,
    },
    /// `document.metadata.http` is malformed.
    #[error("workflow `{workflow}`: invalid `metadata.http`: {reason}")]
    InvalidBinding {
        /// The workflow key.
        workflow: String,
        /// Why the binding was rejected.
        reason: String,
    },
    /// The path is invalid.
    #[error("workflow `{workflow}`: invalid http path `{path}`: {reason}")]
    InvalidPath {
        /// The workflow key.
        workflow: String,
        /// The offending path.
        path: String,
        /// Why the path was rejected.
        reason: String,
    },
    /// The method is not supported.
    #[error("workflow `{workflow}`: unsupported http method `{method}`")]
    InvalidMethod {
        /// The workflow key.
        workflow: String,
        /// The offending method.
        method: String,
    },
    /// The path violates a host constraint (prefix / reserved path).
    #[error("workflow `{workflow}`: http path `{path}` is not allowed: {reason}")]
    PathNotAllowed {
        /// The workflow key.
        workflow: String,
        /// The offending path.
        path: String,
        /// Why the path is not allowed.
        reason: String,
    },
    /// Two enabled workflows bind to the same method and path.
    #[error("route conflict on {method} {path}: {}", workflows.join(", "))]
    Conflict {
        /// The conflicting method.
        method: String,
        /// The conflicting (normalized) path.
        path: String,
        /// The workflows that bind to it.
        workflows: Vec<String>,
    },
}

/// Host constraints applied to custom route paths.
///
/// The default is permissive: any valid path is accepted.
#[derive(Debug, Clone, Default)]
pub struct BindingRules {
    /// If set, every custom path must start with this prefix.
    pub required_prefix: Option<String>,
    /// Paths (or path prefixes ending in `/`) that custom routes may not use.
    pub reserved_paths: Vec<String>,
}

impl BindingRules {
    /// Checks a binding against the rules.
    pub fn check(&self, binding: &HttpEndpointBinding) -> Result<(), BindingError> {
        let deny = |reason: String| BindingError::PathNotAllowed {
            workflow: binding.workflow_key(),
            path: binding.path.clone(),
            reason,
        };
        if let Some(prefix) = &self.required_prefix {
            if !binding.path.starts_with(prefix.as_str()) {
                return Err(deny(format!("must start with `{prefix}`")));
            }
        }
        for reserved in &self.reserved_paths {
            if path_is_reserved(&binding.path, reserved) {
                return Err(deny(format!("`{reserved}` is reserved")));
            }
        }
        Ok(())
    }
}

/// Returns `true` if `path` equals `reserved`, or lies under it.
pub(crate) fn path_is_reserved(path: &str, reserved: &str) -> bool {
    let reserved_trimmed = reserved.trim_end_matches('/');
    if reserved_trimmed.is_empty() {
        return reserved == "/" && path == "/";
    }
    path == reserved_trimmed
        || path
            .strip_prefix(reserved_trimmed)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Reads `metadata.enabled` (default `true`).
pub fn workflow_enabled(def: &WorkflowDefinition) -> Result<bool, BindingError> {
    match def.metadata.as_ref().and_then(|m| m.get("enabled")) {
        None | Some(Value::Null) => Ok(true),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(BindingError::InvalidEnabled {
            workflow: ows_dsl::workflow_id(def).key(),
        }),
    }
}

/// Extracts and validates the custom HTTP binding declared in
/// `document.metadata.http`.
///
/// Returns `Ok(None)` when the workflow declares no binding. The
/// `metadata.enabled` flag is validated (it must be a boolean) but does not
/// affect the result: callers decide whether to expose disabled workflows.
pub fn extract_http_binding(
    def: &WorkflowDefinition,
) -> Result<Option<HttpEndpointBinding>, BindingError> {
    workflow_enabled(def)?;
    let id = ows_dsl::workflow_id(def);
    let Some(http) = def.metadata.as_ref().and_then(|m| m.get("http")) else {
        return Ok(None);
    };
    if http.is_null() {
        return Ok(None);
    }
    let invalid = |reason: &str| BindingError::InvalidBinding {
        workflow: id.key(),
        reason: reason.to_string(),
    };
    let Value::Object(http) = http else {
        return Err(invalid("must be an object"));
    };

    let path = match http.get("path") {
        Some(Value::String(p)) => p.clone(),
        Some(_) => return Err(invalid("`path` must be a string")),
        None => return Err(invalid("`path` is required")),
    };
    let method_raw = match http.get("method") {
        Some(Value::String(m)) => m.clone(),
        Some(_) => return Err(invalid("`method` must be a string")),
        None => return Err(invalid("`method` is required")),
    };
    let method = parse_method(&method_raw).ok_or_else(|| BindingError::InvalidMethod {
        workflow: id.key(),
        method: method_raw.clone(),
    })?;
    let path_params = validate_path(&path).map_err(|reason| BindingError::InvalidPath {
        workflow: id.key(),
        path: path.clone(),
        reason,
    })?;

    let max_body_bytes = match http
        .get("max_body_bytes")
        .or_else(|| http.get("maxBodyBytes"))
    {
        None | Some(Value::Null) => DEFAULT_MAX_BODY_BYTES,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| invalid("`max_body_bytes` must be a non-negative integer"))?,
    };
    let include_request = match http
        .get("include_request")
        .or_else(|| http.get("includeRequest"))
    {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(invalid("`include_request` must be a boolean")),
    };
    let visibility = match http.get("visibility").or_else(|| http.get("auth")) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(invalid("`visibility` must be a string")),
    };

    Ok(Some(HttpEndpointBinding {
        namespace: id.namespace,
        name: id.name,
        version: id.version,
        path,
        method,
        max_body_bytes,
        include_request,
        visibility,
        path_params,
    }))
}

/// Parses a case-insensitive HTTP method name.
pub fn parse_method(raw: &str) -> Option<Method> {
    let upper = raw.trim().to_ascii_uppercase();
    if !SUPPORTED_METHODS.contains(&upper.as_str()) {
        return None;
    }
    Method::from_bytes(upper.as_bytes()).ok()
}

/// Validates an Axum 0.8 route path and returns its parameter names.
pub fn validate_path(path: &str) -> Result<Vec<String>, String> {
    if path.is_empty() {
        return Err("path must not be empty".into());
    }
    if !path.starts_with('/') {
        return Err("path must start with `/`".into());
    }
    if path.contains('?') {
        return Err("path must not contain a query string (`?`)".into());
    }
    if path.contains('#') {
        return Err("path must not contain a fragment (`#`)".into());
    }
    if path.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("path must not contain whitespace".into());
    }
    let mut params = Vec::new();
    let segments: Vec<&str> = path[1..].split('/').collect();
    let last = segments.len() - 1;
    for (i, segment) in segments.iter().enumerate() {
        if segment.is_empty() {
            if i == last {
                // A trailing slash is allowed (`/api/authors/`), as is `/`.
                continue;
            }
            return Err("path must not contain empty segments (`//`)".into());
        }
        if let Some(name) = segment.strip_prefix(':') {
            return Err(format!(
                "`{segment}` uses the pre-0.8 `:param` syntax; use `{{{name}}}`"
            ));
        }
        if segment.contains('{') || segment.contains('}') {
            let Some(inner) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
                return Err(format!(
                    "segment `{segment}` must be a whole `{{param}}` or contain no braces"
                ));
            };
            let (name, wildcard) = match inner.strip_prefix('*') {
                Some(n) => (n, true),
                None => (inner, false),
            };
            if !is_param_name(name) {
                return Err(format!("invalid parameter name in `{segment}`"));
            }
            if wildcard && i != last {
                return Err(format!("wildcard `{segment}` must be the last segment"));
            }
            if params.iter().any(|p| p == name) {
                return Err(format!("duplicate parameter `{name}`"));
            }
            params.push(name.to_string());
        }
    }
    Ok(params)
}

fn is_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Erases parameter names so `/a/{id}` and `/a/{key}` compare equal.
pub fn normalize_path(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            if segment.starts_with("{*") {
                "{*}"
            } else if segment.starts_with('{') {
                "{}"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Detects duplicate `(method, normalized path)` pairs and paths that share a
/// shape but use different parameter names (which Axum cannot route).
pub fn detect_conflicts<'a>(
    bindings: impl IntoIterator<Item = &'a HttpEndpointBinding>,
) -> Result<(), BindingError> {
    let mut by_route: HashMap<(String, String), Vec<&HttpEndpointBinding>> = HashMap::new();
    let mut by_shape: HashMap<String, BTreeSet<&str>> = HashMap::new();
    let mut shape_owner: HashMap<String, Vec<&HttpEndpointBinding>> = HashMap::new();
    for b in bindings {
        let shape = b.normalized_path();
        by_route
            .entry((b.method.to_string(), shape.clone()))
            .or_default()
            .push(b);
        by_shape.entry(shape.clone()).or_default().insert(&b.path);
        shape_owner.entry(shape).or_default().push(b);
    }
    let mut conflicts: Vec<_> = by_route.into_iter().filter(|(_, v)| v.len() > 1).collect();
    conflicts.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(((method, path), owners)) = conflicts.into_iter().next() {
        let mut workflows: Vec<String> = owners.iter().map(|b| b.workflow_key()).collect();
        workflows.sort();
        return Err(BindingError::Conflict {
            method,
            path,
            workflows,
        });
    }
    let mut shapes: Vec<_> = by_shape.into_iter().filter(|(_, v)| v.len() > 1).collect();
    shapes.sort();
    if let Some((shape, _)) = shapes.into_iter().next() {
        let mut workflows: Vec<String> = shape_owner[&shape]
            .iter()
            .map(|b| format!("{} ({} {})", b.workflow_key(), b.method, b.path))
            .collect();
        workflows.sort();
        return Err(BindingError::Conflict {
            method: "*".into(),
            path: shape,
            workflows,
        });
    }
    Ok(())
}

/// Convenience: the workflow id of a definition.
pub(crate) fn id_of(def: &WorkflowDefinition) -> WorkflowId {
    ows_dsl::workflow_id(def)
}
