//! OpenAPI 3.1 generation for custom workflow routes.

use serde_json::{json, Map, Value};

use crate::binding::{self, HttpEndpointBinding};
use ows::dsl_models::WorkflowDefinition;

/// Document-level information for the generated OpenAPI document.
#[derive(Debug, Clone)]
pub struct OpenApiInfo {
    /// `info.title`.
    pub title: String,
    /// `info.version`.
    pub version: String,
    /// `info.description`.
    pub description: Option<String>,
}

impl Default for OpenApiInfo {
    fn default() -> Self {
        Self {
            title: "OWS workflows".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            description: None,
        }
    }
}

/// Generates an OpenAPI 3.1 document with one operation per enabled workflow
/// that declares `document.metadata.http`.
///
/// * `operationId` is `{namespace}_{name}` (non-alphanumerics become `_`).
/// * `{param}` segments become required string path parameters.
/// * For `POST`/`PUT`/`PATCH`, the workflow `input.schema` becomes the JSON
///   request body schema (path parameters removed, since flat input merges
///   them in). For other methods its remaining properties become query
///   parameters.
/// * `output.schema` (or the `body` of an `httpResponse` envelope schema)
///   becomes the `2XX` response schema. Errors are documented as
///   `application/problem+json`.
///
/// Disabled workflows and workflows whose bindings are invalid are skipped.
pub fn generate_openapi<'a>(
    workflows: impl IntoIterator<Item = &'a WorkflowDefinition>,
    info: &OpenApiInfo,
) -> Value {
    let mut paths: Map<String, Value> = Map::new();
    let mut entries: Vec<(HttpEndpointBinding, &WorkflowDefinition)> = workflows
        .into_iter()
        .filter(|d| binding::workflow_enabled(d).unwrap_or(false))
        .filter_map(|d| match binding::extract_http_binding(d) {
            Ok(Some(b)) => Some((b, d)),
            _ => None,
        })
        .collect();
    entries.sort_by(|a, b| (&a.0.path, a.0.method.as_str()).cmp(&(&b.0.path, b.0.method.as_str())));

    for (b, def) in entries {
        let op = operation(&b, def);
        let item = paths
            .entry(openapi_path(&b.path))
            .or_insert_with(|| Value::Object(Map::new()));
        item[b.method.as_str().to_ascii_lowercase()] = op;
    }

    let mut info_obj = json!({ "title": info.title, "version": info.version });
    if let Some(d) = &info.description {
        info_obj["description"] = json!(d);
    }
    json!({
        "openapi": "3.1.0",
        "info": info_obj,
        "paths": paths,
        "components": {
            "schemas": {
                "ProblemDetails": {
                    "type": "object",
                    "properties": {
                        "type": { "type": "string" },
                        "title": { "type": "string" },
                        "status": { "type": "integer" },
                        "detail": { "type": "string" },
                        "instance": { "type": "string" }
                    }
                }
            }
        }
    })
}

/// OpenAPI uses `{name}` for wildcards too.
fn openapi_path(path: &str) -> String {
    path.replace("{*", "{")
}

fn operation_id(namespace: &str, name: &str) -> String {
    format!("{namespace}_{name}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn schema_document(def: &WorkflowDefinition, output: bool) -> Option<Value> {
    let value = serde_json::to_value(def).ok()?;
    let key = if output { "output" } else { "input" };
    value.get(key)?.get("schema")?.get("document").cloned()
}

fn operation(b: &HttpEndpointBinding, def: &WorkflowDefinition) -> Value {
    let doc = &def.document;
    let mut op = Map::new();
    op.insert(
        "operationId".into(),
        json!(operation_id(&doc.namespace, &doc.name)),
    );
    op.insert("tags".into(), json!([doc.namespace]));
    if let Some(s) = doc.title.as_ref().or(doc.summary.as_ref()) {
        op.insert("summary".into(), json!(s));
    }
    if let Some(s) = &doc.summary {
        op.insert("description".into(), json!(s));
    }
    op.insert(
        "x-ows-workflow".into(),
        json!({ "namespace": doc.namespace, "name": doc.name, "version": doc.version }),
    );
    if let Some(v) = &b.visibility {
        op.insert("x-ows-visibility".into(), json!(v));
    }

    let mut parameters: Vec<Value> = b
        .path_params
        .iter()
        .map(|p| json!({ "name": p, "in": "path", "required": true, "schema": { "type": "string" } }))
        .collect();

    let input = schema_document(def, false);
    let has_body = matches!(b.method.as_str(), "POST" | "PUT" | "PATCH");
    if b.include_request {
        if has_body {
            op.insert(
                "requestBody".into(),
                json!({ "content": { "application/json": { "schema": {} } } }),
            );
        }
    } else if let Some(mut schema) = input {
        strip_properties(&mut schema, &b.path_params);
        if has_body {
            op.insert(
                "requestBody".into(),
                json!({
                    "required": true,
                    "content": {
                        "application/json": { "schema": schema },
                        "application/x-www-form-urlencoded": { "schema": schema }
                    }
                }),
            );
        } else if let Some(Value::Object(props)) = schema.get("properties") {
            let required: Vec<&str> = schema
                .get("required")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            for (name, prop) in props {
                parameters.push(json!({
                    "name": name,
                    "in": "query",
                    "required": required.contains(&name.as_str()),
                    "schema": prop,
                }));
            }
        }
    }
    if !parameters.is_empty() {
        op.insert("parameters".into(), Value::Array(parameters));
    }

    let mut success = json!({ "description": "Successful response" });
    if let Some(schema) = schema_document(def, true) {
        let body = schema
            .pointer("/properties/httpResponse/properties/body")
            .cloned()
            .unwrap_or(schema);
        success["content"] = json!({ "application/json": { "schema": body } });
    }
    op.insert(
        "responses".into(),
        json!({
            "2XX": success,
            "default": {
                "description": "Error",
                "content": {
                    "application/problem+json": {
                        "schema": { "$ref": "#/components/schemas/ProblemDetails" }
                    }
                }
            }
        }),
    );
    Value::Object(op)
}

fn strip_properties(schema: &mut Value, names: &[String]) {
    if let Some(Value::Object(props)) = schema.get_mut("properties") {
        for n in names {
            props.remove(n);
        }
    }
    if let Some(Value::Array(req)) = schema.get_mut("required") {
        req.retain(|r| r.as_str().is_none_or(|r| !names.iter().any(|n| n == r)));
        if req.is_empty() {
            schema.as_object_mut().map(|o| o.remove("required"));
        }
    }
}
