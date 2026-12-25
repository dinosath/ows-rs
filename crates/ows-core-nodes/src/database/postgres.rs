//! PostgreSQL.
//!
//! Queries go over the text protocol, so every type reads back as PostgreSQL writes it. A query
//! with parameters is `PREPARE`d and then run with `EXECUTE` and escaped literals, which keeps
//! the server in charge of the placeholders and of turning each value into the column's type.

use super::tls::{self, Ssl};
use super::{Connection, Ran, Statement, large_number, port, tabbed, timeout};
use crate::util::*;
use postgres::config::SslMode;
use postgres::error::ErrorPosition;
use postgres::fallible_iterator::FallibleIterator as _;
use postgres::types::{Kind, Type};
use postgres::{Client, NoTls, SimpleQueryMessage};
use postgres_protocol::escape::escape_literal;
use serde_json::{Map, Value, json};
use std::io::Write as _;
use std::time::Duration;
use tokio_postgres_rustls::MakeRustlsConnect;

/// The name of the prepared statement. Only one exists at a time.
const PREPARED: &str = "ows_node_query";

pub(super) struct Postgres {
    client: Client,
    numbers: bool,
}

/// Connects to the server, or to the local end of a tunnel to it.
pub(super) fn connect(with: &Value, tunnel: Option<u16>) -> Result<Postgres, String> {
    let mut config = postgres::Config::new();
    // With a tunnel the host is still the name the server's certificate has to have.
    config.host(text_or(with, "host", "localhost"));
    match tunnel {
        Some(local) => config
            .hostaddr(std::net::Ipv4Addr::LOCALHOST.into())
            .port(local),
        None => config.port(port(with, "port", 5432)?),
    };
    config
        .dbname(text_or(with, "database", "postgres"))
        .user(text_or(with, "user", "postgres"))
        .password(text(with, "password"))
        .connect_timeout(timeout(with)?);
    let ssl = tls::mode(with)?;
    let client = if ssl == Ssl::Disable {
        config.ssl_mode(SslMode::Disable);
        config.connect(NoTls)
    } else {
        config.ssl_mode(match ssl {
            Ssl::Allow => SslMode::Prefer,
            _ => SslMode::Require,
        });
        config.connect(MakeRustlsConnect::new(tls::config(with)?))
    }
    .map_err(message)?;
    Ok(Postgres {
        client,
        numbers: text(with, "largeNumbersOutput") == "numbers",
    })
}

/// An error of the query `sql`, saying which of its lines is at fault.
fn located(error: postgres::Error, sql: &str) -> String {
    let position = error
        .as_db_error()
        .and_then(|server| match server.position() {
            Some(ErrorPosition::Original(position)) => usize::try_from(*position).ok(),
            _ => None,
        });
    let message = message(error);
    match position {
        Some(position) if sql.contains('\n') => {
            let line = 1 + sql.chars().take(position).filter(|c| *c == '\n').count();
            format!("{message} (line {line})")
        }
        _ => message,
    }
}

/// The server's own words, with its detail and hint, or what went wrong on the way to it.
fn message(error: postgres::Error) -> String {
    match error.as_db_error() {
        Some(server) => {
            let mut message = server.message().to_owned();
            if let Some(detail) = server.detail() {
                message = format!("{message}: {detail}");
            }
            if let Some(hint) = server.hint() {
                message = format!("{message} Hint: {hint}");
            }
            message
        }
        None => {
            let mut message = error.to_string();
            let mut cause = std::error::Error::source(&error);
            while let Some(source) = cause {
                message = format!("{message}: {source}");
                cause = source.source();
            }
            message
        }
    }
}

impl Connection for Postgres {
    fn run(&mut self, statement: &Statement, in_transaction: bool) -> Result<Ran, String> {
        if let Some(rows) = &statement.bulk {
            return self.copy(&statement.sql, rows);
        }
        // Preparing tells the types of the columns and parameters. A failed attempt would spoil
        // an open transaction, hence the savepoint.
        if in_transaction {
            self.control("SAVEPOINT ows_node")?;
        }
        let described = self.client.prepare(&statement.sql);
        if in_transaction {
            self.control(if described.is_ok() {
                "RELEASE SAVEPOINT ows_node"
            } else {
                "ROLLBACK TO SAVEPOINT ows_node"
            })?;
        }
        if statement.params.is_empty() {
            // Several statements at once cannot be prepared, and their values stay texts.
            let types: Vec<Type> = described.map_or_else(
                |_| Vec::new(),
                |described| {
                    described
                        .columns()
                        .iter()
                        .map(|column| column.type_().clone())
                        .collect()
                },
            );
            return self.query(&statement.sql, &types);
        }
        let described = described.map_err(|error| located(error, &statement.sql))?;
        let expected = described.params();
        if expected.len() != statement.params.len() {
            return Err(format!(
                "the query has {} parameters but {} values were given",
                expected.len(),
                statement.params.len()
            ));
        }
        let literals: Vec<String> = statement
            .params
            .iter()
            .zip(expected)
            .map(|(value, ty)| literal(value, ty))
            .collect();
        let types: Vec<Type> = described
            .columns()
            .iter()
            .map(|column| column.type_().clone())
            .collect();
        self.control(&format!("PREPARE {PREPARED} AS {}", statement.sql))?;
        let ran = self.query(
            &format!("EXECUTE {PREPARED}({})", literals.join(", ")),
            &types,
        );
        // Inside a failed transaction this is refused, and the connection is dropped anyway.
        let deallocated = self.control(&format!("DEALLOCATE {PREPARED}"));
        let ran = ran?;
        deallocated?;
        Ok(ran)
    }

    fn control(&mut self, sql: &str) -> Result<(), String> {
        self.client.batch_execute(sql).map_err(message)
    }

    fn alive(&mut self) -> bool {
        self.client.is_valid(Duration::from_secs(5)).is_ok()
    }

    fn reset(&mut self) -> bool {
        // A query may have left a transaction open, settings changed or tables of its own.
        self.control("ROLLBACK").is_ok() && self.control("DISCARD ALL").is_ok()
    }
}

impl Postgres {
    /// The payload of the next notification, waiting no longer than `wait`.
    pub(super) fn notification(&mut self, wait: Duration) -> Result<Option<String>, String> {
        let next = self
            .client
            .notifications()
            .timeout_iter(wait)
            .next()
            .map_err(message)?;
        if next.is_none() && self.client.is_closed() {
            return Err("the server closed the connection".to_owned());
        }
        Ok(next.map(|notification| notification.payload().to_owned()))
    }

    fn copy(&mut self, sql: &str, rows: &[Vec<Value>]) -> Result<Ran, String> {
        // The columns' types say whether a list is an array or JSON.
        let columns = sql
            .strip_prefix("COPY ")
            .and_then(|rest| rest.strip_suffix(") FROM STDIN"))
            .and_then(|rest| rest.split_once(" ("))
            .map(|(table, columns)| format!("SELECT {columns} FROM {table} LIMIT 0"))
            .ok_or("not a COPY statement")?;
        let described = self.client.prepare(&columns).map_err(message)?;
        let data = tabbed(rows, |value, index| {
            let array = matches!(
                described.columns().get(index).map(|c| c.type_().kind()),
                Some(Kind::Array(_))
            );
            match value {
                Value::Null => None,
                Value::Array(values) if array => Some(array_literal(values)),
                other => Some(display(other)),
            }
        });
        let mut writer = self.client.copy_in(sql).map_err(message)?;
        writer.write_all(&data).map_err(|error| error.to_string())?;
        Ok(Ran {
            affected: writer.finish().map_err(message)?,
            ..Ran::default()
        })
    }

    fn query(&mut self, sql: &str, types: &[Type]) -> Result<Ran, String> {
        let mut ran = Ran::default();
        for answer in self
            .client
            .simple_query(sql)
            .map_err(|error| located(error, sql))?
        {
            match answer {
                SimpleQueryMessage::RowDescription(_) => ran.returned = true,
                SimpleQueryMessage::Row(row) => {
                    let mut item = Map::new();
                    for (index, column) in row.columns().iter().enumerate() {
                        let value = match row.try_get(index).map_err(message)? {
                            Some(text) => self.value(text, types.get(index)),
                            None => Value::Null,
                        };
                        item.insert(column.name().to_owned(), value);
                    }
                    ran.rows.push(Value::Object(item));
                }
                SimpleQueryMessage::CommandComplete(count) => ran.affected += count,
                _ => {}
            }
        }
        Ok(ran)
    }

    /// A value from its text form.
    fn value(&self, text: &str, ty: Option<&Type>) -> Value {
        let Some(ty) = ty else {
            return json!(text);
        };
        if let Kind::Array(element) = ty.kind() {
            return array(text, &|text| self.value(text, Some(element))).unwrap_or(json!(text));
        }
        if let Kind::Domain(base) = ty.kind() {
            return self.value(text, Some(base));
        }
        let parsed = match *ty {
            Type::BOOL => Some(json!(text == "t")),
            Type::INT2 | Type::INT4 | Type::OID => text.parse::<i64>().ok().map(Value::from),
            Type::INT8 | Type::NUMERIC => Some(large_number(text, self.numbers)),
            // `NaN` and `Infinity` are no JSON numbers and stay texts.
            Type::FLOAT4 | Type::FLOAT8 => text
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(Value::from),
            Type::JSON | Type::JSONB => serde_json::from_str(text).ok(),
            _ => None,
        };
        parsed.unwrap_or_else(|| json!(text))
    }
}

/// A value as a literal for a parameter of type `ty`.
fn literal(value: &Value, ty: &Type) -> String {
    match value {
        Value::Null => "NULL".to_owned(),
        Value::String(text) => escape_literal(text),
        Value::Array(values) if matches!(ty.kind(), Kind::Array(_)) => {
            escape_literal(&array_literal(values))
        }
        // Numbers, booleans and JSON: PostgreSQL reads their JSON spelling.
        other => escape_literal(&other.to_string()),
    }
}

/// A list as PostgreSQL writes arrays: `{"a","b",NULL}`.
fn array_literal(values: &[Value]) -> String {
    let elements: Vec<String> = values
        .iter()
        .map(|value| match value {
            Value::Null => "NULL".to_owned(),
            Value::Array(nested) => array_literal(nested),
            other => {
                let text = display(other).replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{text}\"")
            }
        })
        .collect();
    format!("{{{}}}", elements.join(","))
}

/// Reads an array from its text form, or `None` when it is not one this reads.
fn array(text: &str, element: &dyn Fn(&str) -> Value) -> Option<Value> {
    fn list(
        characters: &mut std::iter::Peekable<std::str::Chars<'_>>,
        element: &dyn Fn(&str) -> Value,
    ) -> Option<Value> {
        characters.next_if_eq(&'{')?;
        let mut values = Vec::new();
        if characters.next_if_eq(&'}').is_some() {
            return Some(Value::Array(values));
        }
        loop {
            if characters.peek() == Some(&'{') {
                values.push(list(characters, element)?);
            } else if characters.next_if_eq(&'"').is_some() {
                let mut text = String::new();
                loop {
                    match characters.next()? {
                        '"' => break,
                        '\\' => text.push(characters.next()?),
                        other => text.push(other),
                    }
                }
                values.push(element(&text));
            } else {
                let mut text = String::new();
                while let Some(other) = characters.next_if(|c| !matches!(c, ',' | '}')) {
                    text.push(other);
                }
                values.push(if text == "NULL" {
                    Value::Null
                } else {
                    element(&text)
                });
            }
            match characters.next()? {
                ',' => {}
                '}' => return Some(Value::Array(values)),
                _ => return None,
            }
        }
    }
    let mut characters = text.chars().peekable();
    let values = list(&mut characters, element)?;
    characters.next().is_none().then_some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrays_are_written_and_read_back() {
        let values = json!(["a,b", "q\"uote", "back\\slash", null, "NULL", ""]);
        let written = array_literal(values.as_array().unwrap());
        assert_eq!(array(&written, &|text| json!(text)), Some(values));
        assert_eq!(
            array("{{1,2},{3,4}}", &|text| json!(text.parse::<i64>().unwrap())),
            Some(json!([[1, 2], [3, 4]]))
        );
        assert_eq!(array("[0:1]={1,2}", &|text| json!(text)), None);
    }

    #[test]
    fn a_literal_cannot_end_early() {
        assert_eq!(literal(&json!("it's"), &Type::TEXT), "'it''s'");
        assert_eq!(literal(&json!("\\'; --"), &Type::TEXT), " E'\\\\''; --'");
    }
}
