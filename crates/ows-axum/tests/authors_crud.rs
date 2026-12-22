//! The authors CRUD reference example, exercised end to end through both the
//! custom routes and the generic runner API.

#[path = "../examples/authors_crud/authors.rs"]
mod authors;
mod common;

use std::time::Duration;

use axum::Router;
use common::{call, get, send};
use http::{Method, Request, StatusCode};
use serde_json::json;

fn app() -> Router {
    let store = authors::AuthorStore::new();
    ows_axum::WorkflowRouterBuilder::from_runtime(store.runtime())
        .workflows(authors::definitions())
        .required_prefix("/api/")
        .build()
        .expect("authors router")
}

#[tokio::test]
async fn custom_routes_crud() {
    let app = app();

    let r = get(&app, "/api/authors").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), json!([]));

    // Missing required field → 400 problem+json from input.schema.
    let r = call(
        &app,
        Method::POST,
        "/api/authors",
        Some(json!({ "name": "No Email" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    assert_eq!(r.content_type(), "application/problem+json");
    assert_eq!(r.json()["status"], 400);

    let r = call(
        &app,
        Method::POST,
        "/api/authors",
        Some(json!({ "name": "Ursula K. Le Guin", "email": "ursula@example.com" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let created = r.json();
    let id = created["id"].as_str().expect("generated id").to_string();
    assert_eq!(created["name"], "Ursula K. Le Guin");
    assert_eq!(created["email"], "ursula@example.com");
    assert!(created.get("bio").is_none());
    assert_eq!(
        r.headers.get("location").unwrap(),
        &format!("/api/authors/{id}")
    );

    let r = get(&app, "/api/authors").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), json!([created]));

    let r = get(&app, &format!("/api/authors/{id}")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), created);

    let r = get(&app, "/api/authors/999").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.content_type(), "application/problem+json");
    assert_eq!(r.json()["title"], "Author Not Found");

    let r = call(
        &app,
        Method::PUT,
        &format!("/api/authors/{id}"),
        Some(json!({ "name": "Ursula Le Guin", "email": "ursula@example.com" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        r.json(),
        json!({ "id": id, "name": "Ursula Le Guin", "email": "ursula@example.com" })
    );

    // The path id wins over a spoofed body id.
    let r = call(
        &app,
        Method::PUT,
        "/api/authors/999",
        Some(json!({ "id": id, "name": "X", "email": "x@example.com" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.content_type(), "application/problem+json");

    let r = call(&app, Method::DELETE, &format!("/api/authors/{id}"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(r.body.is_empty());

    let r = get(&app, &format!("/api/authors/{id}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = call(&app, Method::DELETE, &format!("/api/authors/{id}"), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn generic_runner_against_the_same_workflows() {
    let app = app();

    let r = get(&app, "/flow/definitions").await;
    assert_eq!(r.status, StatusCode::OK);
    let defs = r.json();
    let mut names: Vec<String> = defs
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            format!(
                "{}/{}",
                d["namespace"].as_str().unwrap(),
                d["name"].as_str().unwrap()
            )
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "cms/authors-create",
            "cms/authors-delete",
            "cms/authors-list",
            "cms/authors-read",
            "cms/authors-update"
        ]
    );
    let read = defs
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "authors-read")
        .unwrap();
    assert_eq!(read["enabled"], true);
    assert_eq!(read["http"]["path"], "/api/authors/{id}");
    assert_eq!(read["http"]["method"], "GET");

    let r = get(&app, "/flow/definitions/cms/authors-create").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.content_type().starts_with("application/json"));
    let def = r.json();
    assert_eq!(def["document"]["name"], "authors-create");
    assert_eq!(def["document"]["metadata"]["http"]["path"], "/api/authors");

    let r = send(
        &app,
        Request::builder()
            .uri("/flow/definitions/cms/authors-create")
            .header("accept", "application/yaml")
            .body(axum::body::Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.content_type(), "application/yaml");
    let yaml: serde_json::Value = serde_yaml::from_str(&r.text()).unwrap();
    assert_eq!(yaml["document"]["name"], "authors-create");
    assert_eq!(yaml["document"]["metadata"]["http"]["method"], "POST");

    let r = get(&app, "/flow/definitions/cms/authors-create/1.0.0").await;
    assert_eq!(r.status, StatusCode::OK);
    let r = get(&app, "/flow/definitions/cms/authors-create/9.9.9").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // Synchronous execution: the body is the workflow input as-is. The
    // runner returns the raw workflow output (including any envelope).
    let r = call(
        &app,
        Method::POST,
        "/flow/exec/cms/authors-create?wait=true",
        Some(json!({ "name": "N. K. Jemisin", "email": "nk@example.com" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["httpResponse"]["body"]["name"], "N. K. Jemisin");

    let r = call(
        &app,
        Method::POST,
        "/flow/exec/cms/authors-create/1.0.0/sync",
        Some(json!({ "name": "Octavia E. Butler", "email": "octavia@example.com" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["httpResponse"]["status"], 201);

    let r = call(
        &app,
        Method::POST,
        "/flow/exec/cms/authors-create/sync",
        Some(json!({ "name": "missing email" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.content_type(), "application/problem+json");

    // Both authors are visible through the custom route.
    let r = get(&app, "/api/authors").await;
    assert_eq!(r.json().as_array().unwrap().len(), 2);

    // Asynchronous execution.
    let r = call(&app, Method::POST, "/flow/exec/cms/authors-list", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let accepted = r.json();
    let instance_id = accepted["instanceId"].as_str().unwrap().to_string();
    assert_eq!(accepted["namespace"], "cms");
    assert_eq!(accepted["name"], "authors-list");
    assert_eq!(accepted["version"], "1.0.0");
    assert_eq!(accepted["status"], "running");
    assert_eq!(
        r.headers.get("location").unwrap(),
        &format!("/flow/instances/{instance_id}")
    );

    let mut record = serde_json::Value::Null;
    for _ in 0..100 {
        let r = get(&app, &format!("/flow/instances/{instance_id}")).await;
        assert_eq!(r.status, StatusCode::OK);
        record = r.json();
        if record["status"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(record["status"], "completed");
    assert_eq!(record["instanceId"], instance_id);
    assert_eq!(record["output"].as_array().unwrap().len(), 2);
    assert!(record["startedAt"].is_string());
    assert!(record["completedAt"].is_string());

    let r = get(&app, "/flow/instances/cms/authors-list").await;
    assert_eq!(r.status, StatusCode::OK);
    let list = r.json();
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["instanceId"] == instance_id));

    // One run from `GET /api/authors`, one from the runner.
    let r = get(&app, "/flow/instances/cms/authors-list/1.0.0").await;
    let triggers: Vec<_> = r
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["trigger"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(triggers, ["http", "runner"]);
    let r = get(&app, "/flow/instances?namespace=cms&status=faulted").await;
    assert_eq!(
        r.json().as_array().unwrap().len(),
        1,
        "the invalid create faulted"
    );
    let r = get(&app, "/flow/instances").await;
    assert!(r.json().as_array().unwrap().len() >= 4);
    let r = get(&app, "/flow/instances/does-not-exist").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = call(&app, Method::POST, "/flow/exec/cms/nope?wait=true", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = get(&app, "/flow/health").await;
    assert_eq!(r.json()["status"], "UP");
}

#[tokio::test]
async fn openapi_documents_the_authors_routes() {
    let app = app();
    let r = get(&app, "/openapi.json").await;
    assert_eq!(r.status, StatusCode::OK);
    let doc = r.json();
    assert_eq!(doc["openapi"], "3.1.0");

    let paths = &doc["paths"];
    for (path, method, op_id) in [
        ("/api/authors", "post", "cms_authors_create"),
        ("/api/authors", "get", "cms_authors_list"),
        ("/api/authors/{id}", "get", "cms_authors_read"),
        ("/api/authors/{id}", "put", "cms_authors_update"),
        ("/api/authors/{id}", "delete", "cms_authors_delete"),
    ] {
        let op = &paths[path][method];
        assert_eq!(op["operationId"], op_id, "{method} {path}");
        if path.contains("{id}") {
            let params = op["parameters"].as_array().unwrap();
            assert!(params
                .iter()
                .any(|p| p["name"] == "id" && p["in"] == "path" && p["required"] == true));
        }
    }
    assert_eq!(paths.as_object().unwrap().len(), 2);

    let schema =
        &paths["/api/authors"]["post"]["requestBody"]["content"]["application/json"]["schema"];
    for field in ["name", "email", "bio"] {
        assert!(schema["properties"].get(field).is_some(), "{field}");
    }
    assert_eq!(schema["required"], json!(["name", "email"]));

    // `id` comes from the path, so it is not part of the PUT body.
    let put =
        &paths["/api/authors/{id}"]["put"]["requestBody"]["content"]["application/json"]["schema"];
    assert!(put["properties"].get("id").is_none());
    assert_eq!(put["required"], json!(["name", "email"]));

    let list =
        &paths["/api/authors"]["get"]["responses"]["2XX"]["content"]["application/json"]["schema"];
    assert_eq!(list["type"], "array");
}

#[tokio::test]
async fn directory_loader_finds_the_example_workflows() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/authors_crud/workflows");
    let report = ows_axum::WorkflowDirectoryLoader::new(dir).load();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.workflows.len(), 5);
}
