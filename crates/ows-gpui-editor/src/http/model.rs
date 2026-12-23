//! An HTTP call task as an HTTP client shows it: a method, an address, parameters, headers,
//! authentication and a body. These functions read those from a task definition and write them
//! back, leaving everything they do not show as it was.

use serde_json::{Map, Value, json};

/// The methods the request bar offers.
pub(crate) const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// A name and value table of the request: where it lives under `with`, and where its switched
/// off rows are kept under `metadata`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Table {
    Query,
    Headers,
}

impl Table {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Table::Query => "query",
            Table::Headers => "headers",
        }
    }

    fn disabled_key(self) -> &'static str {
        match self {
            Table::Query => "disabledQuery",
            Table::Headers => "disabledHeaders",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub enabled: bool,
    pub name: String,
    pub value: Value,
}

/// How the request is authenticated.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Auth {
    None,
    Scheme(Scheme),
    /// A scheme the form has no fields for, such as one reading a secret, by name.
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scheme {
    Basic,
    Bearer,
    Digest,
    OAuth2,
    Oidc,
    /// A policy declared under `use.authentications`.
    Reference,
}

impl Scheme {
    pub(crate) const ALL: [Self; 6] = [
        Self::Basic,
        Self::Bearer,
        Self::Digest,
        Self::OAuth2,
        Self::Oidc,
        Self::Reference,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Basic => "Basic",
            Self::Bearer => "Bearer token",
            Self::Digest => "Digest",
            Self::OAuth2 => "OAuth 2.0",
            Self::Oidc => "OpenID Connect",
            Self::Reference => "Declared policy",
        }
    }

    /// The property of the policy the scheme's settings are under. A reference is the policy.
    fn key(self) -> Option<&'static str> {
        match self {
            Self::Basic => Some("basic"),
            Self::Bearer => Some("bearer"),
            Self::Digest => Some("digest"),
            Self::OAuth2 => Some("oauth2"),
            Self::Oidc => Some("oidc"),
            Self::Reference => None,
        }
    }

    /// Whether a token is fetched first, with a grant to choose.
    pub(crate) fn has_grant(self) -> bool {
        matches!(self, Self::OAuth2 | Self::Oidc)
    }
}

/// The grants of the specification, as written and as shown.
pub(crate) const GRANTS: [(&str, &str); 5] = [
    ("client_credentials", "Client credentials"),
    ("password", "Password"),
    ("refresh_token", "Refresh token"),
    ("authorization_code", "Authorization code"),
    (
        "urn:ietf:params:oauth:grant-type:token-exchange",
        "Token exchange",
    ),
];

/// One input of a scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Field {
    pub label: &'static str,
    /// Where the value is, within the scheme's settings.
    path: &'static [&'static str],
    pub placeholder: &'static str,
    pub masked: bool,
    /// Written as a list, typed with spaces between.
    list: bool,
    /// Kept when empty, as the specification requires the property.
    required: bool,
}

const fn field(label: &'static str, path: &'static [&'static str]) -> Field {
    Field {
        label,
        path,
        placeholder: "",
        masked: false,
        list: false,
        required: false,
    }
}

impl Field {
    const fn hint(mut self, placeholder: &'static str) -> Self {
        self.placeholder = placeholder;
        self
    }

    const fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    const fn list(mut self) -> Self {
        self.list = true;
        self
    }
}

/// The inputs a scheme takes. For a scheme with a grant, they depend on which.
pub(crate) fn fields(scheme: Scheme, grant: &str) -> Vec<Field> {
    let username = field("Username", &["username"]);
    let password = field("Password", &["password"]).masked();
    match scheme {
        Scheme::Basic | Scheme::Digest => vec![username.required(), password.required()],
        Scheme::Bearer => vec![field("Token", &["token"]).masked().required()],
        Scheme::Reference => vec![
            field("Policy name", &["use"])
                .hint("A name under use.authentications")
                .required(),
        ],
        Scheme::OAuth2 | Scheme::Oidc => {
            let mut fields = vec![
                field("Authority", &["authority"])
                    .hint("https://auth.example.com")
                    .required(),
            ];
            if scheme == Scheme::OAuth2 {
                fields.push(field("Token endpoint", &["endpoints", "token"]).hint("/oauth2/token"));
            }
            fields.extend([
                field("Client ID", &["client", "id"]),
                field("Client secret", &["client", "secret"]).masked(),
                field("Scopes", &["scopes"]).hint("read write").list(),
            ]);
            match grant {
                "client_credentials" => {}
                "password" => fields.extend([username, password]),
                _ => fields.extend([
                    field("Subject token", &["subject", "token"]).masked(),
                    field("Subject token type", &["subject", "type"])
                        .hint("urn:ietf:params:oauth:token-type:access_token"),
                ]),
            }
            fields
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BodyMode {
    None,
    Json,
    Text,
}

/// The text a value is shown as in a single field.
pub(crate) fn shown(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// What text typed over `held` means: a number or switch stays one, anything else is text.
pub(crate) fn typed_over(held: &Value, text: &str) -> Value {
    if !held.is_string()
        && let Ok(value) = serde_json::from_str::<Value>(text)
        && std::mem::discriminant(&value) == std::mem::discriminant(held)
    {
        return value;
    }
    Value::String(text.to_owned())
}

fn object_at<'a>(parent: &'a mut Value, key: &str) -> &'a mut Map<String, Value> {
    if !parent.is_object() {
        *parent = json!({});
    }
    let slot = &mut parent[key];
    if !slot.is_object() {
        *slot = json!({});
    }
    slot.as_object_mut().expect("just made an object")
}

fn remove_if_empty(parent: &mut Value, key: &str) {
    if parent[key].as_object().is_some_and(Map::is_empty)
        && let Some(object) = parent.as_object_mut()
    {
        object.shift_remove(key);
    }
}

pub(crate) fn method(definition: &Value) -> String {
    definition["with"]["method"]
        .as_str()
        .unwrap_or("get")
        .to_ascii_uppercase()
}

/// Sets the method in the capitals or small letters the task already uses.
pub(crate) fn set_method(definition: &mut Value, method: &str) {
    let small = definition["with"]["method"]
        .as_str()
        .is_none_or(|held| held.chars().all(|c| !c.is_ascii_uppercase()));
    let method = if small {
        method.to_ascii_lowercase()
    } else {
        method.to_ascii_uppercase()
    };
    object_at(definition, "with").insert("method".to_owned(), Value::String(method));
}

pub(crate) fn url(definition: &Value) -> String {
    let endpoint = &definition["with"]["endpoint"];
    endpoint
        .as_str()
        .or_else(|| endpoint["uri"].as_str())
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn set_url(definition: &mut Value, url: &str) {
    let with = object_at(definition, "with");
    match with.get_mut("endpoint").and_then(Value::as_object_mut) {
        Some(endpoint) => {
            endpoint.insert("uri".to_owned(), url.into());
        }
        None => {
            with.insert("endpoint".to_owned(), url.into());
        }
    }
}

pub(crate) fn auth(definition: &Value) -> Auth {
    let held = &definition["with"]["endpoint"]["authentication"];
    let Some(object) = held.as_object() else {
        return match held.as_str() {
            Some(name) => Auth::Other(name.to_owned()),
            None => Auth::None,
        };
    };
    Scheme::ALL
        .into_iter()
        .find(|scheme| match scheme.key() {
            // A scheme that takes its secrets from elsewhere has nothing to show.
            Some(key) => object.contains_key(key) && held[key].get("use").is_none(),
            None => object.contains_key("use"),
        })
        .map_or_else(
            || Auth::Other(object.keys().cloned().collect::<Vec<_>>().join(", ")),
            Auth::Scheme,
        )
}

/// The grant of a policy that fetches a token.
pub(crate) fn grant(definition: &Value) -> String {
    let held = &definition["with"]["endpoint"]["authentication"];
    ["oauth2", "oidc"]
        .iter()
        .find_map(|key| held[key]["grant"].as_str())
        .unwrap_or("client_credentials")
        .to_owned()
}

/// What a field of the current scheme holds, as text.
pub(crate) fn auth_value(definition: &Value, field: Field) -> String {
    let Auth::Scheme(scheme) = auth(definition) else {
        return String::new();
    };
    let mut held = &definition["with"]["endpoint"]["authentication"];
    if let Some(key) = scheme.key() {
        held = &held[key];
    }
    for key in field.path {
        held = &held[*key];
    }
    match held {
        Value::Null => String::new(),
        Value::Array(items) if field.list => items.iter().map(shown).collect::<Vec<_>>().join(" "),
        other => shown(other),
    }
}

/// Changes one field, leaving what the form does not show as it was.
pub(crate) fn set_auth_value(definition: &mut Value, field: Field, text: &str) {
    let Auth::Scheme(scheme) = auth(definition) else {
        return;
    };
    let value = if text.is_empty() && !field.required {
        None
    } else if field.list && !text.trim_start().starts_with("${") {
        Some(json!(text.split_whitespace().collect::<Vec<_>>()))
    } else {
        Some(Value::String(text.to_owned()))
    };
    let mut held = &mut definition["with"]["endpoint"]["authentication"];
    if let Some(key) = scheme.key() {
        held = &mut held[key];
    }
    write(held, field.path, value);
}

/// Sets or removes the value at `path`, dropping objects it leaves empty.
fn write(held: &mut Value, path: &[&str], value: Option<Value>) {
    let Some((key, rest)) = path.split_first() else {
        return;
    };
    let Some(object) = held.as_object_mut() else {
        return;
    };
    if rest.is_empty() {
        match value {
            Some(value) => {
                object.insert((*key).to_owned(), value);
            }
            None => {
                object.shift_remove(*key);
            }
        }
        return;
    }
    if value.is_none() && !object.contains_key(*key) {
        return;
    }
    let child = object
        .entry((*key).to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    write(child, rest, value);
    if child.as_object().is_some_and(Map::is_empty) {
        object.shift_remove(*key);
    }
}

/// Chooses the grant of a policy that fetches a token.
pub(crate) fn set_grant(definition: &mut Value, grant: &str) {
    let Auth::Scheme(scheme) = auth(definition) else {
        return;
    };
    let Some(key) = scheme.key().filter(|_| scheme.has_grant()) else {
        return;
    };
    write(
        &mut definition["with"]["endpoint"]["authentication"][key],
        &["grant"],
        Some(grant.into()),
    );
}

/// Chooses a scheme, empty, or none. Without any, the endpoint goes back to being just the
/// address.
pub(crate) fn set_auth(definition: &mut Value, next: &Auth) {
    let address = url(definition);
    let policy = match next {
        Auth::None => None,
        Auth::Scheme(Scheme::Reference) => Some(json!({"use": ""})),
        Auth::Scheme(scheme) => {
            let settings = match scheme {
                Scheme::Bearer => json!({"token": ""}),
                Scheme::OAuth2 | Scheme::Oidc => json!({
                    "authority": "",
                    "grant": "client_credentials",
                }),
                _ => json!({"username": "", "password": ""}),
            };
            scheme
                .key()
                .map(|key| Value::Object(Map::from_iter([(key.to_owned(), settings)])))
        }
        Auth::Other(_) => return,
    };
    // Choosing what is already there keeps what it holds.
    if policy.is_some() && auth(definition) == *next {
        return;
    }
    let with = object_at(definition, "with");
    let mut endpoint = match with.get("endpoint") {
        Some(Value::Object(object)) => object.clone(),
        _ => Map::from_iter([("uri".to_owned(), Value::String(address.clone()))]),
    };
    match policy {
        Some(policy) => {
            endpoint.insert("authentication".to_owned(), policy);
        }
        None => {
            endpoint.shift_remove("authentication");
        }
    }
    let only_address = endpoint.len() == 1 && endpoint.contains_key("uri");
    let endpoint = if only_address {
        Value::String(address)
    } else {
        Value::Object(endpoint)
    };
    with.insert("endpoint".to_owned(), endpoint);
}

/// The rows of a table, the switched off ones last. `None` when the whole table is written as
/// an expression.
pub(crate) fn rows(definition: &Value, table: Table) -> Option<Vec<Row>> {
    let held = &definition["with"][table.key()];
    if !held.is_null() && !held.is_object() {
        return None;
    }
    let of = |object: &Value, enabled: bool| {
        object
            .as_object()
            .into_iter()
            .flatten()
            .map(move |(name, value)| Row {
                enabled,
                name: name.clone(),
                value: value.clone(),
            })
            .collect::<Vec<_>>()
    };
    let mut rows = of(held, true);
    rows.extend(of(&definition["metadata"][table.disabled_key()], false));
    Some(rows)
}

/// Writes a table back. Rows without a name are still being typed and are left out. Of two
/// rows with one name, the later is kept.
pub(crate) fn set_rows(definition: &mut Value, table: Table, rows: &[Row]) {
    let of = |enabled: bool| {
        rows.iter()
            .filter(|row| row.enabled == enabled && !row.name.is_empty())
            .map(|row| (row.name.clone(), row.value.clone()))
            .collect::<Map<_, _>>()
    };
    let (on, off) = (of(true), of(false));
    let with = object_at(definition, "with");
    if on.is_empty() {
        with.shift_remove(table.key());
    } else {
        with.insert(table.key().to_owned(), Value::Object(on));
    }
    if off.is_empty() {
        if definition["metadata"].is_object() {
            if let Some(metadata) = definition["metadata"].as_object_mut() {
                metadata.shift_remove(table.disabled_key());
            }
            remove_if_empty(definition, "metadata");
        }
    } else {
        object_at(definition, "metadata")
            .insert(table.disabled_key().to_owned(), Value::Object(off));
    }
}

pub(crate) fn body_mode(definition: &Value) -> BodyMode {
    match definition["with"].get("body") {
        None | Some(Value::Null) => BodyMode::None,
        Some(Value::String(text)) if !text.trim_start().starts_with("${") => BodyMode::Text,
        Some(_) => BodyMode::Json,
    }
}

pub(crate) fn body_text(definition: &Value) -> String {
    match definition["with"].get("body") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(value) => serde_json::to_string_pretty(value).unwrap_or_default(),
    }
}

/// What typed text means as a body, or `None` while it is not yet valid JSON.
pub(crate) fn read_body(mode: BodyMode, text: &str) -> Option<Value> {
    match mode {
        BodyMode::None => None,
        BodyMode::Text => Some(text.into()),
        BodyMode::Json if text.trim().is_empty() => Some(json!({})),
        BodyMode::Json if text.trim_start().starts_with("${") => Some(text.into()),
        BodyMode::Json => serde_json::from_str(text).ok(),
    }
}

const JSON_TYPE: &str = "application/json";
const TEXT_TYPE: &str = "text/plain";

/// Changes the kind of body, and the `Content-Type` header with it unless that was written by
/// hand, as HTTP clients do.
pub(crate) fn set_body_mode(definition: &mut Value, mode: BodyMode) {
    let body = match mode {
        BodyMode::None => None,
        BodyMode::Json => Some(json!({})),
        BodyMode::Text => Some(json!("")),
    };
    let with = object_at(definition, "with");
    match body {
        Some(body) => {
            with.insert("body".to_owned(), body);
        }
        None => {
            with.shift_remove("body");
        }
    }
    let Some(mut headers) = rows(definition, Table::Headers) else {
        return;
    };
    let ours = |row: &Row| {
        row.name.eq_ignore_ascii_case("content-type")
            && matches!(row.value.as_str(), Some(JSON_TYPE | TEXT_TYPE))
    };
    headers.retain(|row| !ours(row));
    let by_hand = headers
        .iter()
        .any(|row| row.name.eq_ignore_ascii_case("content-type"));
    let content_type = match mode {
        BodyMode::None => None,
        BodyMode::Json => Some(JSON_TYPE),
        BodyMode::Text => Some(TEXT_TYPE),
    };
    if let Some(content_type) = content_type.filter(|_| !by_hand) {
        headers.push(Row {
            enabled: true,
            name: "Content-Type".to_owned(),
            value: content_type.into(),
        });
    }
    set_rows(definition, Table::Headers, &headers);
}

/// Takes the query string out of an address that has one, giving the address and its
/// parameters. An address with an expression in it is left alone.
pub(crate) fn split_query(url: &str) -> Option<(String, Vec<(String, String)>)> {
    if url.contains("${") {
        return None;
    }
    let (address, rest) = url.split_once('?')?;
    let (query, fragment) = rest.split_once('#').map_or((rest, None), |(query, rest)| {
        (query, Some(format!("#{rest}")))
    });
    let pairs = form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    Some((format!("{address}{}", fragment.unwrap_or_default()), pairs))
}

/// Moves a query string typed into the address into the parameters table.
pub(crate) fn absorb_query(definition: &mut Value) -> bool {
    let Some(mut held) = rows(definition, Table::Query) else {
        return false;
    };
    let Some((address, pairs)) = split_query(&url(definition)) else {
        return false;
    };
    for (name, value) in pairs {
        held.retain(|row| !(row.enabled && row.name == name));
        held.push(Row {
            enabled: true,
            name,
            value: value.into(),
        });
    }
    set_url(definition, &address);
    set_rows(definition, Table::Query, &held);
    true
}

/// The address with the parameters that are switched on, as it will be requested. Expressions
/// are left as written.
pub(crate) fn preview_url(definition: &Value) -> String {
    let address = url(definition);
    let query = rows(definition, Table::Query)
        .into_iter()
        .flatten()
        .filter(|row| row.enabled && !row.name.is_empty())
        .map(|row| {
            let value = shown(&row.value);
            let value = if value.contains("${") {
                value
            } else {
                form_urlencoded::byte_serialize(value.as_bytes()).collect()
            };
            let name: String = form_urlencoded::byte_serialize(row.name.as_bytes()).collect();
            format!("{name}={value}")
        })
        .collect::<Vec<_>>()
        .join("&");
    match (query.is_empty(), address.contains('?')) {
        (true, _) => address,
        (false, false) => format!("{address}?{query}"),
        (false, true) => format!("{address}&{query}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(with: Value) -> Value {
        json!({"call": "http", "with": with})
    }

    fn field_of(scheme: Scheme, grant: &str, label: &str) -> Field {
        *fields(scheme, grant)
            .iter()
            .find(|field| field.label == label)
            .unwrap()
    }

    #[test]
    fn authentication_turns_the_endpoint_into_an_object_and_back() {
        let mut definition = task(json!({"method": "get", "endpoint": "https://x/y"}));
        set_auth(&mut definition, &Auth::Scheme(Scheme::Basic));
        let password = field_of(Scheme::Basic, "", "Password");
        set_auth_value(&mut definition, password, "${ .p }");
        assert_eq!(definition["with"]["endpoint"]["uri"], "https://x/y");
        assert_eq!(auth(&definition), Auth::Scheme(Scheme::Basic));
        set_url(&mut definition, "https://x/z");
        assert_eq!(
            auth_value(&definition, password),
            "${ .p }",
            "a new address keeps the sign in"
        );
        set_auth(&mut definition, &Auth::None);
        assert_eq!(definition["with"]["endpoint"], "https://x/z");
    }

    #[test]
    fn oauth2_fields_follow_the_grant_and_leave_the_rest_alone() {
        let mut definition = task(json!({"endpoint": "https://x"}));
        set_auth(&mut definition, &Auth::Scheme(Scheme::OAuth2));
        definition["with"]["endpoint"]["authentication"]["oauth2"]["audiences"] = json!(["api"]);
        let at = |label| field_of(Scheme::OAuth2, "password", label);
        for (label, text) in [
            ("Authority", "https://auth.test"),
            ("Client ID", "me"),
            ("Scopes", "read  write"),
            ("Username", "ada"),
        ] {
            set_auth_value(&mut definition, at(label), text);
        }
        set_grant(&mut definition, "password");
        assert_eq!(
            definition["with"]["endpoint"]["authentication"]["oauth2"],
            json!({
                "authority": "https://auth.test",
                "grant": "password",
                "audiences": ["api"],
                "client": {"id": "me"},
                "scopes": ["read", "write"],
                "username": "ada",
            })
        );
        assert_eq!(auth_value(&definition, at("Scopes")), "read write");
        // Emptying the only client setting takes the client with it.
        set_auth_value(&mut definition, at("Client ID"), "");
        assert!(
            definition["with"]["endpoint"]["authentication"]["oauth2"]
                .get("client")
                .is_none()
        );
        let labels = |grant| {
            fields(Scheme::OAuth2, grant)
                .iter()
                .map(|field| field.label)
                .collect::<Vec<_>>()
        };
        assert!(!labels("client_credentials").contains(&"Username"));
        assert!(labels("refresh_token").contains(&"Subject token"));
    }

    #[test]
    fn a_declared_policy_is_named_and_a_secret_is_left_alone() {
        let mut definition = task(json!({
            "endpoint": {"uri": "https://x", "authentication": {"use": "mine"}}
        }));
        assert_eq!(auth(&definition), Auth::Scheme(Scheme::Reference));
        let name = field_of(Scheme::Reference, "", "Policy name");
        assert_eq!(auth_value(&definition, name), "mine");

        definition["with"]["endpoint"]["authentication"] = json!({"basic": {"use": "login"}});
        let before = definition.clone();
        let held = auth(&definition);
        assert_eq!(held, Auth::Other("basic".into()));
        set_auth(&mut definition, &held);
        assert_eq!(definition, before);
    }

    #[test]
    fn switched_off_rows_are_kept_out_of_the_request() {
        let mut definition = task(json!({"headers": {"a": "1", "b": 2}}));
        let mut held = rows(&definition, Table::Headers).unwrap();
        held[0].enabled = false;
        set_rows(&mut definition, Table::Headers, &held);
        assert_eq!(definition["with"]["headers"], json!({"b": 2}));
        assert_eq!(definition["metadata"]["disabledHeaders"], json!({"a": "1"}));
        let mut held = rows(&definition, Table::Headers).unwrap();
        held[1].enabled = true;
        set_rows(&mut definition, Table::Headers, &held);
        assert!(definition.get("metadata").is_none());
        set_rows(&mut definition, Table::Headers, &[]);
        assert!(definition["with"].get("headers").is_none());
    }

    #[test]
    fn a_table_written_as_an_expression_is_not_read_as_rows() {
        let definition = task(json!({"query": "${ .q }"}));
        assert_eq!(rows(&definition, Table::Query), None);
    }

    #[test]
    fn the_method_keeps_its_case() {
        let mut capitals = task(json!({"method": "POST"}));
        set_method(&mut capitals, "PUT");
        assert_eq!(capitals["with"]["method"], "PUT");
        let mut small = task(json!({"method": "get"}));
        set_method(&mut small, "DELETE");
        assert_eq!(small["with"]["method"], "delete");
    }

    #[test]
    fn a_typed_query_string_moves_into_the_parameters() {
        let mut definition =
            task(json!({"endpoint": "https://x/s?q=a+b&n=%26#top", "query": {"z": "1"}}));
        assert!(absorb_query(&mut definition));
        assert_eq!(definition["with"]["endpoint"], "https://x/s#top");
        assert_eq!(
            definition["with"]["query"],
            json!({"z": "1", "q": "a b", "n": "&"})
        );
        assert_eq!(split_query("https://x/${ .a?.b }?c=1"), None);
    }

    #[test]
    fn the_preview_shows_the_parameters_that_are_on() {
        let definition = json!({
            "with": {"endpoint": "https://x/s", "query": {"q": "a b", "id": "${ .id }"}},
            "metadata": {"disabledQuery": {"off": "1"}}
        });
        assert_eq!(preview_url(&definition), "https://x/s?q=a+b&id=${ .id }");
    }

    #[test]
    fn choosing_a_body_sets_its_content_type_but_not_over_one_written_by_hand() {
        let mut definition = task(json!({}));
        set_body_mode(&mut definition, BodyMode::Json);
        assert_eq!(body_mode(&definition), BodyMode::Json);
        assert_eq!(definition["with"]["headers"]["Content-Type"], JSON_TYPE);
        set_body_mode(&mut definition, BodyMode::Text);
        assert_eq!(body_mode(&definition), BodyMode::Text);
        assert_eq!(definition["with"]["headers"]["Content-Type"], TEXT_TYPE);
        set_body_mode(&mut definition, BodyMode::None);
        assert!(definition["with"].get("headers").is_none());

        let mut definition = task(json!({"headers": {"content-type": "application/xml"}}));
        set_body_mode(&mut definition, BodyMode::Text);
        assert_eq!(
            definition["with"]["headers"],
            json!({"content-type": "application/xml"})
        );
    }

    #[test]
    fn json_is_only_taken_once_it_is_valid() {
        assert_eq!(read_body(BodyMode::Json, "{\"a\":"), None);
        assert_eq!(read_body(BodyMode::Json, "${ . }"), Some(json!("${ . }")));
        assert_eq!(read_body(BodyMode::Text, "{"), Some(json!("{")));
    }

    #[test]
    fn a_number_stays_a_number_when_typed_over() {
        assert_eq!(typed_over(&json!(5), "7"), json!(7));
        assert_eq!(typed_over(&json!("5"), "7"), json!("7"));
        assert_eq!(typed_over(&json!(5), "seven"), json!("seven"));
    }
}
