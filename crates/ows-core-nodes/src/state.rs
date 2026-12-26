//! What a session remembers between tasks and runs (files, data tables, execution data), and the
//! nodes that use it or talk to the person running the workflow.

use crate::binary::{Binary, MAX_FILE_BYTES, file_in};
use crate::util::*;
use crate::{Field, FieldKind, Host, Question};
use chrono::{SecondsFormat, Utc};
use ows_core::RuntimePolicy;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The state the nodes share. The playground keeps one for as long as it is open.
#[derive(Default)]
pub struct Session {
    /// The folder files live in. Without one they stay in memory.
    files_dir: Option<PathBuf>,
    allow_commands: bool,
    /// Which network destinations the nodes may reach. None, unless the host says so.
    network: RuntimePolicy,
    memory_files: Mutex<BTreeMap<String, Vec<u8>>>,
    tables: Mutex<BTreeMap<String, Vec<Map<String, Value>>>>,
    last_row: AtomicU64,
    execution_data: Mutex<Map<String, Value>>,
    minutes_saved: AtomicI64,
    /// Database connections kept open between tasks.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) connections: std::sync::Arc<crate::database::Pool>,
    #[cfg(not(target_family = "wasm"))]
    app_database: Option<std::sync::Arc<dyn crate::AppDatabase>>,
    /// SQLite files outside the files folder that the host has set up by name.
    #[cfg(not(target_family = "wasm"))]
    database_files: Vec<PathBuf>,
}

/// A lock that a panic elsewhere does not spoil: what it guards is only ever replaced whole.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Session {
    /// Keeps files in `folder` instead of in memory.
    #[must_use]
    pub fn with_files_in(mut self, folder: PathBuf) -> Self {
        self.files_dir = Some(folder);
        self
    }

    /// Lets `core.sqlite` open this one file, wherever it is. The host names it, not the
    /// workflow.
    #[cfg(not(target_family = "wasm"))]
    #[must_use]
    pub fn allowing_database_file(mut self, file: PathBuf) -> Self {
        self.database_files.push(file);
        self
    }

    /// Where the SQLite database a node names is.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn database_path(&self, name: &str) -> Result<PathBuf, String> {
        match self
            .database_files
            .iter()
            .find(|file| file.as_os_str() == name)
        {
            Some(file) => Ok(file.clone()),
            None => self.disk_path(name),
        }
    }

    /// Lends `database` to the `core.database` node.
    #[cfg(not(target_family = "wasm"))]
    #[must_use]
    pub fn with_app_database(mut self, database: std::sync::Arc<dyn crate::AppDatabase>) -> Self {
        self.app_database = Some(database);
        self
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn app_database(&self) -> Option<&dyn crate::AppDatabase> {
        self.app_database.as_deref()
    }

    /// Lets workflows run programs and use SSH on this machine. Off unless the person running
    /// them turns it on, because a workflow can come from anywhere.
    #[must_use]
    pub fn allowing_commands(mut self, allow: bool) -> Self {
        self.allow_commands = allow;
        self
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn commands_allowed(&self) -> bool {
        self.allow_commands
    }

    /// Lets the nodes reach the network as `policy` allows: its `allow_network` and
    /// `allowed_hosts`. Give it the runtime's own policy.
    #[must_use]
    pub fn with_network(mut self, policy: RuntimePolicy) -> Self {
        self.network = policy;
        self
    }

    /// Refuses a host the network policy does not allow.
    pub(crate) fn allow_host(&self, host: &str) -> Result<(), String> {
        if self.network.host_allowed(host) {
            Ok(())
        } else {
            Err(format!(
                "the runtime's network policy does not allow connecting to `{host}`"
            ))
        }
    }

    /// The minutes the Track Time Saved node has counted.
    pub fn minutes_saved(&self) -> i64 {
        self.minutes_saved.load(Ordering::Relaxed)
    }

    /// The custom data the Execution Data node has saved.
    pub fn execution_data(&self) -> Map<String, Value> {
        lock(&self.execution_data).clone()
    }

    /// The names of a path inside the files folder. Paths that could leave it are refused, and so
    /// is Git's own folder, whose files can make Git run programs.
    fn parts(path: &str) -> Result<Vec<String>, String> {
        let refused = |why: &str| Err(format!("`{path}` {why}"));
        if path.starts_with(['/', '\\', '~']) || path.contains(':') || path.contains('\0') {
            return refused("must be a relative path inside the files folder");
        }
        let mut parts = Vec::new();
        for part in path.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => return refused("cannot use `..`"),
                // `GIT~1` is the short name Windows gives `.git`.
                part if part
                    .trim_end_matches(['.', ' '])
                    .eq_ignore_ascii_case(".git")
                    || part.eq_ignore_ascii_case("git~1") =>
                {
                    return refused("cannot reach into a `.git` folder");
                }
                part => parts.push(part.to_owned()),
            }
        }
        Ok(parts)
    }

    /// The place on disk for a path inside the files folder, without following any link.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn disk_path(&self, path: &str) -> Result<PathBuf, String> {
        let root = self
            .files_dir
            .as_ref()
            .ok_or("there is no files folder to work in")?;
        std::fs::create_dir_all(root)
            .map_err(|error| format!("cannot create the files folder: {error}"))?;
        let mut full = root
            .canonicalize()
            .map_err(|error| format!("cannot open the files folder: {error}"))?;
        for part in Self::parts(path)? {
            full.push(part);
            if full
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
            {
                return Err(format!(
                    "`{path}` goes through a link, which is not allowed"
                ));
            }
        }
        Ok(full)
    }

    pub(crate) fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        let name = Self::parts(path)?.join("/");
        if name.is_empty() {
            return Err("a file path is needed".to_owned());
        }
        #[cfg(not(target_family = "wasm"))]
        if self.files_dir.is_some() {
            let full = self.disk_path(path)?;
            let metadata = full
                .metadata()
                .map_err(|error| format!("cannot read `{path}`: {error}"))?;
            if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
                return Err(format!("`{path}` is not a file of 50 MB or less"));
            }
            return std::fs::read(full).map_err(|error| format!("cannot read `{path}`: {error}"));
        }
        lock(&self.memory_files)
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("there is no file `{path}`"))
    }

    pub(crate) fn write_file(&self, path: &str, data: Vec<u8>) -> Result<(), String> {
        let name = Self::parts(path)?.join("/");
        if name.is_empty() {
            return Err("a file path is needed".to_owned());
        }
        if data.len() as u64 > MAX_FILE_BYTES {
            return Err("files are limited to 50 MB".to_owned());
        }
        #[cfg(not(target_family = "wasm"))]
        if self.files_dir.is_some() {
            let full = self.disk_path(path)?;
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot write `{path}`: {error}"))?;
            }
            return std::fs::write(full, data)
                .map_err(|error| format!("cannot write `{path}`: {error}"));
        }
        lock(&self.memory_files).insert(name, data);
        Ok(())
    }
}

pub(crate) fn read_write_file(
    with: &Value,
    input: &Value,
    session: &Session,
) -> Result<Value, String> {
    let property = text_or(with, "property", "file");
    let path = required(with, "path", "Read/Write Files")?;
    match text_or(with, "operation", "write") {
        "read" => {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned();
            let file = Binary {
                name,
                data: session.read_file(path)?,
            };
            Ok(json!([{ property: file.to_value() }]))
        }
        "write" => {
            // The item's file if it has one, otherwise the data itself as JSON.
            let first = items(input).into_iter().next().unwrap_or(Value::Null);
            let data = match file_in(&first, property, "Read/Write Files") {
                Ok(file) => file.data,
                Err(_) => serde_json::to_vec_pretty(input).map_err(|error| error.to_string())?,
            };
            let bytes = data.len();
            session.write_file(path, data)?;
            Ok(json!([{ "path": path, "bytes": bytes }]))
        }
        other => Err(format!(
            "Read/Write Files has no operation `{other}`; use read or write"
        )),
    }
}

fn matches_filter(row: &Map<String, Value>, filter: &Map<String, Value>) -> bool {
    // Compared as text, because the settings form writes `1` as "1".
    filter.iter().all(|(key, value)| {
        row.get(key)
            .is_some_and(|found| display(found) == display(value))
    })
}

fn object_parameter(with: &Value, key: &str) -> Result<Map<String, Value>, String> {
    match &with[key] {
        Value::Object(fields) => Ok(fields.clone()),
        Value::Null => Ok(Map::new()),
        Value::String(text) if text.trim().is_empty() => Ok(Map::new()),
        Value::String(text) => serde_json::from_str(text)
            .map_err(|error| format!("`{key}` must be a JSON object: {error}")),
        _ => Err(format!("`{key}` must be a JSON object")),
    }
}

/// A table of rows that lasts as long as the session, like n8n's Data Table.
pub(crate) fn data_table(with: &Value, input: &Value, session: &Session) -> Result<Value, String> {
    let name = text_or(with, "table", "default").to_owned();
    let filter = object_parameter(with, "filter")?;
    let values = object_parameter(with, "values")?;
    let operation = text_or(with, "operation", "insert");
    let mut tables = lock(&session.tables);
    let table = tables.entry(name).or_default();
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let insert = |table: &mut Vec<Map<String, Value>>, mut row: Map<String, Value>| {
        let id = session.last_row.fetch_add(1, Ordering::Relaxed) + 1;
        row.insert("id".to_owned(), json!(id));
        row.insert("createdAt".to_owned(), json!(now));
        row.insert("updatedAt".to_owned(), json!(now));
        table.push(row.clone());
        Value::Object(row)
    };
    let changes = |filter: &Map<String, Value>| {
        if filter.is_empty() {
            Err(format!(
                "Data Table needs a `filter` to {operation}, so it cannot change every row by accident"
            ))
        } else {
            Ok(())
        }
    };
    let result: Vec<Value> = match operation {
        "insert" => {
            let mut rows: Vec<Map<String, Value>> = items(input)
                .into_iter()
                .map(|item| {
                    let mut row = object(item);
                    row.extend(values.clone());
                    row
                })
                .collect();
            if rows.is_empty() && !values.is_empty() {
                rows.push(values.clone());
            }
            rows.into_iter().map(|row| insert(table, row)).collect()
        }
        "get" => table
            .iter()
            .filter(|row| matches_filter(row, &filter))
            .cloned()
            .map(Value::Object)
            .collect(),
        "update" | "upsert" => {
            changes(&filter)?;
            let mut updated = Vec::new();
            for row in table.iter_mut().filter(|row| matches_filter(row, &filter)) {
                row.extend(values.clone());
                row.insert("updatedAt".to_owned(), json!(now));
                updated.push(Value::Object(row.clone()));
            }
            if updated.is_empty() && operation == "upsert" {
                let mut row = filter.clone();
                row.extend(values.clone());
                updated.push(insert(table, row));
            }
            updated
        }
        "delete" => {
            changes(&filter)?;
            let (deleted, kept): (Vec<_>, Vec<_>) = std::mem::take(table)
                .into_iter()
                .partition(|row| matches_filter(row, &filter));
            *table = kept;
            deleted.into_iter().map(Value::Object).collect()
        }
        other => {
            return Err(format!(
                "Data Table has no operation `{other}`; use insert, get, update, upsert or delete"
            ));
        }
    };
    Ok(Value::Array(result))
}

pub(crate) fn debug_helper(with: &Value, input: &Value) -> Result<Value, String> {
    if with["throwError"].as_bool() == Some(true) {
        return Err(text_or(with, "message", "Debug Helper was asked to fail").to_owned());
    }
    Ok(input.clone())
}

/// Records metrics or outputs on the items, as n8n's evaluation does with its test data.
pub(crate) fn evaluation(with: &Value, input: &Value) -> Result<Value, String> {
    let values = object_parameter(with, "values")?;
    if values.is_empty() {
        return Ok(input.clone());
    }
    if text(with, "operation") != "setOutputs"
        && let Some((name, value)) = values.iter().find(|(_, value)| !value.is_number())
    {
        return Err(format!(
            "Evaluation: the metric `{name}` must be a number, got {value}"
        ));
    }
    Ok(Value::Array(
        items_or_empty(input)
            .into_iter()
            .map(|item| {
                let mut fields = object(item);
                fields.extend(values.clone());
                Value::Object(fields)
            })
            .collect(),
    ))
}

pub(crate) fn execution_data(
    with: &Value,
    input: &Value,
    session: &Session,
) -> Result<Value, String> {
    for (key, value) in object_parameter(with, "data")? {
        // The limits n8n puts on custom execution data.
        if key.len() > 50 || display(&value).len() > 512 {
            return Err(format!(
                "Execution Data: `{key}` is too long (names up to 50 and values up to 512 characters)"
            ));
        }
        lock(&session.execution_data).insert(key, value);
    }
    Ok(input.clone())
}

pub(crate) fn time_saved(with: &Value, input: &Value, session: &Session) -> Result<Value, String> {
    let minutes = number(with, "minutes", 0)?.max(0);
    session.minutes_saved.fetch_add(minutes, Ordering::Relaxed);
    Ok(input.clone())
}

/// The playground has no webhook caller to answer, so this checks the response and passes the
/// data on, as n8n's node does.
pub(crate) fn respond_to_webhook(with: &Value, input: &Value) -> Result<Value, String> {
    let respond_with = text_or(with, "respondWith", "allIncomingItems");
    if ![
        "allIncomingItems",
        "firstIncomingItem",
        "json",
        "text",
        "noData",
    ]
    .contains(&respond_with)
    {
        return Err(format!(
            "Respond to Webhook cannot respond with `{respond_with}`"
        ));
    }
    let status = number(with, "statusCode", 200)?;
    if !(100..600).contains(&status) {
        return Err(format!(
            "Respond to Webhook: {status} is not an HTTP status code"
        ));
    }
    if respond_with == "json"
        && let Value::String(body) = &with["body"]
    {
        serde_json::from_str::<Value>(body)
            .map_err(|error| format!("Respond to Webhook: the body is not JSON: {error}"))?;
    }
    Ok(input.clone())
}

pub(crate) async fn form(with: &Value, host: &dyn Host) -> Result<Value, String> {
    let fields = with["fields"]
        .as_array()
        .filter(|fields| !fields.is_empty())
        .ok_or("n8n Form needs at least one entry in `fields`")?
        .iter()
        .map(|field| {
            let name = required(field, "name", "n8n Form")?;
            Ok(Field {
                name: name.to_owned(),
                label: text_or(field, "label", name).to_owned(),
                kind: match text(field, "type") {
                    "number" => FieldKind::Number,
                    "boolean" => FieldKind::Boolean,
                    _ => FieldKind::Text,
                },
                default: display(&field["default"]),
                required: field["required"].as_bool() == Some(true),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let question = Question {
        title: text_or(with, "title", "Form").to_owned(),
        description: text(with, "description").to_owned(),
        fields,
    };
    let answers = host.ask(question).await?;
    Ok(json!([answers]))
}

pub(crate) async fn chat(with: &Value, host: &dyn Host) -> Result<Value, String> {
    let message = required(with, "message", "Chat")?.to_owned();
    if text(with, "operation") == "send" {
        return Ok(json!([{ "message": message }]));
    }
    let question = Question {
        title: "Chat".to_owned(),
        description: message,
        fields: vec![Field {
            name: "chatInput".to_owned(),
            label: "Your reply".to_owned(),
            kind: FieldKind::Text,
            default: String::new(),
            required: true,
        }],
    };
    let answers = host.ask(question).await?;
    Ok(json!([answers]))
}

/// The rule-based checks of n8n's Guardrails node: keywords, personal data, secrets, links and
/// patterns. The checks n8n gives to a language model are not available here.
pub(crate) fn guardrails(with: &Value, input: &Value) -> Result<Value, String> {
    if let Some(check) = ["jailbreak", "nsfw", "topics", "custom"]
        .iter()
        .find(|check| with[**check].as_bool() == Some(true))
    {
        return Err(format!(
            "Guardrails: the `{check}` check needs a language model, which this runner does not have"
        ));
    }
    let mut rules: Vec<(String, String)> = Vec::new();
    for keyword in with["keywords"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|k| !k.is_empty())
    {
        rules.push((
            "keyword".to_owned(),
            format!("(?i){}", regex::escape(keyword)),
        ));
    }
    if with["pii"].as_bool() == Some(true) {
        for (name, pattern) in [
            ("email", r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}"),
            ("creditCard", r"\b(?:\d[ -]?){13,19}\b"),
            ("ssn", r"\b\d{3}-\d{2}-\d{4}\b"),
            (
                "ipAddress",
                r"\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b",
            ),
            (
                "phone",
                r"(?:\+\d{1,3}[ .-]?)?\(?\b\d{3}\)?[ .-]\d{3}[ .-]\d{4}\b",
            ),
        ] {
            rules.push((name.to_owned(), pattern.to_owned()));
        }
    }
    if with["secretKeys"].as_bool() == Some(true) {
        for pattern in [
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\bsk-[A-Za-z0-9_-]{16,}",
            r"\bgh[pousr]_[A-Za-z0-9]{20,}",
            r"\bxox[abprs]-[A-Za-z0-9-]{10,}",
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
            r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{16,}",
        ] {
            rules.push(("secretKey".to_owned(), pattern.to_owned()));
        }
    }
    if with["urls"].as_bool() == Some(true) {
        rules.push(("url".to_owned(), r"(?i)\bhttps?://\S+".to_owned()));
    }
    for pattern in with["regex"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|p| !p.is_empty())
    {
        rules.push(("regex".to_owned(), pattern.to_owned()));
    }
    if rules.is_empty() {
        return Err("Guardrails needs at least one check: `keywords`, `pii`, `secretKeys`, `urls` or `regex`".to_owned());
    }
    let rules = rules
        .into_iter()
        .map(|(name, pattern)| {
            regex::Regex::new(&pattern)
                .map(|pattern| (name, pattern))
                .map_err(|error| format!("Guardrails: {error}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let sanitize = text(with, "operation") == "sanitize";
    items_or_empty(input)
        .into_iter()
        .map(|item| {
            let original = source(with, "text", &item, "text", "Guardrails")?;
            let mut cleaned = original.clone();
            let mut violations = Vec::new();
            for (name, pattern) in &rules {
                let real = |found: &str| name != "creditCard" || luhn(found);
                let count = pattern
                    .find_iter(&original)
                    .filter(|found| real(found.as_str()))
                    .count();
                if count > 0 {
                    violations.push(json!({ "type": name, "count": count }));
                    cleaned = pattern
                        .replace_all(&cleaned, |found: &regex::Captures<'_>| {
                            if real(&found[0]) {
                                format!("<{}>", name.to_uppercase())
                            } else {
                                found[0].to_owned()
                            }
                        })
                        .into_owned();
                }
            }
            let mut fields = object(item);
            if sanitize {
                fields.insert("text".to_owned(), json!(cleaned));
            } else {
                fields.insert("passed".to_owned(), json!(violations.is_empty()));
            }
            fields.insert("violations".to_owned(), json!(violations));
            Ok(Value::Object(fields))
        })
        .collect::<Result<Vec<_>, String>>()
        .map(Value::Array)
}

/// The check digit test that tells card numbers from other long numbers.
fn luhn(text: &str) -> bool {
    let digits: Vec<u32> = text.chars().filter_map(|c| c.to_digit(10)).collect();
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(index, digit)| {
            if index % 2 == 1 {
                let double = digit * 2;
                if double > 9 { double - 9 } else { double }
            } else {
                *digit
            }
        })
        .sum();
    digits.len() >= 13 && sum.is_multiple_of(10)
}
