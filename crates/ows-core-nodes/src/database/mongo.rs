//! n8n's MongoDB node: `aggregate`, `delete`, `find`, `findOneAndReplace`, `findOneAndUpdate`,
//! `insert` and `update`. The connection settings are those of n8n's credentials: either
//! `connectionString` (with `configurationType: connectionString`) or `host`, `port`, `user`,
//! `password`, and `database`; and `tls` with the PEM texts `ca`, `cert` and `key`.
//!
//! A `query` may use extended JSON (`{"$oid": ...}`, `{"$date": ...}`), and a top level `_id`
//! written as a text is an id, as in n8n.

use super::{Files, Pool, Scope, flag, items_of, port, timeout, tls};
use crate::util::*;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Bson, Document};
use mongodb::options::{ClientOptions, Credential, ServerAddress, Tls, TlsOptions};
use mongodb::sync::{Client, Collection};
use mongodb::{SearchIndexModel, SearchIndexType};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// A client, with the certificate files that last as long as it does.
#[derive(Clone)]
pub(super) struct Open {
    client: Client,
    _files: Arc<Files>,
}

/// The hosts the settings connect to, for the network policy.
pub(super) fn hosts(with: &Value) -> Vec<String> {
    if !uses_string(with) {
        return vec![text_or(with, "host", "localhost").to_owned()];
    }
    let string = text(with, "connectionString").trim();
    let rest = string.split_once("://").map_or(string, |(_, rest)| rest);
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or_default();
    authority
        .split(',')
        .map(|host| match host.strip_prefix('[') {
            Some(six) => six.split(']').next().unwrap_or_default(),
            None => host.split(':').next().unwrap_or_default(),
        })
        .map(str::to_owned)
        .collect()
}

fn uses_string(with: &Value) -> bool {
    text(with, "configurationType") == "connectionString"
        || (text(with, "host").is_empty() && !text(with, "connectionString").is_empty())
}

/// The driver's words, without the connection string, which holds the password.
fn message(error: mongodb::error::Error) -> String {
    let text = error.to_string();
    match text
        .find("mongodb://")
        .or_else(|| text.find("mongodb+srv://"))
    {
        Some(at) => format!("{}[connection string]", &text[..at]),
        None => text,
    }
}

fn connect(with: &Value) -> Result<Open, String> {
    let files = Files::new()?;
    let mut options = if uses_string(with) {
        ClientOptions::parse(required(with, "connectionString", "MongoDB")?.trim())
            .run()
            .map_err(message)?
    } else {
        let mut options = ClientOptions::default();
        options.hosts = vec![ServerAddress::Tcp {
            host: text_or(with, "host", "localhost").to_owned(),
            port: Some(port(with, "port", 27017)?),
        }];
        let user = text(with, "user").trim();
        if !user.is_empty() {
            let mut credential = Credential::default();
            credential.username = Some(user.to_owned());
            credential.password = Some(text(with, "password").to_owned());
            options.credential = Some(credential);
        }
        options
    };
    if flag(with, "tls") {
        let mut encryption = TlsOptions::default();
        encryption.allow_invalid_certificates = tls::unchecked(with).then_some(true);
        if let Some(authority) = tls::pem(with, "ca") {
            encryption.ca_file_path = Some(files.write("ca.pem", &authority)?);
        }
        match (tls::pem(with, "cert"), tls::pem(with, "key")) {
            (None, None) => {}
            (Some(certificate), Some(key)) => {
                let both = format!("{certificate}\n{key}");
                encryption.cert_key_file_path = Some(files.write("client.pem", &both)?);
            }
            _ => return Err("`cert` and `key` go together".to_owned()),
        }
        options.tls = Some(Tls::Enabled(encryption));
    }
    options.connect_timeout = Some(timeout(with)?);
    options.server_selection_timeout = Some(timeout(with)?);
    let client = Client::with_options(options).map_err(message)?;
    Ok(Open {
        client,
        _files: Arc::new(files),
    })
}

pub(super) fn run(
    with: &Value,
    input: &Value,
    pool: &Pool,
    key: String,
    most: usize,
) -> Result<Value, String> {
    let operation = text_or(with, "operation", "find");
    let kept = crate::state::lock(&pool.mongo).get(&key).cloned();
    let open = match kept {
        Some(open) => open,
        None => {
            let open = connect(with)?;
            if most > 0 {
                crate::state::lock(&pool.mongo).insert(key, open.clone());
            }
            open
        }
    };
    let client = &open.client;
    let database = match text(with, "database").trim() {
        "" => client
            .default_database()
            .ok_or("no `database` is given".to_owned())?,
        name => client.database(name),
    };
    let carry_on = flag(with, "continueOnFail");
    let items = items_of(input);
    let mut answers = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let scope = Scope {
            item,
            input,
            variables: None,
        };
        let done = scope
            .resolve(&with["collection"])
            .and_then(|name| match name {
                Value::String(name) if !name.is_empty() => Ok(name),
                _ => Err("the node needs a value in `collection`".to_owned()),
            })
            .and_then(|name| one(&database.collection(&name), operation, with, &scope));
        match done {
            Ok(mut produced) => answers.append(&mut produced),
            Err(error) if carry_on => answers.push(json!({ "error": error })),
            Err(error) if items.len() > 1 => return Err(format!("item {index}: {error}")),
            Err(error) => return Err(error),
        }
    }
    if most == 0 {
        open.client.clone().shutdown().run();
    }
    Ok(Value::Array(answers))
}

fn one(
    collection: &Collection<Document>,
    operation: &str,
    with: &Value,
    scope: &Scope,
) -> Result<Vec<Value>, String> {
    // A JSON text, or the value it stands for.
    let parsed = |value: &Value, key: &str| -> Result<Value, String> {
        match scope.resolve(value)? {
            Value::String(text) if text.trim().is_empty() => Ok(json!({})),
            Value::String(text) => serde_json::from_str(&text)
                .map_err(|error| format!("`{key}` is not valid JSON: {error}")),
            other => Ok(other),
        }
    };
    let query = || -> Result<Document, String> {
        let query = match &with["query"] {
            Value::Null => return Err("the node needs a value in `query`".to_owned()),
            query => parsed(query, "query")?,
        };
        filter(query)
    };
    let option = |key: &str| &with["options"][key];
    Ok(match operation {
        "aggregate" => {
            let stages = match parsed(&with["query"], "query")? {
                Value::Array(stages) => stages
                    .into_iter()
                    .map(document)
                    .collect::<Result<Vec<_>, _>>()?,
                _ => return Err("`query` must be a list of stages".to_owned()),
            };
            documents(collection.aggregate(stages).run().map_err(message)?)?
        }
        "find" => {
            let mut find = collection.find(query()?);
            let limit = number(&with["options"], "limit", 0)?;
            if limit > 0 {
                find = find.limit(limit);
            }
            let skip = number(&with["options"], "skip", 0)?;
            if skip > 0 {
                find = find.skip(skip.unsigned_abs());
            }
            if !option("sort").is_null() {
                find = find.sort(document(parsed(option("sort"), "sort")?)?);
            }
            if !option("projection").is_null() {
                find = find.projection(document(parsed(option("projection"), "projection")?)?);
            }
            documents(find.run().map_err(message)?)?
        }
        "delete" => {
            let query = query()?;
            // A field that was missing from the item must not select the documents without it.
            if holds_null(&query) {
                return Err(
                    "`query` holds a null, which would delete by a missing value".to_owned(),
                );
            }
            let deleted = collection.delete_many(query).run().map_err(message)?;
            vec![json!({ "deletedCount": deleted.deleted_count })]
        }
        "insert" => {
            let (item, document) = prepared(with, scope, "", false)?;
            let inserted = collection.insert_one(document).run().map_err(message)?;
            let mut item = item;
            item.insert("id".to_owned(), readable(inserted.inserted_id));
            vec![Value::Object(item)]
        }
        "update" | "findOneAndUpdate" | "findOneAndReplace" => {
            let key = match scope.resolve(&with["updateKey"])? {
                Value::String(key) => key.trim().to_owned(),
                _ => "id".to_owned(),
            };
            let (item, mut document) =
                prepared(with, scope, &key, operation != "findOneAndReplace")?;
            let selected = selector(&item, &key)?;
            if key == "_id" {
                document.remove("_id");
            }
            let upsert = scope.resolve(&with["upsert"])? == json!(true);
            match operation {
                "update" => {
                    collection
                        .update_one(selected, mongodb::bson::doc! { "$set": document })
                        .upsert(upsert)
                        .run()
                        .map_err(message)?;
                }
                "findOneAndUpdate" => {
                    collection
                        .find_one_and_update(selected, mongodb::bson::doc! { "$set": document })
                        .upsert(upsert)
                        .run()
                        .map_err(message)?;
                }
                _ => {
                    collection
                        .find_one_and_replace(selected, document)
                        .upsert(upsert)
                        .run()
                        .map_err(message)?;
                }
            }
            vec![Value::Object(item)]
        }
        "listSearchIndexes" => {
            let mut list = collection.list_search_indexes();
            if let Some(name) = index_name(with, scope)? {
                list = list.name(name);
            }
            documents(list.run().map_err(message)?)?
        }
        "createSearchIndex" => {
            let name = required_index_name(with, scope)?;
            let kind = match scope.resolve(&with["indexType"])? {
                Value::Null => SearchIndexType::VectorSearch,
                Value::String(kind) if kind == "vectorSearch" => SearchIndexType::VectorSearch,
                Value::String(kind) if kind == "search" => SearchIndexType::Search,
                _ => return Err("`indexType` must be `vectorSearch` or `search`".to_owned()),
            };
            let model = SearchIndexModel::builder()
                .name(name.clone())
                .definition(index_definition(with, scope)?)
                .index_type(kind)
                .build();
            collection
                .create_search_index(model)
                .run()
                .map_err(message)?;
            vec![json!({ "indexName": name })]
        }
        "updateSearchIndex" => {
            let name = required_index_name(with, scope)?;
            collection
                .update_search_index(name.clone(), index_definition(with, scope)?)
                .run()
                .map_err(message)?;
            vec![json!({ name: true })]
        }
        "dropSearchIndex" => {
            let name = required_index_name(with, scope)?;
            collection
                .drop_search_index(name.clone())
                .run()
                .map_err(message)?;
            vec![json!({ name: true })]
        }
        other => {
            return Err(format!(
                "there is no operation `{other}`; use aggregate, delete, find, findOneAndReplace, findOneAndUpdate, insert, update, createSearchIndex, dropSearchIndex, listSearchIndexes or updateSearchIndex"
            ));
        }
    })
}

/// The search index the node names, which n8n calls `indexNameRequired` where it must be there.
fn index_name(with: &Value, scope: &Scope) -> Result<Option<String>, String> {
    let given = if with["indexNameRequired"].is_null() {
        &with["indexName"]
    } else {
        &with["indexNameRequired"]
    };
    Ok(match scope.resolve(given)? {
        Value::String(name) if !name.is_empty() => Some(name),
        _ => None,
    })
}

fn required_index_name(with: &Value, scope: &Scope) -> Result<String, String> {
    index_name(with, scope)?.ok_or("the node needs a value in `indexName`".to_owned())
}

/// `indexDefinition`, with `$1`, `$2`... replaced by the `indexDefinitionParameters` wherever
/// one of them is a whole name or value.
fn index_definition(with: &Value, scope: &Scope) -> Result<Document, String> {
    let parsed = |key: &str, empty: Value| -> Result<Value, String> {
        match scope.resolve(&with[key])? {
            Value::Null => Ok(empty),
            Value::String(text) if text.trim().is_empty() => Ok(empty),
            Value::String(text) => serde_json::from_str(&text)
                .map_err(|error| format!("`{key}` is not valid JSON: {error}")),
            other => Ok(other),
        }
    };
    let Value::Array(parameters) = parsed("indexDefinitionParameters", json!([]))? else {
        return Err("`indexDefinitionParameters` must be a list".to_owned());
    };
    let definition = parsed("indexDefinition", Value::Null)?;
    if definition.is_null() {
        return Err("the node needs a value in `indexDefinition`".to_owned());
    }
    document(substituted(definition, &parameters)?)
}

pub(super) fn substituted(value: Value, parameters: &[Value]) -> Result<Value, String> {
    let parameter = |text: &str| -> Result<Option<Value>, String> {
        let Some(number) = text
            .strip_prefix('$')
            .and_then(|digits| digits.parse::<usize>().ok())
        else {
            return Ok(None);
        };
        number
            .checked_sub(1)
            .and_then(|index| parameters.get(index))
            .cloned()
            .map(Some)
            .ok_or(format!("there is no parameter `{text}`"))
    };
    Ok(match value {
        Value::String(text) => parameter(&text)?.unwrap_or(Value::String(text)),
        Value::Array(values) => Value::Array(
            values
                .into_iter()
                .map(|value| substituted(value, parameters))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(fields) => {
            let mut replaced = Map::new();
            for (name, value) in fields {
                let name = match parameter(&name)? {
                    Some(Value::String(name)) => name,
                    Some(_) => return Err(format!("`{name}` stands for a name, so must be text")),
                    None => name,
                };
                replaced.insert(name, substituted(value, parameters)?);
            }
            Value::Object(replaced)
        }
        other => other,
    })
}

/// The fields of the item that `fields` names, as they are passed on and as they are written.
fn prepared(
    with: &Value,
    scope: &Scope,
    key: &str,
    update: bool,
) -> Result<(Map<String, Value>, Document), String> {
    let list = |value: &Value| -> Vec<String> {
        value
            .as_str()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|field| !field.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let mut fields = list(&scope.resolve(&with["fields"])?);
    if fields.is_empty() {
        return Err("the node needs the names of the `fields` to write".to_owned());
    }
    if !key.is_empty() && !fields.iter().any(|field| field == key) {
        fields.push(key.to_owned());
    }
    let dotted = with["options"]["useDotNotation"] == json!(true);
    let dates = list(&with["options"]["dateFields"]);
    let mut item = Map::new();
    let mut document = Document::new();
    for field in fields {
        let value = if dotted {
            lookup(scope.item, &field).cloned()
        } else {
            scope.item.get(&field).cloned()
        }
        .unwrap_or(Value::Null);
        let written = match value.as_str() {
            Some(date) if dates.contains(&field) => Bson::DateTime(
                mongodb::bson::DateTime::parse_rfc3339_str(date)
                    .map_err(|_| format!("`{field}` is not a date and time: `{date}`"))?,
            ),
            _ => bson(value.clone())?,
        };
        // An update's `a.b` sets one field inside `a`; otherwise it names a nested document.
        if dotted && !update {
            nest(&mut document, &field, written);
        } else {
            document.insert(field.clone(), written);
        }
        item.insert(field, value);
    }
    Ok((item, document))
}

fn nest(document: &mut Document, path: &str, value: Bson) {
    match path.split_once('.') {
        None => {
            document.insert(path, value);
        }
        Some((first, rest)) => {
            if !matches!(document.get(first), Some(Bson::Document(_))) {
                document.insert(first, Document::new());
            }
            if let Ok(inner) = document.get_document_mut(first) {
                nest(inner, rest, value);
            }
        }
    }
}

/// The filter that finds the document an item updates.
fn selector(item: &Map<String, Value>, key: &str) -> Result<Document, String> {
    if key.is_empty() || key.starts_with('$') {
        return Err("`updateKey` must name a field of the document".to_owned());
    }
    let value = item.get(key).cloned().unwrap_or(Value::Null);
    if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
        return Err(format!(
            "the value of `{key}` must be a text, number or boolean"
        ));
    }
    let value = match (key, value.as_str()) {
        ("_id", Some(id)) => Bson::ObjectId(
            ObjectId::parse_str(id).map_err(|_| "`_id` is not an ObjectId".to_owned())?,
        ),
        _ => bson(value)?,
    };
    let mut selected = Document::new();
    selected.insert(key, value);
    Ok(selected)
}

fn bson(value: Value) -> Result<Bson, String> {
    Bson::try_from(value).map_err(|error| error.to_string())
}

fn document(value: Value) -> Result<Document, String> {
    match bson(value)? {
        Bson::Document(document) => Ok(document),
        _ => Err("a JSON object is expected".to_owned()),
    }
}

fn filter(query: Value) -> Result<Document, String> {
    let mut query = document(query)?;
    if let Some(Bson::String(id)) = query.get("_id") {
        let id = ObjectId::parse_str(id).map_err(|_| "`_id` is not an ObjectId".to_owned())?;
        query.insert("_id", id);
    }
    Ok(query)
}

fn holds_null(document: &Document) -> bool {
    fn null(value: &Bson) -> bool {
        match value {
            Bson::Null => true,
            Bson::Document(document) => holds_null(document),
            Bson::Array(values) => values.iter().any(null),
            _ => false,
        }
    }
    document.values().any(null)
}

fn documents(cursor: mongodb::sync::Cursor<Document>) -> Result<Vec<Value>, String> {
    cursor
        .map(|document| Ok(readable(Bson::Document(document.map_err(message)?))))
        .collect()
}

/// A value as n8n hands it on: ids and dates as texts.
fn readable(value: Bson) -> Value {
    match value {
        Bson::ObjectId(id) => json!(id.to_hex()),
        Bson::DateTime(date) => date
            .try_to_rfc3339_string()
            .map_or(Value::Null, Value::String),
        Bson::Binary(binary) => {
            use base64::Engine as _;
            json!(base64::engine::general_purpose::STANDARD.encode(binary.bytes))
        }
        Bson::Document(document) => Value::Object(
            document
                .into_iter()
                .map(|(key, value)| (key, readable(value)))
                .collect(),
        ),
        Bson::Array(values) => Value::Array(values.into_iter().map(readable).collect()),
        other => other.into_relaxed_extjson(),
    }
}
