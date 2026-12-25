//! Microsoft SQL Server, after n8n's Microsoft SQL node. The connection settings are those of
//! n8n's credentials: `server`, `port`, `database`, `user`, `password`, `tls`,
//! `allowUnauthorizedCerts`, `caCertificate`, and `connectTimeout` and `requestTimeout` in
//! milliseconds.

use super::tls;
use super::{Connection, Files, Output, Ran, Statement, large_number, port};
use crate::util::*;
use serde_json::{Map, Value, json};
use std::time::Duration;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, FromSql, Query};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

pub(super) struct MsSql {
    runtime: Runtime,
    client: Client<Compat<TcpStream>>,
    request_timeout: Duration,
    numbers: bool,
    /// Whether a query of the user's ran, which may have changed the session.
    changed: bool,
}

fn message(error: tiberius::error::Error) -> String {
    match error {
        tiberius::error::Error::Server(server) => match server.line() {
            0 | 1 => server.message().to_owned(),
            line => format!("{} (line {line})", server.message()),
        },
        other => other.to_string(),
    }
}

fn milliseconds(with: &Value, key: &str, default: i64) -> Result<Duration, String> {
    Ok(Duration::from_millis(
        number(with, key, default)?
            .clamp(100, 600_000)
            .unsigned_abs(),
    ))
}

/// Connects to the server, or to the local end of a tunnel to it.
pub(super) fn connect(with: &Value, tunnel: Option<u16>) -> Result<MsSql, String> {
    if !text(with, "domain").is_empty() {
        return Err("signing in with a Windows `domain` is not supported".to_owned());
    }
    let host = text_or(with, "host", "localhost");
    let mut config = Config::new();
    // With a tunnel the host is still the name the server's certificate has to have.
    config.host(host);
    config.port(port(with, "port", 1433)?);
    config.database(text_or(with, "database", "master"));
    config.authentication(AuthMethod::sql_server(
        text_or(with, "user", "sa"),
        text(with, "password"),
    ));
    let files = Files::new()?;
    // n8n encrypts unless told otherwise.
    if with["tls"] == json!(false) {
        config.encryption(EncryptionLevel::NotSupported);
    } else {
        config.encryption(EncryptionLevel::Required);
        if tls::unchecked(with) {
            config.trust_cert();
        } else if let Some(authority) = tls::pem(with, "caCertificate") {
            config.trust_cert_ca(files.write("ca.pem", &authority)?.display());
        }
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let wait = milliseconds(with, "connectTimeout", 15_000)?;
    let client = runtime.block_on(async {
        tokio::time::timeout(wait, async {
            let stream = match tunnel {
                Some(local) => TcpStream::connect(("127.0.0.1", local)).await,
                None => TcpStream::connect(config.get_addr()).await,
            }
            .map_err(|error| error.to_string())?;
            stream
                .set_nodelay(true)
                .map_err(|error| error.to_string())?;
            Client::connect(config, stream.compat_write())
                .await
                .map_err(message)
        })
        .await
        .unwrap_or_else(|_| Err("connecting timed out".to_owned()))
    })?;
    Ok(MsSql {
        runtime,
        client,
        request_timeout: milliseconds(with, "requestTimeout", 15_000)?,
        numbers: text(with, "largeNumbersOutput") == "numbers",
        changed: false,
    })
}

impl Connection for MsSql {
    fn run(&mut self, statement: &Statement, _: bool) -> Result<Ran, String> {
        self.changed |= statement.output == Output::Query;
        let Self {
            runtime,
            client,
            request_timeout,
            numbers,
            ..
        } = self;
        runtime.block_on(async {
            tokio::time::timeout(*request_timeout, async {
                // Without values the statement is a batch of its own: statements such as
                // `CREATE VIEW` are refused inside the procedure that binds values.
                let stream = if statement.params.is_empty() {
                    client.simple_query(statement.sql.as_str()).await
                } else {
                    let mut query = Query::new(statement.sql.as_str());
                    for value in &statement.params {
                        match value {
                            Value::Null => query.bind(Option::<String>::None),
                            Value::Bool(flag) => query.bind(*flag),
                            Value::Number(number) => match number.as_i64() {
                                Some(whole) => query.bind(whole),
                                None => query.bind(number.as_f64()),
                            },
                            Value::String(text) => query.bind(text.clone()),
                            other => query.bind(other.to_string()),
                        }
                    }
                    query.query(client).await
                };
                let sets = stream
                    .map_err(message)?
                    .into_results()
                    .await
                    .map_err(message)?;
                let mut ran = Ran {
                    returned: !sets.is_empty(),
                    ..Ran::default()
                };
                for row in sets.into_iter().flatten() {
                    let columns: Vec<String> = row
                        .columns()
                        .iter()
                        .map(|column| column.name().to_owned())
                        .collect();
                    let item: Map<String, Value> = columns
                        .into_iter()
                        .zip(row.into_iter().map(|data| value(&data, *numbers)))
                        .collect();
                    ran.rows.push(Value::Object(item));
                }
                Ok(ran)
            })
            .await
            .unwrap_or_else(|_| Err("the request timed out".to_owned()))
        })
    }

    fn alive(&mut self) -> bool {
        let Self {
            runtime,
            client,
            request_timeout,
            ..
        } = self;
        runtime.block_on(async {
            let asked = async { client.simple_query("SELECT 1").await?.into_results().await };
            matches!(
                tokio::time::timeout(*request_timeout, asked).await,
                Ok(Ok(_))
            )
        })
    }

    /// The driver cannot reset a session, so one that ran a query of the user's, which may have
    /// set options or changed databases, is not kept.
    fn reset(&mut self) -> bool {
        !self.changed && self.control("ROLLBACK").is_ok()
    }

    fn control(&mut self, sql: &str) -> Result<(), String> {
        let sql = match sql {
            "BEGIN" => "BEGIN TRANSACTION",
            "COMMIT" => "COMMIT TRANSACTION",
            _ => "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION",
        };
        let client = &mut self.client;
        self.runtime.block_on(async {
            client
                .simple_query(sql)
                .await
                .map_err(message)?
                .into_results()
                .await
                .map(drop)
                .map_err(message)
        })
    }
}

fn value(data: &ColumnData<'static>, numbers: bool) -> Value {
    use base64::Engine as _;
    use tiberius::time::chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
    match data {
        ColumnData::U8(number) => json!(number),
        ColumnData::I16(number) => json!(number),
        ColumnData::I32(number) => json!(number),
        ColumnData::I64(number) => number.map_or(Value::Null, |number| {
            if number.unsigned_abs() <= 1 << 53 {
                json!(number)
            } else {
                large_number(&number.to_string(), numbers)
            }
        }),
        ColumnData::F32(number) => number
            .and_then(|number| number.to_string().parse::<f64>().ok())
            .map_or(Value::Null, Value::from),
        ColumnData::F64(number) => json!(number),
        ColumnData::Bit(flag) => json!(flag),
        ColumnData::String(text) => json!(text.as_deref()),
        ColumnData::Guid(id) => json!(id.map(|id| id.to_string())),
        ColumnData::Binary(bytes) => json!(
            bytes
                .as_deref()
                .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
        ),
        ColumnData::Numeric(number) => number.map_or(Value::Null, |number| {
            large_number(&number.to_string(), numbers)
        }),
        ColumnData::Xml(xml) => json!(xml.as_ref().map(ToString::to_string)),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            let read = NaiveDateTime::from_sql(data).ok().flatten();
            json!(read.map(|time| time.format("%Y-%m-%d %H:%M:%S%.f").to_string()))
        }
        ColumnData::Date(_) => {
            let read = NaiveDate::from_sql(data).ok().flatten();
            json!(read.map(|date| date.to_string()))
        }
        ColumnData::Time(_) => {
            let read = NaiveTime::from_sql(data).ok().flatten();
            json!(read.map(|time| time.to_string()))
        }
        ColumnData::DateTimeOffset(_) => {
            let read = DateTime::<FixedOffset>::from_sql(data).ok().flatten();
            json!(read.map(|time| time.to_rfc3339()))
        }
    }
}
