//! Every authentication scheme of the specification, against a local server.

#![cfg(feature = "http")]

use std::sync::{Arc, Mutex};

use ows::Runtime;
use ows_core::RuntimePolicy;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct Seen {
    path: String,
    head: String,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// Serves a token endpoint, a discovery document, a digest-protected path and an
/// OpenAPI document; anything else answers with what it was sent.
async fn serve() -> (String, Log) {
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
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let request = Seen { path, head, body };
            seen.lock().unwrap().push(request.clone());

            let authorization = request.header("authorization").map(str::to_string);
            let (status, extra, reply) = match request.path.as_str() {
                "/oauth2/token" | "/custom/token" | "/oidc/token" => (
                    "200 OK",
                    "",
                    json!({"access_token": "issued", "token_type": "Bearer"}),
                ),
                "/denied/oauth2/token" => (
                    "401 Unauthorized",
                    "",
                    json!({"error": "invalid_client", "error_description": "secret was hush"}),
                ),
                "/realm/.well-known/openid-configuration" => (
                    "200 OK",
                    "",
                    json!({"token_endpoint": format!("{origin}/oidc/token")}),
                ),
                "/digest?x=1" if authorization.is_none() => (
                    "401 Unauthorized",
                    "WWW-Authenticate: Digest realm=\"r\", qop=\"auth\", nonce=\"n\"\r\n",
                    json!({}),
                ),
                "/openapi.json" => (
                    "200 OK",
                    "",
                    json!({
                        "servers": [{"url": origin}],
                        "paths": {"/pets": {"get": {"operationId": "pets"}}}
                    }),
                ),
                _ => (
                    "200 OK",
                    "",
                    json!({"authorization": authorization, "body": request.body}),
                ),
            };
            let reply = reply.to_string();
            let response = format!(
                "HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (base, log)
}

/// Runs a workflow whose body is `yaml`, with `BASE` replaced by the server.
async fn run(base: &str, yaml: &str) -> Result<Value, ows_core::WorkflowError> {
    let runtime = Runtime::builder()
        .with_policy(RuntimePolicy {
            allow_network: true,
            ..Default::default()
        })
        .with_secrets([
            (
                "login",
                r#"{"username":"ada","password":"${ not evaluated }"}"#,
            ),
            ("key", "raw-key"),
        ])
        .build()
        .unwrap();
    let document = format!(
        "document:\n  dsl: '1.0.3'\n  namespace: default\n  name: auth\n  version: '1.0.0'\n{}",
        yaml.replace("BASE", base)
    );
    let definition = ows_dsl::from_yaml(&document).unwrap();
    let workflow = runtime.register_definition(&definition).unwrap();
    runtime.run(workflow, json!({"who": "ada"})).await
}

fn call(authentication: &str) -> String {
    format!(
        "do:\n  - get:\n      call: http\n      with:\n        method: get\n        \
         endpoint:\n          uri: BASE/echo\n          authentication: {authentication}\n"
    )
}

#[tokio::test]
async fn basic_and_bearer_from_values_expressions_names_and_secrets() {
    let (base, _log) = serve().await;
    let out = run(
        &base,
        &call("{basic: {username: '${ .who }', password: p}}"),
    )
    .await
    .unwrap();
    assert_eq!(out["authorization"], "Basic YWRhOnA=");

    let named = format!(
        "use:\n  authentications:\n    mine:\n      bearer:\n        token: named\n{}",
        call("{use: mine}")
    );
    let out = run(&base, &named).await.unwrap();
    assert_eq!(out["authorization"], "Bearer named");

    let secret = format!(
        "use:\n  secrets: [login, key]\n{}",
        call("{basic: {use: login}}")
    );
    let out = run(&base, &secret).await.unwrap();
    // What the secret holds is sent as written, never evaluated.
    assert_eq!(
        out["authorization"],
        "Basic YWRhOiR7IG5vdCBldmFsdWF0ZWQgfQ=="
    );

    let token = format!("use:\n  secrets: [key]\n{}", call("{bearer: {use: key}}"));
    let out = run(&base, &token).await.unwrap();
    assert_eq!(out["authorization"], "Bearer raw-key");

    assert!(run(&base, &call("{use: nobody}")).await.is_err());
    assert!(run(&base, &call("{bearer: {use: key}}")).await.is_err());
}

#[tokio::test]
async fn digest_answers_the_challenge() {
    let (base, log) = serve().await;
    let yaml = call("{digest: {username: ada, password: p}}").replace("/echo", "/digest?x=1");
    let out = run(&base, &yaml).await.unwrap();
    let header = out["authorization"].as_str().unwrap();
    assert!(header.starts_with("Digest username=\"ada\", realm=\"r\", nonce=\"n\""));
    assert!(header.contains("uri=\"/digest?x=1\""), "{header}");
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn oauth2_fetches_a_token_first() {
    let (base, log) = serve().await;
    let out = run(
        &base,
        &call(
            "{oauth2: {authority: BASE, grant: client_credentials, \
             client: {id: me, secret: hush}, scopes: [a, b]}}",
        ),
    )
    .await
    .unwrap();
    assert_eq!(out["authorization"], "Bearer issued");
    let token = log.lock().unwrap()[0].clone();
    assert_eq!(token.path, "/oauth2/token");
    for field in [
        "grant_type=client_credentials",
        "client_id=me",
        "client_secret=hush",
        "scope=a+b",
    ] {
        assert!(token.body.contains(field), "{}", token.body);
    }

    let out = run(
        &base,
        &call(
            "{oauth2: {authority: BASE, endpoints: {token: /custom/token}, grant: password, \
             username: u, password: p, request: {encoding: application/json}, \
             client: {id: me, secret: hush, authentication: client_secret_basic}}}",
        ),
    )
    .await
    .unwrap();
    assert_eq!(out["authorization"], "Bearer issued");
    let token = log.lock().unwrap()[2].clone();
    assert_eq!(token.path, "/custom/token");
    assert_eq!(token.header("authorization"), Some("Basic bWU6aHVzaA=="));
    let body: Value = serde_json::from_str(&token.body).unwrap();
    assert_eq!(body["grant_type"], "password");
    assert!(body.get("client_secret").is_none());
}

#[tokio::test]
async fn oidc_discovers_the_token_endpoint() {
    let (base, log) = serve().await;
    let named = format!(
        "use:\n  authentications:\n    login:\n      oidc:\n        \
         authority: BASE/realm\n        grant: client_credentials\n        \
         client: {{id: me, secret: hush}}\n{}",
        call("{use: login}")
    );
    let out = run(&base, &named).await.unwrap();
    assert_eq!(out["authorization"], "Bearer issued");
    let paths: Vec<_> = log.lock().unwrap().iter().map(|s| s.path.clone()).collect();
    assert_eq!(
        paths,
        [
            "/realm/.well-known/openid-configuration",
            "/oidc/token",
            "/echo"
        ]
    );
}

#[tokio::test]
async fn a_refused_token_request_is_an_authentication_error_without_the_reply() {
    let (base, _log) = serve().await;
    let error = run(
        &base,
        &call(
            "{oauth2: {authority: BASE/denied, grant: client_credentials, \
             client: {id: me, secret: hush}}}",
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(error.problem.status, 401);
    let detail = error.problem.detail.clone().unwrap_or_default();
    assert!(detail.contains("invalid_client"), "{detail}");
    assert!(!detail.contains("hush"), "{detail}");
    assert!(error.problem.type_.ends_with("/authentication"));
}

#[tokio::test]
async fn openapi_signs_in_for_the_document_and_the_operation() {
    let (base, log) = serve().await;
    let yaml = "do:\n  - pets:\n      call: openapi\n      with:\n        document:\n          \
                endpoint:\n            uri: BASE/openapi.json\n            \
                authentication: {bearer: {token: doc}}\n        operationId: pets\n        \
                authentication: {bearer: {token: op}}\n";
    let out = run(&base, yaml).await.unwrap();
    assert_eq!(out["authorization"], "Bearer op");
    assert_eq!(
        log.lock().unwrap()[0].header("authorization"),
        Some("Bearer doc")
    );
}

#[tokio::test]
async fn text_bodies_are_sent_as_written_and_responses_do_not_repeat_credentials() {
    let (base, _log) = serve().await;
    let yaml = "do:\n  - post:\n      call: http\n      with:\n        method: post\n        \
                headers: {Content-Type: text/plain}\n        body: 'hi ${ .who }'\n        \
                output: response\n        endpoint:\n          uri: BASE/echo\n          \
                authentication: {bearer: {token: hush}}\n";
    let out = run(&base, yaml).await.unwrap();
    assert_eq!(out["content"]["body"], "hi ada");
    assert_eq!(out["content"]["authorization"], "Bearer hush");
    assert!(!out["request"].to_string().contains("hush"), "{out}");

    let raw = yaml.replace("output: response", "output: raw");
    let out = run(&base, &raw).await.unwrap();
    assert!(out.is_string(), "{out}");
}

/// A declared policy goes through the SDK's model, which used to write `token`
/// as `encoding`.
#[tokio::test]
async fn a_declared_token_exchange_sends_the_subject_and_actor() {
    let (base, log) = serve().await;
    let out = run(
        &base,
        "use:
  authentications:
    exchange:
      oauth2:
        authority: BASE
        grant: 'urn:ietf:params:oauth:grant-type:token-exchange'
        client: { id: me, secret: hush }
        subject: { token: s-token, type: s-type }
        actor: { token: a-token, type: a-type }
do:
  - it:
      call: http
      with:
        method: get
        endpoint: { uri: BASE/echo, authentication: { use: exchange } }
",
    )
    .await
    .unwrap();
    assert_eq!(out["authorization"], "Bearer issued");
    let body = log.lock().unwrap()[0].body.clone();
    for field in ["subject_token=s-token", "actor_token=a-token"] {
        assert!(body.contains(field), "{body}");
    }
}

#[tokio::test]
async fn expressions_see_how_the_task_signed_in() {
    let (base, log) = serve().await;
    let out = run(
        &base,
        "do:
  - it:
      call: http
      with:
        method: post
        endpoint:
          uri: BASE/echo
          authentication:
            oauth2: { authority: BASE, grant: client_credentials, client: { id: me, secret: hush } }
        body: '${ $authorization.parameter }'
      output:
        as: '${ {sent: ., as: $authorization.scheme} }'
",
    )
    .await
    .unwrap();
    assert_eq!(out["as"], "Bearer");
    assert_eq!(out["sent"]["authorization"], "Bearer issued");
    assert!(out["sent"]["body"].as_str().unwrap().contains("issued"));
    // The token read by the expression is the one the request was sent with.
    let tokens = log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.path == "/oauth2/token")
        .count();
    assert_eq!(tokens, 1);
}

/// Runs one OAuth 2.0 call with `extra` properties and gives the token
/// request it made.
async fn token_request(extra: &str) -> Seen {
    let (base, log) = serve().await;
    let policy = format!("{{oauth2: {{authority: BASE, {extra}}}}}");
    let out = run(&base, &call(&policy)).await.unwrap();
    assert_eq!(out["authorization"], "Bearer issued", "{extra}");
    let request = log.lock().unwrap()[0].clone();
    request
}

#[tokio::test]
async fn every_grant_sends_its_own_fields() {
    for (extra, fields) in [
        (
            "grant: refresh_token, subject: {token: r1, type: t}",
            vec!["grant_type=refresh_token", "refresh_token=r1"],
        ),
        (
            "grant: authorization_code, subject: {token: c1, type: t}",
            vec!["grant_type=authorization_code", "code=c1"],
        ),
        (
            "grant: client_credentials, audiences: [one, two]",
            vec!["audience=one", "audience=two"],
        ),
    ] {
        let body = token_request(extra).await.body;
        for field in fields {
            assert!(body.contains(field), "{field} is missing from {body}");
        }
    }
}

#[tokio::test]
async fn a_client_signs_in_the_way_it_says() {
    let body = token_request(
        "grant: client_credentials, \
         client: {id: me, secret: hush, authentication: client_secret_jwt}",
    )
    .await
    .body;
    assert!(body.contains("client_assertion="), "{body}");
    assert!(body.contains("jwt-bearer"), "{body}");
    assert!(!body.contains("client_secret="), "{body}");

    let body = token_request(
        "grant: client_credentials, \
         client: {id: me, assertion: signed, authentication: private_key_jwt}",
    )
    .await
    .body;
    assert!(body.contains("client_assertion=signed"), "{body}");
    assert!(body.contains("client_id=me"), "{body}");

    let body = token_request(
        "grant: client_credentials, client: {id: me, secret: hush, authentication: none}",
    )
    .await
    .body;
    assert!(body.contains("client_id=me"), "{body}");
    assert!(!body.contains("hush"), "{body}");
}

#[tokio::test]
async fn a_policy_that_cannot_be_used_says_why() {
    let (base, _log) = serve().await;
    for (policy, wanted) in [
        ("{oauth2: {authority: BASE, grant: magic}}", "magic"),
        ("{oauth2: {authority: BASE, grant: password}}", "username"),
        ("{oauth2: {authority: BASE}}", "grant"),
        ("{oauth2: {grant: client_credentials}}", "authority"),
        (
            "{oauth2: {authority: BASE, grant: client_credentials, \
             client: {id: me, authentication: handshake}}}",
            "handshake",
        ),
        (
            "{oidc: {authority: BASE, grant: client_credentials}}",
            "token_endpoint",
        ),
        ("{kerberos: {}}", "kerberos"),
    ] {
        let error = run(&base, &call(policy)).await.unwrap_err();
        let text = format!("{error:?}");
        // The model refuses a scheme it does not know before the run does.
        assert!(
            text.contains(wanted) || wanted == "kerberos",
            "{policy}: {text}"
        );
    }

    // A secret has to hold the scheme's properties, unless it is a bearer token.
    let yaml = format!("use:\n  secrets: [key]\n{}", call("{basic: {use: key}}"));
    let error = run(&base, &yaml).await.unwrap_err();
    assert!(format!("{error:?}").contains("JSON object"), "{error:?}");
}

#[tokio::test]
async fn a_digest_policy_leaves_an_open_door_alone() {
    let (base, log) = serve().await;
    let out = run(&base, &call("{digest: {username: ada, password: p}}"))
        .await
        .unwrap();
    assert_eq!(out["authorization"], Value::Null);
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_embedder_can_ask_for_the_header_a_policy_gives() {
    let (base, _log) = serve().await;
    let runtime = Runtime::builder()
        .with_policy(RuntimePolicy {
            allow_network: true,
            ..Default::default()
        })
        .build()
        .unwrap();
    let header = |policy: Value, url: String, challenge: Option<&'static str>| {
        let runtime = runtime.clone();
        async move {
            runtime
                .authorization_header(&policy, "get", &url, challenge)
                .await
        }
    };
    let echo = format!("{base}/echo?q=1");
    assert_eq!(
        header(json!({"bearer": {"token": "t"}}), echo.clone(), None)
            .await
            .unwrap()
            .as_deref(),
        Some("Bearer t")
    );
    let oauth = json!({"oauth2": {"authority": base, "grant": "client_credentials"}});
    assert_eq!(
        header(oauth, echo.clone(), None).await.unwrap().as_deref(),
        Some("Bearer issued")
    );

    // Digest has nothing to say until the server has asked.
    let digest = json!({"digest": {"username": "ada", "password": "p"}});
    for challenge in [None, Some("Basic realm=\"r\"")] {
        assert_eq!(
            header(digest.clone(), echo.clone(), challenge)
                .await
                .unwrap(),
            None
        );
    }
    let answer = header(
        digest.clone(),
        echo.clone(),
        Some("Digest realm=\"r\", nonce=\"n\", algorithm=SHA-256, opaque=\"o\""),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(answer.contains("uri=\"/echo?q=1\""), "{answer}");
    assert!(answer.contains("opaque=\"o\""), "{answer}");
    let session = header(
        digest.clone(),
        echo.clone(),
        Some("Digest realm=\"r\", nonce=\"n\", qop=\"auth\", algorithm=MD5-sess"),
    )
    .await
    .unwrap();
    assert!(session.unwrap().contains("qop=auth"));

    for challenge in [
        "Digest realm=\"r\", nonce=\"n\", algorithm=SHA-1",
        "Digest realm=\"r\", nonce=\"n\", qop=\"auth-int\"",
    ] {
        assert!(header(digest.clone(), echo.clone(), Some(challenge))
            .await
            .is_err());
    }
    assert!(header(
        digest,
        "not a url".into(),
        Some("Digest realm=\"r\", nonce=\"n\"")
    )
    .await
    .is_err());
}
