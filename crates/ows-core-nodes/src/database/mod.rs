//! The database nodes, after n8n's. Desktop only.
//!
//! Postgres, MySQL, SQLite, Microsoft SQL and Oracle share the operations below; Redis and
//! MongoDB have their own.
//!
//! All three offer the same operations: `executeQuery`, `select`, `insert`, `update`, `upsert`
//! and `deleteTable`. As in n8n the operation runs once for each input item, so `where`,
//! `queryReplacement` and `valuesToSend` are evaluated with the item as `.` (the whole input is
//! `$input`). Values are never pasted into the statement by the node's own quoting: they are
//! bound by the database, and names are quoted.
//!
//! As in n8n, `queryReplacement`, `queryBatching` and the other options may be nested under
//! `options`, and a text such as `={{ $json.email }}` is an expression on the item.
//!
//! The connection settings may be kept apart from the node, in `credentials`: an object, or the
//! JSON text of a secret, such as `${ $secrets.database }`. A setting of the node itself wins.

pub(crate) mod app;
mod mongo;
mod mssql;
mod mysql;
#[cfg(feature = "oracle")]
mod oracle;
mod pool;
mod postgres;
mod redis;
mod sql;
mod sqlite;
mod tls;
mod trigger;
mod tunnel;

pub use app::{AppDatabase, AppDialect, AppStatement};
use pool::Kept;
pub(crate) use pool::Pool;
pub use trigger::Trigger;

use crate::Session;
use crate::system::blocking;
use crate::util::*;
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialect {
    Postgres,
    MySql,
    Sqlite,
    MsSql,
    Oracle,
}

impl Dialect {
    fn name(self) -> &'static str {
        match self {
            Self::Postgres => "Postgres",
            Self::MySql => "MySQL",
            Self::Sqlite => "SQLite",
            Self::MsSql => "Microsoft SQL",
            Self::Oracle => "Oracle",
        }
    }

    /// A table or column name, quoted so that it can only ever be read as a name. SQLite gets
    /// backticks too: it reads an unknown name in double quotes as a text, which would turn a
    /// misspelt column in a condition into one that is silently true or false.
    fn quote(self, name: &str) -> Result<String, String> {
        if name.is_empty() || name.contains('\0') {
            return Err(format!("{}: `{name}` is not a usable name", self.name()));
        }
        let (open, close) = match self {
            Self::Postgres | Self::Oracle => ("\"", "\""),
            Self::MsSql => ("[", "]"),
            Self::MySql | Self::Sqlite => ("`", "`"),
        };
        Ok(format!(
            "{open}{}{close}",
            name.replace(close, &close.repeat(2))
        ))
    }

    /// The placeholder of the value numbered `number`, counting from 1.
    fn placeholder(self, number: usize) -> String {
        match self {
            Self::Postgres | Self::Sqlite => format!("${number}"),
            Self::MySql => "?".to_owned(),
            Self::MsSql => format!("@P{number}"),
            Self::Oracle => format!(":{number}"),
        }
    }

    fn default_port(self) -> i64 {
        match self {
            Self::MySql => 3306,
            Self::MsSql => 1433,
            Self::Oracle => 1521,
            Self::Postgres | Self::Sqlite => 5432,
        }
    }
}

/// One statement to run and the values it binds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Statement {
    /// The rows of a bulk insert, which `sql` reads: PostgreSQL's `COPY`, MySQL's `LOAD DATA`.
    bulk: Option<Vec<Vec<Value>>>,
    /// The names `params` are bound by, for an Oracle query that names its placeholders.
    #[cfg_attr(not(feature = "oracle"), allow(dead_code))]
    names: Vec<String>,
    pub sql: String,
    pub params: Vec<Value>,
    pub output: Output,
}

/// What a statement contributes to the node's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Output {
    /// The rows, and nothing when there are none.
    Rows,
    /// The rows of a query, or a success item for a statement that returns no result set.
    Query,
    /// The rows written, or a success item.
    Write,
    /// As `Write`, but writing no row is an error.
    Update,
    /// A success item.
    Success,
    /// How many rows were loaded.
    Loaded,
}

/// What the database answered.
#[derive(Debug, Default)]
pub(crate) struct Ran {
    pub rows: Vec<Value>,
    /// Whether there was a result set, even an empty one.
    pub returned: bool,
    pub affected: u64,
    pub insert_id: Option<u64>,
}

pub(crate) trait Connection {
    /// Runs one statement. `in_transaction` says that a transaction is open.
    fn run(&mut self, statement: &Statement, in_transaction: bool) -> Result<Ran, String>;

    /// Runs `BEGIN`, `COMMIT` or `ROLLBACK`.
    fn control(&mut self, sql: &str) -> Result<(), String>;

    /// Whether a connection that has been idle still answers.
    fn alive(&mut self) -> bool {
        false
    }

    /// Clears what a task left on the connection. It is only kept when this succeeds.
    fn reset(&mut self) -> bool {
        false
    }
}

pub(crate) async fn run(
    name: &str,
    with: &Value,
    input: &Value,
    session: &Session,
) -> Result<Value, String> {
    if matches!(name, "core.redis" | "core.mongodb") {
        return run_store(name, with, input, session).await;
    }
    let dialect = match name {
        "core.postgres" => Dialect::Postgres,
        "core.mysql" => Dialect::MySql,
        "core.microsoftSql" => Dialect::MsSql,
        "core.oracle" => Dialect::Oracle,
        _ => Dialect::Sqlite,
    };
    let mut with = with_credentials(flatten_options(with, input)?)?;
    // Microsoft SQL's credentials call the host `server`.
    if with["host"].is_null() && !with["server"].is_null() {
        with["host"] = with["server"].clone();
    }
    if dialect == Dialect::MsSql {
        with = mssql_shapes(with);
    }
    let with = &with;
    let statements = plan(dialect, with, input)?;
    let batching = Batching::read(with)?;
    let continue_on_fail = flag(with, "continueOnFail");
    let detailed = flag(with, "detailedOutput");
    if statements.is_empty() {
        return Ok(json!([]));
    }
    if dialect != Dialect::Sqlite {
        session.allow_host(text_or(with, "host", "localhost"))?;
        if tunnel::wanted(with) {
            session.allow_host(text(with, "sshHost"))?;
        }
    }
    // The path of a SQLite database is checked here, where the session is.
    let file = match dialect {
        Dialect::Sqlite => Some(session.database_path(text_or(with, "database", "database.db"))?),
        _ => None,
    };
    let with = with.clone();
    let pool = session.connections.clone();
    blocking(move || {
        let failed = |error: String| format!("{}: {error}", dialect.name());
        let run = |connection: &mut dyn Connection| {
            execute(
                connection,
                dialect,
                &statements,
                batching,
                continue_on_fail,
                detailed,
            )
            .map_err(failed)
        };
        if dialect == Dialect::Sqlite {
            let file = file.unwrap_or_default();
            let mut connection = sqlite::connect(&file, timeout(&with)?).map_err(failed)?;
            return run(&mut connection);
        }
        let key = connection_key(dialect.name(), &with);
        let mut connection = match pool.sql.take(&key) {
            Some(connection) => connection,
            None => open(dialect, &with).map_err(failed)?,
        };
        // A connection that saw an error is dropped rather than kept.
        let output = run(connection.as_mut())?;
        pool.sql.give(key, connection, idle_limit(&with)?);
        Ok(output)
    })
    .await
}

/// How many idle connections to keep for one kind of settings.
fn idle_limit(with: &Value) -> Result<usize, String> {
    let most = number(with, "connectionLimit", number(with, "maxConnections", 10)?)?;
    Ok(usize::try_from(most).unwrap_or(0))
}

/// A new connection to a server, through an SSH tunnel when the settings ask for one.
fn open(dialect: Dialect, with: &Value) -> Result<Box<dyn Connection + Send>, String> {
    let tunnel = tunnel_for(dialect, with)?;
    let local = tunnel.as_ref().map(|tunnel| tunnel.port);
    let connection: Box<dyn Connection + Send> = match dialect {
        Dialect::MySql => Box::new(mysql::connect(with, local)?),
        Dialect::MsSql => Box::new(mssql::connect(with, local)?),
        Dialect::Oracle => oracle_connection(with, local)?,
        _ => Box::new(postgres::connect(with, local)?),
    };
    Ok(match tunnel {
        Some(tunnel) => Box::new(Tunnelled {
            connection,
            _tunnel: tunnel,
        }),
        None => connection,
    })
}

#[cfg(feature = "oracle")]
fn oracle_connection(
    with: &Value,
    tunnel: Option<u16>,
) -> Result<Box<dyn Connection + Send>, String> {
    Ok(Box::new(oracle::connect(with, tunnel)?))
}

#[cfg(not(feature = "oracle"))]
fn oracle_connection(_: &Value, _: Option<u16>) -> Result<Box<dyn Connection + Send>, String> {
    Err("this build has no Oracle driver; build with the `oracle` feature".to_owned())
}

/// A connection and the tunnel it goes through, which is closed after it.
struct Tunnelled {
    connection: Box<dyn Connection + Send>,
    _tunnel: tunnel::Tunnel,
}

impl Connection for Tunnelled {
    fn run(&mut self, statement: &Statement, in_transaction: bool) -> Result<Ran, String> {
        self.connection.run(statement, in_transaction)
    }

    fn control(&mut self, sql: &str) -> Result<(), String> {
        self.connection.control(sql)
    }

    fn alive(&mut self) -> bool {
        self.connection.alive()
    }

    fn reset(&mut self) -> bool {
        self.connection.reset()
    }
}

/// A PostgreSQL connection that is not shared, with the tunnel it goes through.
struct OwnPostgres {
    postgres: postgres::Postgres,
    _tunnel: Option<tunnel::Tunnel>,
}

fn open_postgres(with: &Value) -> Result<OwnPostgres, String> {
    let tunnel = tunnel_for(Dialect::Postgres, with)?;
    let postgres = postgres::connect(with, tunnel.as_ref().map(|tunnel| tunnel.port))?;
    Ok(OwnPostgres {
        postgres,
        _tunnel: tunnel,
    })
}

/// The tunnel the settings ask for, if they do.
fn tunnel_for(dialect: Dialect, with: &Value) -> Result<Option<tunnel::Tunnel>, String> {
    if !tunnel::wanted(with) {
        return Ok(None);
    }
    let host = text_or(with, "host", "localhost").to_owned();
    tunnel::open(with, host, port(with, "port", dialect.default_port())?).map(Some)
}

/// What tells one kind of connection from another: every setting that shapes it.
fn connection_key(kind: &str, with: &Value) -> String {
    const SETTINGS: &[&str] = &[
        "host",
        "port",
        "database",
        "connectionString",
        "tls",
        "user",
        "password",
        "ssl",
        "caCertificate",
        "clientCertificate",
        "clientPrivateKey",
        "allowUnauthorizedCerts",
        "largeNumbersOutput",
        "decimalNumbers",
        "sshTunnel",
        "sshHost",
        "sshPort",
        "sshUser",
        "sshAuthenticateWith",
        "sshPassword",
        "privateKey",
        "passphrase",
        "sshHostFingerprint",
        "connectionTimeout",
        "connectTimeout",
        "requestTimeout",
        "domain",
        "disableTlsVerification",
        "configurationType",
        "ca",
        "cert",
        "key",
    ];
    let settings: Vec<&Value> = SETTINGS.iter().map(|key| &with[*key]).collect();
    format!("{kind} {}", json!(settings))
}

/// A folder of its own that only this user can read, removed when dropped.
pub(super) struct Files(PathBuf);

impl Files {
    pub(super) fn new() -> Result<Self, String> {
        let folder = std::env::temp_dir().join(format!("ows-tls-{}", uuid::Uuid::new_v4()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&folder)
            .map_err(|error| format!("no folder for the certificates: {error}"))?;
        Ok(Self(folder))
    }

    pub(super) fn write(&self, name: &str, text: &str) -> Result<PathBuf, String> {
        let path = self.0.join(name);
        std::fs::write(&path, text)
            .map_err(|error| format!("the certificates cannot be written: {error}"))?;
        Ok(path)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The items the node runs for: no input at all is one empty item, an empty list is none.
fn items_of(input: &Value) -> Vec<Value> {
    match input {
        Value::Null => vec![json!({})],
        other => items(other),
    }
}

/// Redis and MongoDB, which are not queried in SQL.
async fn run_store(
    name: &str,
    with: &Value,
    input: &Value,
    session: &Session,
) -> Result<Value, String> {
    let redis = name == "core.redis";
    let node = if redis { "Redis" } else { "MongoDB" };
    let with = with_credentials(with.clone())?;
    if redis {
        session.allow_host(text_or(&with, "host", "localhost"))?;
    } else {
        for host in mongo::hosts(&with) {
            session.allow_host(&host)?;
        }
    }
    let input = input.clone();
    let pool = session.connections.clone();
    blocking(move || {
        let failed = |error: String| format!("{node}: {error}");
        let most = idle_limit(&with).map_err(failed)?;
        if redis {
            // A Redis node's `key` is the entry it works on, not a connection setting.
            let mut settings = with.clone();
            settings["key"] = Value::Null;
            redis::run(&with, &input, &pool, connection_key(node, &settings), most)
        } else {
            mongo::run(&with, &input, &pool, connection_key(node, &with), most)
        }
        .map_err(failed)
    })
    .await
}

/// The settings with the connection settings of `credentials` where the node gives none.
fn with_credentials(mut with: Value) -> Result<Value, String> {
    // Never quote what was given: it holds the password.
    let unreadable = || "`credentials` must be an object of connection settings".to_owned();
    let credentials = match &with["credentials"] {
        Value::Null => return Ok(with),
        Value::Object(fields) => fields.clone(),
        Value::String(text) => serde_json::from_str(text).map_err(|_| unreadable())?,
        _ => return Err(unreadable()),
    };
    for (key, value) in credentials {
        if with[key.as_str()].is_null() {
            with[key.as_str()] = value;
        }
    }
    Ok(with)
}

/// The settings with those of `options` among them, as n8n nests them. The query parameters are
/// kept as written, to be evaluated for each item.
fn flatten_options(with: &Value, input: &Value) -> Result<Value, String> {
    let mut with = with.clone();
    let Some(Value::Object(options)) = with.get("options").cloned() else {
        return Ok(with);
    };
    let scope = Scope {
        item: input,
        input,
        variables: None,
    };
    for (key, value) in options {
        with[key.as_str()] = if key == "queryReplacement" {
            value
        } else {
            scope.resolve(&value)?
        };
    }
    Ok(with)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Batching {
    /// Sent together: several statements succeed or fail as one.
    Single,
    Independently,
    Transaction,
}

impl Batching {
    fn read(with: &Value) -> Result<Self, String> {
        match text_or(with, "queryBatching", "single") {
            "single" => Ok(Self::Single),
            "independently" => Ok(Self::Independently),
            "transaction" => Ok(Self::Transaction),
            other => Err(format!(
                "there is no query batching `{other}`; use single, independently or transaction"
            )),
        }
    }
}

fn execute(
    connection: &mut dyn Connection,
    dialect: Dialect,
    statements: &[Statement],
    batching: Batching,
    continue_on_fail: bool,
    detailed: bool,
) -> Result<Value, String> {
    // A lone statement is left outside a transaction unless one is asked for, so that commands
    // which refuse to run inside one (VACUUM, CREATE INDEX CONCURRENTLY) still work. An update
    // is the exception: it must be able to take back what it did when it finds no row.
    let atomic = match batching {
        Batching::Independently => false,
        Batching::Single => statements.len() > 1,
        Batching::Transaction => true,
    };
    let mut items = Vec::new();
    if atomic {
        connection.control("BEGIN")?;
    }
    for (index, statement) in statements.iter().enumerate() {
        let result = connection
            .run(statement, atomic)
            .and_then(|ran| execute_output(dialect, statement.output, ran))
            .map(|produced| {
                if detailed {
                    vec![json!({ "sql": statement.sql, "data": produced })]
                } else {
                    produced
                }
            })
            // One statement was made for each item, so this says which item failed.
            .map_err(|error| match statements.len() {
                1 => error,
                _ if statement.bulk.is_some() => error,
                _ => format!("item {index}: {error}"),
            });
        match result {
            Ok(mut produced) => items.append(&mut produced),
            Err(error) => {
                if atomic {
                    // The first error is the one worth reporting.
                    let _ = connection.control("ROLLBACK");
                }
                if !continue_on_fail {
                    return Err(error);
                }
                if atomic {
                    // Nothing was kept, so nothing else is reported.
                    return Ok(json!([{ "error": error }]));
                }
                items.push(json!({ "error": error }));
            }
        }
    }
    if atomic {
        connection.control("COMMIT")?;
    }
    Ok(Value::Array(items))
}

fn execute_output(dialect: Dialect, output: Output, ran: Ran) -> Result<Vec<Value>, String> {
    let success = |ran: &Ran| {
        let mut item = Map::from_iter([("success".to_owned(), json!(true))]);
        // MySQL cannot return the rows it wrote, so it says how many there were.
        if dialect == Dialect::MySql {
            item.insert("affectedRows".to_owned(), json!(ran.affected));
            if let Some(id) = ran.insert_id {
                item.insert("insertId".to_owned(), json!(id));
            }
        }
        vec![Value::Object(item)]
    };
    Ok(match output {
        Output::Rows => ran.rows,
        Output::Query if ran.returned => ran.rows,
        Output::Loaded => vec![json!({ "rows": ran.affected })],
        // Oracle answers an update with how many rows it was, not with the rows.
        Output::Update
            if ran.rows.is_empty()
                && dialect != Dialect::MySql
                && !(dialect == Dialect::Oracle && ran.affected > 0) =>
        {
            return Err("the row you are trying to update does not exist".to_owned());
        }
        Output::Write | Output::Update if !ran.rows.is_empty() => ran.rows,
        Output::Query | Output::Write | Output::Update | Output::Success => success(&ran),
    })
}

/// The statements the node runs, one for each input item.
fn plan(dialect: Dialect, with: &Value, input: &Value) -> Result<Vec<Statement>, String> {
    let node = dialect.name();
    let operation = text_or(with, "operation", "select");
    let items = items_of(input);
    let bulk = operation == "insert"
        && match dialect {
            Dialect::Postgres => flag(with, "useCopy"),
            Dialect::MySql => flag(with, "useLoadData"),
            _ => false,
        };
    if bulk {
        return bulk_insert(dialect, with, &items, input)
            .map_err(|error| format!("{node}: {error}"));
    }
    if operation == "createTable" {
        return items
            .iter()
            .map(|item| {
                create_table(
                    dialect,
                    with,
                    &Scope {
                        item,
                        input,
                        variables: with[VARIABLES].as_object(),
                    },
                )
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|all| all.concat())
            .map_err(|error| format!("{node}: {error}"));
    }
    let statements: Vec<Statement> = items
        .iter()
        .map(|item| {
            let scope = Scope {
                item,
                input,
                variables: with[VARIABLES].as_object(),
            };
            match operation {
                // n8n's Oracle node calls it `execute`.
                "executeQuery" | "execute" => execute_query(dialect, with, &scope),
                "select" => select(dialect, with, &scope),
                "insert" | "update" | "upsert" => write(dialect, operation, with, &scope),
                "deleteTable" => delete_table(dialect, with, &scope),
                "listSchemas" => Ok(list_schemas(dialect)),
                "listTables" => list_tables(dialect, with, &scope),
                "listColumns" => list_columns(dialect, with, &scope),
                other => Err(format!(
                    "there is no operation `{other}`; use executeQuery, select, insert, update, upsert, deleteTable, listSchemas, listTables or listColumns"
                )),
            }
        })
        .collect::<Result<_, _>>()
        .map_err(|error| format!("{node}: {error}"))?;
    Ok(statements)
}

/// One bulk insert for each set of columns among the items.
fn bulk_insert(
    dialect: Dialect,
    with: &Value,
    items: &[Value],
    input: &Value,
) -> Result<Vec<Statement>, String> {
    if flag(with, "skipOnConflict") {
        return Err("`skipOnConflict` cannot be combined with a bulk insert".to_owned());
    }
    let mut groups: Vec<(Vec<String>, Vec<Vec<Value>>, String)> = Vec::new();
    for item in items {
        let scope = Scope {
            item,
            input,
            variables: with[VARIABLES].as_object(),
        };
        let (row, _) = row(with, &scope)?;
        if row.is_empty() {
            return Err("a bulk insert needs at least one column in each row".to_owned());
        }
        let table = table(dialect, with, &scope)?;
        let (columns, values): (Vec<String>, Vec<Value>) = row.into_iter().unzip();
        let quoted = columns
            .iter()
            .map(|column| dialect.quote(column))
            .collect::<Result<Vec<_>, _>>()?
            .join(", ");
        let sql = if dialect == Dialect::MySql {
            // The name is never a file of this machine: the node supplies the rows itself.
            format!(
                "LOAD DATA LOCAL INFILE 'rows' INTO TABLE {table} CHARACTER SET utf8mb4 ({quoted})"
            )
        } else {
            format!("COPY {table} ({quoted}) FROM STDIN")
        };
        match groups.iter_mut().find(|(_, _, existing)| *existing == sql) {
            Some((_, rows, _)) => rows.push(values),
            None => groups.push((columns, vec![values], sql)),
        }
    }
    Ok(groups
        .into_iter()
        .map(|(_, rows, sql)| Statement {
            bulk: Some(rows),
            names: Vec::new(),
            sql,
            params: Vec::new(),
            output: Output::Loaded,
        })
        .collect())
}

/// Rows in the tab separated text that `COPY` and `LOAD DATA` read by default. `field` writes one
/// value of a column, or `None` for NULL.
fn tabbed(rows: &[Vec<Value>], field: impl Fn(&Value, usize) -> Option<String>) -> Vec<u8> {
    let mut text = String::new();
    for row in rows {
        for (index, value) in row.iter().enumerate() {
            if index > 0 {
                text.push('\t');
            }
            match field(value, index) {
                None => text.push_str("\\N"),
                Some(value) => {
                    for character in value.chars() {
                        match character {
                            '\\' => text.push_str("\\\\"),
                            '\t' => text.push_str("\\t"),
                            '\n' => text.push_str("\\n"),
                            '\r' => text.push_str("\\r"),
                            other => text.push(other),
                        }
                    }
                }
            }
        }
        text.push('\n');
    }
    text.into_bytes()
}

/// Where `core.database` is handed the workflow's variables among its parameters.
pub(crate) const VARIABLES: &str = "$variables";

/// What the expressions of one item see.
struct Scope<'a> {
    item: &'a Value,
    input: &'a Value,
    /// The workflow's own variables, which `core.database` is given.
    variables: Option<&'a Map<String, Value>>,
}

impl Scope<'_> {
    /// `value` with every expression in it evaluated: `${ ... }`, or n8n's `={{ ... }}`.
    fn resolve(&self, value: &Value) -> Result<Value, String> {
        Ok(match value {
            Value::String(source) => match (expression(source), n8n_template(source)) {
                (Some(source), _) => self.evaluate(source)?,
                (None, Some(template)) => self.fill(template)?,
                (None, None) => value.clone(),
            },
            Value::Array(values) => Value::Array(
                values
                    .iter()
                    .map(|value| self.resolve(value))
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), self.resolve(value)?)))
                    .collect::<Result<_, String>>()?,
            ),
            other => other.clone(),
        })
    }

    fn evaluate(&self, source: &str) -> Result<Value, String> {
        let parsed = ows_expressions::parse(source)
            .map_err(|error| format!("invalid expression `{source}`: {error}"))?;
        let mut variables = self.variables.cloned().unwrap_or_default();
        variables.extend([
            // n8n's name for the item.
            ("json".to_owned(), self.item.clone()),
            ("item".to_owned(), self.item.clone()),
            ("input".to_owned(), self.input.clone()),
        ]);
        ows_expressions::eval_single(&parsed, self.item, &ows_expressions::Env::new(variables))
            .map_err(|error| format!("expression `{source}` failed: {error}"))
    }

    /// An n8n template without its `=`. One `{{ ... }}` on its own keeps the type of its value;
    /// with text around it the result is a text.
    fn fill(&self, template: &str) -> Result<Value, String> {
        let mut text = String::new();
        let mut rest = template;
        while let Some(open) = rest.find("{{") {
            let inside = &rest[open + 2..];
            let close = closing_braces(inside)
                .ok_or_else(|| format!("`{template}` has a `{{{{` without its `}}}}`"))?;
            let value = self.evaluate(inside[..close].trim())?;
            let after = &inside[close + 2..];
            if rest.len() == template.len()
                && template[..open].trim().is_empty()
                && after.trim().is_empty()
            {
                return Ok(value);
            }
            text.push_str(&rest[..open]);
            text.push_str(&display(&value));
            rest = after;
        }
        text.push_str(rest);
        Ok(Value::String(text))
    }
}

/// What follows the `=` of an n8n expression. Other texts that start with `=` are only texts.
fn n8n_template(source: &str) -> Option<&str> {
    source
        .strip_prefix('=')
        .filter(|template| template.contains("{{"))
}

/// Where the `}}` that ends an expression starts, stepping over the braces inside it.
fn closing_braces(inside: &str) -> Option<usize> {
    let mut depth = 0_usize;
    for (at, character) in inside.char_indices() {
        match character {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            '}' if inside[at..].starts_with("}}") => return Some(at),
            _ => {}
        }
    }
    None
}

fn expression(source: &str) -> Option<&str> {
    source
        .trim()
        .strip_prefix("${")?
        .strip_suffix('}')
        .map(str::trim)
}

/// The values of `queryReplacement`. A list gives one value per entry. A text is split at the
/// commas outside expressions, and an expression that gives a list gives one value per element.
fn query_parameters(with: &Value, scope: &Scope) -> Result<Vec<Value>, String> {
    match &with["queryReplacement"] {
        Value::Null => Ok(Vec::new()),
        Value::Array(values) => values.iter().map(|value| scope.resolve(value)).collect(),
        Value::String(source) if source.trim().is_empty() => Ok(Vec::new()),
        Value::String(source) => {
            let mut values = Vec::new();
            // The `=` of an n8n expression stands for the whole list.
            let template = n8n_template(source);
            for part in split_outside_braces(template.unwrap_or(source)) {
                let part = part.trim();
                let part = match template {
                    Some(_) if part.contains("{{") => format!("={part}"),
                    _ => part.to_owned(),
                };
                match scope.resolve(&json!(part))? {
                    Value::Array(several) => values.extend(several),
                    one => values.push(one),
                }
            }
            Ok(values)
        }
        other => Ok(vec![scope.resolve(other)?]),
    }
}

fn split_outside_braces(source: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0_i32, 0);
    for (at, character) in source.char_indices() {
        match character {
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => depth -= 1,
            ',' if depth <= 0 => {
                parts.push(&source[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&source[start..]);
    parts
}

fn execute_query(dialect: Dialect, with: &Value, scope: &Scope) -> Result<Statement, String> {
    let query = required(with, "query", "Execute Query")?;
    // A query written `=...` is an n8n expression.
    let query = match query.strip_prefix('=') {
        Some(template) => display(&scope.fill(template)?),
        None => query.to_owned(),
    };
    let (names, params) = match with["params"]["values"].as_array() {
        Some(binds) if dialect == Dialect::Oracle => named_binds(binds, scope)?,
        _ => (Vec::new(), query_parameters(with, scope)?),
    };
    let (sql, params) = if names.is_empty() {
        sql::placeholders(dialect, &query, params)?
    } else {
        (query, params)
    };
    Ok(Statement {
        bulk: None,
        names,
        sql,
        params,
        output: Output::Query,
    })
}

/// n8n's Oracle bind parameters: `name`, `value` (or `valueString`, `valueNumber`...) and a
/// direction, of which only `in` is supported.
fn named_binds(binds: &[Value], scope: &Scope) -> Result<(Vec<String>, Vec<Value>), String> {
    let mut names = Vec::new();
    let mut values = Vec::new();
    for bind in binds {
        if !matches!(text_or(bind, "bindDirection", "in"), "in" | "IN") {
            return Err("only `in` bind parameters are supported".to_owned());
        }
        let value = bind
            .as_object()
            .and_then(|fields| fields.iter().find(|(key, _)| key.starts_with("value")))
            .map(|(_, value)| value)
            .ok_or("a bind parameter has no value")?;
        let name = text(bind, "name");
        if name.is_empty() {
            return Err("a bind parameter has no name".to_owned());
        }
        names.push(name.to_owned());
        values.push(scope.resolve(value)?);
    }
    Ok((names, values))
}

/// n8n's Microsoft SQL node names its columns in a text and its keys apart; these are the same
/// settings in the words of the other database nodes.
fn mssql_shapes(mut with: Value) -> Value {
    let item_field = |name: &str| json!(format!("={{{{ $json[{}] }}}}", json!(name)));
    let operation = text_or(&with, "operation", "select").to_owned();
    let writes = matches!(operation.as_str(), "insert" | "update");
    if let Some(columns) = with["columns"]
        .as_str()
        .filter(|_| writes)
        .map(str::to_owned)
    {
        let mut picked: Map<String, Value> = columns
            .split(',')
            .map(str::trim)
            .filter(|column| !column.is_empty())
            .map(|column| (column.to_owned(), item_field(column)))
            .collect();
        if operation == "update" {
            let key = text_or(&with, "updateKey", "id").to_owned();
            picked.insert(key.clone(), item_field(&key));
            with["columnsToMatchOn"] = json!([key]);
        }
        with["dataMode"] = json!("defineBelow");
        with["valuesToSend"] = Value::Object(picked);
        with["columns"] = Value::Null;
    }
    if operation == "delete" {
        let key = text_or(&with, "deleteKey", "id").to_owned();
        with["operation"] = json!("deleteTable");
        with["deleteCommand"] = json!("delete");
        with["where"] = json!([{ "column": key, "value": item_field(&key) }]);
    }
    with
}

/// A statement being written, which numbers its placeholders.
struct Builder {
    dialect: Dialect,
    sql: String,
    params: Vec<Value>,
}

impl Builder {
    fn new(dialect: Dialect, sql: String) -> Self {
        Self {
            dialect,
            sql,
            params: Vec::new(),
        }
    }

    fn push(&mut self, sql: &str) {
        self.sql.push_str(sql);
    }

    fn bind(&mut self, value: Value) {
        self.params.push(value);
        let placeholder = self.dialect.placeholder(self.params.len());
        self.push(&placeholder);
    }

    fn finish(self, output: Output) -> Statement {
        Statement {
            bulk: None,
            names: Vec::new(),
            sql: self.sql,
            params: self.params,
            output,
        }
    }

    /// Writes the `WHERE` clause of the `where` conditions, if there are any, and says whether
    /// there were. With `grouped` they are put in brackets, to be added to.
    fn conditions(&mut self, with: &Value, scope: &Scope, grouped: bool) -> Result<bool, String> {
        let joint = match text(with, "combineConditions") {
            "OR" => " OR ",
            _ => " AND ",
        };
        let rows = list(with, "where")?;
        let mut first = true;
        for row in rows {
            let column = text(row, "column");
            let value = scope.resolve(&row["value"])?;
            if column.is_empty() {
                // Dropping a half written condition could delete or return every row.
                if matches!(&value, Value::Null) || value == json!("") {
                    continue;
                }
                return Err("a condition has a value but no column".to_owned());
            }
            let operator = match text_or(row, "condition", "equal") {
                "equal" | "=" => "=",
                "!=" => "!=",
                "LIKE" => "LIKE",
                ">" => ">",
                "<" => "<",
                ">=" => ">=",
                "<=" => "<=",
                "IS NULL" => "IS NULL",
                "IS NOT NULL" => "IS NOT NULL",
                other => return Err(format!("there is no condition `{other}`")),
            };
            self.push(match (first, grouped) {
                (true, false) => " WHERE ",
                (true, true) => " WHERE (",
                (false, _) => joint,
            });
            first = false;
            self.push(&format!("{} {operator}", self.dialect.quote(column)?));
            if !operator.starts_with("IS ") {
                self.push(" ");
                let value = match (operator, &value) {
                    (">" | "<" | ">=" | "<=", Value::String(text)) => {
                        numeric(text).unwrap_or(value)
                    }
                    _ => value,
                };
                self.bind(value);
            }
        }
        if grouped && !first {
            self.push(")");
        }
        Ok(!first)
    }
}

fn numeric(text: &str) -> Option<Value> {
    let text = text.trim();
    text.parse::<i64>().map(Value::from).ok().or_else(|| {
        text.parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(Value::from)
    })
}

/// The entries of `where` or `sort`: a list, or n8n's `{"values": [...]}`. Any other shape is an
/// error, because ignoring conditions would act on every row.
fn list<'a>(with: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match &with[key] {
        Value::Null => Ok(&[]),
        Value::Array(entries) => Ok(entries),
        Value::Object(fields) if fields.is_empty() => Ok(&[]),
        Value::Object(fields) if fields.len() == 1 => match fields.get("values") {
            Some(Value::Array(entries)) => Ok(entries),
            _ => Err(format!("`{key}` must be a list")),
        },
        _ => Err(format!("`{key}` must be a list")),
    }
}

/// A name written as a text or an expression, or as n8n's picker writes it:
/// `{"value": ..., "mode": ...}`.
fn name(with: &Value, key: &str, scope: &Scope) -> Result<String, String> {
    let given = match &with[key] {
        Value::Null => return Ok(String::new()),
        picked @ Value::Object(_) => &picked["value"],
        given => given,
    };
    match scope.resolve(given)? {
        Value::String(name) => Ok(name),
        _ => Err(format!("`{key}` must be a name")),
    }
}

/// The table, quoted and with its schema.
fn table(dialect: Dialect, with: &Value, scope: &Scope) -> Result<String, String> {
    let table = match name(with, "table", scope)?.as_str() {
        "" => return Err("the node needs a value in `table`".to_owned()),
        table => dialect.quote(table)?,
    };
    Ok(match name(with, "schema", scope)?.as_str() {
        "" => table,
        _ if dialect == Dialect::Sqlite => table,
        schema => format!("{}.{table}", dialect.quote(schema)?),
    })
}

/// The list in a parameter written as a list or as text separated by commas.
fn names(with: &Value, key: &str) -> Vec<String> {
    let parts: Vec<&str> = match &with[key] {
        Value::Array(values) => values.iter().filter_map(Value::as_str).collect(),
        Value::String(text) => text.split(',').collect(),
        _ => Vec::new(),
    };
    parts
        .into_iter()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The columns `outputColumns` asks for, `*` when it names none.
fn output_columns(dialect: Dialect, with: &Value) -> Result<String, String> {
    let columns = names(with, "outputColumns");
    if columns.is_empty() || columns.iter().any(|column| column == "*") {
        return Ok("*".to_owned());
    }
    let columns: Vec<String> = columns
        .iter()
        .map(|column| dialect.quote(column))
        .collect::<Result<_, _>>()?;
    Ok(columns.join(", "))
}

fn select(dialect: Dialect, with: &Value, scope: &Scope) -> Result<Statement, String> {
    let columns = output_columns(dialect, with)?;
    let distinct = if flag(with, "selectDistinct") {
        "DISTINCT "
    } else {
        ""
    };
    let limit = if flag(with, "returnAll") {
        None
    } else {
        let limit = number(with, "limit", 50)?;
        if limit < 1 {
            return Err("`limit` must be at least 1".to_owned());
        }
        Some(limit)
    };
    let top = match limit {
        Some(limit) if dialect == Dialect::MsSql => format!("TOP ({limit}) "),
        _ => String::new(),
    };
    let mut statement = Builder::new(
        dialect,
        format!(
            "SELECT {distinct}{top}{columns} FROM {}",
            table(dialect, with, scope)?
        ),
    );
    let mut order: Vec<(String, &str)> = Vec::new();
    for rule in list(with, "sort")? {
        let column = text(rule, "column");
        if column.is_empty() {
            continue;
        }
        let direction = if text(rule, "direction").eq_ignore_ascii_case("DESC") {
            "DESC"
        } else {
            "ASC"
        };
        order.push((column.to_owned(), direction));
    }
    let after = start_after(with, scope)?;
    let filtered = statement.conditions(with, scope, after.is_some())?;
    if let Some((column, value)) = after {
        // The rows that follow are only well defined when sorted by that column first.
        let direction = order
            .iter()
            .find(|(sorted, _)| *sorted == column)
            .map_or("ASC", |(_, direction)| direction);
        order.retain(|(sorted, _)| *sorted != column);
        order.insert(0, (column.clone(), direction));
        // Without a value this is the first page.
        if !matches!(&value, Value::Null) && value != json!("") {
            statement.push(if filtered { " AND " } else { " WHERE " });
            let comparison = if direction == "DESC" { "<" } else { ">" };
            statement.push(&format!("{} {comparison} ", dialect.quote(&column)?));
            statement.bind(value);
        }
    }
    if !order.is_empty() {
        let order = order
            .iter()
            .map(|(column, direction)| Ok(format!("{} {direction}", dialect.quote(column)?)))
            .collect::<Result<Vec<_>, String>>()?;
        statement.push(&format!(" ORDER BY {}", order.join(", ")));
    }
    match limit {
        Some(limit) if dialect == Dialect::Oracle => {
            statement.push(&format!(" FETCH FIRST {limit} ROWS ONLY"));
        }
        Some(limit) if dialect != Dialect::MsSql => statement.push(&format!(" LIMIT {limit}")),
        _ => {}
    }
    Ok(statement.finish(Output::Rows))
}

/// n8n's Start After: the column to page by, and its value in the last row already read.
fn start_after(with: &Value, scope: &Scope) -> Result<Option<(String, Value)>, String> {
    let given = &with["startAfter"];
    let given = match &given["values"] {
        Value::Null => given,
        values => values,
    };
    match given {
        Value::Null => Ok(None),
        Value::Object(fields) if fields.is_empty() => Ok(None),
        _ => {
            let column = name(given, "column", scope)?;
            if column.is_empty() {
                return Err("`startAfter` needs a `column`".to_owned());
            }
            Ok(Some((column, scope.resolve(&given["value"])?)))
        }
    }
}

fn list_schemas(dialect: Dialect) -> Statement {
    let sql = match dialect {
        Dialect::Sqlite => "SELECT name AS schema_name FROM pragma_database_list ORDER BY name",
        Dialect::Oracle => "SELECT username AS \"schema_name\" FROM all_users ORDER BY username",
        _ => {
            "SELECT schema_name AS schema_name FROM information_schema.schemata ORDER BY schema_name"
        }
    };
    Builder::new(dialect, sql.to_owned()).finish(Output::Rows)
}

fn list_tables(dialect: Dialect, with: &Value, scope: &Scope) -> Result<Statement, String> {
    const SERVER: &str = "SELECT table_name AS table_name, table_type AS table_type \
                          FROM information_schema.tables WHERE table_schema = ";
    let schema = name(with, "schema", scope)?;
    let mut statement = Builder::new(dialect, String::new());
    match dialect {
        Dialect::Sqlite => statement.push(
            "SELECT name AS table_name, \
             CASE type WHEN 'view' THEN 'VIEW' ELSE 'BASE TABLE' END AS table_type \
             FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite!_%' \
             ESCAPE '!'",
        ),
        Dialect::Postgres | Dialect::MsSql => {
            let default = if dialect == Dialect::MsSql {
                "dbo"
            } else {
                "public"
            };
            statement.push(SERVER);
            statement.bind(json!(if schema.is_empty() { default } else { &schema }));
        }
        Dialect::Oracle => {
            statement.push(
                "SELECT object_name AS \"table_name\", object_type AS \"table_type\" \
                 FROM all_objects WHERE object_type IN ('TABLE', 'VIEW') AND owner = ",
            );
            if schema.is_empty() {
                statement.push("SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA')");
            } else {
                statement.bind(json!(schema));
            }
            statement.push(" ORDER BY object_name");
            return Ok(statement.finish(Output::Rows));
        }
        // Without a schema, the database of the connection.
        Dialect::MySql if schema.is_empty() => {
            statement.push(SERVER);
            statement.push("DATABASE()");
        }
        Dialect::MySql => {
            statement.push(SERVER);
            statement.bind(json!(schema));
        }
    }
    statement.push(" ORDER BY table_name");
    Ok(statement.finish(Output::Rows))
}

/// The columns of a table: `column_name`, `data_type` and `is_nullable`, in their order.
fn list_columns(dialect: Dialect, with: &Value, scope: &Scope) -> Result<Statement, String> {
    const SERVER: &str = "SELECT column_name AS column_name, data_type AS data_type, \
                          is_nullable AS is_nullable FROM information_schema.columns \
                          WHERE table_schema = ";
    let table = name(with, "table", scope)?;
    if table.is_empty() {
        return Err("the node needs a value in `table`".to_owned());
    }
    let schema = name(with, "schema", scope)?;
    let mut statement = Builder::new(dialect, String::new());
    let order = match dialect {
        Dialect::Sqlite => {
            statement.push(
                "SELECT name AS column_name, type AS data_type, \
                 CASE \"notnull\" WHEN 0 THEN 'YES' ELSE 'NO' END AS is_nullable \
                 FROM pragma_table_info(",
            );
            statement.bind(json!(table));
            statement.push(")");
            " ORDER BY cid"
        }
        Dialect::Oracle => {
            statement.push(
                "SELECT column_name AS \"column_name\", data_type AS \"data_type\", \
                 nullable AS \"is_nullable\" FROM all_tab_columns WHERE owner = ",
            );
            if schema.is_empty() {
                statement.push("SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA')");
            } else {
                statement.bind(json!(schema));
            }
            statement.push(" AND table_name = ");
            statement.bind(json!(table));
            " ORDER BY column_id"
        }
        _ => {
            statement.push(SERVER);
            match (dialect, schema.as_str()) {
                (Dialect::MySql, "") => statement.push("DATABASE()"),
                (Dialect::Postgres, "") => statement.bind(json!("public")),
                (Dialect::MsSql, "") => statement.bind(json!("dbo")),
                _ => statement.bind(json!(schema)),
            }
            statement.push(" AND table_name = ");
            statement.bind(json!(table));
            " ORDER BY ordinal_position"
        }
    };
    statement.push(order);
    Ok(statement.finish(Output::Rows))
}

/// `CREATE TABLE IF NOT EXISTS` from `columns`: each with a `name`, a `type` (`integer`, `number`,
/// `boolean`, `string` or `json`) and optionally `primaryKey`, `required` and `unique`. Unique
/// indexes are also added to a table that already exists.
fn create_table(dialect: Dialect, with: &Value, scope: &Scope) -> Result<Vec<Statement>, String> {
    if !matches!(dialect, Dialect::Postgres | Dialect::Sqlite) {
        return Err("`createTable` is available for Postgres and SQLite".to_owned());
    }
    let quoted = table(dialect, with, scope)?;
    let bare = name(with, "table", scope)?;
    let given = scope.resolve(&with["columns"])?;
    let columns = given
        .as_array()
        .filter(|columns| !columns.is_empty())
        .ok_or("`columns` must be a list of columns")?;
    let mut definitions = Vec::new();
    let mut indexes = Vec::new();
    for column in columns {
        let column_name = text(column, "name");
        let quoted_column = dialect.quote(column_name)?;
        let primary = column["primaryKey"].as_bool() == Some(true);
        let kind = match text(column, "type") {
            "integer" if primary && dialect == Dialect::Postgres => "SERIAL",
            "integer" => "INTEGER",
            "number" => "DOUBLE PRECISION",
            "boolean" => "BOOLEAN",
            "string" | "json" => "TEXT",
            other => return Err(format!("there is no column type `{other}`")),
        };
        definitions.push(format!(
            "{quoted_column} {kind}{}{}",
            if primary { " PRIMARY KEY" } else { "" },
            if column["required"].as_bool() == Some(true) {
                " NOT NULL"
            } else {
                ""
            }
        ));
        if column["unique"].as_bool() == Some(true) {
            let index = dialect.quote(&format!("{bare}_{column_name}_unique"))?;
            indexes.push(format!(
                "CREATE UNIQUE INDEX IF NOT EXISTS {index} ON {quoted} ({quoted_column})"
            ));
        }
    }
    let mut statements = vec![format!(
        "CREATE TABLE IF NOT EXISTS {quoted} ({})",
        definitions.join(", ")
    )];
    statements.extend(indexes);
    Ok(statements
        .into_iter()
        .map(|sql| Builder::new(dialect, sql).finish(Output::Success))
        .collect())
}

/// The columns and values an insert, update or upsert writes, and those it matches rows on.
///
/// They are read from `dataMode`, `valuesToSend` and `columnsToMatchOn`, or from n8n's newer
/// `columns` mapping or older `values` list.
fn row(with: &Value, scope: &Scope) -> Result<(Map<String, Value>, Vec<String>), String> {
    let columns = &with["columns"];
    let mapped = !columns.is_null();
    let (mode, defined, mut matching) = if mapped {
        if !columns.is_object() {
            return Err("`columns` must be an object with `mappingMode` and `value`".to_owned());
        }
        (
            text_or(columns, "mappingMode", "defineBelow"),
            &columns["value"],
            names(columns, "matchingColumns"),
        )
    } else {
        (
            text_or(with, "dataMode", "autoMapInputData"),
            &with["valuesToSend"],
            names(with, "columnsToMatchOn"),
        )
    };
    let row = match mode {
        "autoMapInputData" => scope.item.clone(),
        "defineBelow" => match column_list(defined) {
            Some(entries) => {
                let mut row = Map::new();
                for entry in entries {
                    let column = name(entry, "column", scope)?;
                    if column.is_empty() {
                        return Err("a value to send has no column".to_owned());
                    }
                    row.insert(column, scope.resolve(&entry["value"])?);
                }
                Value::Object(row)
            }
            None => scope.resolve(defined)?,
        },
        other => {
            return Err(format!(
                "there is no data mode `{other}`; use autoMapInputData or defineBelow"
            ));
        }
    };
    let Value::Object(mut row) = row else {
        return Err("each row to write must be an object of column names and values".to_owned());
    };
    // n8n's older nodes give the one column to match on and its value apart.
    let single = name(with, "columnToMatchOn", scope)?;
    if matching.is_empty() && !single.is_empty() {
        if !with["valueToMatchOn"].is_null() && mode == "defineBelow" {
            row.insert(single.clone(), scope.resolve(&with["valueToMatchOn"])?);
        }
        matching.push(single);
    }
    if flag(with, "replaceEmptyStrings") {
        for value in row.values_mut() {
            if value.as_str() == Some("") {
                *value = Value::Null;
            }
        }
    }
    Ok((row, matching))
}

/// n8n's `{"values": [{"column": ..., "value": ...}]}`, when `defined` is written that way.
fn column_list(defined: &Value) -> Option<&Vec<Value>> {
    let fields = defined.as_object().filter(|fields| fields.len() == 1)?;
    let entries = fields.get("values")?.as_array()?;
    entries
        .iter()
        .all(|entry| entry.get("column").is_some())
        .then_some(entries)
}

fn write(
    dialect: Dialect,
    operation: &str,
    with: &Value,
    scope: &Scope,
) -> Result<Statement, String> {
    let table = table(dialect, with, scope)?;
    let (row, matching) = row(with, scope)?;
    if operation != "insert" {
        if matching.is_empty() {
            return Err(format!("{operation} needs `columnsToMatchOn`"));
        }
        if let Some(missing) = matching.iter().find(|column| !row.contains_key(*column)) {
            return Err(format!("the row has no value for `{missing}`"));
        }
    }
    let changed: Vec<(&String, &Value)> = row
        .iter()
        .filter(|(column, _)| !matching.contains(column))
        .collect();
    // MySQL and Oracle do not answer with the rows written; Microsoft SQL names them in the
    // middle of the statement.
    let (inserted, returning) = match dialect {
        Dialect::MySql | Dialect::Oracle => (String::new(), String::new()),
        Dialect::MsSql => (inserted_columns(with)?, String::new()),
        _ => (
            String::new(),
            format!(" RETURNING {}", output_columns(dialect, with)?),
        ),
    };

    if operation == "update" {
        if changed.is_empty() {
            return Err("add values to update besides the columns to match on".to_owned());
        }
        let mut statement = Builder::new(dialect, format!("UPDATE {table} SET "));
        for (index, (column, value)) in changed.into_iter().enumerate() {
            let separator = if index == 0 { "" } else { ", " };
            statement.push(&format!("{separator}{} = ", dialect.quote(column)?));
            statement.bind(value.clone());
        }
        statement.push(&inserted);
        for (index, column) in matching.iter().enumerate() {
            let separator = if index == 0 { " WHERE " } else { " AND " };
            statement.push(&format!("{separator}{} = ", dialect.quote(column)?));
            statement.bind(row[column].clone());
        }
        statement.push(&returning);
        return Ok(statement.finish(Output::Update));
    }

    let merged = matches!(dialect, Dialect::MsSql | Dialect::Oracle);
    if operation == "upsert" && merged {
        return merge(dialect, &table, &row, &matching, &inserted);
    }
    let skip = operation == "insert" && flag(with, "skipOnConflict");
    if skip && merged {
        return Err("`skipOnConflict` is not available for this database".to_owned());
    }
    let ignore = if skip && dialect == Dialect::MySql {
        "IGNORE "
    } else {
        ""
    };
    let priority = match text(with, "priority") {
        "LOW_PRIORITY" if dialect == Dialect::MySql => "LOW_PRIORITY ",
        "HIGH_PRIORITY" if dialect == Dialect::MySql => "HIGH_PRIORITY ",
        _ => "",
    };
    let mut statement = Builder::new(dialect, format!("INSERT {priority}{ignore}INTO {table}"));
    if row.is_empty() {
        match dialect {
            Dialect::MySql => statement.push(" () VALUES ()"),
            Dialect::Oracle => return Err("an empty row cannot be inserted".to_owned()),
            _ => {
                statement.push(&inserted);
                statement.push(" DEFAULT VALUES");
            }
        }
    } else {
        let columns: Vec<String> = row
            .keys()
            .map(|column| dialect.quote(column))
            .collect::<Result<_, _>>()?;
        statement.push(&format!(" ({}){inserted} VALUES (", columns.join(", ")));
        for (index, value) in row.values().enumerate() {
            if index > 0 {
                statement.push(", ");
            }
            statement.bind(value.clone());
        }
        statement.push(")");
    }
    if operation == "upsert" {
        // `keepColumns` are only written by the insert; `greatestColumns` never go down.
        let resolved = |key: &str| -> Result<Vec<String>, String> {
            Ok(names(&json!({ key: scope.resolve(&with[key])? }), key))
        };
        let keep = resolved("keepColumns")?;
        let greatest = resolved("greatestColumns")?;
        let changed: Vec<(&String, &Value)> = changed
            .iter()
            .filter(|(column, _)| !keep.contains(column))
            .copied()
            .collect();
        let assignments = |to: fn(&str) -> String| -> Result<String, String> {
            let assignments: Vec<String> = changed
                .iter()
                .map(|(column, _)| {
                    let column = dialect.quote(column)?;
                    Ok(format!("{column} = {}", to(&column)))
                })
                .collect::<Result<_, String>>()?;
            Ok(assignments.join(", "))
        };
        if dialect == Dialect::MySql {
            // MySQL picks the conflicting key itself; a key set to itself changes nothing.
            let update = if changed.is_empty() {
                let column = dialect.quote(&matching[0])?;
                format!("{column} = {column}")
            } else {
                assignments(|column| format!("VALUES({column})"))?
            };
            statement.push(&format!(" ON DUPLICATE KEY UPDATE {update}"));
        } else {
            let target: Vec<String> = matching
                .iter()
                .map(|column| dialect.quote(column))
                .collect::<Result<_, _>>()?;
            statement.push(&format!(" ON CONFLICT ({})", target.join(", ")));
            if changed.is_empty() {
                statement.push(" DO NOTHING");
            } else {
                let mut update = assignments(|column| format!("excluded.{column}"))?;
                for (column, _) in &changed {
                    if greatest.contains(column) {
                        let column = dialect.quote(column)?;
                        update = update.replacen(
                            &format!("{column} = excluded.{column}"),
                            &format!(
                                "{column} = CASE WHEN excluded.{column} > {table}.{column} \
                                 OR {table}.{column} IS NULL THEN excluded.{column} \
                                 ELSE {table}.{column} END"
                            ),
                            1,
                        );
                    }
                }
                statement.push(&format!(" DO UPDATE SET {update}"));
            }
        }
    } else if skip && dialect != Dialect::MySql {
        statement.push(" ON CONFLICT DO NOTHING");
    }
    statement.push(&returning);
    Ok(statement.finish(Output::Write))
}

/// Microsoft SQL's `OUTPUT` clause for the rows written.
fn inserted_columns(with: &Value) -> Result<String, String> {
    let columns = names(with, "outputColumns");
    let columns = if columns.is_empty() || columns.iter().any(|column| column == "*") {
        "INSERTED.*".to_owned()
    } else {
        columns
            .iter()
            .map(|column| Ok(format!("INSERTED.{}", Dialect::MsSql.quote(column)?)))
            .collect::<Result<Vec<_>, String>>()?
            .join(", ")
    };
    Ok(format!(" OUTPUT {columns}"))
}

/// An upsert for the databases that write it as `MERGE`.
fn merge(
    dialect: Dialect,
    table: &str,
    row: &Map<String, Value>,
    matching: &[String],
    inserted: &str,
) -> Result<Statement, String> {
    let oracle = dialect == Dialect::Oracle;
    // Holding the range keeps two upserts of a new key from both inserting it.
    let lock = if oracle { "" } else { " WITH (HOLDLOCK)" };
    let mut statement = Builder::new(
        dialect,
        format!("MERGE INTO {table}{lock} target USING (SELECT "),
    );
    let mut columns = Vec::new();
    for (index, (column, value)) in row.iter().enumerate() {
        if index > 0 {
            statement.push(", ");
        }
        let column = dialect.quote(column)?;
        statement.bind(value.clone());
        statement.push(&format!(" AS {column}"));
        columns.push(column);
    }
    statement.push(if oracle {
        " FROM DUAL) source ON ("
    } else {
        ") source ON ("
    });
    let keys = matching
        .iter()
        .map(|column| dialect.quote(column))
        .collect::<Result<Vec<_>, _>>()?;
    let on: Vec<String> = keys
        .iter()
        .map(|key| format!("target.{key} = source.{key}"))
        .collect();
    statement.push(&format!("{})", on.join(" AND ")));
    let changed: Vec<String> = columns
        .iter()
        .filter(|column| !keys.contains(column))
        .map(|column| format!("target.{column} = source.{column}"))
        .collect();
    if !changed.is_empty() {
        let changed = changed.join(", ");
        statement.push(&format!(" WHEN MATCHED THEN UPDATE SET {changed}"));
    }
    let values: Vec<String> = columns
        .iter()
        .map(|column| format!("source.{column}"))
        .collect();
    statement.push(&format!(
        " WHEN NOT MATCHED THEN INSERT ({}) VALUES ({}){inserted}",
        columns.join(", "),
        values.join(", ")
    ));
    if !oracle {
        statement.push(";");
    }
    Ok(statement.finish(Output::Write))
}

fn delete_table(dialect: Dialect, with: &Value, scope: &Scope) -> Result<Statement, String> {
    let table = table(dialect, with, scope)?;
    let cascade = match dialect {
        _ if !flag(with, "cascade") => "",
        Dialect::Postgres => " CASCADE",
        Dialect::Oracle => " CASCADE CONSTRAINTS",
        _ => "",
    };
    let statement = match text_or(with, "deleteCommand", "truncate") {
        "truncate" => Builder::new(
            dialect,
            match dialect {
                Dialect::Postgres => {
                    let restart = if flag(with, "restartSequences") {
                        " RESTART IDENTITY"
                    } else {
                        ""
                    };
                    format!("TRUNCATE TABLE {table}{restart}{cascade}")
                }
                Dialect::MySql | Dialect::MsSql | Dialect::Oracle => {
                    format!("TRUNCATE TABLE {table}")
                }
                // SQLite has no TRUNCATE.
                Dialect::Sqlite => format!("DELETE FROM {table}"),
            },
        ),
        "delete" => {
            let mut statement = Builder::new(dialect, format!("DELETE FROM {table}"));
            statement.conditions(with, scope, false)?;
            if flag(with, "requireRows") && matches!(dialect, Dialect::Postgres | Dialect::Sqlite) {
                statement.push(" RETURNING *");
                return Ok(statement.finish(Output::Rows));
            }
            statement
        }
        // Oracle has no `IF EXISTS` before version 23.
        "drop" if dialect == Dialect::Oracle => {
            Builder::new(dialect, format!("DROP TABLE {table}{cascade}"))
        }
        "drop" => Builder::new(dialect, format!("DROP TABLE IF EXISTS {table}{cascade}")),
        other => {
            return Err(format!(
                "there is no delete command `{other}`; use truncate, delete or drop"
            ));
        }
    };
    Ok(statement.finish(Output::Success))
}

fn flag(with: &Value, key: &str) -> bool {
    with[key].as_bool() == Some(true) || with[key].as_str() == Some("true")
}

/// How long to wait for a connection.
fn timeout(with: &Value) -> Result<Duration, String> {
    let seconds = number(with, "connectionTimeout", 30)?;
    Ok(Duration::from_secs(seconds.clamp(1, 600).unsigned_abs()))
}

fn port(with: &Value, key: &str, default: i64) -> Result<u16, String> {
    u16::try_from(number(with, key, default)?)
        .map_err(|_| format!("`{key}` must be between 0 and 65535"))
}

/// A whole number too large to be kept exactly is left as text, as is every one unless
/// `largeNumbersOutput` asks for numbers. This is what n8n does.
fn large_number(text: &str, numbers: bool) -> Value {
    numbers
        .then(|| numeric(text))
        .flatten()
        .unwrap_or_else(|| Value::String(text.to_owned()))
}

#[cfg(test)]
mod tests;
