//! The node catalog: the n8n built-in nodes (https://docs.n8n.io/integrations/builtin), each
//! mapped onto OWS. Where OWS has a task for the node's job, the node becomes that task; where
//! it does not, the node becomes a `call` to a function named after it (`n8n.<name>`), and the
//! trigger nodes become `listen` tasks. The OWS task kinds themselves are listed separately so
//! the palette can offer both.

use serde_json::{Value, json};

/// Where a node sits in the palette, following n8n's own grouping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Trigger,
    Core,
    App,
}

/// How a node is written in the OWS document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ows {
    /// An OWS task, built by [`task_definition`] from the kind named here.
    Task(&'static str),
    /// A `call` to the function `n8n.<name>`, with the node's parameters in `with`.
    Function,
    /// A `listen` task for the event `n8n.<name>`, the trigger's event.
    Listen,
    /// A `call` to a function the browser runner implements, `core.<name>`.
    Core(&'static str),
}

/// One n8n built-in node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NodeType {
    /// The n8n node type, e.g. `n8n-nodes-base.slack`.
    pub id: &'static str,
    /// The name n8n shows for the node.
    pub label: &'static str,
    pub group: Group,
    pub ows: Ows,
}

impl NodeType {
    /// The node's name without the package prefix, e.g. `slack`.
    pub(crate) fn short_name(&self) -> &'static str {
        self.id.split_once('.').map_or(self.id, |(_, name)| name)
    }

    /// The function or event name the node uses in OWS, e.g. `n8n.slack`.
    pub(crate) fn ows_name(&self) -> String {
        format!("n8n.{}", self.short_name())
    }

    /// How the node is written in OWS, e.g. `OWS call http` or `call n8n.slack`.
    pub(crate) fn ows_label(&self) -> String {
        match self.ows {
            Ows::Task(kind) => format!("OWS {}", kind.replace('-', " ")),
            Ows::Function => format!("call {}", self.ows_name()),
            Ows::Listen => format!("listen {}", self.ows_name()),
            Ows::Core(name) => format!("call core.{name}"),
        }
    }

    /// The subtitle n8n shows under the node name in its add-node panel.
    pub(crate) fn subtitle(&self) -> String {
        match self.group {
            Group::Trigger => "Trigger".to_owned(),
            Group::Core => "Core".to_owned(),
            Group::App => format!("Action in {}", self.label),
        }
    }
}

/// The OWS task definition for a task kind, with the defaults the editor starts from. `node` is
/// the n8n node the task came from, if any; it only changes the HTTP and listen templates.
pub(crate) fn kind_definition(kind: &str, node: Option<&NodeType>) -> Value {
    match kind {
        "set" => json!({"set": {"value": ""}}),
        "switch" => json!({"switch": [{"case": {"when": "${ true }", "then": "continue"}}]}),
        "wait" => json!({"wait": {"duration": "PT1S"}}),
        "for" => json!({"for": {"each": "item", "in": "${ . }"}, "do": []}),
        "raise" => {
            json!({"raise": {"error": {"type": "https://open-workflow-specification.org/spec/1.0.0/errors/runtime", "title": "Workflow error", "status": 500}}})
        }
        "call-http" => {
            json!({"call": "http", "with": {"method": "get", "endpoint": "", "output": "content"}})
        }
        "call-graphql" => json!({"call": "http", "with": {
            "method": "post",
            "endpoint": "",
            "headers": {"Content-Type": "application/json"},
            "body": {"query": "query { __typename }", "variables": {}},
            "output": "content"
        }}),
        "call-mcp" => json!({"call": "mcp", "with": {
            "method": "tools/call",
            "parameters": {"name": "", "arguments": {}},
            "transport": {"http": {"endpoint": ""}}
        }}),
        "call-a2a" => json!({"call": "a2a", "with": {
            "method": "message/send",
            "server": "",
            "parameters": {"message": {"role": "user", "messageId": "1", "parts": [{"kind": "text", "text": ""}]}}
        }}),
        "call-n8n" => json!({"call": "http", "with": {
            "method": "get",
            "endpoint": "http://127.0.0.1:5678/api/v1/workflows",
            "headers": {"X-N8N-API-KEY": ""},
            "output": "content"
        }}),
        "call-noop" => json!({"call": "core.noop"}),
        "run-script" => {
            json!({"run": {"script": {"language": "js", "code": "return $input.all();"}}})
        }
        "run-shell" => json!({"run": {"shell": {"command": "", "arguments": []}}}),
        "run-workflow" => {
            json!({"run": {"workflow": {"namespace": "examples", "name": "greet", "version": "0.1.0"}}})
        }
        "emit" => {
            json!({"emit": {"event": {"with": {"source": "https://open-workflow-specification.org/examples", "type": "workflow.event", "data": {}}}}})
        }
        "listen" => json!({"listen": {"to": {"any": []}}}),
        "fork" => json!({"fork": {"branches": []}}),
        "do" => json!({"do": []}),
        "try" => json!({"try": [], "catch": {}}),
        "call" => json!({"call": "core.noop"}),
        "run" => json!({"run": {"script": {"language": "js", "code": "return $input.all();"}}}),
        _ => match node {
            Some(node) => node_definition(node),
            None => json!({"set": {"value": ""}}),
        },
    }
}

/// The OWS task definition for an n8n node.
pub(crate) fn node_definition(node: &NodeType) -> Value {
    match node.ows {
        Ows::Task(kind) => kind_definition(kind, None),
        Ows::Function => json!({"call": node.ows_name(), "with": {"operation": ""}}),
        Ows::Core(name) => json!({"call": format!("core.{name}"), "with": core_defaults(name)}),
        Ows::Listen => {
            json!({"listen": {"to": {"one": {"with": {"type": node.ows_name()}}}, "read": "data"}})
        }
    }
}

/// The parameters a core function starts with, named as n8n's own fields are. Lists hold one
/// empty entry so the settings form knows what an entry looks like.
fn core_defaults(name: &str) -> Value {
    match name {
        "aggregate" => json!({"field": "", "mode": "field", "destination": ""}),
        "aiTransform" => json!({"instructions": "", "code": ""}),
        "chat" => json!({"operation": "sendAndWait", "message": "How can I help?"}),
        "compareDatasets" => json!({"key": "id", "inputs": []}),
        "compression" => {
            json!({"operation": "compress", "format": "zip", "property": "file", "outputName": "archive.zip"})
        }
        "convertToFile" => {
            json!({"operation": "json", "property": "file", "fileName": "", "field": "data"})
        }
        "crypto" => {
            json!({"action": "generate", "type": "uuid", "value": "", "secret": "", "encoding": "hex", "property": "data"})
        }
        "dataTable" => {
            json!({"operation": "insert", "table": "default", "values": {}, "filter": {}})
        }
        "dateTime" => {
            json!({"operation": "current", "value": "", "format": "yyyy-MM-dd", "duration": 1, "unit": "days", "endDate": "", "part": "year", "outputFieldName": ""})
        }
        "debugHelper" => json!({"throwError": false, "message": ""}),
        "mysql" => database_defaults(json!({
            "host": "localhost", "port": 3306, "database": "", "user": "root", "password": "",
            "ssl": "disable", "table": ""
        })),
        "postgres" => database_defaults(json!({
            "host": "localhost", "port": 5432, "database": "postgres", "user": "postgres",
            "password": "", "ssl": "disable", "schema": "public", "table": ""
        })),
        "sqlite" => database_defaults(json!({"database": "database.db", "table": ""})),
        "microsoftSql" => database_defaults(json!({
            "server": "localhost", "port": 1433, "database": "master", "user": "sa",
            "password": "", "tls": true, "schema": "dbo", "table": ""
        })),
        "oracle" => database_defaults(json!({
            "connectionString": "localhost:1521/FREEPDB1", "user": "", "password": "",
            "schema": "", "table": ""
        })),
        "redis" => json!({
            "host": "localhost", "port": 6379, "user": "", "password": "", "database": 0,
            "operation": "get", "key": "", "propertyName": "propertyName"
        }),
        "mongodb" => json!({
            "host": "localhost", "port": 27017, "database": "", "user": "", "password": "",
            "operation": "find", "collection": "", "query": "{}"
        }),
        "editImage" => {
            json!({"operation": "create", "width": 100, "height": 100, "color": "#ffffff", "x": 0, "y": 0, "degrees": 90, "format": "", "property": "file"})
        }
        "evaluation" => json!({"operation": "setMetrics", "values": {}}),
        "executionData" => json!({"data": {}}),
        "extractFromFile" => {
            json!({"operation": "json", "property": "file", "destination": "data"})
        }
        "filter" => json!({"condition": "${ true }"}),
        "form" => json!({
            "title": "Form",
            "description": "",
            "fields": [{"name": "name", "label": "Your name", "type": "text", "required": true, "default": ""}]
        }),
        "ftp" => {
            json!({"operation": "list", "host": "", "port": 21, "user": "anonymous", "password": "", "path": "", "newPath": "", "localPath": "", "property": "file"})
        }
        "git" => {
            json!({"operation": "status", "repository": "repo", "url": "", "message": "", "files": ["."], "authorName": "", "authorEmail": ""})
        }
        "guardrails" => {
            json!({"operation": "check", "text": "", "keywords": [""], "pii": true, "secretKeys": true, "urls": false, "regex": [""]})
        }
        "html" => json!({
            "operation": "generate",
            "template": "<h1>{{ title }}</h1>",
            "html": "",
            "selectors": [{"key": "title", "selector": "h1", "attribute": ""}]
        }),
        "jwt" => {
            json!({"operation": "sign", "algorithm": "HS256", "secret": "", "claims": {}, "token": ""})
        }
        "ldap" => {
            json!({"operation": "search", "url": "ldap://localhost:389", "bindDn": "", "password": "", "baseDn": "", "filter": "(objectClass=*)", "scope": "sub", "attributes": [""], "dn": "", "values": {}})
        }
        "limit" => json!({"maxItems": 10, "keep": "first"}),
        "markdown" => {
            json!({"operation": "markdownToHtml", "markdown": "# Title", "html": "", "destination": "data"})
        }
        "merge" => json!({"mode": "append", "key": "", "inputs": []}),
        "readWriteFile" => json!({"operation": "write", "path": "data.json", "property": "file"}),
        "removeDuplicates" => json!({"key": ""}),
        "renameKeys" => json!({"from": "", "to": ""}),
        "respondToWebhook" => {
            json!({"respondWith": "allIncomingItems", "statusCode": 200, "body": ""})
        }
        "rss" => json!({"url": ""}),
        "sendEmail" => {
            json!({"host": "", "port": 587, "security": "starttls", "user": "", "password": "", "from": "", "to": "", "cc": "", "bcc": "", "subject": "", "text": "", "html": "", "attachments": [""]})
        }
        "sort" => json!({"key": "", "order": "asc"}),
        "splitOut" => json!({"field": ""}),
        "ssh" => {
            json!({"operation": "execute", "host": "", "port": 22, "user": "", "command": "", "identityFile": "", "path": "", "localPath": ""})
        }
        "summarize" => json!({"fields": [{"field": "", "operation": "count"}], "splitBy": ""}),
        "timeSaved" => json!({"minutes": 5}),
        "totp" => json!({"secret": "", "digits": 6, "period": 30, "algorithm": "SHA1"}),
        "xml" => json!({"operation": "jsonToXml", "root": "root", "xml": ""}),
        _ => json!({}),
    }
}

/// A database node's connection, with the settings every one of them starts with.
fn database_defaults(mut connection: Value) -> Value {
    connection["operation"] = json!("select");
    connection["where"] = json!([]);
    connection["returnAll"] = json!(false);
    connection["limit"] = json!(50);
    connection
}

/// The node's name in the document, unique among `names`: its short name, with a counter when
/// that name is taken.
pub(crate) fn unique_task_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let base: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let base = base.trim_matches('-').to_owned();
    let base = if base.is_empty() {
        "node".to_owned()
    } else {
        base
    };
    let mut name = base.clone();
    let mut index = 2;
    while taken(&name) {
        name = format!("{base}-{index}");
        index += 1;
    }
    name
}

/// The two letters a node's badge shows, e.g. `GS` for Google Sheets.
pub(crate) fn badge_text(label: &str) -> String {
    let mut words = label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let first = words.next().unwrap_or("?");
    let second = words.next();
    match second {
        Some(second) => format!(
            "{}{}",
            first.chars().next().unwrap_or('?'),
            second.chars().next().unwrap_or('?')
        )
        .to_uppercase(),
        None => first.chars().take(2).collect::<String>().to_uppercase(),
    }
}

/// Badge backgrounds, each dark enough for white initials.
pub(crate) const BADGE_COLORS: [u32; 8] = [
    0x4a75a3, 0x527a52, 0x94653e, 0x8162a6, 0x317b7b, 0xa84f64, 0x66752f, 0x5767aa,
];

/// A stable colour for a node's badge, derived from its name, so the same app always looks the
/// same.
pub(crate) fn badge_color(id: &str) -> u32 {
    let hash = id.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as u32)
    });
    BADGE_COLORS[(hash as usize) % BADGE_COLORS.len()]
}

/// Whether the node matches a search, by its name, its n8n type or its OWS form.
pub(crate) fn matches(node: &NodeType, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    node.label.to_lowercase().contains(&query)
        || node.id.to_lowercase().contains(&query)
        || node.ows_name().contains(&query)
}

/// Every n8n built-in node, grouped by how n8n shows them.
pub(crate) static NODE_TYPES: &[NodeType] = &[
    NodeType {
        id: "n8n-nodes-base.activationtrigger",
        label: "Activation Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.aggregate",
        label: "Aggregate",
        group: Group::Core,
        ows: Ows::Core("aggregate"),
    },
    NodeType {
        id: "n8n-nodes-base.aitransform",
        label: "AI Transform",
        group: Group::Core,
        ows: Ows::Core("aiTransform"),
    },
    NodeType {
        id: "n8n-nodes-base.code",
        label: "Code",
        group: Group::Core,
        ows: Ows::Task("run-script"),
    },
    NodeType {
        id: "n8n-nodes-base.comparedatasets",
        label: "Compare Datasets",
        group: Group::Core,
        ows: Ows::Core("compareDatasets"),
    },
    NodeType {
        id: "n8n-nodes-base.compression",
        label: "Compression",
        group: Group::Core,
        ows: Ows::Core("compression"),
    },
    NodeType {
        id: "n8n-nodes-langchain.chattrigger",
        label: "Chat Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.converttofile",
        label: "Convert to File",
        group: Group::Core,
        ows: Ows::Core("convertToFile"),
    },
    NodeType {
        id: "n8n-nodes-base.crypto",
        label: "Crypto",
        group: Group::Core,
        ows: Ows::Core("crypto"),
    },
    NodeType {
        id: "n8n-nodes-base.datatable",
        label: "Data Table",
        group: Group::Core,
        ows: Ows::Core("dataTable"),
    },
    NodeType {
        id: "n8n-nodes-base.datetime",
        label: "Date & Time",
        group: Group::Core,
        ows: Ows::Core("dateTime"),
    },
    NodeType {
        id: "n8n-nodes-base.debughelper",
        label: "Debug Helper",
        group: Group::Core,
        ows: Ows::Core("debugHelper"),
    },
    NodeType {
        id: "n8n-nodes-base.set",
        label: "Edit Fields (Set)",
        group: Group::Core,
        ows: Ows::Task("set"),
    },
    NodeType {
        id: "n8n-nodes-base.editimage",
        label: "Edit Image",
        group: Group::Core,
        ows: Ows::Core("editImage"),
    },
    NodeType {
        id: "n8n-nodes-base.emailimap",
        label: "Email Trigger (IMAP)",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.errortrigger",
        label: "Error Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.evaluation",
        label: "Evaluation",
        group: Group::Core,
        ows: Ows::Core("evaluation"),
    },
    NodeType {
        id: "n8n-nodes-base.evaluationtrigger",
        label: "Evaluation Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.executecommand",
        label: "Execute Command",
        group: Group::Core,
        ows: Ows::Task("run-shell"),
    },
    NodeType {
        id: "n8n-nodes-base.executeworkflow",
        label: "Execute Sub-workflow",
        group: Group::Core,
        ows: Ows::Task("run-workflow"),
    },
    NodeType {
        id: "n8n-nodes-base.executeworkflowtrigger",
        label: "Execute Sub-workflow Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.executiondata",
        label: "Execution Data",
        group: Group::Core,
        ows: Ows::Core("executionData"),
    },
    NodeType {
        id: "n8n-nodes-base.extractfromfile",
        label: "Extract From File",
        group: Group::Core,
        ows: Ows::Core("extractFromFile"),
    },
    NodeType {
        id: "n8n-nodes-base.filter",
        label: "Filter",
        group: Group::Core,
        ows: Ows::Core("filter"),
    },
    NodeType {
        id: "n8n-nodes-base.ftp",
        label: "FTP",
        group: Group::Core,
        ows: Ows::Core("ftp"),
    },
    NodeType {
        id: "n8n-nodes-base.git",
        label: "Git",
        group: Group::Core,
        ows: Ows::Core("git"),
    },
    NodeType {
        id: "n8n-nodes-base.graphql",
        label: "GraphQL",
        group: Group::Core,
        ows: Ows::Task("call-graphql"),
    },
    NodeType {
        id: "n8n-nodes-langchain.guardrails",
        label: "Guardrails",
        group: Group::Core,
        ows: Ows::Core("guardrails"),
    },
    NodeType {
        id: "n8n-nodes-base.html",
        label: "HTML",
        group: Group::Core,
        ows: Ows::Core("html"),
    },
    NodeType {
        id: "n8n-nodes-base.httprequest",
        label: "HTTP Request",
        group: Group::Core,
        ows: Ows::Task("call-http"),
    },
    NodeType {
        id: "n8n-nodes-base.if",
        label: "If",
        group: Group::Core,
        ows: Ows::Task("switch"),
    },
    NodeType {
        id: "n8n-nodes-base.jwt",
        label: "JWT",
        group: Group::Core,
        ows: Ows::Core("jwt"),
    },
    NodeType {
        id: "n8n-nodes-base.ldap",
        label: "LDAP",
        group: Group::Core,
        ows: Ows::Core("ldap"),
    },
    NodeType {
        id: "n8n-nodes-base.limit",
        label: "Limit",
        group: Group::Core,
        ows: Ows::Core("limit"),
    },
    NodeType {
        id: "n8n-nodes-base.localfiletrigger",
        label: "Local File Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.splitinbatches",
        label: "Loop Over Items (Split in Batches)",
        group: Group::Core,
        ows: Ows::Task("for"),
    },
    NodeType {
        id: "n8n-nodes-base.manualworkflowtrigger",
        label: "Manual Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.markdown",
        label: "Markdown",
        group: Group::Core,
        ows: Ows::Core("markdown"),
    },
    NodeType {
        id: "n8n-nodes-langchain.mcpclient",
        label: "MCP Client",
        group: Group::Core,
        ows: Ows::Task("call-mcp"),
    },
    NodeType {
        id: "n8n-nodes-langchain.mcptrigger",
        label: "MCP Server Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.merge",
        label: "Merge",
        group: Group::Core,
        ows: Ows::Core("merge"),
    },
    NodeType {
        id: "n8n-nodes-base.messageanagent",
        label: "Message an Agent",
        group: Group::Core,
        ows: Ows::Task("call-a2a"),
    },
    NodeType {
        id: "n8n-nodes-base.n8n",
        label: "n8n",
        group: Group::Core,
        ows: Ows::Task("call-n8n"),
    },
    NodeType {
        id: "n8n-nodes-base.form",
        label: "n8n Form",
        group: Group::Core,
        ows: Ows::Core("form"),
    },
    NodeType {
        id: "n8n-nodes-base.formtrigger",
        label: "n8n Form",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.n8ntrigger",
        label: "n8n Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.noop",
        label: "No Operation, do nothing",
        group: Group::Core,
        ows: Ows::Task("call-noop"),
    },
    NodeType {
        id: "n8n-nodes-base.readwritefile",
        label: "Read/Write Files from Disk",
        group: Group::Core,
        ows: Ows::Core("readWriteFile"),
    },
    NodeType {
        id: "n8n-nodes-base.removeduplicates",
        label: "Remove Duplicates",
        group: Group::Core,
        ows: Ows::Core("removeDuplicates"),
    },
    NodeType {
        id: "n8n-nodes-base.renamekeys",
        label: "Rename Keys",
        group: Group::Core,
        ows: Ows::Core("renameKeys"),
    },
    NodeType {
        id: "n8n-nodes-langchain.chat",
        label: "Chat",
        group: Group::Core,
        ows: Ows::Core("chat"),
    },
    NodeType {
        id: "n8n-nodes-base.respondtowebhook",
        label: "Respond to Webhook",
        group: Group::Core,
        ows: Ows::Core("respondToWebhook"),
    },
    NodeType {
        id: "n8n-nodes-base.rssfeedread",
        label: "RSS Read",
        group: Group::Core,
        ows: Ows::Core("rss"),
    },
    NodeType {
        id: "n8n-nodes-base.rssfeedreadtrigger",
        label: "RSS Feed Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.scheduletrigger",
        label: "Schedule Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.sendemail",
        label: "Send Email",
        group: Group::Core,
        ows: Ows::Core("sendEmail"),
    },
    NodeType {
        id: "n8n-nodes-base.sort",
        label: "Sort",
        group: Group::Core,
        ows: Ows::Core("sort"),
    },
    NodeType {
        id: "n8n-nodes-base.splitout",
        label: "Split Out",
        group: Group::Core,
        ows: Ows::Core("splitOut"),
    },
    NodeType {
        id: "n8n-nodes-base.ssetrigger",
        label: "SSE Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.ssh",
        label: "SSH",
        group: Group::Core,
        ows: Ows::Core("ssh"),
    },
    NodeType {
        id: "n8n-nodes-base.stopanderror",
        label: "Stop And Error",
        group: Group::Core,
        ows: Ows::Task("raise"),
    },
    NodeType {
        id: "n8n-nodes-base.summarize",
        label: "Summarize",
        group: Group::Core,
        ows: Ows::Core("summarize"),
    },
    NodeType {
        id: "n8n-nodes-base.switch",
        label: "Switch",
        group: Group::Core,
        ows: Ows::Task("switch"),
    },
    NodeType {
        id: "n8n-nodes-base.totp",
        label: "TOTP",
        group: Group::Core,
        ows: Ows::Core("totp"),
    },
    NodeType {
        id: "n8n-nodes-base.timesaved",
        label: "Track Time Saved",
        group: Group::Core,
        ows: Ows::Core("timeSaved"),
    },
    NodeType {
        id: "n8n-nodes-base.wait",
        label: "Wait",
        group: Group::Core,
        ows: Ows::Task("wait"),
    },
    NodeType {
        id: "n8n-nodes-base.webhook",
        label: "Webhook",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.workflowtrigger",
        label: "Workflow Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.xml",
        label: "XML",
        group: Group::Core,
        ows: Ows::Core("xml"),
    },
    NodeType {
        id: "n8n-nodes-base.activecampaigntrigger",
        label: "ActiveCampaign Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.acuityschedulingtrigger",
        label: "Acuity Scheduling Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.affinitytrigger",
        label: "Affinity Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.airtabletrigger",
        label: "Airtable Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.amqptrigger",
        label: "AMQP Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.asanatrigger",
        label: "Asana Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.autopilottrigger",
        label: "Autopilot Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.awssnstrigger",
        label: "AWS SNS Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.bitbuckettrigger",
        label: "Bitbucket Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.boxtrigger",
        label: "Box Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.brevotrigger",
        label: "Brevo Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.calendlytrigger",
        label: "Calendly Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.caltrigger",
        label: "Cal Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.chargebeetrigger",
        label: "Chargebee Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.clickuptrigger",
        label: "ClickUp Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.clockifytrigger",
        label: "Clockify Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.convertkittrigger",
        label: "ConvertKit Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.coppertrigger",
        label: "Copper Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.customeriotrigger",
        label: "Customer.io Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.databrickstrigger",
        label: "Databricks Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.emeliatrigger",
        label: "Emelia Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.eventbritetrigger",
        label: "Eventbrite Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.facebookleadadstrigger",
        label: "Facebook Lead Ads Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.facebooktrigger",
        label: "Facebook Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.figmatrigger",
        label: "Figma Trigger (Beta)",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.flowtrigger",
        label: "Flow Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.formiotrigger",
        label: "Form.io Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.formstacktrigger",
        label: "Formstack Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.getresponsetrigger",
        label: "GetResponse Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.githubtrigger",
        label: "GitHub Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.gitlabtrigger",
        label: "GitLab Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.gmailtrigger",
        label: "Gmail Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.googlecalendartrigger",
        label: "Google Calendar Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.googledrivetrigger",
        label: "Google Drive Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.googlebusinessprofiletrigger",
        label: "Google Business Profile Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.googlesheetstrigger",
        label: "Google Sheets Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.gumroadtrigger",
        label: "Gumroad Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.helpscouttrigger",
        label: "Help Scout Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.hubspottrigger",
        label: "HubSpot Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.invoiceninjatrigger",
        label: "Invoice Ninja Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.jiratrigger",
        label: "Jira Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.jotformtrigger",
        label: "Jotform Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.kafkatrigger",
        label: "Kafka Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.keaptrigger",
        label: "Keap Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.kobotoolboxtrigger",
        label: "KoboToolbox Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.lemlisttrigger",
        label: "Lemlist Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.lineartrigger",
        label: "Linear Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.lonescaletrigger",
        label: "LoneScale Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.mailchimptrigger",
        label: "Mailchimp Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.mailerlitetrigger",
        label: "MailerLite Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.mailjettrigger",
        label: "Mailjet Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.mautictrigger",
        label: "Mautic Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftonedrivetrigger",
        label: "Microsoft OneDrive Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftoutlooktrigger",
        label: "Microsoft Outlook Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftsharepointtrigger",
        label: "Microsoft SharePoint Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftteamstrigger",
        label: "Microsoft Teams Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.mqtttrigger",
        label: "MQTT Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.netlifytrigger",
        label: "Netlify Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.notiontrigger",
        label: "Notion Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.onfleettrigger",
        label: "Onfleet Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.paypaltrigger",
        label: "PayPal Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.pipedrivetrigger",
        label: "Pipedrive Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.postgrestrigger",
        label: "Postgres Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.postmarktrigger",
        label: "Postmark Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.pushcuttrigger",
        label: "Pushcut Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.rabbitmqtrigger",
        label: "RabbitMQ Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.redistrigger",
        label: "Redis Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.salesforcetrigger",
        label: "Salesforce Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.seatabletrigger",
        label: "SeaTable Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.shopifytrigger",
        label: "Shopify Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.slacktrigger",
        label: "Slack Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.stravatrigger",
        label: "Strava Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.stripetrigger",
        label: "Stripe Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.surveymonkeytrigger",
        label: "SurveyMonkey Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.taigatrigger",
        label: "Taiga Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.telegramtrigger",
        label: "Telegram Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.thehive5trigger",
        label: "TheHive 5 Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.thehivetrigger",
        label: "TheHive Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.toggltrigger",
        label: "Toggl Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.trellotrigger",
        label: "Trello Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.twiliotrigger",
        label: "Twilio Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.typeformtrigger",
        label: "Typeform Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.venafitlsprotectcloudtrigger",
        label: "Venafi TLS Protect Cloud Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.ciscowebextrigger",
        label: "Webex by Cisco Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.webflowtrigger",
        label: "Webflow Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.whatsapptrigger",
        label: "WhatsApp Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.wisetrigger",
        label: "Wise Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.woocommercetrigger",
        label: "WooCommerce Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.workabletrigger",
        label: "Workable Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.wufootrigger",
        label: "Wufoo Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.zendesktrigger",
        label: "Zendesk Trigger",
        group: Group::Trigger,
        ows: Ows::Listen,
    },
    NodeType {
        id: "n8n-nodes-base.actionnetwork",
        label: "Action Network",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.activecampaign",
        label: "ActiveCampaign",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.adalo",
        label: "Adalo",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.affinity",
        label: "Affinity",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.agilecrm",
        label: "Agile CRM",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.airtable",
        label: "Airtable",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.airtop",
        label: "Airtop",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-langchain.alibabacloud",
        label: "Qwen Cloud",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.amqp",
        label: "AMQP Sender",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-langchain.anthropic",
        label: "Anthropic",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.apitemplateio",
        label: "APITemplate.io",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.asana",
        label: "Asana",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.autopilot",
        label: "Autopilot",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awscertificatemanager",
        label: "AWS Certificate Manager",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awscognito",
        label: "AWS Cognito",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awscomprehend",
        label: "AWS Comprehend",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awsdynamodb",
        label: "AWS DynamoDB",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awselb",
        label: "AWS Elastic Load Balancing",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awsiam",
        label: "AWS IAM",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awslambda",
        label: "AWS Lambda",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awsrekognition",
        label: "AWS Rekognition",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awss3",
        label: "AWS S3",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awsses",
        label: "AWS SES",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awssns",
        label: "AWS SNS",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awssqs",
        label: "AWS SQS",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awstextract",
        label: "AWS Textract",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.awstranscribe",
        label: "AWS Transcribe",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.azurecosmosdb",
        label: "Azure Cosmos DB",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.azurestorage",
        label: "Azure Storage",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.bamboohr",
        label: "BambooHR",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.bannerbear",
        label: "Bannerbear",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.baserow",
        label: "Baserow",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.beeminder",
        label: "Beeminder",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.bitly",
        label: "Bitly",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.bitwarden",
        label: "Bitwarden",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.box",
        label: "Box",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.brandfetch",
        label: "Brandfetch",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.brevo",
        label: "Brevo",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.bubble",
        label: "Bubble",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.chargebee",
        label: "Chargebee",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.circleci",
        label: "CircleCI",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.ciscowebex",
        label: "Webex by Cisco",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.clearbit",
        label: "Clearbit",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.clickup",
        label: "ClickUp",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.clockify",
        label: "Clockify",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.cloudflare",
        label: "Cloudflare",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.cockpit",
        label: "Cockpit",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.coda",
        label: "Coda",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.coingecko",
        label: "CoinGecko",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.confluence",
        label: "Confluence",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.contentful",
        label: "Contentful",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.convertkit",
        label: "ConvertKit",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.copper",
        label: "Copper",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.cortex",
        label: "Cortex",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.cratedb",
        label: "CrateDB",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-langchain.custommodelendpoint",
        label: "Custom Model Endpoint",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.customerio",
        label: "Customer.io",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.databricks",
        label: "Databricks",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.deepl",
        label: "DeepL",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.demio",
        label: "Demio",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.dhl",
        label: "DHL",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.discord",
        label: "Discord",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.discourse",
        label: "Discourse",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.disqus",
        label: "Disqus",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.drift",
        label: "Drift",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.dropbox",
        label: "Dropbox",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.dropcontact",
        label: "Dropcontact",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.egoi",
        label: "E-goi",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.elasticsearch",
        label: "Elasticsearch",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.elasticsecurity",
        label: "Elastic Security",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.emelia",
        label: "Emelia",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.erpnext",
        label: "ERPNext",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.facebookgraphapi",
        label: "Facebook Graph API",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.filemaker",
        label: "FileMaker",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.flow",
        label: "Flow",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.freshdesk",
        label: "Freshdesk",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.freshservice",
        label: "Freshservice",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.freshworkscrm",
        label: "Freshworks CRM",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.getresponse",
        label: "GetResponse",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.ghost",
        label: "Ghost",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.github",
        label: "GitHub",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.gitlab",
        label: "GitLab",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.gmail",
        label: "Gmail",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.gong",
        label: "Gong",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googleads",
        label: "Google Ads",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googleanalytics",
        label: "Google Analytics",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlebigquery",
        label: "Google BigQuery",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlebooks",
        label: "Google Books",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlebusinessprofile",
        label: "Google Business Profile",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlecalendar",
        label: "Google Calendar",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlechat",
        label: "Google Chat",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlecloudfirestore",
        label: "Google Cloud Firestore",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlecloudnaturallanguage",
        label: "Google Cloud Natural Language",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlecloudrealtimedatabase",
        label: "Google Cloud Realtime Database",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlecloudstorage",
        label: "Google Cloud Storage",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlecontacts",
        label: "Google Contacts",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googledocs",
        label: "Google Docs",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googledrive",
        label: "Google Drive",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-langchain.googlegemini",
        label: "Google Gemini",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googleperspective",
        label: "Google Perspective",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googlesheets",
        label: "Google Sheets",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googleslides",
        label: "Google Slides",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googletasks",
        label: "Google Tasks",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.googletranslate",
        label: "Google Translate",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.gsuiteadmin",
        label: "Google Workspace Admin",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.gotify",
        label: "Gotify",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.gotowebinar",
        label: "GoToWebinar",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.grafana",
        label: "Grafana",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.grist",
        label: "Grist",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.hackernews",
        label: "Hacker News",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.halopsa",
        label: "HaloPSA",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.harvest",
        label: "Harvest",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.helpscout",
        label: "Help Scout",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.highlevel",
        label: "HighLevel",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.homeassistant",
        label: "Home Assistant",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.hubspot",
        label: "HubSpot",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.humanticai",
        label: "Humantic AI",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.hunter",
        label: "Hunter",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.intercom",
        label: "Intercom",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.invoiceninja",
        label: "Invoice Ninja",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.iterable",
        label: "Iterable",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.jenkins",
        label: "Jenkins",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.jinaai",
        label: "Jina AI",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.jira",
        label: "Jira Software",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.kafka",
        label: "Kafka",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.keap",
        label: "Keap",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.kitemaker",
        label: "Kitemaker",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.kobotoolbox",
        label: "KoboToolbox",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.lemlist",
        label: "Lemlist",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.line",
        label: "Line",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.linear",
        label: "Linear",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.lingvanex",
        label: "LingvaNex",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.linkedin",
        label: "LinkedIn",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.lonescale",
        label: "LoneScale",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.magento2",
        label: "Magento 2",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mailcheck",
        label: "Mailcheck",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mailchimp",
        label: "Mailchimp",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mailerlite",
        label: "MailerLite",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mailgun",
        label: "Mailgun",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mailjet",
        label: "Mailjet",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mandrill",
        label: "Mandrill",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.marketstack",
        label: "marketstack",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.matrix",
        label: "Matrix",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mattermost",
        label: "Mattermost",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mautic",
        label: "Mautic",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.medium",
        label: "Medium",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.messagebird",
        label: "MessageBird",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.metabase",
        label: "Metabase",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftdataverse",
        label: "Microsoft Dataverse",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftdynamicscrm",
        label: "Microsoft Dynamics CRM",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftentra",
        label: "Microsoft Entra ID",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftexcel",
        label: "Microsoft Excel (OneDrive)",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftexcelsharepoint",
        label: "Microsoft Excel (SharePoint)",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftgraphsecurity",
        label: "Microsoft Graph Security",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftonedrive",
        label: "Microsoft OneDrive",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftoutlook",
        label: "Microsoft Outlook",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftsharepoint",
        label: "Microsoft SharePoint",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsoftsql",
        label: "Microsoft SQL",
        group: Group::App,
        ows: Ows::Core("microsoftSql"),
    },
    NodeType {
        id: "n8n-nodes-base.microsoftteams",
        label: "Microsoft Teams",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.microsofttodo",
        label: "Microsoft To Do",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mindee",
        label: "Mindee",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.misp",
        label: "MISP",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mistralai",
        label: "Mistral AI",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-langchain.minimax",
        label: "MiniMax",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mocean",
        label: "Mocean",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mondaycom",
        label: "monday.com",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mongodb",
        label: "MongoDB",
        group: Group::App,
        ows: Ows::Core("mongodb"),
    },
    NodeType {
        id: "n8n-nodes-base.monicacrm",
        label: "Monica CRM",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-langchain.moonshot",
        label: "Moonshot Kimi",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mqtt",
        label: "MQTT",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.msg91",
        label: "MSG91",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.mysql",
        label: "MySQL",
        group: Group::App,
        ows: Ows::Core("mysql"),
    },
    NodeType {
        id: "n8n-nodes-base.n8ntrainingcustomerdatastore",
        label: "Customer Datastore (n8n Training)",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.n8ntrainingcustomermessenger",
        label: "Customer Messenger (n8n Training)",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.nasa",
        label: "NASA",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.netlify",
        label: "Netlify",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.netscaleradc",
        label: "Netscaler ADC",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.nextcloud",
        label: "Nextcloud",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.nocodb",
        label: "NocoDB",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.notion",
        label: "Notion",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.npm",
        label: "npm",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.odoo",
        label: "Odoo",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.okta",
        label: "Okta",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.onesimpleapi",
        label: "One Simple API",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.onfleet",
        label: "Onfleet",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-langchain.openai",
        label: "OpenAI",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.openthesaurus",
        label: "OpenThesaurus",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.openweathermap",
        label: "OpenWeatherMap",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.oracledb",
        label: "Oracle Database",
        group: Group::App,
        ows: Ows::Core("oracle"),
    },
    NodeType {
        id: "n8n-nodes-base.oura",
        label: "Oura",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.paddle",
        label: "Paddle",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.pagerduty",
        label: "PagerDuty",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.paypal",
        label: "PayPal",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.peekalink",
        label: "Peekalink",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-langchain.perplexity",
        label: "Perplexity",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.phantombuster",
        label: "PhantomBuster",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.philipshue",
        label: "Philips Hue",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.pipedrive",
        label: "Pipedrive",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.plivo",
        label: "Plivo",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.postbin",
        label: "PostBin",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.postgres",
        label: "Postgres",
        group: Group::App,
        ows: Ows::Core("postgres"),
    },
    NodeType {
        id: "n8n-nodes-base.posthog",
        label: "PostHog",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.profitwell",
        label: "ProfitWell",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.pushbullet",
        label: "Pushbullet",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.pushcut",
        label: "Pushcut",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.pushover",
        label: "Pushover",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.questdb",
        label: "QuestDB",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.quickbase",
        label: "Quick Base",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.quickbooks",
        label: "QuickBooks Online",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.quickchart",
        label: "QuickChart",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.rabbitmq",
        label: "RabbitMQ",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.raindrop",
        label: "Raindrop",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.reddit",
        label: "Reddit",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.redis",
        label: "Redis",
        group: Group::App,
        ows: Ows::Core("redis"),
    },
    NodeType {
        id: "n8n-nodes-base.rocketchat",
        label: "Rocket.Chat",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.rundeck",
        label: "Rundeck",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.s3",
        label: "S3",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.salesforce",
        label: "Salesforce",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.salesmate",
        label: "Salesmate",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.seatable",
        label: "SeaTable",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.securityscorecard",
        label: "SecurityScorecard",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.segment",
        label: "Segment",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.sendgrid",
        label: "SendGrid",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.sendy",
        label: "Sendy",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.sentryio",
        label: "Sentry.io",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.servicenow",
        label: "ServiceNow",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.sms77",
        label: "seven",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.shopify",
        label: "Shopify",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.signl4",
        label: "SIGNL4",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.slack",
        label: "Slack",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.snowflake",
        label: "Snowflake",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.splunk",
        label: "Splunk",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.spotify",
        label: "Spotify",
        group: Group::App,
        ows: Ows::Function,
    },
    // n8n has no SQLite node of its own; this one works like its Postgres node.
    NodeType {
        id: "ows-nodes-base.sqlite",
        label: "SQLite",
        group: Group::App,
        ows: Ows::Core("sqlite"),
    },
    NodeType {
        id: "n8n-nodes-base.stackby",
        label: "Stackby",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.storyblok",
        label: "Storyblok",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.strapi",
        label: "Strapi",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.strava",
        label: "Strava",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.stripe",
        label: "Stripe",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.supabase",
        label: "Supabase",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.syncromsp",
        label: "SyncroMSP",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.taiga",
        label: "Taiga",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.tapfiliate",
        label: "Tapfiliate",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.telegram",
        label: "Telegram",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.thehive",
        label: "TheHive",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.thehive5",
        label: "TheHive 5",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.timescaledb",
        label: "TimescaleDB",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.todoist",
        label: "Todoist",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.travisci",
        label: "Travis CI",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.trello",
        label: "Trello",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.twake",
        label: "Twake",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.twilio",
        label: "Twilio",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.twist",
        label: "Twist",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.unleashedsoftware",
        label: "Unleashed Software",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.uplead",
        label: "UpLead",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.uproc",
        label: "uProc",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.uptimerobot",
        label: "UptimeRobot",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.urlscanio",
        label: "urlscan.io",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.venafitlsprotectcloud",
        label: "Venafi TLS Protect Cloud",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.venafitlsprotectdatacenter",
        label: "Venafi TLS Protect Datacenter",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.vero",
        label: "Vero",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.vonage",
        label: "Vonage",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.webflow",
        label: "Webflow",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.wekan",
        label: "Wekan",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.whatsapp",
        label: "WhatsApp Business Cloud",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.wise",
        label: "Wise",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.woocommerce",
        label: "WooCommerce",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.wordpress",
        label: "WordPress",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.twitter",
        label: "X (Formerly Twitter)",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.xero",
        label: "Xero",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.yourls",
        label: "Yourls",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.youtube",
        label: "YouTube",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.zammad",
        label: "Zammad",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.zendesk",
        label: "Zendesk",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.zohocrm",
        label: "Zoho CRM",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.zoom",
        label: "Zoom",
        group: Group::App,
        ows: Ows::Function,
    },
    NodeType {
        id: "n8n-nodes-base.zulip",
        label: "Zulip",
        group: Group::App,
        ows: Ows::Function,
    },
];

/// One single-task workflow per n8n core node, exactly as the editor writes it when the node is
/// added. The label is the node's name in n8n.
pub fn core_node_workflows() -> Vec<(&'static str, String)> {
    NODE_TYPES
        .iter()
        .filter(|node| node.group == Group::Core)
        .map(|node| {
            let name = unique_task_name(node.short_name(), |_| false);
            let document = json!({
                "document": {"dsl": "1.0.3", "namespace": "examples", "name": node.short_name(), "version": "0.1.0"},
                "do": [{ name: node_definition(node) }],
            });
            (node.label, document.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    /// Every catalog node, written as a one-task workflow, must pass OWS validation.
    #[test]
    fn every_catalog_node_is_a_valid_ows_task() {
        for node in NODE_TYPES {
            let name = unique_task_name(node.short_name(), |_| false);
            let mut task = Map::new();
            task.insert(name, node_definition(node));
            let document = json!({
                "document": {"dsl": "1.0.3", "namespace": "examples", "name": "catalog", "version": "0.1.0"},
                "do": [Value::Object(task)],
            });
            let workflow = ows_dsl::Workflow::from_json(&document.to_string())
                .unwrap_or_else(|error| panic!("{} does not parse: {error}", node.id));
            let issues = workflow.validate().issues;
            assert!(
                issues.is_empty(),
                "{} is not valid OWS: {:?}",
                node.id,
                issues
                    .iter()
                    .map(|issue| issue.message.clone())
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn every_ows_task_kind_is_valid() {
        for kind in crate::document::TASK_TYPES {
            let mut task = Map::new();
            task.insert(kind.to_owned(), kind_definition(kind, None));
            let document = json!({
                "document": {"dsl": "1.0.3", "namespace": "examples", "name": "catalog", "version": "0.1.0"},
                "do": [Value::Object(task)],
            });
            let workflow = ows_dsl::Workflow::from_json(&document.to_string())
                .unwrap_or_else(|error| panic!("{kind} does not parse: {error}"));
            let issues = workflow.validate().issues;
            assert!(issues.is_empty(), "{kind} is not valid OWS: {issues:?}");
        }
    }
}
