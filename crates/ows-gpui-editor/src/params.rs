//! What each node's settings are, so the panel can offer them as labelled choices and fields,
//! and show only the ones the chosen operation reads.

/// How one setting is edited.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Control {
    Text,
    /// A password or key, shown as dots.
    Secret,
    /// Longer text.
    Area,
    /// Code, expressions and markup.
    Code,
    /// A whole number; anything else (an expression) is kept as text.
    Number,
    Toggle,
    /// One of a few values, as `(value, label)`.
    Choice(&'static [(&'static str, &'static str)]),
    /// A list of texts, one on each line.
    Lines,
    /// An object or list written as JSON.
    Json,
    /// An object of texts, one `name: value` on each line.
    Pairs,
    /// Every setting of the object that has no field of its own, one `name: value` on each
    /// line. Lists the keys that do have one.
    Extra(&'static [&'static str]),
    /// A list of small forms; the text names one entry.
    Rows(&'static str, &'static [Param]),
}

/// One setting. `key` is a path below the node's parameters, with `/` between the steps.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Param {
    pub key: &'static str,
    pub label: &'static str,
    pub control: Control,
    pub hint: &'static str,
    /// Shown only while the setting named first holds one of these values.
    pub when: Option<(&'static str, &'static [&'static str])>,
}

const fn p(key: &'static str, label: &'static str, control: Control) -> Param {
    Param {
        key,
        label,
        control,
        hint: "",
        when: None,
    }
}

impl Param {
    const fn hint(mut self, hint: &'static str) -> Self {
        self.hint = hint;
        self
    }

    const fn when(mut self, key: &'static str, values: &'static [&'static str]) -> Self {
        self.when = Some((key, values));
        self
    }
}

use Control::{Area, Choice, Code, Extra, Json, Lines, Number, Pairs, Rows, Secret, Text, Toggle};

const UNITS: &[(&str, &str)] = &[
    ("years", "Years"),
    ("months", "Months"),
    ("weeks", "Weeks"),
    ("days", "Days"),
    ("hours", "Hours"),
    ("minutes", "Minutes"),
    ("seconds", "Seconds"),
];
const HASHES: &[(&str, &str)] = &[
    ("SHA256", "SHA-256"),
    ("SHA384", "SHA-384"),
    ("SHA512", "SHA-512"),
    ("SHA1", "SHA-1"),
    ("MD5", "MD5"),
];
const PROPERTY: Param =
    p("property", "File field", Text).hint("The item field that holds the file.");
const HOST: Param = p("host", "Host", Text);
const PORT: Param = p("port", "Port", Number);
const USER: Param = p("user", "User", Text);
const PASSWORD: Param =
    p("password", "Password", Secret).hint("Saved as plain text in the workflow.");

const AGGREGATE: &[Param] = &[
    p(
        "mode",
        "Collect",
        Choice(&[("field", "One field"), ("all", "Whole items")]),
    ),
    p("field", "Field", Text).when("mode", &["field"]),
    p("destination", "Output field", Text).hint("Leave empty to keep the name."),
];
const AI_TRANSFORM: &[Param] = &[
    p("instructions", "Instructions", Area)
        .hint("A note on what the code does. No model reads it."),
    p("code", "JavaScript", Code),
];
const CHAT: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[("sendAndWait", "Ask and wait"), ("send", "Send only")]),
    ),
    p("message", "Message", Area),
];
const COMPARE: &[Param] = &[
    p("key", "Match items on", Text),
    p("inputs", "Inputs", Json).hint("Two lists. Leave [] to compare the two branches of a Fork."),
];
const COMPRESSION: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[("compress", "Compress"), ("decompress", "Decompress")]),
    ),
    p(
        "format",
        "Format",
        Choice(&[("zip", "Zip"), ("gzip", "Gzip")]),
    )
    .when("operation", &["compress"]),
    PROPERTY,
    p("outputName", "Archive name", Text).when("operation", &["compress"]),
];
const CONVERT: &[Param] = &[
    p(
        "operation",
        "Make a",
        Choice(&[
            ("json", "JSON file"),
            ("csv", "CSV file"),
            ("text", "Text file"),
            ("html", "HTML file"),
            ("binary", "File from Base64"),
        ]),
    ),
    p("field", "Source field", Text).when("operation", &["text", "html", "binary"]),
    p("fileName", "File name", Text).hint("Leave empty for a name that fits the type."),
    PROPERTY,
];
const CRYPTO: &[Param] = &[
    p(
        "action",
        "Action",
        Choice(&[
            ("generate", "Generate"),
            ("hash", "Hash"),
            ("hmac", "Sign (HMAC)"),
        ]),
    ),
    p(
        "type",
        "Kind",
        Choice(&[
            ("uuid", "UUID"),
            ("hex", "Hex"),
            ("base64", "Base64"),
            ("ascii", "Letters and digits"),
        ]),
    )
    .when("action", &["generate"]),
    p("type", "Algorithm", Choice(HASHES)).when("action", &["hash", "hmac"]),
    p("length", "Length", Number).when("action", &["generate"]),
    p("value", "Value", Area).when("action", &["hash", "hmac"]),
    p("secret", "Secret", Secret).when("action", &["hmac"]),
    p(
        "encoding",
        "Encoding",
        Choice(&[("hex", "Hex"), ("base64", "Base64")]),
    )
    .when("action", &["hash", "hmac"]),
    p("property", "Output field", Text),
];
const DATA_TABLE: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[
            ("insert", "Insert"),
            ("get", "Get"),
            ("update", "Update"),
            ("upsert", "Upsert"),
            ("delete", "Delete"),
        ]),
    ),
    p("table", "Table", Text),
    p("filter", "Match rows", Json)
        .hint(r#"For example {"id": 1}"#)
        .when("operation", &["get", "update", "upsert", "delete"]),
    p("values", "Values", Json).when("operation", &["insert", "update", "upsert"]),
];
const DATE_TIME: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[
            ("current", "Current time"),
            ("format", "Format"),
            ("add", "Add"),
            ("subtract", "Subtract"),
            ("difference", "Difference"),
            ("extract", "Extract part"),
            ("round", "Round down"),
        ]),
    ),
    p("value", "Date", Text)
        .hint("ISO 8601, such as 2026-05-01T09:30:00Z.")
        .when(
            "operation",
            &[
                "format",
                "add",
                "subtract",
                "difference",
                "extract",
                "round",
            ],
        ),
    p("endDate", "End date", Text).when("operation", &["difference"]),
    p("format", "Format", Text)
        .hint("For example dd/MM/yyyy HH:mm")
        .when("operation", &["format"]),
    p("duration", "Amount", Number).when("operation", &["add", "subtract"]),
    p("unit", "Unit", Choice(UNITS)).when("operation", &["add", "subtract", "difference", "round"]),
    p(
        "part",
        "Part",
        Choice(&[
            ("year", "Year"),
            ("month", "Month"),
            ("week", "Week"),
            ("day", "Day"),
            ("weekday", "Weekday"),
            ("hour", "Hour"),
            ("minute", "Minute"),
            ("second", "Second"),
        ]),
    )
    .when("operation", &["extract"]),
    p("outputFieldName", "Output field", Text).hint("Leave empty for a name that fits the action."),
];
const DEBUG: &[Param] = &[
    p("throwError", "Stop the run with an error", Toggle),
    p("message", "Error message", Text).when("throwError", &["true"]),
];
const EDIT_IMAGE: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[
            ("create", "Create"),
            ("resize", "Resize"),
            ("crop", "Crop"),
            ("rotate", "Rotate"),
            ("flip", "Flip"),
            ("grayscale", "Grayscale"),
            ("blur", "Blur"),
            ("convert", "Convert"),
            ("information", "Read size"),
        ]),
    ),
    p("color", "Color", Text)
        .hint("Hex, such as #ff8800")
        .when("operation", &["create"]),
    p("x", "Left", Number).when("operation", &["crop"]),
    p("y", "Top", Number).when("operation", &["crop"]),
    p("width", "Width", Number).when("operation", &["create", "resize", "crop"]),
    p("height", "Height", Number).when("operation", &["create", "resize", "crop"]),
    p("keepAspectRatio", "Keep proportions", Toggle).when("operation", &["resize"]),
    p(
        "degrees",
        "Turn",
        Choice(&[("90", "90°"), ("180", "180°"), ("270", "270°")]),
    )
    .when("operation", &["rotate"]),
    p(
        "direction",
        "Direction",
        Choice(&[("horizontal", "Horizontal"), ("vertical", "Vertical")]),
    )
    .when("operation", &["flip"]),
    p("sigma", "Strength", Number).when("operation", &["blur"]),
    p(
        "format",
        "Save as",
        Choice(&[("", "Same format"), ("png", "PNG"), ("jpeg", "JPEG")]),
    )
    .when(
        "operation",
        &[
            "resize",
            "crop",
            "rotate",
            "flip",
            "grayscale",
            "blur",
            "convert",
        ],
    ),
    PROPERTY,
];
const EVALUATION: &[Param] = &[
    p(
        "operation",
        "Record",
        Choice(&[("setMetrics", "Metrics"), ("setOutputs", "Outputs")]),
    ),
    p("values", "Values", Json).hint("Metrics must be numbers."),
];
const EXECUTION_DATA: &[Param] = &[p("data", "Data to save", Json)];
const EXTRACT: &[Param] = &[
    p(
        "operation",
        "Read as",
        Choice(&[
            ("json", "JSON"),
            ("csv", "CSV"),
            ("text", "Text"),
            ("base64", "Base64"),
        ]),
    ),
    PROPERTY,
    p("destination", "Output field", Text).when("operation", &["text", "base64"]),
];
const FILTER: &[Param] =
    &[p("condition", "Keep items where", Code)
        .hint("Checked for each item, such as ${ .age >= 18 }")];
const FORM_FIELD: &[Param] = &[
    p("name", "Name", Text),
    p("label", "Label", Text),
    p(
        "type",
        "Type",
        Choice(&[
            ("text", "Text"),
            ("number", "Number"),
            ("boolean", "Yes or no"),
        ]),
    ),
    p("default", "Default", Text),
    p("required", "Required", Toggle),
];
const FORM: &[Param] = &[
    p("title", "Title", Text),
    p("description", "Description", Area),
    p("fields", "Fields", Rows("field", FORM_FIELD)),
];
const FTP: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[
            ("list", "List"),
            ("download", "Download"),
            ("upload", "Upload"),
            ("delete", "Delete"),
            ("rename", "Rename"),
        ]),
    ),
    HOST,
    PORT,
    USER,
    PASSWORD,
    p("path", "Remote path", Text),
    p("newPath", "New path", Text).when("operation", &["rename"]),
    p("localPath", "Local file", Text)
        .hint("Inside the playground's files folder.")
        .when("operation", &["download", "upload"]),
    p("property", "File field", Text).when("operation", &["download", "upload"]),
];
const GIT: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[
            ("status", "Status"),
            ("init", "Init"),
            ("clone", "Clone"),
            ("add", "Add"),
            ("commit", "Commit"),
            ("log", "Log"),
            ("pull", "Pull"),
            ("push", "Push"),
        ]),
    ),
    p("repository", "Folder", Text).hint("Inside the playground's files folder."),
    p("url", "Repository address", Text)
        .hint("http or https")
        .when("operation", &["clone"]),
    p("files", "Files", Lines)
        .hint("One per line.")
        .when("operation", &["add"]),
    p("message", "Commit message", Area).when("operation", &["commit"]),
    p("authorName", "Author name", Text).when("operation", &["commit"]),
    p("authorEmail", "Author email", Text).when("operation", &["commit"]),
    p("count", "How many commits", Number).when("operation", &["log"]),
];
const GUARDRAILS: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[("check", "Check"), ("sanitize", "Sanitize")]),
    ),
    p("text", "Text", Area).hint("Leave empty to read the item field \"text\"."),
    p("pii", "Personal data", Toggle),
    p("secretKeys", "Secret keys", Toggle),
    p("urls", "Links", Toggle),
    p("keywords", "Blocked words", Lines).hint("One per line."),
    p("regex", "Patterns", Lines).hint("One regular expression per line."),
];
const SELECTOR: &[Param] = &[
    p("key", "Output field", Text),
    p("selector", "CSS selector", Text),
    p("attribute", "Attribute", Text).hint("Empty for the text."),
    p("all", "Every match", Toggle),
];
const HTML: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[
            ("generate", "Fill a template"),
            ("extract", "Extract"),
            ("table", "Make a table"),
        ]),
    ),
    p("template", "Template", Code)
        .hint("{{ name }} inserts a field of the item.")
        .when("operation", &["generate"]),
    p("html", "HTML", Code)
        .hint("Leave empty to read the item field \"html\".")
        .when("operation", &["extract"]),
    p("selectors", "What to extract", Rows("selector", SELECTOR)).when("operation", &["extract"]),
];
const JWT: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[("sign", "Sign"), ("verify", "Verify"), ("decode", "Decode")]),
    ),
    p(
        "algorithm",
        "Algorithm",
        Choice(&[("HS256", "HS256"), ("HS384", "HS384"), ("HS512", "HS512")]),
    )
    .when("operation", &["sign", "verify"]),
    p("secret", "Secret", Secret)
        .hint("Saved as plain text in the workflow.")
        .when("operation", &["sign", "verify"]),
    p("claims", "Claims", Json).when("operation", &["sign"]),
    p("token", "Token", Area).when("operation", &["verify", "decode"]),
];
const LDAP: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[
            ("search", "Search"),
            ("create", "Create"),
            ("update", "Update"),
            ("delete", "Delete"),
        ]),
    ),
    p("url", "Server", Text).hint("ldap://host:389 or ldaps://host:636"),
    p("bindDn", "Sign in as (DN)", Text),
    PASSWORD,
    p("baseDn", "Base DN", Text).when("operation", &["search"]),
    p("filter", "Filter", Text).when("operation", &["search"]),
    p(
        "scope",
        "Scope",
        Choice(&[
            ("sub", "Whole subtree"),
            ("one", "One level"),
            ("base", "Base only"),
        ]),
    )
    .when("operation", &["search"]),
    p("attributes", "Attributes", Lines)
        .hint("One per line. Empty for all.")
        .when("operation", &["search"]),
    p("dn", "Entry DN", Text).when("operation", &["create", "update", "delete"]),
    p("values", "Attributes", Json).when("operation", &["create", "update"]),
];
const LIMIT: &[Param] = &[
    p("maxItems", "Keep at most", Number),
    p(
        "keep",
        "Keep the",
        Choice(&[("first", "First items"), ("last", "Last items")]),
    ),
];
const MARKDOWN: &[Param] = &[
    p(
        "operation",
        "Convert",
        Choice(&[
            ("markdownToHtml", "Markdown to HTML"),
            ("htmlToMarkdown", "HTML to Markdown"),
        ]),
    ),
    p("markdown", "Markdown", Code).when("operation", &["markdownToHtml"]),
    p("html", "HTML", Code).when("operation", &["htmlToMarkdown"]),
    p("destination", "Output field", Text),
];
const MERGE: &[Param] = &[
    p(
        "mode",
        "Combine by",
        Choice(&[
            ("append", "Appending"),
            ("position", "Position"),
            ("key", "Matching field"),
            ("all", "Every pair"),
        ]),
    ),
    p("key", "Match on", Text).when("mode", &["key"]),
    p("inputs", "Inputs", Json).hint("Lists to merge. Leave [] to merge the branches of a Fork."),
];
const READ_WRITE: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[("write", "Write"), ("read", "Read")]),
    ),
    p("path", "Path", Text).hint("Inside the playground's files folder."),
    PROPERTY,
];
const REMOVE_DUPLICATES: &[Param] =
    &[p("key", "Compare by field", Text).hint("Leave empty to compare whole items.")];
const RENAME_KEYS: &[Param] = &[p("from", "Field", Text), p("to", "New name", Text)];
const WEBHOOK: &[Param] = &[
    p(
        "respondWith",
        "Respond with",
        Choice(&[
            ("allIncomingItems", "All items"),
            ("firstIncomingItem", "First item"),
            ("json", "JSON"),
            ("text", "Text"),
            ("noData", "Nothing"),
        ]),
    ),
    p("body", "Body", Code).when("respondWith", &["json", "text"]),
    p("statusCode", "Status code", Number),
];
const RSS: &[Param] = &[p("url", "Feed address", Text)];
const EMAIL: &[Param] = &[
    p("from", "From", Text),
    p("to", "To", Text).hint("Separate addresses with commas."),
    p("cc", "Cc", Text),
    p("bcc", "Bcc", Text),
    p("subject", "Subject", Text),
    p("text", "Message", Area),
    p("html", "HTML version", Code),
    p("attachments", "Attachments", Lines).hint("Item fields that hold files, one per line."),
    HOST,
    PORT,
    p(
        "security",
        "Security",
        Choice(&[("starttls", "STARTTLS"), ("tls", "TLS"), ("none", "None")]),
    ),
    USER,
    PASSWORD,
];
const SORT: &[Param] = &[
    p("key", "Sort by field", Text),
    p(
        "order",
        "Order",
        Choice(&[("asc", "Ascending"), ("desc", "Descending")]),
    ),
];
const SPLIT_OUT: &[Param] =
    &[p("field", "List field", Text).hint("Each entry becomes its own item.")];
const SSH: &[Param] = &[
    p(
        "operation",
        "Action",
        Choice(&[
            ("execute", "Run command"),
            ("upload", "Upload"),
            ("download", "Download"),
        ]),
    ),
    HOST,
    PORT,
    USER,
    p("command", "Command", Code).when("operation", &["execute"]),
    p("path", "Remote path", Text).when("operation", &["upload", "download"]),
    p("localPath", "Local file", Text)
        .hint("Inside the playground's files folder.")
        .when("operation", &["upload", "download"]),
    p("identityFile", "Private key file", Text),
];
const SUMMARY: &[Param] = &[
    p("field", "Field", Text),
    p(
        "operation",
        "Calculate",
        Choice(&[
            ("count", "Count"),
            ("countUnique", "Count unique"),
            ("sum", "Sum"),
            ("average", "Average"),
            ("min", "Smallest"),
            ("max", "Largest"),
            ("append", "List"),
            ("concatenate", "Join"),
        ]),
    ),
];
const SUMMARIZE: &[Param] = &[
    p("fields", "Summaries", Rows("summary", SUMMARY)),
    p("splitBy", "Group by field", Text),
];
const TIME_SAVED: &[Param] = &[p("minutes", "Minutes saved", Number)];
const TOTP: &[Param] = &[
    p("secret", "Secret", Secret).hint("Base32. Saved as plain text in the workflow."),
    p("digits", "Digits", Choice(&[("6", "6"), ("8", "8")])),
    p("period", "Seconds per code", Number),
    p(
        "algorithm",
        "Algorithm",
        Choice(&[
            ("SHA1", "SHA-1"),
            ("SHA256", "SHA-256"),
            ("SHA512", "SHA-512"),
        ]),
    ),
];
const XML: &[Param] = &[
    p(
        "operation",
        "Convert",
        Choice(&[("jsonToXml", "JSON to XML"), ("xmlToJson", "XML to JSON")]),
    ),
    p("root", "Root element", Text).when("operation", &["jsonToXml"]),
    p("xml", "XML", Code)
        .hint("Leave empty to read the item field \"data\".")
        .when("operation", &["xmlToJson"]),
];

/// Settings that live outside `with`: the Code node's script and the Execute Command node.
const SCRIPT: &[Param] =
    &[p("code", "JavaScript", Code).hint("$input.all() holds the items. Return the items.")];
const SHELL: &[Param] = &[
    p("shell/command", "Command", Code),
    p("shell/arguments", "Arguments", Lines)
        .hint("One per line. Without any, the command runs in a shell."),
    p(
        "return",
        "Output",
        Choice(&[
            ("stdout", "Standard output"),
            ("all", "Everything"),
            ("code", "Exit code"),
            ("stderr", "Error output"),
            ("none", "Nothing"),
        ]),
    ),
];
const MCP: &[Param] = &[
    p("endpoint", "MCP server address", Text),
    p("tool", "Tool", Text),
    p("arguments", "Arguments", Json),
];
const AGENT: &[Param] = &[
    p("endpoint", "Agent address", Text),
    p("params/message/parts/0/text", "Message", Area),
    p("method", "Method", Text),
];
const GRAPHQL: &[Param] = &[
    p("endpoint", "Endpoint", Text),
    p("body/query", "Query", Code),
    p("body/variables", "Variables", Json),
    p("headers", "Headers", Json),
];
const N8N_API: &[Param] = &[
    p("endpoint", "n8n API address", Text),
    p("headers/X-N8N-API-KEY", "API key", Secret).hint("Saved as plain text in the workflow."),
];

const LISTEN: &[Param] = &[
    p("to/one/with/type", "Event type", Text),
    p(
        "read",
        "Read",
        Choice(&[
            ("data", "Data"),
            ("envelope", "Whole event"),
            ("raw", "Raw"),
        ]),
    ),
];

const METHOD: Param = p(
    "method",
    "Method",
    Choice(&[
        ("get", "GET"),
        ("post", "POST"),
        ("put", "PUT"),
        ("patch", "PATCH"),
        ("delete", "DELETE"),
        ("head", "HEAD"),
        ("options", "OPTIONS"),
    ]),
);
const QUERY: Param = p("query", "Query parameters", Pairs).hint("One per line, as name: value");
const HEADERS: Param = p("headers", "Headers", Pairs).hint("One per line, as name: value");
const BODY: Param = p("body", "Body", Json)
    .hint("JSON, or an expression such as ${ . }")
    .when("method", &["post", "put", "patch", "delete"]);
const RESPONSE: Param = p(
    "output",
    "Response",
    Choice(&[
        ("content", "Body"),
        ("response", "Status, headers and body"),
        ("raw", "Raw bytes"),
    ]),
);

const HTTP: &[Param] = &[
    METHOD,
    p("endpoint", "URL", Text),
    QUERY,
    HEADERS,
    BODY,
    RESPONSE,
];
/// An endpoint written as an object, which keeps its authentication beside the address.
const HTTP_ENDPOINT_OBJECT: &[Param] = &[
    METHOD,
    p("endpoint/uri", "URL", Text).hint("Authentication for this address is under Show advanced."),
    QUERY,
    HEADERS,
    BODY,
    RESPONSE,
];
const OPENAPI: &[Param] = &[
    p("document/endpoint", "OpenAPI document address", Text),
    p("operationId", "Operation ID", Text),
    p("parameters", "Parameters", Json).hint(r#"For example {"id": 1}"#),
    RESPONSE,
];
const APP: &[Param] = &[
    p("resource", "Resource", Text).hint("What to work on, such as message."),
    p("operation", "Operation", Text).hint("What to do with it, such as post."),
    p("", "Other parameters", Extra(&["resource", "operation"]))
        .hint("One per line, as name: value. No runner here calls this service."),
];

/// The settings of an HTTP or OpenAPI call. Its panel also offers the call target.
pub(crate) fn for_call(definition: &serde_json::Value) -> Option<&'static [Param]> {
    match definition["call"].as_str()? {
        "http" if definition["with"]["endpoint"].is_object() => Some(HTTP_ENDPOINT_OBJECT),
        "http" => Some(HTTP),
        "openapi" => Some(OPENAPI),
        _ => None,
    }
}

/// The settings of a `core.<name>` function.
pub(crate) fn core(name: &str) -> Option<&'static [Param]> {
    Some(match name {
        "aggregate" => AGGREGATE,
        "aiTransform" => AI_TRANSFORM,
        "chat" => CHAT,
        "compareDatasets" => COMPARE,
        "compression" => COMPRESSION,
        "convertToFile" => CONVERT,
        "crypto" => CRYPTO,
        "dataTable" => DATA_TABLE,
        "dateTime" => DATE_TIME,
        "debugHelper" => DEBUG,
        "editImage" => EDIT_IMAGE,
        "evaluation" => EVALUATION,
        "executionData" => EXECUTION_DATA,
        "extractFromFile" => EXTRACT,
        "filter" => FILTER,
        "form" => FORM,
        "ftp" => FTP,
        "git" => GIT,
        "guardrails" => GUARDRAILS,
        "html" => HTML,
        "jwt" => JWT,
        "ldap" => LDAP,
        "limit" => LIMIT,
        "markdown" => MARKDOWN,
        "merge" => MERGE,
        "readWriteFile" => READ_WRITE,
        "removeDuplicates" => REMOVE_DUPLICATES,
        "renameKeys" => RENAME_KEYS,
        "respondToWebhook" => WEBHOOK,
        "rss" => RSS,
        "sendEmail" => EMAIL,
        "sort" => SORT,
        "splitOut" => SPLIT_OUT,
        "ssh" => SSH,
        "summarize" => SUMMARIZE,
        "timeSaved" => TIME_SAVED,
        "totp" => TOTP,
        "xml" => XML,
        _ => return None,
    })
}

/// The settings panel for a task, and the pointer they are relative to. `node` is the n8n node
/// type the task was made from. `None` means the generic form edits it.
pub(crate) fn for_task(
    definition: &serde_json::Value,
    node: Option<&str>,
) -> Option<(&'static str, &'static [Param])> {
    if let Some(call) = definition["call"].as_str() {
        return match (call, node) {
            ("mcp", _) => Some(("/with", MCP)),
            ("a2a", _) => Some(("/with", AGENT)),
            ("http", Some("n8n-nodes-base.graphql")) => Some(("/with", GRAPHQL)),
            ("http", Some("n8n-nodes-base.n8n")) => Some(("/with", N8N_API)),
            _ if call.starts_with("n8n.") => Some(("/with", APP)),
            _ => core(call.strip_prefix("core.")?).map(|params| ("/with", params)),
        };
    }
    if definition["listen"]["to"]["one"]["with"]["type"].is_string() {
        return Some(("/listen", LISTEN));
    }
    if definition["run"]["script"]["code"].is_string() {
        return Some(("/run/script", SCRIPT));
    }
    if definition["run"]["shell"].is_object() {
        return Some(("/run", SHELL));
    }
    None
}
