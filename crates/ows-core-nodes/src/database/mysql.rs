//! MySQL and MariaDB.

use super::tls::{self, Ssl};
use super::{Connection, Files, Ran, Statement, numeric, port, tabbed, timeout};
use crate::util::*;
use ::mysql::consts::ColumnType;
use ::mysql::prelude::{Protocol, Queryable};
use ::mysql::{
    ClientIdentity, Column, Conn, LocalInfileHandler, OptsBuilder, Params, QueryResult, SslOpts,
    Value as Sql,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use std::io::Write as _;

/// The character set number of binary data.
const BINARY: u16 = 63;

pub(super) struct MySql {
    connection: Conn,
    database: String,
    numbers: Numbers,
}

/// Which whole numbers and decimals read back as numbers.
#[derive(Clone, Copy)]
struct Numbers {
    /// BIGINT, unless `largeNumbersOutput` is `text`.
    large: bool,
    /// DECIMAL, when `decimalNumbers` asks for it.
    decimal: bool,
}

/// The largest whole number every JSON reader keeps exactly.
const EXACT: u64 = 1 << 53;

/// A BIGINT: a number when it can be kept exactly, as n8n's MySQL node does.
fn big(text: &str, numbers: Numbers) -> Value {
    let exact = text
        .parse::<i64>()
        .is_ok_and(|number| number.unsigned_abs() <= EXACT);
    if numbers.large && exact {
        numeric(text).unwrap_or_else(|| json!(text))
    } else {
        json!(text)
    }
}

/// Connects to the server, or to the local end of a tunnel to it.
pub(super) fn connect(with: &Value, tunnel: Option<u16>) -> Result<MySql, String> {
    let given = |key| Some(text(with, key)).filter(|value| !value.is_empty());
    let (host, server_port) = match tunnel {
        Some(local) => ("127.0.0.1", local),
        None => (
            text_or(with, "host", "localhost"),
            port(with, "port", 3306)?,
        ),
    };
    let mut options = OptsBuilder::new()
        .ip_or_hostname(Some(host))
        .tcp_port(server_port)
        .user(Some(text_or(with, "user", "root")))
        .pass(given("password"))
        .db_name(given("database"))
        .tcp_connect_timeout(Some(timeout(with)?))
        // Otherwise a local server is moved to its Unix socket, whatever the port says.
        .prefer_socket(false);
    // The driver reads certificates from files; they are removed once it has connected.
    let mut files = None;
    if tls::mode(with)? != Ssl::Disable {
        let mut ssl = SslOpts::default()
            .with_danger_accept_invalid_certs(tls::unchecked(with))
            // Through a tunnel the address is the local end, which no certificate names.
            .with_danger_skip_domain_validation(tls::unchecked(with) || tunnel.is_some());
        let written = files.insert(Files::new()?);
        if let Some(authority) = tls::pem(with, "caCertificate") {
            ssl = ssl.with_root_cert_path(Some(written.write("ca.pem", &authority)?));
        }
        match (
            tls::pem(with, "clientCertificate"),
            tls::pem(with, "clientPrivateKey"),
        ) {
            (None, None) => {}
            (Some(certificate), Some(key)) => {
                ssl = ssl.with_client_identity(Some(ClientIdentity::new(
                    written.write("client.pem", &certificate)?,
                    written.write("client.key", &key)?,
                )));
            }
            _ => return Err("`clientCertificate` and `clientPrivateKey` go together".to_owned()),
        }
        options = options.ssl_opts(Some(ssl));
    }
    let connection = Conn::new(options).map_err(message)?;
    drop(files);
    Ok(MySql {
        connection,
        database: text(with, "database").to_owned(),
        numbers: Numbers {
            large: text(with, "largeNumbersOutput") != "text",
            decimal: super::flag(with, "decimalNumbers"),
        },
    })
}

fn message(error: ::mysql::Error) -> String {
    match error {
        ::mysql::Error::MySqlError(server) => server.message,
        other => other.to_string(),
    }
}

impl Connection for MySql {
    fn run(&mut self, statement: &Statement, _: bool) -> Result<Ran, String> {
        if let Some(rows) = &statement.bulk {
            return self.load(&statement.sql, rows);
        }
        let numbers = self.numbers;
        if statement.params.is_empty() {
            let result = self
                .connection
                .query_iter(&statement.sql)
                .map_err(message)?;
            read(result, numbers)
        } else {
            let params = Params::Positional(statement.params.iter().map(sql_value).collect());
            let result = self
                .connection
                .exec_iter(&statement.sql, params)
                .map_err(message)?;
            read(result, numbers)
        }
    }

    fn control(&mut self, sql: &str) -> Result<(), String> {
        self.connection.query_drop(sql).map_err(message)
    }

    fn alive(&mut self) -> bool {
        self.connection.ping().is_ok()
    }

    fn reset(&mut self) -> bool {
        // Ends transactions and clears variables, but keeps a database chosen with `USE`.
        self.connection.reset().is_ok()
            && (self.database.is_empty()
                || self
                    .control(&format!("USE `{}`", self.database.replace('`', "``")))
                    .is_ok())
    }
}

impl MySql {
    fn load(&mut self, sql: &str, rows: &[Vec<Value>]) -> Result<Ran, String> {
        let data = tabbed(rows, |value, _| match value {
            Value::Null => None,
            Value::Bool(flag) => Some(i64::from(*flag).to_string()),
            other => Some(display(other)),
        });
        // Without a handler the driver sends a server that asks for a file nothing at all, so
        // this one is only here while the node's own statement runs.
        let handler = LocalInfileHandler::new(move |_, writer| writer.write_all(&data));
        self.connection.set_local_infile_handler(Some(handler));
        let loaded = self.connection.query_iter(sql).map(|result| {
            let affected = result.affected_rows();
            drop(result);
            affected
        });
        self.connection.set_local_infile_handler(None);
        Ok(Ran {
            affected: loaded.map_err(message)?,
            ..Ran::default()
        })
    }
}

fn read<P: Protocol>(
    mut result: QueryResult<'_, '_, '_, P>,
    numbers: Numbers,
) -> Result<Ran, String> {
    let mut ran = Ran::default();
    while let Some(set) = result.iter() {
        ran.affected += set.affected_rows();
        ran.insert_id = set.last_insert_id().filter(|id| *id != 0).or(ran.insert_id);
        let columns = set.columns().as_ref().to_vec();
        ran.returned |= !columns.is_empty();
        for row in set {
            let row = row.map_err(message)?;
            let item: Map<String, Value> = columns
                .iter()
                .zip(row.unwrap())
                .map(|(column, value)| {
                    (
                        column.name_str().into_owned(),
                        json_value(value, column, numbers),
                    )
                })
                .collect();
            ran.rows.push(Value::Object(item));
        }
    }
    Ok(ran)
}

fn sql_value(value: &Value) -> Sql {
    match value {
        Value::Null => Sql::NULL,
        Value::Bool(flag) => Sql::Int(i64::from(*flag)),
        Value::Number(number) => number
            .as_i64()
            .map(Sql::Int)
            .or_else(|| number.as_u64().map(Sql::UInt))
            .or_else(|| number.as_f64().map(Sql::Double))
            .unwrap_or(Sql::NULL),
        Value::String(text) => Sql::Bytes(text.clone().into_bytes()),
        other => Sql::Bytes(other.to_string().into_bytes()),
    }
}

/// A value of a column. Plain queries answer in text and prepared ones in binary.
fn json_value(value: Sql, column: &Column, numbers: Numbers) -> Value {
    use ColumnType::*;
    let kind = column.column_type();
    match value {
        Sql::NULL => Value::Null,
        Sql::Int(number) if kind == MYSQL_TYPE_LONGLONG => big(&number.to_string(), numbers),
        Sql::UInt(number) if kind == MYSQL_TYPE_LONGLONG => big(&number.to_string(), numbers),
        Sql::Int(number) => json!(number),
        Sql::UInt(number) => json!(number),
        // The shortest text of the single precision number, not its long double form.
        Sql::Float(number) => number
            .to_string()
            .parse::<f64>()
            .map_or(Value::Null, Value::from),
        Sql::Double(number) => json!(number),
        Sql::Date(year, month, day, hour, minute, second, micro) => {
            let date = format!("{year:04}-{month:02}-{day:02}");
            if kind == MYSQL_TYPE_DATE {
                json!(date)
            } else {
                json!(format!(
                    "{date} {}",
                    clock(hour.into(), minute, second, micro)
                ))
            }
        }
        Sql::Time(negative, days, hours, minutes, seconds, micro) => {
            let sign = if negative { "-" } else { "" };
            let hours = days * 24 + u32::from(hours);
            json!(format!("{sign}{}", clock(hours, minutes, seconds, micro)))
        }
        Sql::Bytes(bytes) => {
            let binary = column.character_set() == BINARY
                && matches!(
                    kind,
                    MYSQL_TYPE_TINY_BLOB
                        | MYSQL_TYPE_BLOB
                        | MYSQL_TYPE_MEDIUM_BLOB
                        | MYSQL_TYPE_LONG_BLOB
                        | MYSQL_TYPE_STRING
                        | MYSQL_TYPE_VAR_STRING
                        | MYSQL_TYPE_BIT
                        | MYSQL_TYPE_GEOMETRY
                );
            if binary {
                return json!(STANDARD.encode(bytes));
            }
            let text = String::from_utf8_lossy(&bytes);
            let parsed = match kind {
                MYSQL_TYPE_TINY | MYSQL_TYPE_SHORT | MYSQL_TYPE_INT24 | MYSQL_TYPE_LONG
                | MYSQL_TYPE_YEAR => text.parse::<i64>().ok().map(Value::from),
                MYSQL_TYPE_LONGLONG => Some(big(&text, numbers)),
                MYSQL_TYPE_DECIMAL | MYSQL_TYPE_NEWDECIMAL if numbers.decimal => numeric(&text),
                MYSQL_TYPE_FLOAT | MYSQL_TYPE_DOUBLE => text.parse::<f64>().ok().map(Value::from),
                MYSQL_TYPE_JSON => serde_json::from_str(&text).ok(),
                _ => None,
            };
            parsed.unwrap_or_else(|| json!(text))
        }
    }
}

fn clock(hours: u32, minutes: u8, seconds: u8, micro: u32) -> String {
    let fraction = if micro == 0 {
        String::new()
    } else {
        format!(".{micro:06}")
    };
    format!("{hours:02}:{minutes:02}:{seconds:02}{fraction}")
}
