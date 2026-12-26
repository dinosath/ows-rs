//! The n8n core nodes that OWS has no task for, as `core.<name>` functions.
//!
//! A workflow uses one as `{"call": "core.sort", "with": {"key": "name"}}`. The data is handled
//! the way n8n handles it: an array is a list of items, a single object is one item, and each
//! function returns the items it produced. Files travel inside items as
//! `{"fileName": ..., "mimeType": ..., "data": <base64>}`.
//!
//! Nodes that open TCP connections, run programs or open database files (FTP, SMTP, LDAP, SSH,
//! Git, Postgres, MySQL, SQLite) are only available natively. Programs and SSH also need the host to allow them, and files stay inside
//! one folder, because a workflow may come from anywhere.

mod binary;
mod crypto;
mod data;
#[cfg(not(target_family = "wasm"))]
mod database;
pub mod host;
mod markup;
mod runtime;
mod script;
mod state;
#[cfg(not(target_family = "wasm"))]
mod system;
mod time;
mod util;

#[cfg(not(target_family = "wasm"))]
pub use database::Trigger as PostgresTrigger;
#[cfg(not(target_family = "wasm"))]
pub(crate) use database::VARIABLES;
#[cfg(not(target_family = "wasm"))]
pub use database::{AppDatabase, AppDialect, AppStatement};
pub use runtime::{NODES, register};
pub use script::run_code;
pub use state::Session;
#[cfg(not(target_family = "wasm"))]
pub use system::{CommandOutput, blocking, run_command};

use serde_json::{Map, Value};

/// A future of a [`Host`]. In a web page it cannot move between threads.
#[cfg(not(target_family = "wasm"))]
pub type HostFuture<'a, T> = futures_util::future::BoxFuture<'a, T>;
/// A future of a [`Host`]. In a web page it cannot move between threads.
#[cfg(target_family = "wasm")]
pub type HostFuture<'a, T> = futures_util::future::LocalBoxFuture<'a, T>;

/// What the program running a workflow provides to the nodes.
pub trait Host: Send + Sync {
    /// Downloads a page, for the nodes that read from the web.
    fn http_get(&self, url: String) -> HostFuture<'_, Result<String, String>>;

    /// Asks the person running the workflow, for the form and chat nodes.
    fn ask(&self, question: Question) -> HostFuture<'_, Result<Map<String, Value>, String>>;
}

/// A form the person running the workflow is asked to fill in.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub title: String,
    pub description: String,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub label: String,
    pub kind: FieldKind,
    pub default: String,
    pub required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Number,
    Boolean,
}

/// Whether the parameter `key` of the node `name` holds code or expressions of the node's own,
/// which the caller must pass through as written instead of evaluating them against the workflow
/// data first.
pub fn is_raw_parameter(name: &str, key: &str) -> bool {
    match name {
        // These run once for each item, so what the operation reads is evaluated per item. The
        // connection, and with it `credentials` and `$secrets`, is evaluated beforehand.
        "core.redis" => matches!(
            key,
            "key"
                | "value"
                | "propertyName"
                | "keyPattern"
                | "list"
                | "channel"
                | "messageData"
                | "ttl"
                | "expire"
                | "tail"
                | "getValues"
                | "valueIsJSON"
        ),
        "core.mongodb" => matches!(
            key,
            "collection"
                | "query"
                | "fields"
                | "updateKey"
                | "upsert"
                | "options"
                | "indexName"
                | "indexNameRequired"
                | "indexType"
                | "indexDefinition"
                | "indexDefinitionParameters"
        ),
        _ => {
            matches!(
                key,
                "condition"
                    | "code"
                    | "template"
                    | "where"
                    | "options"
                    | "queryReplacement"
                    | "valuesToSend"
                    | "startAfter"
                    | "params"
                    | "statements"
            ) || (key == "columns" && is_database(name))
        }
    }
}

fn is_database(name: &str) -> bool {
    matches!(
        name,
        "core.database"
            | "core.postgres"
            | "core.mysql"
            | "core.sqlite"
            | "core.microsoftSql"
            | "core.oracle"
    )
}

/// Runs the node function `name` with its parameters on the input data.
pub async fn run(
    name: &str,
    with: &Value,
    input: &Value,
    session: &Session,
    host: &dyn Host,
) -> Result<Value, String> {
    // The database nodes check the host themselves, after their settings are put together.
    match name {
        "core.ftp" | "core.sendEmail" | "core.ssh" => {
            session.allow_host(with["host"].as_str().unwrap_or_default())?;
        }
        "core.ldap" => session.allow_host(url_host(with["url"].as_str().unwrap_or_default()))?,
        "core.rss" => session.allow_host(url_host(with["url"].as_str().unwrap_or_default()))?,
        "core.git" if with["operation"] == "clone" => {
            session.allow_host(url_host(with["url"].as_str().unwrap_or_default()))?;
        }
        _ => {}
    }
    match name {
        "core.noop" => Ok(input.clone()),
        "core.aggregate" => data::aggregate(with, input),
        "core.compareDatasets" => data::compare_datasets(with, input),
        "core.filter" => data::filter(with, input),
        "core.limit" => data::limit(with, input),
        "core.merge" => data::merge(with, input),
        "core.removeDuplicates" => data::remove_duplicates(with, input),
        "core.renameKeys" => data::rename_keys(with, input),
        "core.sort" => data::sort(with, input),
        "core.splitOut" => data::split_out(with, input),
        "core.summarize" => data::summarize(with, input),
        "core.dateTime" => time::date_time(with, input),
        "core.totp" => crypto::totp(with),
        "core.crypto" => crypto::crypto(with, input),
        "core.jwt" => crypto::jwt(with),
        "core.html" => markup::html(with, input),
        "core.xml" => markup::xml(with, input),
        "core.markdown" => markup::markdown(with, input),
        "core.rss" => markup::rss(with, host).await,
        "core.compression" => binary::compression(with, input),
        "core.convertToFile" => binary::convert_to_file(with, input),
        "core.editImage" => binary::edit_image(with, input),
        "core.extractFromFile" => binary::extract_from_file(with, input),
        "core.readWriteFile" => state::read_write_file(with, input, session),
        "core.aiTransform" => script::ai_transform(with, input).await,
        "core.chat" => state::chat(with, host).await,
        "core.dataTable" => state::data_table(with, input, session),
        "core.debugHelper" => state::debug_helper(with, input),
        "core.evaluation" => state::evaluation(with, input),
        "core.executionData" => state::execution_data(with, input, session),
        "core.form" => state::form(with, host).await,
        "core.guardrails" => state::guardrails(with, input),
        "core.respondToWebhook" => state::respond_to_webhook(with, input),
        "core.timeSaved" => state::time_saved(with, input, session),
        #[cfg(not(target_family = "wasm"))]
        "core.ftp" | "core.git" | "core.ldap" | "core.sendEmail" | "core.ssh" => {
            system::run(name, with, input, session).await
        }
        #[cfg(not(target_family = "wasm"))]
        "core.database" => match session.app_database() {
            Some(database) => database::app::run(with, input, database).await,
            None => Err("`core.database` needs a program that lends it a database".to_owned()),
        },
        #[cfg(not(target_family = "wasm"))]
        "core.microsoftSql" | "core.mongodb" | "core.mysql" | "core.oracle" | "core.postgres"
        | "core.redis" | "core.sqlite" => database::run(name, with, input, session).await,
        #[cfg(target_family = "wasm")]
        "core.ftp" | "core.git" | "core.ldap" | "core.sendEmail" | "core.ssh" | "core.mysql"
        | "core.postgres" | "core.sqlite" => Err(format!(
            "`{name}` needs a direct network connection or a program, which a web page cannot use; run it in the desktop playground"
        )),
        other => Err(format!(
            "`{other}` is not a node function this runner implements"
        )),
    }
}

/// The host of an address such as `ldap://user@host:389/path`.
fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or_default();
    match authority.strip_prefix('[') {
        Some(six) => six.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    }
}

/// A session that may reach any host, for tests.
#[cfg(test)]
pub(crate) fn open_session() -> Session {
    Session::default().with_network(ows_core::RuntimePolicy {
        allow_network: true,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests;
