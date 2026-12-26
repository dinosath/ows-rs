//! `core.database`: the database of the program running the workflow.
//!
//! The host opens and owns the connection, so a workflow needs no settings or password, the same
//! workflow works on SQLite and PostgreSQL, and what it writes can be part of a transaction the
//! host already holds. The operations are those of the other SQL nodes, and two more:
//! `createTable` and `transaction`, whose `statements` are written all together or not at all.

use super::{Dialect, Output, Ran, Scope, Statement, VARIABLES, execute_output, flag, plan};
use crate::HostFuture;
use crate::util::*;
use serde_json::{Value, json};

/// The SQL an application database speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppDialect {
    Postgres,
    Sqlite,
}

/// A statement for the host to run, with `$1`, `$2`... standing for `params`.
#[derive(Clone, Debug, PartialEq)]
pub struct AppStatement {
    pub sql: String,
    pub params: Vec<Value>,
}

/// The database a host lends to `core.database`.
pub trait AppDatabase: Send + Sync {
    fn dialect(&self) -> AppDialect;

    /// Runs the statements and returns the rows of each. When there are several, either all of
    /// them take effect or none does.
    fn run(&self, statements: Vec<AppStatement>)
    -> HostFuture<'_, Result<Vec<Vec<Value>>, String>>;
}

pub(crate) async fn run(
    with: &Value,
    input: &Value,
    database: &dyn AppDatabase,
) -> Result<Value, String> {
    let dialect = match database.dialect() {
        AppDialect::Postgres => Dialect::Postgres,
        AppDialect::Sqlite => Dialect::Sqlite,
    };
    let planned = statements(dialect, with, input)?;
    if planned.is_empty() {
        return Ok(json!([]));
    }
    let sent = planned
        .iter()
        .map(|(statement, _)| AppStatement {
            sql: statement.sql.clone(),
            params: statement.params.clone(),
        })
        .collect();
    let failed = |error: String| format!("Database: {error}");
    let answers = database.run(sent).await.map_err(failed)?;
    let mut items = Vec::new();
    for ((statement, required), rows) in planned.iter().zip(answers) {
        if *required && rows.is_empty() {
            return Err(failed("Record not found".to_owned()));
        }
        let start = statement.sql.trim_start().to_ascii_lowercase();
        let ran = Ran {
            returned: !rows.is_empty() || start.starts_with("select") || start.starts_with("with"),
            rows,
            ..Ran::default()
        };
        // The host has already kept the writes, so a missing row is not reported as a failure
        // here; `requireRows` asks for that.
        let kind = match statement.output {
            Output::Update => Output::Write,
            other => other,
        };
        items.extend(execute_output(dialect, kind, ran)?);
    }
    Ok(Value::Array(items))
}

/// The statements of the node, each with whether it must find a row.
fn statements(
    dialect: Dialect,
    with: &Value,
    input: &Value,
) -> Result<Vec<(Statement, bool)>, String> {
    if text_or(with, "operation", "select") != "transaction" {
        return planned(dialect, with, input);
    }
    let Some(parts) = with["statements"].as_array() else {
        return Err("Database: `statements` must be a list of operations".to_owned());
    };
    let mut all = Vec::new();
    for part in parts {
        // `items` gives a statement rows of its own; without it, it runs for the node's items.
        let items = match &part["items"] {
            Value::Null => input.clone(),
            items => Scope {
                item: input,
                input,
                variables: with[VARIABLES].as_object(),
            }
            .resolve(items)?,
        };
        let mut part = part.clone();
        part[VARIABLES] = with[VARIABLES].clone();
        all.extend(planned(dialect, &part, &items)?);
    }
    Ok(all)
}

fn planned(
    dialect: Dialect,
    with: &Value,
    input: &Value,
) -> Result<Vec<(Statement, bool)>, String> {
    let required = flag(with, "requireRows");
    Ok(plan(dialect, with, input)?
        .into_iter()
        .map(|statement| (statement, required))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorded(Mutex<Vec<Vec<AppStatement>>>);

    impl AppDatabase for Recorded {
        fn dialect(&self) -> AppDialect {
            AppDialect::Sqlite
        }

        fn run(
            &self,
            statements: Vec<AppStatement>,
        ) -> HostFuture<'_, Result<Vec<Vec<Value>>, String>> {
            let answers = vec![Vec::new(); statements.len()];
            self.0.lock().unwrap().push(statements);
            Box::pin(async move { Ok(answers) })
        }
    }

    #[test]
    fn a_transaction_is_handed_to_the_host_in_one_call() {
        let host = Recorded::default();
        let with = json!({ "operation": "transaction", "statements": [
            { "operation": "upsert", "table": "a", "columnsToMatchOn": ["id"],
              "keepColumns": ["kept"], "greatestColumns": ["last"] },
            { "operation": "insert", "table": "b", "items": "${ .children }" },
        ] });
        let input = json!({ "id": 1, "kept": 2, "last": 3, "children": [{ "n": 1 }, { "n": 2 }] });
        futures_executor::block_on(run(&with, &input, &host)).unwrap();

        let calls = host.0.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].len(), 3);
        let upsert = &calls[0][0].sql;
        assert!(upsert.contains("ON CONFLICT (`id`)"), "{upsert}");
        assert!(!upsert.contains("`kept` = excluded"), "{upsert}");
        assert!(upsert.contains("`last` = CASE WHEN"), "{upsert}");
    }

    #[test]
    fn a_row_that_is_required_but_missing_is_an_error() {
        let with = json!({ "operation": "select", "table": "a", "requireRows": true });
        let error = futures_executor::block_on(run(&with, &json!({}), &Recorded::default()));
        assert_eq!(error, Err("Database: Record not found".to_owned()));
    }
}
