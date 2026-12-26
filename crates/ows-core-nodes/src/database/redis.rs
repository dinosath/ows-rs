//! n8n's Redis node: `delete`, `get`, `incr`, `info`, `keys`, `llen`, `pop`, `publish`, `push`
//! and `set`. The connection settings are those of n8n's credentials (`host`, `port`, `user`,
//! `password`, `database`, `ssl`, `disableTlsVerification`), and `caCertificate`,
//! `clientCertificate` and `clientPrivateKey` for a private certificate authority.

use super::{Kept, Pool, Scope, flag, items_of, port, timeout, tls};
use crate::util::*;
use ::redis::{
    Client, Commands as _, ConnectionAddr, ConnectionInfo, RedisConnectionInfo, TlsCertificates,
};
use serde_json::{Map, Value, json};

pub(super) type Server = ::redis::Connection;

impl Kept for Server {
    fn alive(&mut self) -> bool {
        ::redis::cmd("PING").query::<String>(self).is_ok()
    }

    /// No operation changes anything about the connection itself.
    fn reset(&mut self) -> bool {
        true
    }
}

fn connect(with: &Value) -> Result<Server, String> {
    let host = text_or(with, "host", "localhost").to_owned();
    let server_port = port(with, "port", 6379)?;
    let encrypted = tls::mode(with)? != tls::Ssl::Disable;
    let insecure = flag(with, "disableTlsVerification") || tls::unchecked(with);
    let given = |key| {
        Some(text(with, key))
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let info = ConnectionInfo {
        addr: if encrypted {
            ConnectionAddr::TcpTls {
                host,
                port: server_port,
                insecure,
                tls_params: None,
            }
        } else {
            ConnectionAddr::Tcp(host, server_port)
        },
        redis: RedisConnectionInfo {
            db: number(with, "database", 0)?,
            username: given("user"),
            password: given("password"),
            ..Default::default()
        },
    };
    let root_cert = tls::pem(with, "caCertificate").map(String::into_bytes);
    let client_tls = match (
        tls::pem(with, "clientCertificate"),
        tls::pem(with, "clientPrivateKey"),
    ) {
        (None, None) => None,
        (Some(certificate), Some(key)) => Some(::redis::ClientTlsConfig {
            client_cert: certificate.into_bytes(),
            client_key: key.into_bytes(),
        }),
        _ => return Err("`clientCertificate` and `clientPrivateKey` go together".to_owned()),
    };
    let client = if encrypted && !insecure && (root_cert.is_some() || client_tls.is_some()) {
        Client::build_with_tls(
            info,
            TlsCertificates {
                client_tls,
                root_cert,
            },
        )
    } else {
        Client::open(info)
    }
    .map_err(message)?;
    client
        .get_connection_with_timeout(timeout(with)?)
        .map_err(message)
}

fn message(error: ::redis::RedisError) -> String {
    error.to_string()
}

pub(super) fn run(
    with: &Value,
    input: &Value,
    pool: &Pool,
    key: String,
    most: usize,
) -> Result<Value, String> {
    let operation = text_or(with, "operation", "info");
    let mut server = match pool.redis.take(&key) {
        Some(server) => server,
        None => connect(with)?,
    };
    // A connection that saw an error is dropped rather than kept: a reply may still be on it.
    let carry_on = flag(with, "continueOnFail");
    if operation == "info" {
        let text: String = ::redis::cmd("INFO").query(&mut server).map_err(message)?;
        pool.redis.give(key, server, most);
        return Ok(json!([info(&text)]));
    }
    let items = items_of(input);
    let mut answers = Vec::new();
    let mut failed = false;
    for (index, item) in items.iter().enumerate() {
        let scope = Scope {
            item,
            input,
            variables: None,
        };
        match one(&mut server, operation, with, &scope) {
            Ok(answer) => answers.push(answer),
            Err(error) if carry_on => {
                failed = true;
                answers.push(json!({ "error": error }));
            }
            Err(error) if items.len() > 1 => return Err(format!("item {index}: {error}")),
            Err(error) => return Err(error),
        }
    }
    if !failed {
        pool.redis.give(key, server, most);
    }
    Ok(Value::Array(answers))
}

/// The operation for one item. Those that only write pass the item on.
fn one(server: &mut Server, operation: &str, with: &Value, scope: &Scope) -> Result<Value, String> {
    let value = |key: &str| scope.resolve(&with[key]);
    let required = |key: &str| -> Result<String, String> {
        match value(key)? {
            Value::Null => Err(format!("`{key}` is missing")),
            value => Ok(display(&value)),
        }
    };
    let flagged = |key: &str, default: bool| -> Result<bool, String> {
        Ok(match value(key)? {
            Value::Null => default,
            other => other == json!(true) || other == json!("true"),
        })
    };
    // Where `get` and `pop` put what they read.
    let placed = |found: Value| -> Result<Value, String> {
        let name = match value("propertyName")? {
            Value::Null => "propertyName".to_owned(),
            name => display(&name),
        };
        let dotted = with["options"]["dotNotation"] != json!(false);
        Ok(place(&name, found, dotted))
    };
    let expiry = || -> Result<Option<i64>, String> {
        if !flagged("expire", false)? {
            return Ok(None);
        }
        let ttl = value("ttl")?;
        Ok(Some(number(&json!({ "ttl": ttl }), "ttl", -1)?).filter(|ttl| *ttl > 0))
    };
    let tail = || flagged("tail", false);
    let passed = scope.item.clone();
    Ok(match operation {
        "delete" => {
            let _: i64 = server.del(required("key")?).map_err(message)?;
            passed
        }
        "get" => {
            let kind = text_or(with, "keyType", "automatic");
            let found = read(server, &required("key")?, kind)?;
            placed(found)?
        }
        "keys" => {
            let pattern = required("keyPattern")?;
            let keys: Vec<String> = server.keys(pattern).map_err(message)?;
            if flagged("getValues", true)? {
                let mut found = Map::new();
                for key in keys {
                    let value = read(server, &key, "automatic")?;
                    found.insert(key, value);
                }
                Value::Object(found)
            } else {
                json!({ "keys": keys })
            }
        }
        "llen" => {
            let list = required("list")?;
            let length: i64 = server.llen(&list).map_err(message)?;
            json!({ list: length })
        }
        "incr" => {
            let key = required("key")?;
            let count: i64 = server.incr(&key, 1).map_err(message)?;
            if let Some(ttl) = expiry()? {
                let _: bool = server.expire(&key, ttl).map_err(message)?;
            }
            json!({ key: count })
        }
        "publish" => {
            let _: i64 = server
                .publish(required("channel")?, required("messageData")?)
                .map_err(message)?;
            passed
        }
        "push" => {
            let (list, data) = (required("list")?, required("messageData")?);
            let _: i64 = if tail()? {
                server.rpush(list, data)
            } else {
                server.lpush(list, data)
            }
            .map_err(message)?;
            passed
        }
        "pop" => {
            let list = required("list")?;
            let popped: Option<String> = if tail()? {
                server.rpop(list, None)
            } else {
                server.lpop(list, None)
            }
            .map_err(message)?;
            let popped = popped.map_or(Value::Null, |text| {
                serde_json::from_str(&text).unwrap_or(Value::String(text))
            });
            placed(popped)?
        }
        "set" => {
            let key = required("key")?;
            let data = value("value")?;
            let kind = text_or(with, "keyType", "automatic");
            write(server, &key, kind, data, flagged("valueIsJSON", true)?)?;
            if let Some(ttl) = expiry()? {
                let _: bool = server.expire(&key, ttl).map_err(message)?;
            }
            passed
        }
        other => {
            return Err(format!(
                "there is no operation `{other}`; use delete, get, incr, info, keys, llen, pop, publish, push or set"
            ));
        }
    })
}

/// `found` under `name`, which with `dotted` is a path such as `user.name`.
fn place(name: &str, found: Value, dotted: bool) -> Value {
    let parts: Vec<&str> = if dotted {
        name.split('.').collect()
    } else {
        vec![name]
    };
    parts
        .into_iter()
        .rev()
        .fold(found, |inner, part| json!({ part: inner }))
}

fn read(server: &mut Server, key: &str, kind: &str) -> Result<Value, String> {
    let kind = if kind == "automatic" {
        ::redis::cmd("TYPE")
            .arg(key)
            .query::<String>(server)
            .map_err(message)?
    } else {
        kind.to_owned()
    };
    Ok(match kind.as_str() {
        "string" => {
            let found: Option<String> = server.get(key).map_err(message)?;
            json!(found)
        }
        "hash" => {
            let found: std::collections::BTreeMap<String, String> =
                server.hgetall(key).map_err(message)?;
            json!(found)
        }
        "list" => {
            let found: Vec<String> = server.lrange(key, 0, -1).map_err(message)?;
            json!(found)
        }
        "set" | "sets" => {
            let found: Vec<String> = server.smembers(key).map_err(message)?;
            json!(found)
        }
        _ => Value::Null,
    })
}

fn write(
    server: &mut Server,
    key: &str,
    kind: &str,
    data: Value,
    json_hash: bool,
) -> Result<(), String> {
    let kind = match (kind, &data) {
        ("automatic", Value::String(_)) => "string",
        ("automatic", Value::Array(_)) => "list",
        ("automatic", Value::Object(_)) => "hash",
        ("automatic", _) => {
            return Err("the type to set cannot be told from the value; set `keyType`".to_owned());
        }
        (kind, _) => kind,
    };
    // A list or set written as JSON text.
    let listed = |data: &Value| match data {
        Value::Array(values) => values.iter().map(display).collect(),
        Value::String(text) => serde_json::from_str::<Vec<Value>>(text).map_or_else(
            |_| vec![text.clone()],
            |values| values.iter().map(display).collect(),
        ),
        other => vec![display(other)],
    };
    match kind {
        "string" => server.set::<_, _, ()>(key, display(&data)).map_err(message),
        "hash" => {
            let parsed = match &data {
                Value::String(text) if json_hash => {
                    serde_json::from_str(text).unwrap_or_else(|_| data.clone())
                }
                _ => data.clone(),
            };
            let pairs: Vec<(String, String)> = match parsed {
                Value::Object(fields) => fields
                    .iter()
                    .map(|(field, value)| (field.clone(), display(value)))
                    .collect(),
                // Field and value by turns, separated by spaces.
                Value::String(text) => {
                    let words: Vec<&str> = text.split(' ').collect();
                    if !words.len().is_multiple_of(2) {
                        return Err("a hash needs a value for each field".to_owned());
                    }
                    words
                        .chunks(2)
                        .map(|pair| (pair[0].to_owned(), pair[1].to_owned()))
                        .collect()
                }
                _ => return Err("a hash needs an object".to_owned()),
            };
            if pairs.is_empty() {
                return Ok(());
            }
            server
                .hset_multiple::<_, _, _, ()>(key, &pairs)
                .map_err(message)
        }
        // n8n overwrites by position, which fails on a new key; this replaces the whole list.
        "list" | "sets" | "set" => {
            let values: Vec<String> = listed(&data);
            let mut replace = ::redis::pipe();
            replace.atomic().del(key).ignore();
            if !values.is_empty() {
                if kind == "list" {
                    replace.rpush(key, &values).ignore();
                } else {
                    replace.sadd(key, &values).ignore();
                }
            }
            replace.query::<()>(server).map_err(message)
        }
        other => Err(format!(
            "there is no key type `{other}`; use automatic, string, hash, list or sets"
        )),
    }
}

/// The answer of `INFO` as an object, with numbers as numbers.
fn info(text: &str) -> Value {
    let parsed = |value: &str| {
        let number = !value.is_empty() && value.chars().all(|c| c.is_ascii_digit() || c == '.');
        number
            .then(|| value.parse::<i64>().map(Value::from).ok())
            .flatten()
            .or_else(|| {
                number
                    .then(|| value.parse::<f64>().map(Value::from).ok())
                    .flatten()
            })
            .unwrap_or_else(|| json!(value))
    };
    let mut answer = Map::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let value = if value.contains('=') {
            Value::Object(
                value
                    .split(',')
                    .filter_map(|pair| pair.split_once('='))
                    .map(|(key, value)| (key.to_owned(), parsed(value)))
                    .collect(),
            )
        } else {
            parsed(value)
        };
        answer.insert(key.to_owned(), value);
    }
    Value::Object(answer)
}
