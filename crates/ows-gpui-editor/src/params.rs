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
    /// A list of values with an input for each; the text names one entry.
    Values(&'static str),
    /// A name, or one on each line when the flag is set, that can also be picked from what the
    /// operation named lists in the database.
    Lookup(&'static str, bool),
    /// An object or list written as JSON.
    Json,
    /// An object of texts, one `name: value` on each line.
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
    /// Emptying the field takes the setting out, instead of saving an empty value.
    pub optional: bool,
}

const fn p(key: &'static str, label: &'static str, control: Control) -> Param {
    Param {
        key,
        label,
        control,
        hint: "",
        when: None,
        optional: false,
    }
}

impl Param {
    const fn hint(mut self, hint: &'static str) -> Self {
        self.hint = hint;
        self
    }

    const fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    const fn when(mut self, key: &'static str, values: &'static [&'static str]) -> Self {
        self.when = Some((key, values));
        self
    }
}

use Control::{
    Area, Choice, Code, Extra, Json, Lines, Lookup, Number, Rows, Secret, Text, Toggle, Values,
};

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
const RETURN: Param = p(
    "return",
    "Output",
    Choice(&[
        ("stdout", "Standard output"),
        ("all", "Everything"),
        ("code", "Exit code"),
        ("stderr", "Error output"),
        ("none", "Nothing"),
    ]),
);
const SHELL: &[Param] = &[
    p("shell/command", "Command", Code),
    p("shell/arguments", "Arguments", Lines)
        .hint("One per line. Without any, the command runs in a shell."),
    p("shell/stdin", "Standard input", Area).optional(),
    p("shell/directory", "Working directory", Text).optional(),
    RETURN,
];
const CONTAINER: &[Param] = &[
    p("container/image", "Image", Text),
    p("container/command", "Command", Text).optional(),
    p("container/stdin", "Standard input", Area).optional(),
    p(
        "container/pullPolicy",
        "Pull the image",
        Choice(&[
            ("ifNotPresent", "If not present"),
            ("always", "Always"),
            ("never", "Never"),
        ]),
    ),
    p(
        "container/lifetime/cleanup",
        "Delete the container",
        Choice(&[
            ("always", "When it ends"),
            ("never", "Never"),
            ("eventually", "Later"),
        ]),
    ),
    p("container/lifetime/after", "Delete after", Text)
        .hint("A duration such as PT5M.")
        .optional()
        .when("container/lifetime/cleanup", &["eventually"]),
    RETURN,
];
const CATCH: &[Param] = &[
    p("as", "Error variable", Text)
        .hint("error unless named.")
        .optional(),
    p("then", "After catching, go to", Text)
        .hint("continue, exit, end or the name of a task.")
        .optional(),
];
const FOREACH: &[Param] = &[
    p("item", "Item variable", Text)
        .hint("item unless named.")
        .optional(),
    p("at", "Index variable", Text)
        .hint("index unless named.")
        .optional(),
    p("do", "Tasks for each one", Json)
        .hint(r#"For example [{"note": {"set": {"seen": "${ $item }"}}}]"#)
        .optional(),
];

/// Settings a task takes besides the ones its main form shows: a title, the pointer they are
/// relative to, and the settings.
pub(crate) fn extras(
    definition: &serde_json::Value,
) -> Option<(&'static str, &'static str, &'static [Param])> {
    if definition["try"].is_array() {
        return Some(("Error handling", "/catch", CATCH));
    }
    if definition["listen"].is_object() {
        return Some(("For each event", "/foreach", FOREACH));
    }
    if definition["call"] == "asyncapi" && definition["with"]["subscription"].is_object() {
        return Some(("For each message", "/with/subscription/foreach", FOREACH));
    }
    None
}

const MCP: &[Param] = &[
    p("transport/http/endpoint", "MCP server address", Text),
    p(
        "method",
        "Method",
        Choice(&[
            ("tools/call", "Call a tool"),
            ("tools/list", "List tools"),
            ("prompts/get", "Get a prompt"),
            ("prompts/list", "List prompts"),
            ("resources/read", "Read a resource"),
            ("resources/list", "List resources"),
            ("resources/templates/list", "List resource templates"),
        ]),
    ),
    p("parameters/name", "Name", Text),
    p("parameters/arguments", "Arguments", Json),
];
/// The fields of MCP calls written before the runtime took the specification's.
const MCP_OLDER: &[Param] = &[
    p("endpoint", "MCP server address", Text),
    p("tool", "Tool", Text),
    p("arguments", "Arguments", Json),
];
const AGENT: &[Param] = &[
    p("server", "Agent address", Text),
    p("parameters/message/parts/0/text", "Message", Area),
    p("method", "Method", Text),
];
const AGENT_OLDER: &[Param] = &[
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

const RESPONSE: Param = p(
    "output",
    "Response",
    Choice(&[
        ("content", "Body"),
        ("response", "Status, headers and body"),
        ("raw", "Raw bytes"),
    ]),
);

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

const SQL_HOST: Param = p("host", "Host", Text);
const SQL_USER: Param = p("user", "User", Text);
const SSL: Param = p(
    "ssl",
    "Encryption",
    Choice(&[
        ("disable", "None"),
        ("require", "TLS"),
        ("allow", "TLS if offered"),
    ]),
);
const OPERATION: Param = p(
    "operation",
    "Action",
    Choice(&[
        ("select", "Select"),
        ("insert", "Insert"),
        ("update", "Update"),
        ("upsert", "Insert or update"),
        ("executeQuery", "Execute query"),
        ("deleteTable", "Delete"),
        ("listSchemas", "List schemas"),
        ("listTables", "List tables"),
        ("listColumns", "List columns"),
    ]),
);
const SCHEMA: Param =
    p("schema", "Schema", Lookup("listSchemas", false)).when("operation", SCHEMA_ACTIONS);
const TABLE: Param =
    p("table", "Table", Lookup("listTables", false)).when("operation", NAMING_ACTIONS);
const NAMING_ACTIONS: &[&str] = &[
    "select",
    "insert",
    "update",
    "upsert",
    "deleteTable",
    "listColumns",
];
const SCHEMA_ACTIONS: &[&str] = &[
    "select",
    "insert",
    "update",
    "upsert",
    "deleteTable",
    "listTables",
    "listColumns",
];
const WRITES: &[&str] = &["insert", "update", "upsert"];
const SQL_QUERY: Param = p("query", "Query", Code).when("operation", &["executeQuery"]);
const QUERY_VALUES: Param = p(
    "options/queryReplacement",
    "Query parameters",
    Values("parameter"),
)
.hint("The first is $1, the second $2 and so on. Each may be an expression: ={{ $json.email }}")
.optional()
.when("operation", &["executeQuery"]);
const DELETE_COMMAND: Param = p(
    "deleteCommand",
    "Delete",
    Choice(&[
        ("truncate", "All rows"),
        ("delete", "Matching rows"),
        ("drop", "The table"),
    ]),
)
.when("operation", &["deleteTable"]);
const RESTART: Param =
    p("restartSequences", "Restart sequences", Toggle).when("operation", &["deleteTable"]);
const CASCADE: Param = p("options/cascade", "Cascade", Toggle).when("operation", &["deleteTable"]);
const CONDITIONS: Param = p(
    "where",
    "Where",
    Rows(
        "condition",
        &[
            p("column", "Column", Text),
            p(
                "condition",
                "Is",
                Choice(&[
                    ("equal", "="),
                    ("!=", "≠"),
                    ("LIKE", "Like"),
                    (">", ">"),
                    ("<", "<"),
                    (">=", "≥"),
                    ("<=", "≤"),
                    ("IS NULL", "Null"),
                    ("IS NOT NULL", "Not null"),
                ]),
            ),
            p("value", "Value", Text),
        ],
    ),
)
.when("operation", &["select", "deleteTable"]);
const COMBINE: Param = p(
    "combineConditions",
    "Combine conditions with",
    Choice(&[("AND", "And"), ("OR", "Or")]),
)
.when("operation", &["select", "deleteTable"]);
const SORT_ROWS: Param = p(
    "sort",
    "Sort",
    Rows(
        "sort rule",
        &[
            p("column", "Column", Text),
            p(
                "direction",
                "Direction",
                Choice(&[("ASC", "Ascending"), ("DESC", "Descending")]),
            ),
        ],
    ),
)
.when("operation", &["select"]);
const RETURN_ALL: Param = p("returnAll", "Return all rows", Toggle).when("operation", &["select"]);
const ROW_LIMIT: Param = p("limit", "Limit", Number).when("returnAll", &["false"]);
const DATA_MODE: Param = p(
    "dataMode",
    "Columns",
    Choice(&[
        ("autoMapInputData", "From the input"),
        ("defineBelow", "Set below"),
    ]),
)
.when("operation", WRITES);
const VALUES_TO_SEND: Param = p("valuesToSend", "Values to send", Json)
    .hint(r#"For example {"name": "${ .name }"}"#)
    .when("dataMode", &["defineBelow"]);
const MATCH_ON: Param = p(
    "columnsToMatchOn",
    "Columns to match on",
    Lookup("listColumns", true),
)
.when("operation", &["update", "upsert"]);
const SKIP: Param =
    p("options/skipOnConflict", "Skip rows that conflict", Toggle).when("operation", &["insert"]);
const EMPTY_AS_NULL: Param = p(
    "options/replaceEmptyStrings",
    "Write empty texts as null",
    Toggle,
)
.when("operation", WRITES);
const RETURNED: Param = p("options/outputColumns", "Output columns", Lines)
    .hint("One per line. Leave empty for all.")
    .when("operation", &["select", "insert", "update", "upsert"]);
const BATCHING: Param = p(
    "options/queryBatching",
    "Query batching",
    Choice(&[
        ("single", "Together"),
        ("independently", "Independently"),
        ("transaction", "Transaction"),
    ]),
);
const CARRY_ON: Param = p("continueOnFail", "Continue on failure", Toggle);
const LARGE_NUMBERS: Param = p(
    "options/largeNumbersOutput",
    "Large numbers as",
    Choice(&[("text", "Text"), ("numbers", "Numbers")]),
);
const TIMEOUT: Param = p(
    "options/connectionTimeout",
    "Connection timeout (seconds)",
    Number,
);
const CREDENTIALS: Param = p("credentials", "Credentials", Text)
    .hint("Connection settings kept in a secret, such as ${ $secrets.database }")
    .optional();
const CA: Param = p("caCertificate", "Certificate authority (PEM)", Area).optional();
const CERTIFICATE: Param = p("clientCertificate", "Client certificate (PEM)", Area).optional();
const KEY: Param = p("clientPrivateKey", "Client key (PEM)", Secret).optional();
const UNCHECKED: Param = p("allowUnauthorizedCerts", "Ignore SSL issues", Toggle).optional();
const SSH_TUNNEL: Param = p("sshTunnel", "Through an SSH tunnel", Toggle).optional();
const SSH_ON: &[&str] = &["true"];
const SSH_HOST: Param = p("sshHost", "SSH host", Text)
    .optional()
    .when("sshTunnel", SSH_ON);
const SSH_PORT: Param = p("sshPort", "SSH port", Number)
    .optional()
    .when("sshTunnel", SSH_ON);
const SSH_USER: Param = p("sshUser", "SSH user", Text)
    .optional()
    .when("sshTunnel", SSH_ON);
const SSH_AUTH: Param = p(
    "sshAuthenticateWith",
    "SSH sign in with",
    Choice(&[("password", "Password"), ("privateKey", "Private key")]),
)
.when("sshTunnel", SSH_ON);
const SSH_PASSWORD: Param = p("sshPassword", "SSH password", Secret)
    .optional()
    .when("sshTunnel", SSH_ON);
const SSH_KEY: Param = p("privateKey", "SSH private key (PEM)", Secret)
    .optional()
    .when("sshTunnel", SSH_ON);
const SSH_PASSPHRASE: Param = p("passphrase", "Key passphrase", Secret)
    .optional()
    .when("sshTunnel", SSH_ON);
const SSH_FINGERPRINT: Param = p("sshHostFingerprint", "SSH host fingerprint", Text)
    .hint("SHA256:... Without it any server key is accepted.")
    .optional()
    .when("sshTunnel", SSH_ON);
const AFTER_COLUMN: Param = p(
    "startAfter/column",
    "Start after: column",
    Lookup("listColumns", false),
)
.optional()
.when("operation", &["select"]);
const AFTER_VALUE: Param = p("startAfter/value", "Start after: value", Text)
    .optional()
    .when("operation", &["select"]);
const DISTINCT: Param = p("options/selectDistinct", "Distinct rows only", Toggle)
    .optional()
    .when("operation", &["select"]);
const DETAILED: Param = p("options/detailedOutput", "Show the statements run", Toggle).optional();
const COPY: Param = p("options/useCopy", "Bulk insert with COPY", Toggle)
    .optional()
    .when("operation", &["insert"]);
const LOAD_DATA: Param = p("options/useLoadData", "Bulk insert with LOAD DATA", Toggle)
    .optional()
    .when("operation", &["insert"]);
const DECIMALS: Param = p("options/decimalNumbers", "Decimals as numbers", Toggle).optional();

const MSSQL: &[Param] = &[
    CREDENTIALS,
    p("server", "Server", Text),
    PORT,
    p("database", "Database", Text),
    SQL_USER,
    PASSWORD,
    p("tls", "Encrypt", Toggle),
    UNCHECKED,
    CA,
    SSH_TUNNEL,
    SSH_HOST,
    SSH_PORT,
    SSH_USER,
    SSH_AUTH,
    SSH_PASSWORD,
    SSH_KEY,
    SSH_PASSPHRASE,
    SSH_FINGERPRINT,
    OPERATION,
    SCHEMA,
    TABLE,
    SQL_QUERY,
    QUERY_VALUES,
    DELETE_COMMAND,
    DATA_MODE,
    VALUES_TO_SEND,
    MATCH_ON,
    CONDITIONS,
    COMBINE,
    SORT_ROWS,
    RETURN_ALL,
    ROW_LIMIT,
    AFTER_COLUMN,
    AFTER_VALUE,
    RETURNED,
    DISTINCT,
    EMPTY_AS_NULL,
    BATCHING,
    CARRY_ON,
    DETAILED,
    LARGE_NUMBERS,
    TIMEOUT,
];
const ORACLE: &[Param] = &[
    CREDENTIALS,
    p("connectionString", "Connection string", Text).hint("host:port/service"),
    SQL_USER,
    PASSWORD,
    OPERATION,
    SCHEMA,
    TABLE,
    SQL_QUERY,
    QUERY_VALUES,
    DELETE_COMMAND,
    CASCADE,
    DATA_MODE,
    VALUES_TO_SEND,
    MATCH_ON,
    CONDITIONS,
    COMBINE,
    SORT_ROWS,
    RETURN_ALL,
    ROW_LIMIT,
    AFTER_COLUMN,
    AFTER_VALUE,
    DISTINCT,
    EMPTY_AS_NULL,
    BATCHING,
    CARRY_ON,
    DETAILED,
    LARGE_NUMBERS,
];
const REDIS: &[Param] = &[
    CREDENTIALS,
    HOST,
    PORT,
    USER,
    PASSWORD,
    p("database", "Database number", Number),
    p("ssl", "Use TLS", Toggle).optional(),
    p("disableTlsVerification", "Ignore SSL issues", Toggle).optional(),
    CA,
    CERTIFICATE,
    KEY,
    p(
        "operation",
        "Action",
        Choice(&[
            ("get", "Get"),
            ("set", "Set"),
            ("delete", "Delete"),
            ("incr", "Increment"),
            ("keys", "Keys"),
            ("info", "Info"),
            ("llen", "List length"),
            ("push", "Push to list"),
            ("pop", "Pop from list"),
            ("publish", "Publish"),
        ]),
    ),
    p("key", "Key", Text).when("operation", &["get", "set", "delete", "incr"]),
    p("value", "Value", Text).when("operation", &["set"]),
    p(
        "keyType",
        "Key type",
        Choice(&[
            ("automatic", "Automatic"),
            ("string", "Text"),
            ("hash", "Hash"),
            ("list", "List"),
            ("sets", "Set"),
        ]),
    )
    .when("operation", &["get", "set"]),
    p("valueIsJSON", "The hash is JSON", Toggle)
        .optional()
        .when("keyType", &["hash"]),
    p("keyPattern", "Key pattern", Text).when("operation", &["keys"]),
    p("getValues", "Get the values too", Toggle)
        .optional()
        .when("operation", &["keys"]),
    p("list", "List", Text).when("operation", &["llen", "push", "pop"]),
    p("channel", "Channel", Text).when("operation", &["publish"]),
    p("messageData", "Message", Text).when("operation", &["publish", "push"]),
    p("tail", "At the end of the list", Toggle)
        .optional()
        .when("operation", &["push", "pop"]),
    p("propertyName", "Put it in", Text).when("operation", &["get", "pop"]),
    p("expire", "Expire", Toggle)
        .optional()
        .when("operation", &["set", "incr"]),
    p("ttl", "Seconds to live", Number)
        .optional()
        .when("expire", &["true"]),
    CARRY_ON,
];
const MONGODB: &[Param] = &[
    CREDENTIALS,
    p("connectionString", "Connection string", Secret)
        .hint("Instead of the host and user below.")
        .optional(),
    HOST,
    PORT,
    p("database", "Database", Text),
    USER,
    PASSWORD,
    p("tls", "Use TLS", Toggle).optional(),
    p("ca", "Certificate authority (PEM)", Area).optional(),
    p("cert", "Client certificate (PEM)", Area).optional(),
    p("key", "Client key (PEM)", Secret).optional(),
    UNCHECKED,
    p(
        "operation",
        "Action",
        Choice(&[
            ("find", "Find"),
            ("insert", "Insert"),
            ("update", "Update"),
            ("findOneAndUpdate", "Find and update"),
            ("findOneAndReplace", "Find and replace"),
            ("delete", "Delete"),
            ("aggregate", "Aggregate"),
            ("listSearchIndexes", "List search indexes"),
            ("createSearchIndex", "Create search index"),
            ("updateSearchIndex", "Update search index"),
            ("dropSearchIndex", "Drop search index"),
        ]),
    ),
    p("collection", "Collection", Text),
    p("indexName", "Index name", Text).optional().when(
        "operation",
        &[
            "listSearchIndexes",
            "createSearchIndex",
            "updateSearchIndex",
            "dropSearchIndex",
        ],
    ),
    p(
        "indexType",
        "Index type",
        Choice(&[("vectorSearch", "Vector search"), ("search", "Search")]),
    )
    .optional()
    .when("operation", &["createSearchIndex"]),
    p("indexDefinition", "Index definition (JSON)", Code)
        .optional()
        .when("operation", &["createSearchIndex", "updateSearchIndex"]),
    p("query", "Query (JSON)", Code).when("operation", &["find", "delete", "aggregate"]),
    p("fields", "Fields", Text)
        .hint("Separated by commas.")
        .optional()
        .when(
            "operation",
            &["insert", "update", "findOneAndUpdate", "findOneAndReplace"],
        ),
    p("updateKey", "Match on", Text).optional().when(
        "operation",
        &["update", "findOneAndUpdate", "findOneAndReplace"],
    ),
    p("upsert", "Insert when there is none", Toggle)
        .optional()
        .when(
            "operation",
            &["update", "findOneAndUpdate", "findOneAndReplace"],
        ),
    p("options/limit", "Limit", Number)
        .optional()
        .when("operation", &["find"]),
    p("options/skip", "Skip", Number)
        .optional()
        .when("operation", &["find"]),
    p("options/sort", "Sort (JSON)", Text)
        .optional()
        .when("operation", &["find"]),
    p("options/projection", "Projection (JSON)", Text)
        .optional()
        .when("operation", &["find"]),
    CARRY_ON,
];

const POSTGRES: &[Param] = &[
    CREDENTIALS,
    SQL_HOST,
    PORT,
    p("database", "Database", Text),
    SQL_USER,
    PASSWORD,
    SSL,
    UNCHECKED,
    CA,
    CERTIFICATE,
    KEY,
    SSH_TUNNEL,
    SSH_HOST,
    SSH_PORT,
    SSH_USER,
    SSH_AUTH,
    SSH_PASSWORD,
    SSH_KEY,
    SSH_PASSPHRASE,
    SSH_FINGERPRINT,
    OPERATION,
    SCHEMA,
    TABLE,
    SQL_QUERY,
    QUERY_VALUES,
    DELETE_COMMAND,
    RESTART,
    CASCADE,
    DATA_MODE,
    VALUES_TO_SEND,
    MATCH_ON,
    CONDITIONS,
    COMBINE,
    SORT_ROWS,
    RETURN_ALL,
    ROW_LIMIT,
    AFTER_COLUMN,
    AFTER_VALUE,
    DISTINCT,
    COPY,
    DETAILED,
    RETURNED,
    SKIP,
    EMPTY_AS_NULL,
    BATCHING,
    CARRY_ON,
    LARGE_NUMBERS,
    TIMEOUT,
];
const MYSQL: &[Param] = &[
    CREDENTIALS,
    SQL_HOST,
    PORT,
    p("database", "Database", Text),
    SQL_USER,
    PASSWORD,
    SSL,
    UNCHECKED,
    CA,
    CERTIFICATE,
    KEY,
    SSH_TUNNEL,
    SSH_HOST,
    SSH_PORT,
    SSH_USER,
    SSH_AUTH,
    SSH_PASSWORD,
    SSH_KEY,
    SSH_PASSPHRASE,
    SSH_FINGERPRINT,
    OPERATION,
    SCHEMA,
    TABLE,
    SQL_QUERY,
    QUERY_VALUES,
    DELETE_COMMAND,
    DATA_MODE,
    VALUES_TO_SEND,
    MATCH_ON,
    CONDITIONS,
    COMBINE,
    SORT_ROWS,
    RETURN_ALL,
    ROW_LIMIT,
    AFTER_COLUMN,
    AFTER_VALUE,
    DISTINCT,
    LOAD_DATA,
    DETAILED,
    DECIMALS,
    p("options/outputColumns", "Output columns", Lines)
        .hint("One per line. Leave empty for all.")
        .when("operation", &["select"]),
    SKIP,
    EMPTY_AS_NULL,
    BATCHING,
    CARRY_ON,
    LARGE_NUMBERS,
    TIMEOUT,
];
const SQLITE: &[Param] = &[
    p("database", "Database file", Text).hint("A file in the files folder."),
    OPERATION,
    TABLE,
    SQL_QUERY,
    QUERY_VALUES,
    DELETE_COMMAND,
    DATA_MODE,
    VALUES_TO_SEND,
    MATCH_ON,
    CONDITIONS,
    COMBINE,
    SORT_ROWS,
    RETURN_ALL,
    ROW_LIMIT,
    AFTER_COLUMN,
    AFTER_VALUE,
    DISTINCT,
    DETAILED,
    RETURNED,
    SKIP,
    EMPTY_AS_NULL,
    BATCHING,
    CARRY_ON,
    TIMEOUT,
];

/// The settings of an OpenAPI call. Its panel also offers the call target. HTTP calls have a
/// view of their own.
pub(crate) fn for_call(definition: &serde_json::Value) -> Option<&'static [Param]> {
    match definition["call"].as_str()? {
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
        "microsoftSql" => MSSQL,
        "mongodb" => MONGODB,
        "mysql" => MYSQL,
        "oracle" => ORACLE,
        "postgres" => POSTGRES,
        "readWriteFile" => READ_WRITE,
        "redis" => REDIS,
        "removeDuplicates" => REMOVE_DUPLICATES,
        "renameKeys" => RENAME_KEYS,
        "respondToWebhook" => WEBHOOK,
        "rss" => RSS,
        "sendEmail" => EMAIL,
        "sort" => SORT,
        "splitOut" => SPLIT_OUT,
        "sqlite" => SQLITE,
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
            ("mcp", _) if definition["with"]["tool"].is_string() => Some(("/with", MCP_OLDER)),
            ("mcp", _) => Some(("/with", MCP)),
            ("a2a", _) if definition["with"]["endpoint"].is_string() => {
                Some(("/with", AGENT_OLDER))
            }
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
    if definition["run"]["container"].is_object() {
        return Some(("/run", CONTAINER));
    }
    None
}
