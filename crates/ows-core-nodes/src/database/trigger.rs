//! n8n's Postgres Trigger: waits for the notifications of a PostgreSQL channel.
//!
//! The settings are those of the `core.postgres` node, `credentials` and SSH tunnel included,
//! and:
//!
//! - `triggerMode: listenTrigger` with a `channelName`, to listen to a channel something else
//!   notifies;
//! - `triggerMode: createTrigger` (the default) with `schema`, `tableName` and `firesOn`
//!   (`INSERT`, `UPDATE` or `DELETE`), which makes a database trigger that notifies of the row,
//!   and removes it again when the [`Trigger`] is dropped.

use super::{Connection as _, Dialect, open_postgres, with_credentials};
use crate::Session;
use crate::util::*;
use futures_channel::mpsc;
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// A running trigger. It stops listening, and removes what it made, when dropped.
pub struct Trigger {
    notifications: mpsc::UnboundedReceiver<Result<Value, String>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Trigger {
    /// Connects and starts listening. Blocks until the server has answered.
    pub fn start(with: &Value, session: &Session) -> Result<Self, String> {
        let with = with_credentials(with.clone())?;
        session.allow_host(text_or(&with, "host", "localhost"))?;
        if super::tunnel::wanted(&with) {
            session.allow_host(text(&with, "sshHost"))?;
        }
        let plan = Plan::read(&with)?;
        let (ready, started) = std::sync::mpsc::channel::<Result<(), String>>();
        let (sender, notifications) = mpsc::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || listen(&with, &plan, &ready, &sender, &stopped));
        started
            .recv()
            .map_err(|_| "Postgres Trigger: it stopped while starting".to_owned())??;
        Ok(Self {
            notifications,
            stop,
            thread: Some(thread),
        })
    }

    /// The next notification: its payload, read as JSON where it is JSON. `None` once the
    /// trigger has stopped, after the error that stopped it.
    pub async fn next(&mut self) -> Option<Result<Value, String>> {
        self.notifications.next().await
    }
}

impl Drop for Trigger {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What to run before listening and after.
struct Plan {
    channel: String,
    setup: Vec<String>,
    teardown: Vec<String>,
}

impl Plan {
    fn read(with: &Value) -> Result<Self, String> {
        let failed = |error: String| format!("Postgres Trigger: {error}");
        let quote = |name: &str| Dialect::Postgres.quote(name).map_err(failed);
        let extra = &with["additionalFields"];
        let setting = |key: &str| {
            Some(text(with, key))
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| text(extra, key))
                .to_owned()
        };
        match text_or(with, "triggerMode", "createTrigger") {
            "listenTrigger" => {
                // As PostgreSQL reads an unquoted channel name.
                let channel = setting("channelName").to_lowercase();
                if channel.is_empty() {
                    return Err(failed("`channelName` is missing".to_owned()));
                }
                Ok(Self {
                    channel,
                    setup: Vec::new(),
                    teardown: Vec::new(),
                })
            }
            "createTrigger" => {
                let table = picked(with, "tableName");
                if table.is_empty() {
                    return Err(failed("`tableName` is missing".to_owned()));
                }
                let schema = picked(with, "schema");
                let schema = if schema.is_empty() { "public" } else { &schema };
                let event = match text_or(with, "firesOn", "INSERT") {
                    event @ ("INSERT" | "UPDATE" | "DELETE") => event,
                    other => {
                        return Err(failed(format!("`firesOn` cannot be `{other}`")));
                    }
                };
                let unique = uuid::Uuid::new_v4().simple().to_string();
                let named = |key: &str, prefix: &str| {
                    Some(setting(key))
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| format!("{prefix}_{unique}"))
                        .to_lowercase()
                };
                let channel = named("channelName", "ows_channel");
                let function = format!(
                    "{}.{}",
                    quote(schema)?,
                    quote(&named("functionName", "ows_function"))?
                );
                let trigger = quote(&named("triggerName", "ows_trigger"))?;
                let target = format!("{}.{}", quote(schema)?, quote(&table)?);
                let row = if event == "DELETE" { "OLD" } else { "NEW" };
                let replace = if super::flag(with, "replaceIfExists")
                    || super::flag(extra, "replaceIfExists")
                {
                    "OR REPLACE "
                } else {
                    ""
                };
                let payload = postgres_protocol::escape::escape_literal(&channel);
                Ok(Self {
                    setup: vec![
                        format!(
                            "CREATE {replace}FUNCTION {function}() RETURNS trigger \
                             LANGUAGE plpgsql AS $ows$ BEGIN \
                             PERFORM pg_notify({payload}, row_to_json({row})::text); \
                             RETURN NULL; END; $ows$"
                        ),
                        format!(
                            "CREATE {replace}TRIGGER {trigger} AFTER {event} ON {target} \
                             FOR EACH ROW EXECUTE FUNCTION {function}()"
                        ),
                    ],
                    teardown: vec![
                        format!("DROP TRIGGER IF EXISTS {trigger} ON {target}"),
                        format!("DROP FUNCTION IF EXISTS {function}()"),
                    ],
                    channel,
                })
            }
            other => Err(failed(format!("there is no trigger mode `{other}`"))),
        }
    }
}

/// A name written as a text or as n8n's picker writes it.
fn picked(with: &Value, key: &str) -> String {
    let value = &with[key];
    match value.get("value") {
        Some(value) => value.as_str().unwrap_or_default().to_owned(),
        None => value.as_str().unwrap_or_default().to_owned(),
    }
}

fn listen(
    with: &Value,
    plan: &Plan,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
    sender: &mpsc::UnboundedSender<Result<Value, String>>,
    stop: &AtomicBool,
) {
    let failed = |error: String| format!("Postgres Trigger: {error}");
    let mut server = match open_postgres(with) {
        Ok(server) => server,
        Err(error) => {
            let _ = ready.send(Err(failed(error)));
            return;
        }
    };
    let channel = match Dialect::Postgres.quote(&plan.channel) {
        Ok(channel) => channel,
        Err(error) => {
            let _ = ready.send(Err(failed(error)));
            return;
        }
    };
    let started = plan
        .setup
        .iter()
        .try_for_each(|sql| server.postgres.control(sql))
        .and_then(|()| server.postgres.control(&format!("LISTEN {channel}")));
    match started {
        Ok(()) => {
            let _ = ready.send(Ok(()));
            // A short wait each time, to notice that the trigger was dropped.
            while !stop.load(Ordering::Relaxed) {
                match server.postgres.notification(Duration::from_millis(200)) {
                    Ok(Some(payload)) => {
                        let payload =
                            serde_json::from_str(&payload).unwrap_or_else(|_| json!(payload));
                        if sender.unbounded_send(Ok(payload)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _ = sender.unbounded_send(Err(failed(error)));
                        break;
                    }
                }
            }
        }
        Err(error) => {
            let _ = ready.send(Err(failed(error)));
        }
    }
    for sql in &plan.teardown {
        // Nothing to tell it to: the trigger is gone.
        let _ = server.postgres.control(sql);
    }
}
