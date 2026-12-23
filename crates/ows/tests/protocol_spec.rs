//! `mcp`, `a2a` and `asyncapi` calls written the way the specification writes them.

#![cfg(feature = "http")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ows::process::TokioProcessRunner;
use ows::{Runtime, RuntimeBuilder};
use ows_core::{EventMessage, EventPublisher, RuntimePolicy};
use ows_events::InMemoryBroker;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The request heads and bodies a server received.
type Log = Arc<Mutex<Vec<(String, String)>>>;

/// Serves what `reply` returns for each request: extra headers, a content type
/// and a body.
async fn serve(
    reply: impl Fn(&str, &str, &str) -> (String, &'static str, String) + Send + 'static,
) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let (origin, seen) = (base.clone(), log.clone());
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head, body) = loop {
                let read = socket.read(&mut chunk).await.unwrap();
                data.extend_from_slice(&chunk[..read]);
                let text = String::from_utf8_lossy(&data).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
                        .unwrap_or(0usize);
                    if body.len() >= length || read == 0 {
                        break (head.to_string(), body.to_string());
                    }
                }
            };
            seen.lock().unwrap().push((head.clone(), body.clone()));
            let path = head.split_whitespace().nth(1).unwrap_or("");
            let (extra, kind, reply) = reply(&origin, path, &body);
            let response = format!(
                "HTTP/1.1 200 OK\r\n{extra}Content-Type: {kind}\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{reply}",
                reply.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (base, log)
}

fn builder() -> RuntimeBuilder {
    Runtime::builder().with_policy(RuntimePolicy {
        allow_network: true,
        ..Default::default()
    })
}

/// Runs one `call` whose `with` block is `with` (as YAML, indented by nothing).
async fn run(
    runtime: &Runtime,
    function: &str,
    with: &str,
) -> Result<Value, ows_core::WorkflowError> {
    let with: String = with
        .lines()
        .map(|line| format!("        {line}\n"))
        .collect();
    let document = format!(
        "document:\n  dsl: '1.0.3'\n  namespace: default\n  name: {function}\n  \
         version: '1.0.0'\ndo:\n  - it:\n      call: {function}\n      with:\n{with}"
    );
    let definition = ows_dsl::from_yaml(&document).unwrap();
    let workflow = runtime.register_definition(&definition).unwrap();
    runtime
        .run(workflow, json!({"channel": "C1", "who": "ada"}))
        .await
}

#[tokio::test]
async fn mcp_over_http_initializes_a_session_then_calls_the_method() {
    let (base, log) = serve(|_, _, body| {
        let message: Value = serde_json::from_str(body).unwrap();
        match message["method"].as_str().unwrap() {
            "initialize" => (
                "Mcp-Session-Id: s1\r\n".into(),
                "application/json",
                json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-03-26"}})
                    .to_string(),
            ),
            "tools/call" => (
                String::new(),
                "text/event-stream",
                format!(
                    "data: {}\n\ndata: {}\n\n",
                    json!({"jsonrpc": "2.0", "method": "notifications/progress"}),
                    json!({"jsonrpc": "2.0", "id": 2, "result": message["params"]}),
                ),
            ),
            _ => (String::new(), "application/json", String::new()),
        }
    })
    .await;
    let out = run(
        &builder().build().unwrap(),
        "mcp",
        &format!(
            "method: tools/call\nparameters:\n  name: post\n  arguments:\n    \
             channel: ${{ .channel }}\ntransport:\n  http:\n    endpoint:\n      uri: {base}\n      \
             authentication: {{bearer: {{token: t}}}}"
        ),
    )
    .await
    .unwrap();
    assert_eq!(out, json!({"name": "post", "arguments": {"channel": "C1"}}));

    let log = log.lock().unwrap();
    assert_eq!(log.len(), 3);
    let last = log[2].0.to_ascii_lowercase();
    assert!(last.contains("mcp-session-id: s1"), "{last}");
    assert!(last.contains("mcp-protocol-version: 2025-03-26"), "{last}");
    assert!(last.contains("authorization: bearer t"), "{last}");
}

const STDIO: &str = r#"method: tools/list
transport:
  stdio:
    command: sh
    arguments:
      - -c
      - |
        while read -r line; do
          case "$line" in
            *'"id":1'*) echo '{"jsonrpc":"2.0","id":1,"result":{}}' ;;
            *'"id":2'*) echo 'a log line'; echo "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"key\":\"$KEY\"}}" ;;
          esac
        done
    environment:
      KEY: from-the-workflow
"#;

#[cfg(unix)]
#[tokio::test]
async fn mcp_over_stdio_needs_a_runner_that_allows_programs() {
    let refused = run(&builder().build().unwrap(), "mcp", STDIO)
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ows_core::ErrorKind::Policy);
    let disabled = builder().with_process(Arc::new(TokioProcessRunner::new()));
    assert!(run(&disabled.build().unwrap(), "mcp", STDIO).await.is_err());

    let runner = Arc::new(TokioProcessRunner::new().allow_scripts());
    let runtime = builder().with_process(runner).build().unwrap();
    let out = run(&runtime, "mcp", STDIO).await.unwrap();
    assert_eq!(out, json!({"key": "from-the-workflow"}));
}

#[tokio::test]
async fn a2a_finds_the_agent_through_its_card_and_reads_a_stream() {
    let (base, log) = serve(|origin, path, body| {
        if path == "/card.json" {
            return (
                String::new(),
                "application/json",
                json!({"url": format!("{origin}/agent")}).to_string(),
            );
        }
        let message: Value = serde_json::from_str(body).unwrap();
        if message["method"] == "message/stream" {
            let event = |n| json!({"jsonrpc": "2.0", "id": 1, "result": {"n": n}});
            return (
                String::new(),
                "text/event-stream",
                format!("data: {}\n\ndata: {}\n\n", event(1), event(2)),
            );
        }
        (
            String::new(),
            "application/json",
            json!({"jsonrpc": "2.0", "id": 1, "result": message["params"]}).to_string(),
        )
    })
    .await;
    let runtime = builder().build().unwrap();
    let out = run(
        &runtime,
        "a2a",
        &format!(
            "method: message/send\nagentCard:\n  endpoint: {base}/card.json\n\
             parameters:\n  message:\n    text: hi ${{ .who }}"
        ),
    )
    .await
    .unwrap();
    assert_eq!(out, json!({"message": {"text": "hi ada"}}));
    assert!(log.lock().unwrap()[1].0.starts_with("POST /agent "));

    let out = run(
        &runtime,
        "a2a",
        &format!("method: message/stream\nserver: {base}/agent\nparameters: '${{ {{a: 1}} }}'"),
    )
    .await
    .unwrap();
    assert_eq!(out, json!([{"n": 1}, {"n": 2}]));
}

/// An AsyncAPI document with an `http` and a `kafka` server.
fn document(origin: &str) -> String {
    let host = origin.trim_start_matches("http://");
    json!({
        "asyncapi": "3.0.0",
        "servers": {
            "web": {"host": host, "protocol": "http"},
            "bus": {"host": "bus:9092", "protocol": "kafka"}
        },
        "channels": {"pets": {"address": "pets/find"}},
        "operations": {"find": {"action": "send", "channel": {"$ref": "#/channels/pets"}}}
    })
    .to_string()
}

async fn asyncapi_server() -> (String, Log) {
    serve(|origin, path, _| {
        let reply = if path == "/asyncapi.json" {
            document(origin)
        } else {
            json!({"accepted": true}).to_string()
        };
        (String::new(), "application/json", reply)
    })
    .await
}

#[tokio::test]
async fn asyncapi_publishes_to_the_named_server() {
    let (base, log) = asyncapi_server().await;
    let with = |server: &str| {
        format!(
            "document:\n  endpoint: {base}/asyncapi.json\noperation: find\n\
             server:\n  name: {server}\nmessage:\n  payload:\n    owner: ${{ .who }}\n  \
             headers:\n    x-trace: t1\nauthentication:\n  bearer:\n    token: t"
        )
    };
    let out = run(&builder().build().unwrap(), "asyncapi", &with("web"))
        .await
        .unwrap();
    assert_eq!(out, json!({"accepted": true}));
    let (head, body) = log.lock().unwrap()[1].clone();
    assert!(head.starts_with("POST /pets/find "), "{head}");
    assert!(head.contains("x-trace: t1"), "{head}");
    assert!(head
        .to_ascii_lowercase()
        .contains("authorization: bearer t"));
    assert_eq!(body, r#"{"owner":"ada"}"#);

    // Without a broker connected, a Kafka publish is refused rather than lost.
    let error = run(&builder().build().unwrap(), "asyncapi", &with("bus"))
        .await
        .unwrap_err();
    let detail = error.problem.detail.unwrap_or_default();
    assert!(detail.contains("no broker"), "{detail}");
    let broker = Arc::new(InMemoryBroker::new());
    let runtime = builder().with_event_publisher(broker).build().unwrap();
    let out = run(&runtime, "asyncapi", &with("bus")).await.unwrap();
    assert_eq!(out, json!({"channel": "pets/find", "published": true}));
}

#[tokio::test]
async fn asyncapi_consumes_until_the_lifetime_ends() {
    let (base, _log) = asyncapi_server().await;
    let subscribe = |consume: &str| {
        format!(
            "document:\n  endpoint: {base}/asyncapi.json\nchannel: pets\nprotocol: kafka\n\
             subscription:\n  filter: '${{ .payload.n != 2 }}'\n  consume: {consume}"
        )
    };
    for (consume, expected) in [
        ("{amount: 2}", vec![1, 3]),
        (
            "{until: '${ ($context.consumedMessages | length) == 3 }'}",
            vec![1, 3, 4],
        ),
        ("{while: '${ .payload.n < 4 }'}", vec![1, 3]),
        ("{amount: 9, for: {milliseconds: 600}}", vec![1, 3, 4, 5]),
    ] {
        let broker = Arc::new(InMemoryBroker::new());
        let runtime = builder()
            .with_event_publisher(broker.clone())
            .with_event_consumer(broker.clone())
            .build()
            .unwrap();
        let with = subscribe(consume);
        let running = tokio::spawn(async move { run(&runtime, "asyncapi", &with).await });
        tokio::time::sleep(Duration::from_millis(250)).await;
        for n in 1..=5 {
            let mut event = EventMessage::new(n.to_string(), "pets/find", "pets/find");
            event.data = Some(json!({ "n": n }));
            broker.publish(&event).await.unwrap();
        }
        let out = running.await.unwrap().unwrap();
        let numbers: Vec<i64> = out
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["payload"]["n"].as_i64().unwrap())
            .collect();
        assert_eq!(numbers, expected, "{consume}");
    }
}

#[tokio::test]
async fn asyncapi_runs_foreach_over_what_it_consumes() {
    let (base, _log) = asyncapi_server().await;
    let with = format!(
        "document:\n  endpoint: {base}/asyncapi.json\nchannel: pets\nprotocol: kafka\n\
         subscription:\n  consume: {{while: '.payload.n < 3'}}\n  \
         foreach:\n    item: message\n    at: position\n    do:\n      \
         - keep: {{ set: {{ n: '${{ $message.payload.n }}', at: '${{ $position }}' }} }}\n    \
         output:\n      as: '${{ .n * 10 + .at }}'"
    );
    let broker = Arc::new(InMemoryBroker::new());
    let runtime = builder()
        .with_event_publisher(broker.clone())
        .with_event_consumer(broker.clone())
        .build()
        .unwrap();
    let running = tokio::spawn(async move { run(&runtime, "asyncapi", &with).await });
    tokio::time::sleep(Duration::from_millis(250)).await;
    for n in 1..=4 {
        let mut event = EventMessage::new(n.to_string(), "pets/find", "pets/find");
        event.data = Some(json!({ "n": n }));
        broker.publish(&event).await.unwrap();
    }
    assert_eq!(running.await.unwrap().unwrap(), json!([10, 21]));
}

/// Publishes `{"n": n}` for each number once the workflow is listening.
async fn publish_numbers(
    broker: &InMemoryBroker,
    topic: &str,
    numbers: std::ops::RangeInclusive<i64>,
) {
    tokio::time::sleep(Duration::from_millis(250)).await;
    for n in numbers {
        let mut event = EventMessage::new(n.to_string(), topic, topic);
        event.data = Some(json!({ "n": n }));
        broker.publish(&event).await.unwrap();
    }
}

#[tokio::test]
async fn until_sees_what_foreach_exported_for_each_message() {
    let (base, _log) = asyncapi_server().await;
    let with = format!(
        "document:\n  endpoint: {base}/asyncapi.json\nchannel: pets\nprotocol: kafka\n\
         subscription:\n  consume: {{until: '($context.total // 0) >= 6'}}\n  \
         foreach:\n    do:\n      - add:\n          set: {{ n: '${{ $item.payload.n }}' }}\n    \
         export:\n      as: '${{ {{total: (($context.total // 0) + .n)}} }}'"
    );
    let broker = Arc::new(InMemoryBroker::new());
    let runtime = builder()
        .with_event_publisher(broker.clone())
        .with_event_consumer(broker.clone())
        .build()
        .unwrap();
    let running = tokio::spawn(async move { run(&runtime, "asyncapi", &with).await });
    publish_numbers(&broker, "pets/find", 1..=5).await;
    // 1 + 2 + 3 reaches the total, so the fourth message is never taken.
    assert_eq!(
        running.await.unwrap().unwrap(),
        json!([{"n": 1}, {"n": 2}, {"n": 3}])
    );
}

#[tokio::test]
async fn listen_runs_foreach_as_events_arrive() {
    let broker = Arc::new(InMemoryBroker::new());
    let runtime = builder()
        .with_event_publisher(broker.clone())
        .with_event_consumer(broker.clone())
        .build()
        .unwrap();
    let workflow = runtime
        .register_definition(
            &ows_dsl::from_yaml(
                "
document: { dsl: '1.0.3', namespace: test, name: listening, version: '0.1.0' }
do:
  - wait:
      listen:
        to:
          any:
            - with: { type: tick }
          until: '($context.total // 0) >= 3'
      foreach:
        item: tick
        do:
          - add:
              set: { n: '${ $tick.n }' }
        export:
          as: '${ {total: (($context.total // 0) + .n)} }'
",
            )
            .unwrap(),
        )
        .unwrap();
    let running = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.run(workflow, json!({})).await }
    });
    publish_numbers(&broker, "tick", 1..=4).await;
    let output = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("`until` ends the listen")
        .unwrap();
    assert_eq!(output.unwrap(), json!([{"n": 1}, {"n": 2}]));
}
