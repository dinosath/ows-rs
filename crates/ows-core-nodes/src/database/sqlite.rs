//! SQLite, on a database file inside the session's files folder.

use super::{Connection, Ran, Statement};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rusqlite::limits::Limit;
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{Batch, OpenFlags};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::time::Duration;

pub(super) struct Sqlite(rusqlite::Connection);

pub(super) fn connect(file: &Path, busy_timeout: Duration) -> Result<Sqlite, String> {
    // No `SQLITE_OPEN_URI`: the name is a path and nothing more.
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = rusqlite::Connection::open_with_flags(file, flags).map_err(message)?;
    connection.busy_timeout(busy_timeout).map_err(message)?;
    // ATTACH and VACUUM INTO name other files, which would leave the files folder.
    connection.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0);
    Ok(Sqlite(connection))
}

fn message(error: rusqlite::Error) -> String {
    error.to_string()
}

impl Connection for Sqlite {
    fn run(&mut self, statement: &Statement, _: bool) -> Result<Ran, String> {
        let mut ran = Ran::default();
        let mut batch = Batch::new(&self.0, &statement.sql);
        let mut count = 0;
        while let Some(mut prepared) = batch.next().map_err(message)? {
            count += 1;
            if count > 1 && !statement.params.is_empty() {
                return Err("query parameters need a query of one statement".to_owned());
            }
            bind(&mut prepared, &statement.params)?;
            let columns: Vec<String> = prepared
                .column_names()
                .into_iter()
                .map(str::to_owned)
                .collect();
            if columns.is_empty() {
                ran.affected += prepared.raw_execute().map_err(message)? as u64;
                continue;
            }
            ran.returned = true;
            let mut rows = prepared.raw_query();
            while let Some(row) = rows.next().map_err(message)? {
                let mut item = Map::new();
                for (index, column) in columns.iter().enumerate() {
                    item.insert(
                        column.clone(),
                        json_value(row.get_ref(index).map_err(message)?),
                    );
                }
                ran.rows.push(Value::Object(item));
            }
        }
        Ok(ran)
    }

    fn control(&mut self, sql: &str) -> Result<(), String> {
        self.0.execute_batch(sql).map_err(message)
    }
}

/// Binds `?`, `?1` and `$1` placeholders.
fn bind(prepared: &mut rusqlite::Statement<'_>, params: &[Value]) -> Result<(), String> {
    let count = prepared.parameter_count();
    if count != params.len() {
        return Err(format!(
            "the query has {count} parameters but {} values were given",
            params.len()
        ));
    }
    for index in 1..=count {
        // `$2` may come before `$1`, so a numbered name says which value it takes.
        let number = prepared
            .parameter_name(index)
            .and_then(|name| name.strip_prefix('$'))
            .and_then(|number| number.parse::<usize>().ok())
            .unwrap_or(index);
        let value = number
            .checked_sub(1)
            .and_then(|number| params.get(number))
            .ok_or_else(|| format!("there is no value for parameter ${number}"))?;
        prepared
            .raw_bind_parameter(index, sql_value(value))
            .map_err(message)?;
    }
    Ok(())
}

fn sql_value(value: &Value) -> Sql {
    match value {
        Value::Null => Sql::Null,
        Value::Bool(flag) => Sql::Integer(i64::from(*flag)),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => Sql::Integer(whole),
            // Too large for SQLite's integers: its column affinity decides what to make of it.
            None if number.is_u64() => Sql::Text(number.to_string()),
            None => number.as_f64().map_or(Sql::Null, Sql::Real),
        },
        Value::String(text) => Sql::Text(text.clone()),
        other => Sql::Text(other.to_string()),
    }
}

fn json_value(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => json!(number),
        ValueRef::Real(number) => json!(number),
        ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
        ValueRef::Blob(bytes) => json!(STANDARD.encode(bytes)),
    }
}
