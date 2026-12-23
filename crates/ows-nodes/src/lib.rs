//! The n8n core nodes that OWS has no task for, as `core.<name>` functions.
//!
//! A workflow uses one as `{"call": "core.sort", "with": {"key": "name"}}`. The data is handled
//! the way n8n handles it: an array is a list of items, a single object is one item, and each
//! function returns the items it produced. Files travel inside items as
//! `{"fileName": ..., "mimeType": ..., "data": <base64>}`.
//!
//! Nodes that open TCP connections or run programs (FTP, SMTP, LDAP, SSH, Git) are only
//! available natively. Programs and SSH also need the host to allow them, and files stay inside
//! one folder, because a workflow may come from anywhere.

mod binary;
mod crypto;
mod data;
mod markup;
mod script;
mod state;
#[cfg(not(target_family = "wasm"))]
mod system;
mod time;
mod util;

pub use script::run_code;
pub use state::Session;
#[cfg(not(target_family = "wasm"))]
pub use system::{CommandOutput, blocking, run_command};

use futures_util::future::LocalBoxFuture;
use serde_json::{Map, Value};

/// What the program running a workflow provides to the nodes.
pub trait Host {
    /// Downloads a page, for the nodes that read from the web.
    fn http_get(&self, url: String) -> LocalBoxFuture<'_, Result<String, String>>;

    /// Asks the person running the workflow, for the form and chat nodes.
    fn ask(&self, question: Question) -> LocalBoxFuture<'_, Result<Map<String, Value>, String>>;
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

/// The parameters that hold code or expressions of their own. The caller must pass them through
/// as written instead of evaluating them against the workflow data first.
pub fn is_raw_parameter(key: &str) -> bool {
    matches!(key, "condition" | "code" | "template")
}

/// Runs the node function `name` with its parameters on the input data.
pub async fn run(
    name: &str,
    with: &Value,
    input: &Value,
    session: &Session,
    host: &dyn Host,
) -> Result<Value, String> {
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
        #[cfg(target_family = "wasm")]
        "core.ftp" | "core.git" | "core.ldap" | "core.sendEmail" | "core.ssh" => Err(format!(
            "`{name}` needs a direct network connection or a program, which a web page cannot use; run it in the desktop playground"
        )),
        other => Err(format!(
            "`{other}` is not a node function this runner implements"
        )),
    }
}

#[cfg(test)]
mod tests;
