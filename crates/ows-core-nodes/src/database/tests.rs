//! SQLite always runs. PostgreSQL and MySQL run when `OWS_TEST_POSTGRES` or `OWS_TEST_MYSQL`
//! holds the connection settings as JSON, such as
//! `{"host":"127.0.0.1","port":5432,"user":"postgres","password":"ows","database":"ows"}`.

use super::*;
use crate::open_session;
use futures_executor::block_on;

/// Runs the node with `settings` added to the `connection`.
fn node(
    session: &Session,
    name: &str,
    connection: &Value,
    settings: Value,
    input: &Value,
) -> Result<Value, String> {
    let mut with = connection.clone();
    for (key, value) in settings.as_object().unwrap() {
        with[key.as_str()] = value.clone();
    }
    block_on(run(name, &with, input, session))
}

/// The same scenario for every database. `key` is how it declares a numbered primary key.
fn scenario(name: &str, connection: &Value, session: &Session, key: &str) {
    let mysql = name == "core.mysql";
    let mssql = name == "core.microsoftSql";
    let ok = |settings: Value, input: Value| {
        node(session, name, connection, settings.clone(), &input)
            .unwrap_or_else(|error| panic!("{name} {settings}: {error}"))
    };
    let fails = |settings: Value, input: Value| {
        node(session, name, connection, settings, &input).expect_err(name)
    };
    let query = |sql: &str| {
        ok(
            json!({"operation": "executeQuery", "query": sql}),
            json!({}),
        )
    };
    let names = || {
        let rows = ok(
            json!({"operation": "select", "table": "ows people", "sort": [{"column": "id"}]}),
            json!({}),
        );
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap_or("-").to_owned())
            .collect::<Vec<_>>()
            .join(",")
    };
    let table = if mysql {
        "`ows people`"
    } else if mssql {
        "[ows people]"
    } else {
        "\"ows people\""
    };
    query(&format!("DROP TABLE IF EXISTS {table}"));
    query(&format!(
        "CREATE TABLE {table} (id {key}, name VARCHAR(100) UNIQUE, age INTEGER)"
    ));

    // Auto-mapped inserts, one per item, with text that would break out of naive quoting.
    let awkward = "O'Hara \\'; DROP TABLE x; --";
    let inserted = ok(
        json!({"operation": "insert", "table": "ows people"}),
        json!([{"name": "Ada", "age": 36}, {"name": "Bo", "age": 17}, {"name": awkward, "age": null}]),
    );
    assert_eq!(inserted.as_array().unwrap().len(), 3);
    if mysql {
        assert_eq!(inserted[0]["affectedRows"], 1);
    } else {
        assert_eq!(inserted[0]["name"], "Ada");
    }
    assert_eq!(names(), format!("Ada,Bo,{awkward}"));

    // Conditions, chosen columns, sorting, and a limit.
    let adults = ok(
        json!({
            "operation": "select", "table": "ows people", "outputColumns": ["name"],
            "where": [{"column": "age", "condition": ">=", "value": "18"}]
        }),
        json!({}),
    );
    assert_eq!(adults, json!([{"name": "Ada"}]));
    let either = ok(
        json!({
            "operation": "select", "table": "ows people", "combineConditions": "OR", "limit": 1,
            "where": [
                {"column": "name", "condition": "LIKE", "value": "B%"},
                {"column": "age", "condition": "IS NULL"}
            ],
            "sort": [{"column": "id", "direction": "DESC"}]
        }),
        json!({}),
    );
    assert_eq!(either[0]["name"], awkward);
    // A condition per item.
    let each = ok(
        json!({
            "operation": "select", "table": "ows people", "outputColumns": ["age"],
            "where": [{"column": "name", "value": "${ .who }"}]
        }),
        json!([{"who": "Bo"}, {"who": "Ada"}]),
    );
    assert_eq!(each, json!([{"age": 17}, {"age": 36}]));

    // Parameters, numbered as n8n writes them.
    let found = ok(
        json!({
            "operation": "executeQuery",
            "query": format!("SELECT name FROM {table} WHERE age > $2 AND name <> $1"),
            "queryReplacement": "${ .skip }, 10"
        }),
        json!({"skip": "Ada"}),
    );
    assert_eq!(found, json!([{"name": "Bo"}]));
    assert_eq!(
        query(&format!("SELECT name FROM {table} WHERE age > 99")),
        json!([])
    );
    assert_eq!(
        query(&format!("UPDATE {table} SET age = age"))[0]["success"],
        true
    );

    // Update and upsert.
    ok(
        json!({"operation": "update", "table": "ows people", "columnsToMatchOn": ["name"]}),
        json!({"name": "Bo", "age": 18}),
    );
    let upsert = json!({
        "operation": "upsert", "table": "ows people", "columnsToMatchOn": "name",
        "dataMode": "defineBelow", "valuesToSend": {"name": "${ .who }", "age": "${ .years }"}
    });
    ok(
        upsert,
        json!([{"who": "Cy", "years": 52}, {"who": "Ada", "years": 37}]),
    );
    let ages = query(&format!(
        "SELECT age FROM {table} WHERE age IS NOT NULL ORDER BY age"
    ));
    assert_eq!(ages, json!([{"age": 18}, {"age": 37}, {"age": 52}]));
    if !mysql {
        let error = fails(
            json!({"operation": "update", "table": "ows people", "columnsToMatchOn": ["name"]}),
            json!({"name": "Nobody", "age": 1}),
        );
        assert!(error.contains("does not exist"), "{error}");
    }
    // Microsoft SQL has no such clause.
    if !mssql {
        ok(
            json!({"operation": "insert", "table": "ows people", "skipOnConflict": true}),
            json!({"name": "Ada", "age": 1}),
        );
    }

    // Several rows are written together or not at all, unless each is on its own.
    let clashing = json!([{"name": "Di"}, {"name": "Ada"}, {"name": "Ed"}]);
    let insert = |batching: &str, carry_on: bool| {
        json!({
            "operation": "insert", "table": "ows people",
            "queryBatching": batching, "continueOnFail": carry_on
        })
    };
    fails(insert("single", false), clashing.clone());
    fails(insert("transaction", false), clashing.clone());
    assert_eq!(
        ok(insert("transaction", true), clashing.clone())
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!names().contains("Di"), "{}", names());
    let carried = ok(insert("independently", true), clashing);
    assert!(carried[1]["error"].is_string(), "{carried}");
    assert!(names().ends_with("Di,Ed"), "{}", names());

    // The same writes as n8n's column mapping and older value lists describe them.
    ok(
        json!({
            "operation": "upsert", "table": "ows people",
            "columns": {
                "mappingMode": "defineBelow", "matchingColumns": ["name"],
                "value": {"name": "={{ $json.who }}", "age": "={{ $json.years }}"}
            }
        }),
        json!({"who": "Fi", "years": 8}),
    );
    ok(
        json!({
            "operation": "update", "table": "ows people", "dataMode": "defineBelow",
            "columnToMatchOn": "name", "valueToMatchOn": "Fi",
            "valuesToSend": {"values": [{"column": "age", "value": "9"}]}
        }),
        json!({}),
    );
    // Start After pages by a column, within the other conditions.
    let page = |after: Value| {
        ok(
            json!({
                "operation": "select", "table": "ows people", "outputColumns": ["name"], "limit": 2,
                "where": [{"column": "name", "value": "Fi"}, {"column": "name", "value": "Ed"}],
                "combineConditions": "OR",
                "startAfter": {"values": {"column": "name", "value": after}}
            }),
            json!({}),
        )
    };
    assert_eq!(page(json!("")), json!([{"name": "Ed"}, {"name": "Fi"}]));
    assert_eq!(page(json!("Ed")), json!([{"name": "Fi"}]));
    // Names and values as parameters, in a query that is itself an expression.
    let named = ok(
        json!({
            "operation": "executeQuery",
            "query": "=SELECT $2:name FROM $1:name WHERE age = {{ $json.age }} AND name = $3",
            "queryReplacement": ["ows people", "name", "Fi"]
        }),
        json!({"age": 9}),
    );
    assert_eq!(named, json!([{"name": "Fi"}]));
    // What there is in the database.
    let tables = ok(json!({"operation": "listTables"}), json!({}));
    assert!(
        tables
            .as_array()
            .unwrap()
            .iter()
            .any(|table| table["table_name"] == "ows people"),
        "{tables}"
    );
    let columns = ok(
        json!({"operation": "listColumns", "table": "ows people"}),
        json!({}),
    );
    let named: Vec<&str> = columns
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|column| column["column_name"].as_str())
        .collect();
    assert_eq!(named, ["id", "name", "age"]);
    let schemas = ok(json!({"operation": "listSchemas"}), json!({}));
    assert!(schemas[0]["schema_name"].is_string(), "{schemas}");
    let count = query(&format!("SELECT COUNT(*) AS n FROM {table} WHERE age = 9"));
    let expected = if name == "core.postgres" {
        json!("1")
    } else {
        json!(1)
    };
    assert_eq!(count[0]["n"], expected);

    // A bulk insert, with text that is awkward in its tab separated form.
    if mysql || name == "core.postgres" {
        let odd = "tab\there\nline \\N \\ end";
        let loaded = node(
            session,
            name,
            connection,
            json!({
                "operation": "insert", "table": "ows people",
                "useCopy": true, "useLoadData": true
            }),
            &json!([{"name": odd, "age": 3}, {"name": null, "age": 4}, {"name": "Gus"}]),
        );
        match loaded {
            Ok(loaded) => {
                assert_eq!(loaded, json!([{"rows": 2}, {"rows": 1}]));
                let rows = query(&format!(
                    "SELECT name FROM {table} WHERE age IN (3, 4) ORDER BY age"
                ));
                assert_eq!(rows, json!([{"name": odd}, {"name": null}]));
            }
            // MySQL servers refuse it unless `local_infile` is on.
            Err(error) => assert!(mysql && error.contains("disabled"), "{error}"),
        }
    }

    // Delete, truncate and drop.
    ok(
        json!({
            "operation": "deleteTable", "table": "ows people", "deleteCommand": "delete",
            "where": [{"column": "name", "value": "Di"}]
        }),
        json!({}),
    );
    assert!(!names().contains("Di"));
    let error = fails(
        json!({
            "operation": "deleteTable", "table": "ows people", "deleteCommand": "delete",
            "where": [{"column": "", "value": "Ed"}]
        }),
        json!({}),
    );
    assert!(error.contains("no column"), "{error}");
    // A misspelt column is an error, never a condition that matches everything.
    fails(
        json!({
            "operation": "deleteTable", "table": "ows people", "deleteCommand": "delete",
            "where": [{"column": "nmae", "condition": "IS NOT NULL"}]
        }),
        json!({}),
    );
    assert!(names().contains("Ed"));
    ok(
        json!({"operation": "deleteTable", "table": "ows people"}),
        json!({}),
    );
    assert_eq!(names(), "");
    ok(
        json!({"operation": "deleteTable", "table": "ows people", "deleteCommand": "drop"}),
        json!({}),
    );
    fails(
        json!({"operation": "select", "table": "ows people"}),
        json!({}),
    );
}

fn files() -> (Session, std::path::PathBuf) {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let folder =
        std::env::temp_dir().join(format!("ows-core-nodes-db-{}-{next}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    (open_session().with_files_in(folder.clone()), folder)
}

#[test]
fn sqlite() {
    let (session, folder) = files();
    scenario(
        "core.sqlite",
        &json!({"database": "people.db"}),
        &session,
        "INTEGER PRIMARY KEY",
    );
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn sqlite_stays_in_the_files_folder() {
    let (session, folder) = files();
    let run = |database: &str, sql: &str| {
        node(
            &session,
            "core.sqlite",
            &json!({"database": database}),
            json!({"operation": "executeQuery", "query": sql}),
            &json!({}),
        )
    };
    assert!(run("../out.db", "SELECT 1").is_err());
    assert!(run("/tmp/out.db", "SELECT 1").is_err());
    assert!(run("a.db", "ATTACH DATABASE '/tmp/ows-escape.db' AS other").is_err());
    assert!(run("a.db", "VACUUM INTO '/tmp/ows-escape.db'").is_err());
    assert_eq!(
        run("a.db", "SELECT 1 AS n; SELECT 2 AS n"),
        Ok(json!([{"n": 1}, {"n": 2}]))
    );
    let memory = node(
        &open_session(),
        "core.sqlite",
        &json!({}),
        json!({"operation": "executeQuery", "query": "SELECT 1"}),
        &json!({}),
    );
    assert!(memory.unwrap_err().contains("files folder"));
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn a_query_written_as_n8n_writes_it() {
    let (session, folder) = files();
    let run =
        |settings: Value, input: Value| node(&session, "core.sqlite", &json!({}), settings, &input);
    let query = |sql: &str, parameters: &str, input: Value| {
        run(
            json!({
                "operation": "executeQuery",
                "query": sql,
                "options": {"queryReplacement": parameters}
            }),
            input,
        )
    };
    run(
        json!({"operation": "executeQuery", "query":
            "CREATE TABLE users (email TEXT, age INTEGER); \
             INSERT INTO users VALUES ('a@x.org', 30), ('b@x.org', 40)"}),
        json!({}),
    )
    .unwrap();
    let by_email = "SELECT * FROM users WHERE email = $1";
    assert_eq!(
        query(by_email, "={{ $json.email }}", json!({"email": "b@x.org"})),
        Ok(json!([{"email": "b@x.org", "age": 40}]))
    );
    // Once for each item.
    assert_eq!(
        query(
            by_email,
            "={{ $json.email }}",
            json!([{"email": "a@x.org"}, {"email": "b@x.org"}])
        )
        .unwrap()
        .as_array()
        .map(Vec::len),
        Some(2)
    );
    // Several values, text around an expression, a comma inside one, and a number kept a number.
    assert_eq!(
        query(
            "SELECT $1 AS a, $2 AS b, typeof($3) AS c",
            "={{ $json.name }}@x.org, {{ [$json.name, 1] | length }}, {{ $json.age }}",
            json!({"name": "a", "age": 30}),
        ),
        Ok(json!([{"a": "a@x.org", "b": 2, "c": "integer"}]))
    );
    assert!(query(by_email, "={{ $json.email", json!({})).is_err());
    // The other options nest the same way.
    let chosen = run(
        json!({"operation": "select", "table": "users", "options": {"outputColumns": ["age"]}}),
        json!({}),
    );
    assert_eq!(chosen, Ok(json!([{"age": 30}, {"age": 40}])));
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn n8n_shapes_are_read_or_refused_never_passed_over() {
    let with = |settings: Value| {
        let mut with = json!({"operation": "deleteTable", "deleteCommand": "delete", "table": "t"});
        for (key, value) in settings.as_object().unwrap() {
            with[key.as_str()] = value.clone();
        }
        plan(Dialect::Postgres, &with, &json!({}))
    };
    let sql = |settings: Value| with(settings).unwrap().remove(0).sql;
    assert_eq!(
        sql(json!({
            "schema": {"__rl": true, "mode": "list", "value": "app"},
            "table": {"__rl": true, "mode": "name", "value": "users"},
            "where": {"values": [{"column": "id", "value": "1"}]}
        })),
        "DELETE FROM \"app\".\"users\" WHERE \"id\" = $1"
    );
    for wrong in [
        json!({"where": {"column": "id", "value": "1"}}),
        json!({"where": "id = 1"}),
        json!({"table": {"mode": "list"}}),
        json!({"schema": ["app"]}),
        json!({"operation": "insert", "columns": "name"}),
        json!({"operation": "insert", "columns": {"mappingMode": "defineBelow"}}),
    ] {
        assert!(with(wrong.clone()).is_err(), "{wrong}");
    }
}

#[test]
fn an_empty_list_runs_nothing() {
    let with = json!({"operation": "insert", "table": "t"});
    assert_eq!(plan(Dialect::Postgres, &with, &json!([])).unwrap(), []);
    assert_eq!(
        plan(Dialect::Postgres, &with, &Value::Null).unwrap().len(),
        1
    );
}

#[test]
fn names_cannot_end_early() {
    assert_eq!(Dialect::Postgres.quote("a\"b").unwrap(), "\"a\"\"b\"");
    assert_eq!(Dialect::MySql.quote("a`b").unwrap(), "`a``b`");
    assert!(Dialect::Sqlite.quote("").is_err());
}

/// The connection settings in the environment variable `name`, when a server is there to test.
fn server(name: &str) -> Option<Value> {
    let settings = std::env::var(name).ok()?;
    Some(serde_json::from_str(&settings).unwrap_or_else(|error| panic!("{name}: {error}")))
}

#[test]
fn postgres() {
    let Some(connection) = server("OWS_TEST_POSTGRES") else {
        return;
    };
    let session = open_session();
    scenario("core.postgres", &connection, &session, "SERIAL PRIMARY KEY");
    // Every type reads back as a fitting JSON value, with and without parameters.
    let sql = "SELECT true AS flag, 7 AS small, 9007199254740993 AS big, 1.50::numeric AS exact, \
               2.5::float8 AS float, 'NaN'::float8 AS nan, '{\"a\": [1]}'::jsonb AS document, \
               ARRAY['x,y', NULL] AS texts, ARRAY[[1,2],[3,4]] AS grid, \
               DATE '2026-01-31' AS day, NULL AS nothing";
    let expected = json!([{
        "flag": true, "small": 7, "big": "9007199254740993", "exact": "1.50", "float": 2.5,
        "nan": "NaN", "document": {"a": [1]}, "texts": ["x,y", null], "grid": [[1, 2], [3, 4]],
        "day": "2026-01-31", "nothing": null
    }]);
    let run = |settings: Value| {
        node(&session, "core.postgres", &connection, settings, &json!({})).unwrap()
    };
    assert_eq!(
        run(json!({"operation": "executeQuery", "query": sql})),
        expected
    );
    let numbers = run(json!({
        "operation": "executeQuery", "largeNumbersOutput": "numbers",
        "query": "SELECT $1::int8 AS big, $2::text[] AS texts, $3::jsonb AS document, $4::bool AS flag",
        "queryReplacement": [5, ["a\"b", "c\\d"], {"k": "v'"}, false],
        "queryBatching": "transaction"
    }));
    assert_eq!(
        numbers,
        json!([{"big": 5, "texts": ["a\"b", "c\\d"], "document": {"k": "v'"}, "flag": false}])
    );
    // The connection is kept for the next task, without what this one left on it.
    let ask = |sql: &str| run(json!({"operation": "executeQuery", "query": sql}))[0].clone();
    let backend = "SELECT pg_backend_pid() AS id";
    let first = ask(backend);
    ask("SET application_name = 'left behind'; SELECT 1 AS n");
    assert_eq!(ask("SHOW application_name")["application_name"], "");
    assert_eq!(ask(backend), first);
    // A custom certificate authority and a client certificate, then ignoring who the server is.
    if let Some(tls) = server("OWS_TEST_POSTGRES_TLS") {
        let encrypted = |settings: &Value| {
            node(
                &open_session(),
                "core.postgres",
                settings,
                json!({"operation": "executeQuery", "query":
                    "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()"}),
                &json!({}),
            )
        };
        assert_eq!(encrypted(&tls), Ok(json!([{"ssl": true}])));
        let mut untrusted = tls.clone();
        untrusted["caCertificate"] = Value::Null;
        assert!(encrypted(&untrusted).is_err());
        untrusted["allowUnauthorizedCerts"] = json!(true);
        assert_eq!(encrypted(&untrusted), Ok(json!([{"ssl": true}])));
    }
    // The trigger hears of rows written, and removes what it made.
    ask("DROP TABLE IF EXISTS watched; CREATE TABLE watched (id INTEGER)");
    for settings in [
        json!({"triggerMode": "createTrigger", "tableName": "watched", "firesOn": "INSERT"}),
        json!({"triggerMode": "listenTrigger", "channelName": "Ows_News"}),
    ] {
        let mut with = connection.clone();
        for (key, value) in settings.as_object().unwrap() {
            with[key.as_str()] = value.clone();
        }
        let listen_only = settings["channelName"].is_string();
        let mut trigger = Trigger::start(&with, &session).unwrap();
        ask(if listen_only {
            "NOTIFY ows_news, 'plain words'"
        } else {
            "INSERT INTO watched VALUES (7)"
        });
        let expected = if listen_only {
            json!("plain words")
        } else {
            json!({"id": 7})
        };
        assert_eq!(block_on(trigger.next()), Some(Ok(expected)));
        drop(trigger);
    }
    let left = ask("SELECT count(*) AS n FROM pg_trigger WHERE tgrelid = 'watched'::regclass");
    assert_eq!(left["n"], "0");
    // Through SSH, signing in with a password and with a key.
    if let Some(tunnels) = server("OWS_TEST_SSH") {
        for tunnel in tunnels.as_array().unwrap() {
            let mut through = connection.clone();
            for (key, value) in tunnel.as_object().unwrap() {
                through[key.as_str()] = value.clone();
            }
            let session = open_session();
            for _ in 0..2 {
                let answer = node(
                    &session,
                    "core.postgres",
                    &through,
                    json!({"operation": "executeQuery", "query": "SELECT 1 AS n"}),
                    &json!({}),
                );
                assert_eq!(answer, Ok(json!([{"n": 1}])));
            }
            through["sshHostFingerprint"] = json!("SHA256:not-the-servers");
            let refused = node(
                &open_session(),
                "core.postgres",
                &through,
                json!({"operation": "executeQuery", "query": "SELECT 1"}),
                &json!({}),
            );
            assert!(refused.unwrap_err().contains("SSH tunnel"));
        }
    }

    // Parameters never let one query become two.
    let error = node(
        &session,
        "core.postgres",
        &connection,
        json!({"operation": "executeQuery", "query": "SELECT $1; SELECT 2", "queryReplacement": [1]}),
        &json!({}),
    )
    .unwrap_err();
    assert!(error.contains("multiple commands"), "{error}");
}

#[test]
fn mysql() {
    let Some(connection) = server("OWS_TEST_MYSQL") else {
        return;
    };
    let session = open_session();
    scenario(
        "core.mysql",
        &connection,
        &session,
        "INTEGER PRIMARY KEY AUTO_INCREMENT",
    );
    // The connection is kept for the next task.
    let id = || {
        node(
            &session,
            "core.mysql",
            &connection,
            json!({"operation": "executeQuery", "query": "SELECT CONNECTION_ID() AS id"}),
            &json!({}),
        )
        .unwrap()
    };
    assert_eq!(id(), id());
    if let Some(tls) = server("OWS_TEST_MYSQL_TLS") {
        let cipher = |settings: &Value| {
            node(
                &open_session(),
                "core.mysql",
                settings,
                json!({"operation": "executeQuery", "query": "SHOW SESSION STATUS LIKE 'Ssl_cipher'"}),
                &json!({}),
            )
        };
        let rows = cipher(&tls).unwrap();
        assert!(!rows[0]["Value"].as_str().unwrap().is_empty(), "{rows}");
    }
    // A query that asks for a file of this machine is given nothing.
    let file = std::env::temp_dir().join(format!("ows-infile-{}", std::process::id()));
    std::fs::write(&file, "secret\n").unwrap();
    let ask = |sql: String| {
        node(
            &session,
            "core.mysql",
            &connection,
            json!({"operation": "executeQuery", "query": sql}),
            &json!({}),
        )
    };
    ask("CREATE TABLE IF NOT EXISTS ows_infile (line TEXT)".to_owned()).unwrap();
    ask("TRUNCATE TABLE ows_infile".to_owned()).unwrap();
    let _ = ask(format!(
        "LOAD DATA LOCAL INFILE '{}' INTO TABLE ows_infile",
        file.display()
    ));
    assert_eq!(ask("SELECT line FROM ows_infile".to_owned()), Ok(json!([])));
    ask("DROP TABLE ows_infile".to_owned()).unwrap();
    std::fs::remove_file(file).unwrap();
    let sql = "SELECT CAST(9007199254740993 AS SIGNED) AS big, 1.50 AS exact, \
               CAST(2.5 AS DOUBLE) AS `float`, DATE '2026-01-31' AS day, \
               TIMESTAMP '2026-01-31 10:20:30' AS at, UNHEX('00FF') AS bytes, \
               JSON_OBJECT('a', 1) AS document, NULL AS nothing";
    let run = |query: String, parameters: Value| {
        node(
            &session,
            "core.mysql",
            &connection,
            json!({"operation": "executeQuery", "query": query, "queryReplacement": parameters}),
            &json!({}),
        )
        .unwrap()
    };
    let expected = json!([{
        "big": "9007199254740993", "exact": "1.50", "float": 2.5, "day": "2026-01-31",
        "at": "2026-01-31 10:20:30", "bytes": "AP8=", "document": {"a": 1}, "nothing": null
    }]);
    // MariaDB's JSON type is a text column, so there the document stays a text.
    let check = |mut rows: Value| {
        if let Some(text) = rows[0]["document"].as_str() {
            rows[0]["document"] = serde_json::from_str(text).unwrap();
        }
        assert_eq!(rows, expected);
    };
    // The text protocol, then the binary one.
    check(run(sql.to_owned(), json!([])));
    check(run(format!("{sql} WHERE 1 = $1"), json!([1])));
}

#[test]
fn microsoft_sql() {
    let Some(connection) = server("OWS_TEST_MSSQL") else {
        return;
    };
    let session = open_session();
    scenario(
        "core.microsoftSql",
        &connection,
        &session,
        "INT IDENTITY(1,1) PRIMARY KEY",
    );
    let run = |settings: Value| {
        node(
            &session,
            "core.microsoftSql",
            &connection,
            settings,
            &json!({}),
        )
    };
    let query = |sql: &str| run(json!({"operation": "executeQuery", "query": sql}));
    let sql = "SELECT CAST(1 AS bit) AS flag, CAST(7 AS tinyint) AS small, \
               CAST(9007199254740993 AS bigint) AS big, CAST(1.50 AS decimal(5,2)) AS exact, \
               CAST(2.5 AS float) AS float, N'Ω' AS text, CAST('2026-01-31' AS date) AS day, \
               CAST('2026-01-31 10:20:30' AS datetime2) AS moment, \
               CAST(0x00ff AS varbinary(2)) AS bytes, CAST(NULL AS int) AS nothing";
    assert_eq!(
        query(sql).unwrap(),
        json!([{
            "flag": true, "small": 7, "big": "9007199254740993", "exact": "1.50", "float": 2.5,
            "text": "Ω", "day": "2026-01-31", "moment": "2026-01-31 10:20:30", "bytes": "AP8=",
            "nothing": null
        }])
    );
    // The connection is kept for the next task.
    query(
        "CREATE OR ALTER VIEW ows_session AS SELECT CONVERT(varchar(40), connection_id) AS id \
         FROM sys.dm_exec_connections WHERE session_id = @@SPID",
    )
    .unwrap();
    let session_id = || run(json!({"operation": "select", "table": "ows_session"})).unwrap();
    let first = session_id();
    assert_eq!(session_id(), first);
    // A query may set options or change databases, so its connection is not kept.
    query("SET LANGUAGE French").unwrap();
    assert_eq!(
        query("SELECT @@LANGUAGE AS language").unwrap(),
        json!([{"language": "us_english"}])
    );
    // Through SSH.
    if let Some(tunnels) = server("OWS_TEST_SSH") {
        for tunnel in tunnels.as_array().unwrap() {
            let mut through = connection.clone();
            for (key, value) in tunnel.as_object().unwrap() {
                through[key.as_str()] = value.clone();
            }
            let answer = node(
                &session,
                "core.microsoftSql",
                &through,
                json!({"operation": "select", "table": "ows_session"}),
                &json!({}),
            )
            .unwrap();
            assert!(answer[0]["id"].is_string(), "{answer}");
        }
    }
    // What a failed statement left behind does not reach the next task.
    let error = query("BEGIN TRANSACTION; SELECT 1 / 0").unwrap_err();
    assert!(error.contains("Divide by zero"), "{error}");
    assert_eq!(query("SELECT @@TRANCOUNT AS n").unwrap(), json!([{"n": 0}]));
    let error = query("SELECT 1\nSELEC 2").unwrap_err();
    assert!(error.starts_with("Microsoft SQL: "), "{error}");
}

#[test]
fn microsoft_sql_and_oracle_statements() {
    let sql = |dialect: Dialect, settings: Value| {
        let item = json!({"id": 1, "name": "Ada", "extra": true});
        let settings = if dialect == Dialect::MsSql {
            mssql_shapes(settings)
        } else {
            settings
        };
        let statement = plan(dialect, &settings, &item).unwrap().remove(0);
        (statement.sql, statement.params)
    };
    assert_eq!(
        sql(
            Dialect::MsSql,
            json!({"operation": "select", "table": "a]b", "schema": "dbo", "limit": 5})
        )
        .0,
        "SELECT TOP (5) * FROM [dbo].[a]]b]"
    );
    assert_eq!(
        sql(
            Dialect::MsSql,
            json!({"operation": "insert", "table": "t", "columns": "name"})
        ),
        (
            "INSERT INTO [t] ([name]) OUTPUT INSERTED.* VALUES (@P1)".to_owned(),
            vec![json!("Ada")]
        )
    );
    assert_eq!(
        sql(
            Dialect::MsSql,
            json!({"operation": "update", "table": "t", "columns": "name", "updateKey": "id"})
        ),
        (
            "UPDATE [t] SET [name] = @P1 OUTPUT INSERTED.* WHERE [id] = @P2".to_owned(),
            vec![json!("Ada"), json!(1)]
        )
    );
    assert_eq!(
        sql(Dialect::MsSql, json!({"operation": "delete", "table": "t"})).0,
        "DELETE FROM [t] WHERE [id] = @P1"
    );
    let upsert = json!({
        "operation": "upsert", "table": "t", "columnsToMatchOn": "id",
        "dataMode": "defineBelow", "valuesToSend": {"id": 1, "name": "Ada"}
    });
    assert_eq!(
        sql(Dialect::Oracle, upsert).0,
        "MERGE INTO \"t\" target USING (SELECT :1 AS \"id\", :2 AS \"name\" FROM DUAL) source \
         ON (target.\"id\" = source.\"id\") WHEN MATCHED THEN UPDATE SET target.\"name\" = \
         source.\"name\" WHEN NOT MATCHED THEN INSERT (\"id\", \"name\") VALUES (source.\"id\", \
         source.\"name\")"
    );
    assert_eq!(
        sql(
            Dialect::Oracle,
            json!({"operation": "execute", "query": "SELECT $1, $2, $1 FROM $3:name",
                   "queryReplacement": [1, 2, "t"]})
        ),
        (
            "SELECT :1, :2, :3 FROM \"t\"".to_owned(),
            vec![json!(1), json!(2), json!(1)]
        )
    );
}

#[test]
fn credentials_are_kept_apart_from_the_node() {
    let (session, folder) = files();
    let run = |credentials: Value| {
        node(
            &session,
            "core.sqlite",
            &json!({ "credentials": credentials }),
            json!({"operation": "executeQuery", "query": "SELECT 1 AS n"}),
            &json!({}),
        )
    };
    assert_eq!(run(json!({"database": "a.db"})), Ok(json!([{"n": 1}])));
    assert_eq!(run(json!(r#"{"database": "b.db"}"#)), Ok(json!([{"n": 1}])));
    assert!(folder.join("a.db").exists() && folder.join("b.db").exists());
    let error = run(json!("password=hunter2")).unwrap_err();
    assert!(!error.contains("hunter2"), "{error}");
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn redis() {
    let Some(connection) = server("OWS_TEST_REDIS") else {
        return;
    };
    let session = open_session();
    let run = |settings: Value, input: Value| {
        node(&session, "core.redis", &connection, settings, &input)
            .unwrap_or_else(|error| panic!("{error}"))
    };
    let set = |key: &str, value: Value| {
        run(
            json!({"operation": "set", "key": key, "value": value}),
            json!({}),
        )
    };
    let get = |key: &str| {
        run(json!({"operation": "get", "key": key}), json!({}))[0]["propertyName"].clone()
    };
    set("ows:text", json!("hello"));
    // The connection is kept: the server has seen no new one since.
    let received =
        || run(json!({"operation": "info"}), json!({}))[0]["total_connections_received"].clone();
    let before = received();
    set("ows:text", json!("hello"));
    assert_eq!(received(), before);
    set("ows:hash", json!({"a": "1", "b": 2}));
    set("ows:list", json!(["x", "y"]));
    set("ows:list", json!(["x", "y"]));
    assert_eq!(get("ows:text"), "hello");
    assert_eq!(get("ows:hash"), json!({"a": "1", "b": "2"}));
    assert_eq!(get("ows:list"), json!(["x", "y"]));
    assert_eq!(get("ows:nothing"), Value::Null);
    // Per item, with expressions, and the item passed on by what only writes.
    let passed = run(
        json!({"operation": "set", "key": "=ows:{{ $json.id }}", "value": "={{ $json.id }}"}),
        json!([{"id": "a"}, {"id": "b"}]),
    );
    assert_eq!(passed, json!([{"id": "a"}, {"id": "b"}]));
    let nested = run(
        json!({"operation": "get", "key": "ows:a", "propertyName": "found.value"}),
        json!({}),
    );
    assert_eq!(nested, json!([{"found": {"value": "a"}}]));
    run(
        json!({"operation": "delete", "key": "ows:count"}),
        json!({}),
    );
    let count = json!({"operation": "incr", "key": "ows:count", "expire": true, "ttl": 60});
    run(count.clone(), json!({}));
    assert_eq!(run(count, json!({})), json!([{"ows:count": 2}]));
    run(
        json!({"operation": "delete", "key": "ows:queue"}),
        json!({}),
    );
    for data in ["{\"n\": 1}", "two"] {
        run(
            json!({"operation": "push", "list": "ows:queue", "messageData": data, "tail": true}),
            json!({}),
        );
    }
    assert_eq!(
        run(json!({"operation": "llen", "list": "ows:queue"}), json!({})),
        json!([{"ows:queue": 2}])
    );
    assert_eq!(
        run(json!({"operation": "pop", "list": "ows:queue"}), json!({})),
        json!([{"propertyName": {"n": 1}}])
    );
    run(
        json!({"operation": "publish", "channel": "ows", "messageData": "hi"}),
        json!({}),
    );
    let keys = run(
        json!({"operation": "keys", "keyPattern": "ows:te*"}),
        json!({}),
    );
    assert_eq!(keys, json!([{"ows:text": "hello"}]));
    assert!(run(json!({"operation": "info"}), json!({}))[0]["redis_version"].is_string());
}

#[test]
fn mongodb() {
    let Some(connection) = server("OWS_TEST_MONGO") else {
        return;
    };
    let session = open_session();
    let attempt = |settings: Value, input: Value| {
        let mut settings = settings;
        settings["collection"] = json!("people");
        node(&session, "core.mongodb", &connection, settings, &input)
    };
    let run = |settings: Value, input: Value| {
        attempt(settings, input).unwrap_or_else(|error| panic!("{error}"))
    };
    let find = |query: &str| {
        run(
            json!({"operation": "find", "query": query, "options":
                {"sort": "{\"name\": 1}", "projection": "{\"_id\": 0}"}}),
            json!({}),
        )
    };
    run(json!({"operation": "delete", "query": "{}"}), json!({}));
    let inserted = run(
        json!({"operation": "insert", "fields": "name,age"}),
        json!([{"name": "Ada", "age": 36}, {"name": "Bo", "age": 17}]),
    );
    let id = inserted[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 24);
    assert_eq!(
        find("{\"age\": {\"$gt\": 18}}"),
        json!([{"name": "Ada", "age": 36}])
    );
    let by_id = run(
        json!({"operation": "find", "query": "={ \"_id\": \"{{ $json.id }}\" }"}),
        json!({"id": id}),
    );
    assert_eq!(by_id[0]["_id"], json!(id));
    run(
        json!({"operation": "update", "updateKey": "name", "fields": "age"}),
        json!({"name": "Bo", "age": 18}),
    );
    run(
        json!({"operation": "findOneAndUpdate", "updateKey": "name", "fields": "age", "upsert": true}),
        json!({"name": "Cy", "age": 52}),
    );
    run(
        json!({"operation": "findOneAndReplace", "updateKey": "name", "fields": "city"}),
        json!({"name": "Ada", "city": "London"}),
    );
    assert_eq!(
        find("{}"),
        json!([
            {"name": "Ada", "city": "London"},
            {"name": "Bo", "age": 18},
            {"name": "Cy", "age": 52}
        ])
    );
    let total = run(
        json!({"operation": "aggregate", "query":
            "[{\"$group\": {\"_id\": null, \"total\": {\"$sum\": \"$age\"}}}]"}),
        json!({}),
    );
    assert_eq!(total[0]["total"], 70);
    // A missing value never becomes a filter for documents without the field.
    let refused = attempt(
        json!({"operation": "delete", "query": "={{ {name: $json.gone} }}"}),
        json!({}),
    );
    let error = refused.unwrap_err();
    assert!(error.contains("null"), "{error}");
    let deleted = run(
        json!({"operation": "delete", "query": "{\"name\": \"Bo\"}"}),
        json!({}),
    );
    assert_eq!(deleted, json!([{"deletedCount": 1}]));
}

#[test]
fn search_index_parameters_stand_for_whole_names_and_values() {
    let definition = json!({"fields": [{"path": "$1", "numDimensions": "$2"}], "$1": "$1x"});
    let filled = mongo::substituted(definition, &[json!("embedding"), json!(1536)]).unwrap();
    assert_eq!(
        filled,
        json!({"fields": [{"path": "embedding", "numDimensions": 1536}], "embedding": "$1x"})
    );
    assert!(mongo::substituted(json!("$3"), &[]).is_err());
}

#[test]
fn mongodb_search_indexes() {
    // A server that has search, such as `mongodb/mongodb-atlas-local`.
    let Some(connection) = server("OWS_TEST_MONGO_SEARCH") else {
        return;
    };
    let session = open_session();
    let run = |settings: Value| {
        let mut with = json!({"collection": "ows_search"});
        for (key, value) in settings.as_object().unwrap() {
            with[key.as_str()] = value.clone();
        }
        node(&session, "core.mongodb", &connection, with, &json!({}))
    };
    // The collection has to exist first.
    run(json!({"operation": "insert", "fields": "title"})).unwrap();
    let _ = run(json!({"operation": "dropSearchIndex", "indexName": "ows_index"}));
    let listed =
        || run(json!({"operation": "listSearchIndexes", "indexName": "ows_index"})).unwrap();
    // Dropping finishes in the background.
    let until = |done: &dyn Fn(&Value) -> bool| {
        for _ in 0..120 {
            let found = listed();
            if done(&found) {
                return found;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        panic!("the search index did not get there: {}", listed());
    };
    until(&|found| found == &json!([]));
    let created = run(json!({
        "operation": "createSearchIndex", "indexName": "ows_index", "indexType": "search",
        "indexDefinition": "{\"mappings\": {\"dynamic\": \"$1\"}}",
        "indexDefinitionParameters": [false]
    }))
    .unwrap();
    assert_eq!(created, json!([{"indexName": "ows_index"}]));
    until(&|found| found[0]["status"] == "READY");
    let updated = run(json!({
        "operation": "updateSearchIndex", "indexName": "ows_index",
        "indexDefinition": {"mappings": {"dynamic": true}}
    }))
    .unwrap();
    assert_eq!(updated, json!([{"ows_index": true}]));
    until(&|found| found[0]["latestDefinition"]["mappings"]["dynamic"] == true);
    let dropped = run(json!({"operation": "dropSearchIndex", "indexName": "ows_index"})).unwrap();
    assert_eq!(dropped, json!([{"ows_index": true}]));
    until(&|found| found == &json!([]));
}
