#![allow(dead_code)]
//! Pure document rules of the workflow node editor: reading and writing the canvas layout,
//! connections, task creation, formatting and execution-data helpers. Nothing here touches the
//! screen, so every rule can be tested without a window. Copied from the Dioxus editor so both
//! editors behave the same.

use crate::catalog::{NODE_TYPES, NodeType};
use serde_json::{Map, Value, json};

/// The task kinds the node library offers, in the order the Dioxus editor lists them.
pub(crate) const TASK_TYPES: [&str; 12] = [
    "call", "do", "emit", "for", "fork", "listen", "raise", "run", "set", "switch", "try", "wait",
];

pub(crate) fn form_field_label(key: &str) -> String {
    match key {
        "in" => "Input expression".to_string(),
        "as" => "Output expression".to_string(),
        "if" => "Run condition".to_string(),
        "then" => "Flow after task".to_string(),
        "each" => "Item variable".to_string(),
        "at" => "Index variable".to_string(),
        "endpoint" => "Endpoint URL".to_string(),
        "with" => "Arguments / request options".to_string(),
        "wait" => "Wait duration".to_string(),
        "try" => "Tasks to try".to_string(),
        "do" => "Nested tasks".to_string(),
        "fork" => "Parallel branches".to_string(),
        "script" => "Script".to_string(),
        "code" => "Code".to_string(),
        "output" => "Response format".to_string(),
        "method" => "HTTP method".to_string(),
        other => other
            .split('_')
            .map(|word| {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub(crate) fn is_multiline_form_field(key: &str) -> bool {
    matches!(
        key,
        "code"
            | "body"
            | "as"
            | "expression"
            | "when"
            | "until"
            | "command"
            | "condition"
            | "template"
            | "query"
            | "html"
            | "xml"
            | "markdown"
            | "text"
            | "message"
            | "instructions"
    )
}

pub(crate) fn default_form_value(value: &Value) -> Value {
    match value {
        Value::String(_) => Value::String(String::new()),
        Value::Number(number) if number.is_f64() => json!(0.0),
        Value::Number(_) => json!(0),
        Value::Bool(_) => Value::Bool(false),
        Value::Array(_) => Value::Array(Vec::new()),
        Value::Object(_) => json!({}),
        Value::Null => Value::Null,
    }
}
pub(crate) fn create_database_trigger() -> Value {
    json!({
        "type": "database",
        "name": "Database Trigger",
        "table": "",
        "events": ["INSERT", "UPDATE", "DELETE"]
    })
}

pub(crate) fn starter_document() -> Value {
    json!({
        "document": {
            "dsl":"1.0.3",
            "namespace":"default",
            "name":"new-workflow",
            "version":"1.0.0"
        },
        "do":[]
    })
}

pub(crate) fn format_duration(duration_ms: Option<i64>) -> String {
    match duration_ms {
        Some(milliseconds) if milliseconds < 1_000 => format!("{milliseconds} ms"),
        Some(milliseconds) => format!("{:.2} s", milliseconds as f64 / 1_000.0),
        None => "—".to_string(),
    }
}

pub(crate) fn format_execution_json(value: &str) -> String {
    serde_json::from_str::<Value>(value)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| value.to_string())
}

pub(crate) fn execution_data_table(value: &str) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let value = serde_json::from_str::<Value>(value).ok()?;
    let rows = match &value {
        Value::Array(rows) => rows.as_slice(),
        Value::Object(object) if object.get("data").is_some_and(Value::is_array) => {
            object.get("data")?.as_array()?.as_slice()
        }
        Value::Object(_) => std::slice::from_ref(&value),
        _ => return None,
    };
    if rows.is_empty() || rows.iter().any(|row| !row.is_object()) {
        return None;
    }
    let columns = rows
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|row| row.keys().cloned())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    if columns.is_empty() {
        return None;
    }
    let cells = rows
        .iter()
        .map(|row| {
            let object = row.as_object().expect("rows were checked as objects");
            columns
                .iter()
                .map(|column| {
                    object
                        .get(column)
                        .map(format_table_value)
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
        })
        .collect();
    Some((columns, cells))
}

pub(crate) fn format_table_value(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => String::new(),
        Value::Object(_) | Value::Array(_) => serde_json::to_string(value).unwrap_or_default(),
        _ => value.to_string(),
    }
}

pub(crate) fn execution_data_item_count(value: &str) -> usize {
    serde_json::from_str::<Value>(value)
        .ok()
        .and_then(|value| match &value {
            Value::Array(items) => Some(items.len()),
            Value::Object(object) => object.get("data").and_then(Value::as_array).map(Vec::len),
            _ => None,
        })
        .unwrap_or(1)
}
pub(crate) fn status_label(status: &str) -> &'static str {
    match status {
        "succeeded" | "success" => "Success",
        "running" => "Running",
        _ => "Failed",
    }
}

pub(crate) fn status_class(status: &str) -> &'static str {
    match status {
        "succeeded" | "success" => "workflow-logs__status workflow-logs__status--success",
        "running" => "workflow-logs__status workflow-logs__status--running",
        _ => "workflow-logs__status workflow-logs__status--failed",
    }
}

pub(crate) fn status_dot_class(status: &str) -> &'static str {
    match status {
        "succeeded" | "success" => {
            "workflow-execution-list__status workflow-execution-list__status--success"
        }
        "running" => "workflow-execution-list__status workflow-execution-list__status--running",
        _ => "workflow-execution-list__status workflow-execution-list__status--failed",
    }
}

pub(crate) fn read_canvas_positions(
    document: &Value,
    tasks: &[Value],
    start_x: f64,
) -> Vec<(f64, f64)> {
    tasks
        .iter()
        .enumerate()
        .map(|(index, task)| {
            let name = task_name(task).unwrap_or_default();
            let position =
                &document["document"]["metadata"]["ferrisflow"]["canvas"]["positions"][name];
            match (position["x"].as_f64(), position["y"].as_f64()) {
                (Some(x), Some(y)) => (x.max(0.0), y.max(0.0)),
                _ => (start_x + index as f64 * 230.0, 380.0),
            }
        })
        .collect()
}

pub(crate) fn save_canvas_positions(
    document: &mut Value,
    tasks: &[Value],
    positions: &[(f64, f64)],
) {
    if !document["document"]["metadata"].is_object() {
        document["document"]["metadata"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"].is_object() {
        document["document"]["metadata"]["ferrisflow"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"]["canvas"].is_object() {
        document["document"]["metadata"]["ferrisflow"]["canvas"] = json!({});
    }
    let node_positions = tasks
        .iter()
        .zip(positions.iter())
        .map(|(task, (x, y))| (task_name(task).unwrap_or_default(), json!({"x":x,"y":y})))
        .collect::<Map<_, _>>();
    document["document"]["metadata"]["ferrisflow"]["canvas"]["positions"] =
        Value::Object(node_positions);
}

pub(crate) fn read_canvas_connections(document: &Value, tasks: &[Value]) -> Vec<(String, String)> {
    if let Some(connections) =
        document["document"]["metadata"]["ferrisflow"]["canvas"]["connections"].as_array()
    {
        return connections
            .iter()
            .filter_map(|edge| {
                let from = edge["from"].as_str()?;
                let to = edge["to"].as_str()?;
                let source = connection_source_node(from);
                let source_exists = tasks
                    .iter()
                    .any(|task| task_name(task).as_deref() == Some(source));
                let target_exists = tasks
                    .iter()
                    .any(|task| task_name(task).as_deref() == Some(to));
                (source_exists && target_exists).then(|| (from.to_owned(), to.to_owned()))
            })
            .collect();
    }
    tasks
        .windows(2)
        .filter_map(|pair| Some((task_name(&pair[0])?, task_name(&pair[1])?)))
        .collect()
}

pub(crate) fn input_port_offsets(count: usize) -> Vec<f64> {
    (0..count)
        .map(|index| 96.0 * (index + 1) as f64 / (count + 1) as f64)
        .collect()
}

pub(crate) fn output_port_offsets(count: usize) -> Vec<f64> {
    input_port_offsets(count)
}

pub(crate) fn connection_source_id(name: &str, output_index: usize) -> String {
    if output_index == 0 {
        name.to_owned()
    } else {
        format!("{name}::{output_index}")
    }
}

pub(crate) fn split_connection_source(source: &str) -> (&str, usize) {
    source
        .rsplit_once("::")
        .and_then(|(name, index)| index.parse::<usize>().ok().map(|index| (name, index)))
        .unwrap_or((source, 0))
}

pub(crate) fn connection_source_node(source: &str) -> &str {
    split_connection_source(source).0
}

pub(crate) fn node_output_count(task: &Value) -> usize {
    let definition = task_definition(task).unwrap_or(Value::Null);
    let kind = task_type(&definition).unwrap_or_default();
    match kind {
        "switch" => definition["switch"]
            .as_array()
            .map(|branches| branches.len() + 1)
            .unwrap_or(2)
            .max(2),
        "for" | "try" => 2,
        _ => 1,
    }
}

pub(crate) fn node_output_label(kind: &str, index: usize, count: usize) -> String {
    match kind {
        "switch" if count == 2 => {
            if index == 0 {
                "true".into()
            } else {
                "false".into()
            }
        }
        "switch" => {
            if index + 1 == count {
                "default".into()
            } else {
                format!("case {}", index + 1)
            }
        }
        "for" => {
            if index == 0 {
                "loop".into()
            } else {
                "done".into()
            }
        }
        "try" => {
            if index == 0 {
                "success".into()
            } else {
                "error".into()
            }
        }
        _ => String::new(),
    }
}

pub(crate) fn canvas_node_position(
    name: &str,
    tasks: &[Value],
    positions: &[(f64, f64)],
) -> Option<(f64, f64)> {
    let name = connection_source_node(name);
    tasks
        .iter()
        .position(|task| task_name(task).as_deref() == Some(name))
        .and_then(|index| positions.get(index).copied())
}

pub(crate) fn write_canvas_node_position(document: &mut Value, name: &str, position: (f64, f64)) {
    if !document["document"]["metadata"].is_object() {
        document["document"]["metadata"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"].is_object() {
        document["document"]["metadata"]["ferrisflow"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"]["canvas"].is_object() {
        document["document"]["metadata"]["ferrisflow"]["canvas"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"]["canvas"]["positions"].is_object() {
        document["document"]["metadata"]["ferrisflow"]["canvas"]["positions"] = json!({});
    }
    document["document"]["metadata"]["ferrisflow"]["canvas"]["positions"][name] =
        json!({"x":position.0,"y":position.1});
}

pub(crate) fn add_canvas_connection(document: &mut Value, from: &str, to: &str) -> bool {
    if from == to {
        return false;
    }
    let tasks = document["do"].as_array().cloned().unwrap_or_default();
    let source_node = connection_source_node(from);
    let is_valid_source = tasks
        .iter()
        .any(|task| task_name(task).as_deref() == Some(source_node));
    let is_valid_target = tasks
        .iter()
        .any(|task| task_name(task).as_deref() == Some(to));
    if !is_valid_source || !is_valid_target {
        return false;
    }
    let mut connections = read_canvas_connections(document, &tasks);
    if connections
        .iter()
        .any(|edge| edge.0 == from && edge.1 == to)
    {
        return false;
    }
    let mut pending = vec![to.to_owned()];
    let mut visited = std::collections::HashSet::new();
    while let Some(current) = pending.pop() {
        if current == source_node || !visited.insert(current.clone()) {
            if current == source_node {
                return false;
            }
            continue;
        }
        pending.extend(
            connections
                .iter()
                .filter(|(source, _)| connection_source_node(source) == current)
                .map(|(_, target)| target.clone()),
        );
    }
    connections.push((from.to_owned(), to.to_owned()));
    write_canvas_connections(document, &connections);
    true
}

pub(crate) fn remove_specific_canvas_connection(document: &mut Value, from: &str, to: &str) {
    let tasks = document["do"].as_array().cloned().unwrap_or_default();
    let connections = read_canvas_connections(document, &tasks)
        .into_iter()
        .filter(|edge| edge.0 != from || edge.1 != to)
        .collect::<Vec<_>>();
    write_canvas_connections(document, &connections);
}

pub(crate) fn remove_canvas_connections(document: &mut Value, removed: &str, tasks: &[Value]) {
    let connections = read_canvas_connections(document, tasks);
    let incoming = connections
        .iter()
        .filter(|(_, to)| to == removed)
        .map(|(from, _)| from.clone())
        .collect::<Vec<_>>();
    let outgoing = connections
        .iter()
        .filter(|(from, _)| connection_source_node(from) == removed)
        .map(|(_, to)| to.clone())
        .collect::<Vec<_>>();
    let mut remaining = connections
        .into_iter()
        .filter(|(from, to)| connection_source_node(from) != removed && to != removed)
        .collect::<Vec<_>>();
    for from in &incoming {
        for to in &outgoing {
            if from != to
                && !remaining
                    .iter()
                    .any(|edge| edge.0 == *from && edge.1 == *to)
            {
                remaining.push((from.clone(), to.clone()));
            }
        }
    }
    write_canvas_connections(document, &remaining);
    if let Some(positions) =
        document["document"]["metadata"]["ferrisflow"]["canvas"]["positions"].as_object_mut()
    {
        positions.remove(removed);
    }
}

pub(crate) fn rename_canvas_node(document: &mut Value, old: &str, new: &str) {
    if old == new {
        return;
    }
    let tasks = document["do"].as_array().cloned().unwrap_or_default();
    let mut connections = read_canvas_connections(document, &tasks);
    for (from, to) in &mut connections {
        let (source_node, output_index) = split_connection_source(from);
        if source_node == old {
            *from = connection_source_id(new, output_index);
        }
        if to == old {
            *to = new.to_owned();
        }
    }
    write_canvas_connections(document, &connections);
    if let Some(positions) =
        document["document"]["metadata"]["ferrisflow"]["canvas"]["positions"].as_object_mut()
        && let Some(position) = positions.remove(old)
    {
        positions.insert(new.to_owned(), position);
    }
    if let Some(nodes) =
        document["document"]["metadata"]["ferrisflow"]["canvas"]["nodes"].as_object_mut()
        && let Some(node) = nodes.remove(old)
    {
        nodes.insert(new.to_owned(), node);
    }
}

/// Records which n8n node a task came from, or forgets it when `id` is `None`.
pub(crate) fn write_canvas_node_type(document: &mut Value, name: &str, id: Option<&str>) {
    if !document["document"]["metadata"]["ferrisflow"]["canvas"].is_object() {
        document["document"]["metadata"]["ferrisflow"]["canvas"] = json!({});
    }
    let canvas = &mut document["document"]["metadata"]["ferrisflow"]["canvas"];
    if !canvas["nodes"].is_object() {
        canvas["nodes"] = json!({});
    }
    match id {
        Some(id) => canvas["nodes"][name] = json!(id),
        None => {
            if let Some(nodes) = canvas["nodes"].as_object_mut() {
                nodes.remove(name);
            }
        }
    }
}

/// The n8n node a task came from, if the task was added from the node catalog.
pub(crate) fn read_canvas_node_type(document: &Value, name: &str) -> Option<&'static NodeType> {
    let id = document["document"]["metadata"]["ferrisflow"]["canvas"]["nodes"][name].as_str()?;
    NODE_TYPES.iter().find(|node| node.id == id)
}

pub(crate) fn write_canvas_connections(document: &mut Value, connections: &[(String, String)]) {
    if !document["document"]["metadata"].is_object() {
        document["document"]["metadata"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"].is_object() {
        document["document"]["metadata"]["ferrisflow"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"]["canvas"].is_object() {
        document["document"]["metadata"]["ferrisflow"]["canvas"] = json!({});
    }
    document["document"]["metadata"]["ferrisflow"]["canvas"]["connections"] = Value::Array(
        connections
            .iter()
            .map(|(from, to)| json!({"from":from,"to":to}))
            .collect(),
    );
}

pub(crate) fn node_is_disabled(document: &Value, name: &str) -> bool {
    document["document"]["metadata"]["ferrisflow"]["canvas"]["disabled_nodes"][name]
        .as_bool()
        .unwrap_or(false)
}

pub(crate) fn set_node_disabled(document: &mut Value, name: &str, disabled: bool) {
    if !document["document"]["metadata"].is_object() {
        document["document"]["metadata"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"].is_object() {
        document["document"]["metadata"]["ferrisflow"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"]["canvas"].is_object() {
        document["document"]["metadata"]["ferrisflow"]["canvas"] = json!({});
    }
    if !document["document"]["metadata"]["ferrisflow"]["canvas"]["disabled_nodes"].is_object() {
        document["document"]["metadata"]["ferrisflow"]["canvas"]["disabled_nodes"] = json!({});
    }
    document["document"]["metadata"]["ferrisflow"]["canvas"]["disabled_nodes"][name] =
        Value::Bool(disabled);
}

pub(crate) fn duplicate_task(document: &mut Value, index: usize) -> Option<usize> {
    let mut tasks = document["do"].as_array().cloned()?;
    let original = tasks.get(index)?.clone();
    let name = task_name(&original)?;
    let definition = task_definition(&original)?;
    let existing = tasks
        .iter()
        .filter_map(task_name)
        .collect::<std::collections::HashSet<_>>();
    let base = format!("{name}-copy");
    let mut duplicate_name = base.clone();
    let mut suffix = 2;
    while existing.contains(&duplicate_name) {
        duplicate_name = format!("{base}-{suffix}");
        suffix += 1;
    }
    let mut duplicate = Map::new();
    duplicate.insert(duplicate_name, definition);
    let duplicate_index = index + 1;
    tasks.insert(duplicate_index, Value::Object(duplicate));
    document["do"] = Value::Array(tasks);
    Some(duplicate_index)
}

pub(crate) fn connector_path(from: (f64, f64), to: (f64, f64)) -> String {
    let from_x = from.0 + 116.0;
    let from_y = from.1 + 48.0;
    let to_x = to.0 + 16.0;
    let to_y = to.1 + 48.0;
    let control = ((to_x - from_x).abs() * 0.45).max(35.0);
    format!(
        "M {from_x} {from_y} C {} {from_y}, {} {to_y}, {to_x} {to_y}",
        from_x + control,
        to_x - control
    )
}

pub(crate) fn connector_preview_path(from: (f64, f64), to: (f64, f64)) -> String {
    let start = (from.0 + 116.0, from.1 + 48.0);
    let end = (to.0 + 16.0, to.1 + 48.0);
    let control = ((end.0 - start.0).abs() * 0.45).max(35.0);
    format!(
        "M {} {} C {} {}, {} {}, {} {}",
        start.0,
        start.1,
        start.0 + control,
        start.1,
        end.0 - control,
        end.1,
        end.0,
        end.1
    )
}

pub(crate) fn fit_zoom(positions: &[(f64, f64)], add: (f64, f64)) -> i32 {
    let min_x = positions.iter().map(|(x, _)| *x).fold(add.0, f64::min);
    let max_x = positions
        .iter()
        .map(|(x, _)| *x + 132.0)
        .fold(add.0 + 30.0, f64::max);
    let min_y = positions.iter().map(|(_, y)| *y).fold(add.1, f64::min);
    let max_y = positions
        .iter()
        .map(|(_, y)| *y + 140.0)
        .fold(add.1 + 140.0, f64::max);
    let width = (max_x - min_x + 80.0).max(360.0);
    let height = (max_y - min_y + 80.0).max(240.0);
    let width_zoom = 1120.0 / width * 100.0;
    let height_zoom = 560.0 / height * 100.0;
    width_zoom
        .min(height_zoom)
        .min(100.0)
        .round()
        .clamp(45.0, 100.0) as i32
}

pub(crate) fn parse_document(raw: &str) -> Result<Value, String> {
    let value: Value = if raw.trim().is_empty() {
        starter_document()
    } else {
        serde_json::from_str(raw).map_err(|error| error.to_string())?
    };
    if !value["document"].is_object() || !value["do"].is_array() {
        return Err("An OWS document needs document metadata and a do task list.".into());
    }
    Ok(value)
}

pub(crate) fn task_name(task: &Value) -> Option<String> {
    task.as_object()?.keys().next().cloned()
}

pub(crate) fn task_definition(task: &Value) -> Option<Value> {
    task.get(task_name(task)?).cloned()
}

pub(crate) fn task_type(definition: &Value) -> Option<&str> {
    let object = definition.as_object()?;
    TASK_TYPES
        .iter()
        .find(|kind| **kind != "do" && object.contains_key(**kind))
        .copied()
        .or_else(|| object.contains_key("do").then_some("do"))
}

pub(crate) fn task_kind_is_supported(task: &Value) -> bool {
    task_definition(task).is_some_and(|definition| task_type(&definition).is_some())
}

pub(crate) fn trigger_kind_is_supported(trigger: &Value) -> bool {
    matches!(trigger["type"].as_str(), Some("database"))
}

pub(crate) fn replace_task_definition(
    document: &mut Value,
    index: usize,
    name: &str,
    definition: Value,
) {
    let mut task = Map::new();
    task.insert(name.to_owned(), definition);
    if let Some(tasks) = document["do"].as_array_mut()
        && let Some(slot) = tasks.get_mut(index)
    {
        *slot = Value::Object(task);
    }
}

pub(crate) fn format_json(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into())
}

pub(crate) fn format_validation_error(error: &str) -> String {
    if error.contains("workflow must define at least one task") {
        "Add at least one task to the workflow before saving.".into()
    } else {
        error.to_string()
    }
}

pub(crate) fn pretty_type(value: &str) -> String {
    let mut chars = value.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

pub(crate) fn node_icon(kind: &str) -> &'static str {
    match kind {
        "call" => "workflow",
        "fork" => "git-branch",
        "listen" => "radio",
        "raise" => "shield-alert",
        "run" => "play",
        "switch" => "git-branch",
        "wait" => "clock",
        "emit" => "radio",
        "for" => "repeat",
        "try" => "shield-alert",
        "do" => "list",
        _ => "file-pen",
    }
}

pub(crate) fn node_description(kind: &str) -> &'static str {
    match kind {
        "set" => "Set or transform workflow data",
        "call" => "Call an operation or service",
        "fork" => "Run multiple task branches in parallel",
        "listen" => "Wait for an external event",
        "raise" => "Raise a workflow error",
        "run" => "Run a script, command, container, or workflow",
        "wait" => "Pause for a duration or event",
        "emit" => "Publish a workflow event",
        "switch" => "Choose a path based on conditions",
        "for" => "Repeat steps for each item",
        "do" => "Run a group of steps in sequence",
        "try" => "Run steps with error handling",
        _ => "Add a workflow step",
    }
}
