//! Oracle Database, after n8n's Oracle node: `user`, `password` and `connectionString`
//! (`host:port/service`). Built with the `oracle` feature; running it needs Oracle's Instant
//! Client on the machine.

use super::{Connection, Ran, Statement, large_number};
use crate::util::*;
use ::oracle::sql_type::{OracleType, ToSql};
use serde_json::{Map, Value, json};

pub(super) struct Oracle {
    connection: ::oracle::Connection,
    numbers: bool,
}

fn message(error: ::oracle::Error) -> String {
    error.to_string()
}

pub(super) fn connect(with: &Value) -> Result<Oracle, String> {
    let address = match text(with, "connectionString") {
        "" => format!(
            "//{}:{}/{}",
            text_or(with, "host", "localhost"),
            super::port(with, "port", 1521)?,
            text_or(with, "database", "FREEPDB1")
        ),
        given => given.to_owned(),
    };
    let connection =
        ::oracle::Connection::connect(text(with, "user"), text(with, "password"), address)
            .map_err(message)?;
    Ok(Oracle {
        connection,
        numbers: text(with, "largeNumbersOutput") == "numbers",
    })
}

fn bound(value: &Value) -> Box<dyn ToSql> {
    match value {
        Value::Null => Box::new(None::<String>),
        // Oracle has no boolean columns before version 23.
        Value::Bool(flag) => Box::new(i64::from(*flag)),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => Box::new(whole),
            None => Box::new(number.as_f64()),
        },
        Value::String(text) => Box::new(text.clone()),
        other => Box::new(other.to_string()),
    }
}

impl Connection for Oracle {
    fn run(&mut self, statement: &Statement, in_transaction: bool) -> Result<Ran, String> {
        let mut prepared = self
            .connection
            .statement(&statement.sql)
            .build()
            .map_err(message)?;
        let values: Vec<Box<dyn ToSql>> = statement.params.iter().map(bound).collect();
        if statement.names.is_empty() {
            for (index, value) in values.iter().enumerate() {
                prepared.bind(index + 1, value.as_ref()).map_err(message)?;
            }
        } else {
            for (name, value) in statement.names.iter().zip(&values) {
                prepared
                    .bind(name.as_str(), value.as_ref())
                    .map_err(message)?;
            }
        }
        let mut ran = Ran::default();
        if prepared.is_query() {
            ran.returned = true;
            let rows = prepared.query(&[]).map_err(message)?;
            let columns: Vec<(String, OracleType)> = rows
                .column_info()
                .iter()
                .map(|column| (column.name().to_owned(), column.oracle_type().clone()))
                .collect();
            for row in rows {
                let row = row.map_err(message)?;
                let mut item = Map::new();
                for (index, (name, kind)) in columns.iter().enumerate() {
                    let text: Option<String> = row.get(index).map_err(message)?;
                    let value = text.map_or(Value::Null, |text| match kind {
                        OracleType::Number(..)
                        | OracleType::Int64
                        | OracleType::Float(_)
                        | OracleType::BinaryFloat
                        | OracleType::BinaryDouble => number_value(&text, self.numbers),
                        _ => json!(text),
                    });
                    item.insert(name.clone(), value);
                }
                ran.rows.push(Value::Object(item));
            }
        } else {
            prepared.execute(&[]).map_err(message)?;
            ran.affected = prepared.row_count().map_err(message)?;
            if !in_transaction {
                self.connection.commit().map_err(message)?;
            }
        }
        Ok(ran)
    }

    fn control(&mut self, sql: &str) -> Result<(), String> {
        match sql {
            // A transaction starts by itself.
            "BEGIN" => Ok(()),
            "COMMIT" => self.connection.commit().map_err(message),
            _ => self.connection.rollback().map_err(message),
        }
    }
}

/// A number that JSON keeps exactly is one, and any other stays a text.
fn number_value(text: &str, numbers: bool) -> Value {
    match text.parse::<i64>() {
        Ok(whole) if whole.unsigned_abs() <= 1 << 53 => json!(whole),
        _ => match text.parse::<f64>() {
            Ok(number) if text.len() <= 15 && number.is_finite() => json!(number),
            _ => large_number(text, numbers),
        },
    }
}
