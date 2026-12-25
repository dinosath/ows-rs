//! Items, parameters and field paths shared by the nodes.

use serde_json::{Map, Value, json};

/// The input as a list of items.
pub(crate) fn items(input: &Value) -> Vec<Value> {
    match input {
        Value::Array(items) => items.clone(),
        Value::Null => Vec::new(),
        single => vec![single.clone()],
    }
}

/// The items, or one empty item when there are none, for nodes that add data to each item.
pub(crate) fn items_or_empty(input: &Value) -> Vec<Value> {
    let items = items(input);
    if items.is_empty() {
        vec![json!({})]
    } else {
        items
    }
}

/// The item as an object. A plain value becomes `{ "data": value }` so fields can be added.
pub(crate) fn object(item: Value) -> Map<String, Value> {
    match item {
        Value::Object(fields) => fields,
        other => {
            let mut fields = Map::new();
            fields.insert("data".to_owned(), other);
            fields
        }
    }
}

/// The field named by `path`, where dots step into nested objects.
pub(crate) fn lookup<'a>(item: &'a Value, path: &str) -> Option<&'a Value> {
    if let Some(value) = item.get(path) {
        return Some(value);
    }
    path.split('.')
        .try_fold(item, |value, part| value.get(part))
}

/// A text parameter, or an empty string.
pub(crate) fn text<'a>(with: &'a Value, key: &str) -> &'a str {
    with[key].as_str().unwrap_or_default()
}

/// A text parameter with a default for when it is empty.
pub(crate) fn text_or<'a>(with: &'a Value, key: &str, default: &'a str) -> &'a str {
    Some(text(with, key))
        .filter(|value| !value.is_empty())
        .unwrap_or(default)
}

/// A parameter the node cannot do without.
pub(crate) fn required<'a>(with: &'a Value, key: &str, node: &str) -> Result<&'a str, String> {
    Some(text(with, key))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{node} needs a value in `{key}`"))
}

/// A whole number parameter, written as a number or as text.
pub(crate) fn number(with: &Value, key: &str, default: i64) -> Result<i64, String> {
    match &with[key] {
        Value::Null => Ok(default),
        Value::String(text) if text.trim().is_empty() => Ok(default),
        Value::String(text) => text
            .trim()
            .parse()
            .map_err(|_| format!("`{key}` must be a whole number, got `{text}`")),
        value => value
            .as_i64()
            .or_else(|| value.as_f64().map(|number| number as i64))
            .ok_or_else(|| format!("`{key}` must be a whole number")),
    }
}

/// How a value reads as text: strings as they are, everything else as JSON.
pub(crate) fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The text a node works on: the parameter when it is filled in, otherwise the item's field.
pub(crate) fn source(
    with: &Value,
    parameter: &str,
    item: &Value,
    default_field: &str,
    node: &str,
) -> Result<String, String> {
    let written = text(with, parameter);
    if !written.is_empty() {
        return Ok(written.to_owned());
    }
    let field = text_or(with, "field", default_field);
    lookup(item, field)
        .map(display)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{node} needs text in `{parameter}` or in the item field `{field}`"))
}
