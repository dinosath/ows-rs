//! What the protocol calls do with replies that are not what they asked for,
//! and the older call shapes the runtime still takes.

#![cfg(feature = "http")]

use std::sync::Arc;

use ows::Runtime;
use ows_core::{EventMessage, EventPublisher, RuntimePolicy, WorkflowError};
use ows_events::InMemoryBroker;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Answers each request by its path.
async fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let origin = base.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 8192];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
            let (status, reply) = match path.split('?').next().unwrap_or("") {
                "/openapi.json" => (
                    200,
                    json!({
                        "servers": [{"url": origin}],
                        "paths": {
                            "/pets/{id}": {"get": {"operationId": "pet"}},
                            "/broken": {"get": {"operationId": "broken"}}
                        }
                    })
                    .to_string(),
                ),
                "/asyncapi.json" => (
                    200,
                    json!({
                        "servers": {"web": {"url": origin}},
                        "channels": {
                            "pets": {
                                "publish": {"operationId": "add"},
                                "bindings": {"http": {"path": "/pets"}}
                            },
                            "broken": {
                                "publish": {"operationId": "break"},
                                "bindings": {"http": {"path": "/broken"}}
                            },
                            "news": {"subscribe": {"operationId": "read"}}
                        }
                    })
                    .to_string(),
                ),
                "/broken" => (500, "{}".to_string()),
                "/nonsense" => (200, "not json".to_string()),
                "/refuses" => (
                    200,
                    json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -1, "message": "no"}})
                        .to_string(),
                ),
                "/card-without-url" => (200, json!({"name": "agent"}).to_string()),
                _ => (
                    200,
                    json!({"path": path, "result": {"ok": true}}).to_string(),
                ),
            };
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    base
}

fn policy() -> RuntimePolicy {
    RuntimePolicy {
        allow_network: true,
        ..Default::default()
    }
}

/// Runs one `call` of `function` whose `with` is `arguments`, with `BASE`
/// standing for the server.
async fn call(
    runtime: &Runtime,
    base: &str,
    function: &str,
    arguments: &str,
) -> Result<Value, WorkflowError> {
    let source = format!(
        "
document: {{ dsl: '1.0.3', namespace: test, name: calls, version: '0.1.0' }}
do:
  - it: {{ call: {function}, with: {} }}
",
        arguments.replace("BASE", base)
    );
    let workflow = runtime.register_definition(&ows_dsl::from_yaml(&source).unwrap())?;
    runtime.run(workflow, json!({"who": "ada"})).await
}

fn runtime() -> Runtime {
    Runtime::builder().with_policy(policy()).build().unwrap()
}

/// Checks that each call fails, saying what is wrong.
async fn refused(function: &str, cases: &[(&str, &str)]) {
    let base = serve().await;
    let runtime = runtime();
    for (arguments, wanted) in cases {
        let error = call(&runtime, &base, function, arguments)
            .await
            .expect_err(arguments);
        let text = format!("{error:?}");
        assert!(text.contains(wanted), "{arguments}: {text}");
    }
}

#[tokio::test]
async fn openapi_outputs_and_faults() {
    let base = serve().await;
    let runtime = runtime();
    let document = "document: {endpoint: 'BASE/openapi.json'}";
    let with = format!(
        "{{{document}, operationId: pet, parameters: {{id: '${{ .who }}', full: true}}, \
         output: response}}"
    );
    let out = call(&runtime, &base, "openapi", &with).await.unwrap();
    assert_eq!(out["statusCode"], 200);
    assert_eq!(out["content"]["path"], "/pets/ada?full=true");
    let raw = format!("{{{document}, operationId: pet, parameters: {{id: 1}}, output: raw}}");
    assert!(call(&runtime, &base, "openapi", &raw)
        .await
        .unwrap()
        .is_string());

    refused(
        "openapi",
        &[
            ("{operationId: pet}", "document endpoint"),
            (
                "{document: {endpoint: 5}, operationId: pet}",
                "string or object",
            ),
            ("{document: {endpoint: {}}, operationId: pet}", "uri"),
            ("{document: {endpoint: 'BASE/openapi.json'}}", "operationId"),
            (
                "{document: {endpoint: 'BASE/openapi.json'}, operationId: nope}",
                "not found",
            ),
            (
                "{document: {endpoint: 'BASE/openapi.json'}, operationId: broken}",
                "500",
            ),
            (
                "{document: {endpoint: 'BASE/nonsense'}, operationId: pet}",
                "parse",
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn older_asyncapi_calls_publish_over_http() {
    let base = serve().await;
    let out = call(
        &runtime(),
        &base,
        "asyncapi",
        "{document: {endpoint: 'BASE/asyncapi.json'}, operationId: add, message: {a: 1}}",
    )
    .await
    .unwrap();
    assert_eq!(out["path"], "/pets");

    refused(
        "asyncapi",
        &[
            (
                "{document: {endpoint: 'BASE/asyncapi.json'}, operationId: break}",
                "500",
            ),
            (
                "{document: {endpoint: 'BASE/asyncapi.json'}, operationId: nope}",
                "not found",
            ),
            ("{operationId: add}", "document"),
            ("{document: {}, operationId: add}", "channels"),
            (
                "{document: {endpoint: 'BASE/nonsense'}, operationId: add}",
                "parse",
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn older_asyncapi_calls_use_the_broker() {
    let base = serve().await;
    let broker = Arc::new(InMemoryBroker::new());
    let runtime = Runtime::builder()
        .with_policy(policy())
        .with_event_publisher(broker.clone())
        .with_event_consumer(broker.clone())
        .build()
        .unwrap();
    let out = call(
        &runtime,
        &base,
        "asyncapi",
        "{document: {endpoint: 'BASE/asyncapi.json'}, operationId: add, broker: true, \
         message: {a: 1}}",
    )
    .await
    .unwrap();
    assert_eq!(out["published"], true);

    let running = tokio::spawn({
        let (runtime, base) = (runtime.clone(), base.clone());
        async move {
            call(
                &runtime,
                &base,
                "asyncapi",
                "{document: {endpoint: 'BASE/asyncapi.json'}, operationId: read, broker: true, \
                 subscription: {filter: '${ .n > 1 }', consume: {count: 2}}}",
            )
            .await
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    for n in 1..=3 {
        let mut event = EventMessage::new(n.to_string(), "news", "news");
        event.data = Some(json!({ "n": n }));
        broker.publish(&event).await.unwrap();
    }
    let out = running.await.unwrap().unwrap();
    let text = out.to_string();
    assert!(
        text.contains("\"n\":2") && text.contains("\"n\":3"),
        "{text}"
    );
    assert!(!text.contains("\"n\":1"), "{text}");
}

#[tokio::test]
async fn a2a_faults() {
    refused(
        "a2a",
        &[
            ("{message: {}}", "endpoint"),
            ("{method: message/send, agentCard: {}}", "endpoint"),
            (
                "{method: message/send, agentCard: {endpoint: 'BASE/card-without-url'}}",
                "url",
            ),
            (
                "{method: message/send, agentCard: {endpoint: 'BASE/nonsense'}}",
                "agent card",
            ),
            ("{method: message/send, server: 'BASE/refuses'}", "JSON-RPC"),
            ("{method: message/send, server: 'BASE/broken'}", "500"),
            (
                "{endpoint: 'BASE/refuses', message: {text: hi}}",
                "json-rpc",
            ),
            ("{endpoint: 'BASE/broken', message: {text: hi}}", "500"),
            (
                "{endpoint: 'BASE/nonsense', message: {text: hi}}",
                "json-rpc",
            ),
        ],
    )
    .await;

    let base = serve().await;
    let out = call(
        &runtime(),
        &base,
        "a2a",
        "{endpoint: 'BASE/ok', message: {text: hi}, output: response}",
    )
    .await
    .unwrap();
    assert_eq!(out["statusCode"], 200);
}

#[tokio::test]
async fn mcp_faults() {
    refused(
        "mcp",
        &[
            (
                "{method: tools/list, transport: {http: {endpoint: 'BASE/refuses'}}}",
                "JSON-RPC",
            ),
            (
                "{method: tools/list, transport: {http: {endpoint: 'BASE/broken'}}}",
                "500",
            ),
            (
                "{method: tools/list, timeout: soon, \
                 transport: {http: {endpoint: 'BASE/x'}}}",
                "duration",
            ),
            ("{method: tools/list, transport: {}}", "transport"),
            (
                "{method: tools/list, transport: {stdio: {command: cat}}}",
                "cannot run",
            ),
        ],
    )
    .await;
}
