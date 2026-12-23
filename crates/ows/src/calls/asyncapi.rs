//! `call: asyncapi`: publishes a message to, or consumes messages from, a
//! channel described by an AsyncAPI 2 or 3 document.
//!
//! `http` servers are published to directly. Every other protocol goes through
//! the runtime's [`EventPublisher`](ows_core::EventPublisher) and
//! [`EventConsumer`](ows_core::EventConsumer), which the embedder connects to
//! the broker.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ows_core::{EventMessage, EventSubscription, ExpressionContext, WorkflowError};
use serde_json::{json, Map, Value};

use crate::runtime::RuntimeInner;

/// Whether the arguments are the specification's, rather than the adapter's
/// older `operationId`/`endpoint` form with an inline document.
pub(crate) fn is_spec_shape(args: &HashMap<String, Value>) -> bool {
    args.get("document")
        .is_some_and(|document| document.get("endpoint").is_some())
        && !["operationId", "endpoint", "broker", "transport"]
            .iter()
            .any(|key| args.contains_key(*key))
}

/// The channel and server a call resolves to.
#[derive(Debug, PartialEq)]
struct Target {
    address: String,
    protocol: String,
    url: String,
}

/// Reads the document and finds where the operation or channel leads.
async fn locate(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    args: &HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<(Target, Value), WorkflowError> {
    let document = fetch_document(inner, client, args, ctx).await?;
    let args_value = crate::service::interpolate_value(
        inner,
        &json!({
            "server": args.get("server").cloned().unwrap_or(Value::Null),
            "message": args.get("message").cloned().unwrap_or(Value::Null),
        }),
        ctx,
    )?;
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    let target = resolve(
        &document,
        text("operation"),
        text("channel"),
        &args_value["server"],
        text("protocol"),
    )?;
    if args.contains_key("subscription") && args.contains_key("message") {
        return Err(crate::error::semantic_error(
            "asyncapi takes a `message` or a `subscription`, not both",
        ));
    }
    Ok((target, args_value["message"].clone()))
}

/// Starts the subscription a call asks for, for a caller that deals with the
/// messages one at a time.
pub(crate) async fn open(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    args: &HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<Subscription, WorkflowError> {
    let (target, _) = locate(inner, client, args, ctx).await?;
    let subscription = args
        .get("subscription")
        .ok_or_else(|| crate::error::semantic_error("asyncapi requires a `subscription`"))?;
    Subscription::start(inner, &target, subscription).await
}

pub(crate) async fn call(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    args: &HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    let (target, message) = locate(inner, client, args, ctx).await?;

    if let Some(subscription) = args.get("subscription") {
        let mut subscription = Subscription::start(inner, &target, subscription).await?;
        while let Some(message) = subscription.next(inner, ctx).await? {
            subscription.settle(inner, ctx, &message)?;
        }
        return Ok(Value::Array(subscription.consumed));
    }
    if message.is_null() {
        return Err(crate::error::semantic_error(
            "asyncapi requires a `message` or a `subscription`",
        ));
    }
    let payload = message.get("payload").cloned().unwrap_or(Value::Null);
    let headers = message
        .get("headers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if matches!(target.protocol.as_str(), "http" | "https") {
        crate::service::enforce_network_policy(inner, &target.url)?;
        let mut request = client.post(&target.url).json(&payload);
        for (name, value) in &headers {
            let value = value
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| value.to_string());
            request = request.header(name, value);
        }
        let response = crate::auth::send(
            inner,
            client,
            request,
            args.get("authentication"),
            ctx,
            "asyncapi publish",
        )
        .await?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(crate::error::communication_error(
                status,
                format!("asyncapi publish returned status {status}"),
            ));
        }
        let body = response.text().await.unwrap_or_default();
        return Ok(serde_json::from_str(&body).unwrap_or(Value::String(body)));
    }

    if !inner.external_publisher {
        return Err(no_broker(&target.protocol, "with_event_publisher"));
    }
    let mut event = EventMessage::new(
        inner.uuid.new_v4().to_string(),
        target.address.clone(),
        target.address.clone(),
    );
    event.data = Some(payload);
    event.extensions = headers.into_iter().collect();
    inner.publisher.publish(&event).await?;
    Ok(json!({"channel": target.address, "published": true}))
}

fn no_broker(protocol: &str, method: &str) -> WorkflowError {
    let protocol = if protocol.is_empty() {
        "unknown"
    } else {
        protocol
    };
    crate::error::runtime_error(format!(
        "no broker is connected for the `{protocol}` protocol; configure the runtime with `{method}`"
    ))
}

async fn fetch_document(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    args: &HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    let endpoint = args
        .get("document")
        .and_then(|document| document.get("endpoint"))
        .ok_or_else(|| crate::error::semantic_error("asyncapi requires a `document.endpoint`"))?;
    let (uri, authentication) = crate::service::resolve_endpoint(endpoint, ctx, inner)?;
    crate::service::enforce_network_policy(inner, &uri)?;
    let response = crate::auth::send(
        inner,
        client,
        client.get(&uri),
        authentication.as_ref(),
        ctx,
        "fetching the asyncapi document",
    )
    .await?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(crate::error::communication_error(
            status,
            format!("fetching the asyncapi document returned status {status}"),
        ));
    }
    let body = response.text().await.unwrap_or_default();
    // YAML is a superset of JSON, so this reads either.
    serde_yaml::from_str(&body).map_err(|error| {
        crate::error::communication_error(500, format!("invalid asyncapi document: {error}"))
    })
}

fn resolve(
    document: &Value,
    operation: Option<&str>,
    channel: Option<&str>,
    server: &Value,
    protocol: Option<&str>,
) -> Result<Target, WorkflowError> {
    let missing = |what: String| crate::error::semantic_error(what);
    let version_2 = document
        .get("asyncapi")
        .and_then(Value::as_str)
        .is_some_and(|version| version.starts_with('2'));
    let channels = document
        .get("channels")
        .and_then(Value::as_object)
        .ok_or_else(|| missing("the asyncapi document has no channels".into()))?;

    let address = match (operation, channel) {
        (Some(operation), _) if !version_2 => {
            let reference = document
                .get("operations")
                .and_then(|operations| operations.get(operation))
                .and_then(|operation| operation.pointer("/channel/$ref"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    missing(format!("asyncapi operation `{operation}` is not defined"))
                })?;
            let name = reference
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .replace("~1", "/")
                .replace("~0", "~");
            channel_address(&name, channels.get(&name))
        }
        (Some(operation), _) => channels
            .iter()
            .find(|(_, item)| {
                ["publish", "subscribe"].iter().any(|kind| {
                    item.pointer(&format!("/{kind}/operationId"))
                        .and_then(Value::as_str)
                        == Some(operation)
                })
            })
            .map(|(name, _)| name.clone())
            .ok_or_else(|| missing(format!("asyncapi operation `{operation}` is not defined")))?,
        (None, Some(channel)) => {
            let found = channels
                .get(channel)
                .ok_or_else(|| missing(format!("asyncapi channel `{channel}` is not defined")))?;
            channel_address(channel, Some(found))
        }
        (None, None) => return Err(missing("asyncapi requires `operation` or `channel`".into())),
    };

    let servers = document
        .get("servers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let protocol_of = |server: &Value| {
        server
            .get("protocol")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let chosen = match server.get("name").and_then(Value::as_str) {
        Some(name) => Some(
            servers
                .get(name)
                .ok_or_else(|| missing(format!("asyncapi server `{name}` is not defined")))?,
        ),
        None => servers.values().find(|candidate| {
            protocol.is_none_or(|wanted| protocol_of(candidate).starts_with(wanted))
        }),
    };
    let protocol = protocol
        .map(str::to_string)
        .or_else(|| chosen.map(protocol_of))
        .unwrap_or_default();
    let url = chosen
        .map(|chosen| server_url(chosen, server.get("variables"), &protocol))
        .unwrap_or_default();
    let url = format!(
        "{}/{}",
        url.trim_end_matches('/'),
        address.trim_start_matches('/')
    );
    Ok(Target {
        address,
        protocol,
        url,
    })
}

fn channel_address(name: &str, channel: Option<&Value>) -> String {
    channel
        .and_then(|channel| channel.get("address"))
        .and_then(Value::as_str)
        .unwrap_or(name)
        .to_string()
}

/// A server's address, from `url` (AsyncAPI 2) or `host` and `pathname` (3),
/// with its variables filled in.
fn server_url(server: &Value, given: Option<&Value>, protocol: &str) -> String {
    let text = |key: &str| server.get(key).and_then(Value::as_str);
    let mut url = match text("url") {
        Some(url) if url.contains("://") => url.to_string(),
        Some(url) => format!("{protocol}://{url}"),
        None => format!(
            "{protocol}://{}{}",
            text("host").unwrap_or_default(),
            text("pathname").unwrap_or_default()
        ),
    };
    let empty = Map::new();
    let declared = server
        .get("variables")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    for (name, variable) in declared {
        let value = given
            .and_then(|given| given.get(name))
            .or_else(|| variable.get("default"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        url = url.replace(&format!("{{{name}}}"), value);
    }
    url
}

/// A running subscription: which messages it takes and when it ends.
pub(crate) struct Subscription {
    stream: Arc<dyn EventSubscription>,
    filter: Option<String>,
    keep: Option<String>,
    until: Option<String>,
    amount: Option<u64>,
    /// When `consume.for` started counting, and how long it allows.
    lifetime: Option<(crate::platform::Instant, Duration)>,
    consumed: Vec<Value>,
    ended: bool,
}

impl Subscription {
    async fn start(
        inner: &Arc<RuntimeInner>,
        target: &Target,
        subscription: &Value,
    ) -> Result<Self, WorkflowError> {
        if !inner.external_consumer {
            return Err(no_broker(&target.protocol, "with_event_consumer"));
        }
        let consume = subscription
            .get("consume")
            .ok_or_else(|| crate::error::semantic_error("a subscription requires `consume`"))?;
        let amount = consume.get("amount").and_then(Value::as_u64);
        let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
        let until = text(consume.get("until"));
        let keep = text(consume.get("while"));
        if amount.is_none() && until.is_none() && keep.is_none() {
            return Err(crate::error::semantic_error(
                "`consume` requires `amount`, `while` or `until`",
            ));
        }
        let duration = match consume.get("for") {
            Some(value) => Some(
                serde_json::from_value(value.clone())
                    .ok()
                    .and_then(|duration| crate::ir::resolve_duration(&duration).ok().flatten())
                    .ok_or_else(|| {
                        crate::error::semantic_error("`consume.for` is not a duration")
                    })?,
            ),
            None => None,
        };

        let address = target.address.clone();
        let stream = inner
            .consumer
            .subscribe(Box::new(move |event: &EventMessage| {
                event.source == address || event.type_ == address
            }))
            .await?;
        Ok(Self {
            stream,
            filter: text(subscription.get("filter")),
            keep,
            until,
            amount,
            lifetime: duration.map(|limit| (crate::platform::Instant::now(), limit)),
            consumed: Vec::new(),
            ended: false,
        })
    }

    /// Whether a condition holds for `message`. `$context.consumedMessages`
    /// lets it look at what has arrived before.
    fn holds(
        &self,
        inner: &Arc<RuntimeInner>,
        ctx: &ExpressionContext,
        expression: &str,
        message: &Value,
    ) -> Result<bool, WorkflowError> {
        let mut with_messages = ctx.clone();
        if !with_messages.context.is_object() {
            with_messages.context = json!({});
        }
        with_messages.context["consumedMessages"] = Value::Array(self.consumed.clone());
        with_messages.input = message.clone();
        let vars = with_messages.as_variable_map();
        crate::engine::eval_expr(inner, expression, message, &vars, None)
            .map(|value| !matches!(value, Value::Bool(false) | Value::Null))
    }

    /// The next message the subscription takes, or `None` once it has ended.
    /// Deal with it, then call [`settle`](Self::settle).
    pub(crate) async fn next(
        &mut self,
        inner: &Arc<RuntimeInner>,
        ctx: &ExpressionContext,
    ) -> Result<Option<Value>, WorkflowError> {
        loop {
            let full = self
                .amount
                .is_some_and(|amount| self.consumed.len() as u64 >= amount);
            if self.ended || full {
                return Ok(None);
            }
            // Running out of time ends the subscription. Only the waiting
            // counts against it here, not what is done with a message.
            let event = match self.lifetime {
                Some((since, limit)) => {
                    let left = limit.saturating_sub(since.elapsed());
                    crate::platform::timeout(left, self.stream.recv())
                        .await
                        .unwrap_or(None)
                }
                None => self.stream.recv().await,
            };
            let Some(event) = event else {
                return Ok(None);
            };
            let message = json!({
                "payload": event.data.clone().unwrap_or(Value::Null),
                "headers": event.extensions.clone(),
                "correlationId": event
                    .extensions
                    .get("correlationId")
                    .or_else(|| event.extensions.get("correlationid")),
            });
            if let Some(filter) = &self.filter {
                if !self.holds(inner, ctx, filter, &message)? {
                    continue;
                }
            }
            if let Some(keep) = &self.keep {
                if !self.holds(inner, ctx, keep, &message)? {
                    return Ok(None);
                }
            }
            return Ok(Some(message));
        }
    }

    /// Counts a message as consumed and checks `until`, which may look at what
    /// dealing with it changed.
    pub(crate) fn settle(
        &mut self,
        inner: &Arc<RuntimeInner>,
        ctx: &ExpressionContext,
        message: &Value,
    ) -> Result<(), WorkflowError> {
        self.consumed.push(message.clone());
        if let Some(until) = &self.until {
            self.ended = self.holds(inner, ctx, until, message)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_both_document_versions() {
        let version_3 = json!({
            "asyncapi": "3.0.0",
            "servers": {
                "broker": {"host": "k:9092", "protocol": "kafka"},
                "staging": {"host": "{env}.example.com", "pathname": "/v1", "protocol": "https",
                            "variables": {"env": {"default": "dev"}}}
            },
            "channels": {"pets": {"address": "pet/find"}},
            "operations": {"find": {"action": "send", "channel": {"$ref": "#/channels/pets"}}}
        });
        let target = resolve(
            &version_3,
            Some("find"),
            None,
            &json!({"name": "staging", "variables": {"env": "test"}}),
            None,
        )
        .unwrap();
        assert_eq!(target.url, "https://test.example.com/v1/pet/find");
        assert_eq!(target.protocol, "https");
        let target = resolve(&version_3, None, Some("pets"), &Value::Null, Some("http")).unwrap();
        assert_eq!(target.url, "http://dev.example.com/v1/pet/find");

        let version_2 = json!({
            "asyncapi": "2.6.0",
            "servers": {"main": {"url": "broker:1883", "protocol": "mqtt"}},
            "channels": {"user/signedup": {"publish": {"operationId": "signedUp"}}}
        });
        let target = resolve(&version_2, Some("signedUp"), None, &Value::Null, None).unwrap();
        assert_eq!(target.address, "user/signedup");
        assert_eq!(target.protocol, "mqtt");
        assert!(resolve(&version_2, Some("nope"), None, &Value::Null, None).is_err());
        assert!(resolve(&version_3, None, None, &Value::Null, None).is_err());
    }
}
