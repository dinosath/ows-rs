# ows-axum

Serve OWS workflows over HTTP with [Axum](https://docs.rs/axum) 0.8.

- **Custom routes.** A workflow that declares `document.metadata.http` becomes a native Axum route, one workflow per endpoint.
- **Generic runner.** A quarkus-flow style API under a configurable prefix (default `/flow`) executes any workflow, lists definitions and executions, and cancels running executions.
- **RFC 9457 errors.** Workflow errors are returned as `application/problem+json`.
- **Static or hot-reloaded routers.** You can also load and watch a directory of workflow files.
- **OpenAPI 3.1.** A document is generated from the custom routes.

The `ows` engine does not depend on this crate or on Axum.

```rust,ignore
let runtime = std::sync::Arc::new(ows::Runtime::new());
let app: axum::Router = ows_axum::WorkflowRouterBuilder::new(runtime)
    .workflows(definitions)          // Vec<WorkflowDefinition>
    .build()?;                       // custom routes + /flow + /openapi.json
axum::serve(listener, app).await?;
```

A complete example is in [`examples/authors_crud`](examples/authors_crud/main.rs). It is a five-workflow authors CRUD API backed by an in-memory `authors.store` function. The same workflows are exercised by [`tests/authors_crud.rs`](tests/authors_crud.rs).

```sh
cargo run -p ows-axum --example authors_crud
```

## Workflow metadata

```yaml
document:
  dsl: '1.0.0'
  namespace: cms
  name: authors-read
  version: '1.0.0'
  metadata:
    enabled: true                 # optional, default true
    http:                         # optional: presence opts into a custom route
      path: /api/authors/{id}     # required, Axum 0.8 syntax
      method: GET                 # required, case-insensitive
      max_body_bytes: 2097152     # optional, default 2 MiB (413 when exceeded)
      include_request: false      # optional, default false
      visibility: public          # optional hint for host middleware
```

| Key | Meaning |
| --- | --- |
| `enabled` | When `false`, the custom route is not mounted and the runner answers `409 Conflict`. The definition is still listed with `"enabled": false`. A non-boolean value is a build error. |
| `http.path` | Must start with `/`. It cannot contain `?`, `#`, `//`, the old `:param` syntax, partial `{param}` segments or duplicate parameters. `{*rest}` is allowed only as the last segment. |
| `http.method` | One of `GET POST PUT PATCH DELETE HEAD OPTIONS`, normalized to upper case. |
| `http.max_body_bytes` | The body limit for this route. |
| `http.include_request` | When `true`, the workflow receives the raw request envelope instead of the flat input. See below. |
| `http.visibility` / `http.auth` | A free-form hint, also emitted as `x-ows-visibility` in OpenAPI. This crate does not enforce it. Add host middleware for that. |

The SDK model keeps workflow metadata at the root `metadata` field. `ows-dsl` lifts `document.metadata` into it when parsing, so both locations work. The runner's definition endpoints render it back under `document.metadata`.

`extract_http_binding(&def)` returns `Result<Option<HttpEndpointBinding>, BindingError>` if you need the binding without a router.

### Host constraints and conflicts

```rust,ignore
WorkflowRouterBuilder::new(runtime)
    .required_prefix("/api/")                 // every custom path must start with it
    .reserved_paths(["/admin", "/metrics"])   // these paths and everything under them are rejected
```

The runner prefix and the OpenAPI path are reserved automatically while they are enabled. Two enabled workflows on the same `(method, path)` are rejected with `BindingError::Conflict` instead of making Axum panic. The same applies to `/a/{id}` and `/a/{key}` on any methods. A disabled duplicate does not conflict.

## Request and response mapping (custom routes)

**Flat input (default).** The workflow receives a single JSON object that merges, in this order, **query params → body fields → path params**. Path params win, so the `{id}` in `/api/authors/{id}` cannot be spoofed by the body.

- The body may be JSON or `application/x-www-form-urlencoded`. An empty body becomes `{}`. Other content types get `415`.
- Repeated query or form keys become arrays.
- A non-object JSON body is passed as-is when there are no path or query params. Otherwise the request gets `400`.

| Request | Workflow input |
| --- | --- |
| `POST /api/authors` `{"name":"Ursula K. Le Guin","email":"ursula@example.com"}` | `{"name":"Ursula K. Le Guin","email":"ursula@example.com"}` |
| `GET /api/authors/42` | `{"id":"42"}` |
| `PUT /api/authors/42` `{"name":"Ursula Le Guin"}` | `{"id":"42","name":"Ursula Le Guin"}` |

**Request envelope (`include_request: true`).** Use this for webhooks that need headers or signatures:

```json
{ "request": { "method": "POST", "path": "/hooks/github", "params": {"source": "github"},
               "query": "delivery=1", "queryParams": {"delivery": "1"},
               "headers": {"x-hub-signature-256": "..."}, "body": {...}, "rawBody": "..." } }
```

`authorization`, `proxy-authorization`, `cookie`, `set-cookie`, `x-api-key`, `x-auth-token` and `x-csrf-token` are stripped by default. To keep or remove other headers, use `.header_policy(HeaderPolicy::default().allow(["authorization"]).deny(["x-internal"]))`.

**Responses.** By default the output is returned as `200 OK` JSON. A workflow can control the response by producing an envelope:

```yaml
output:
  as: '${ { httpResponse: { status: 201, headers: { location: ("/api/authors/" + .id) }, body: . } } }'
```

- `status` is the HTTP status. `204`, `304`, `1xx` and `HEAD` responses get an empty body.
- `headers` are copied, except hop-by-hop and framing headers (`connection`, `transfer-encoding`, `content-length`, `upgrade`, `te`, `trailer`, `keep-alive`, `proxy-*`, `host`), which are dropped.
- `body` is sent as JSON. If you set a non-JSON `content-type`, such as `text/html`, a string body is sent verbatim.

**Errors.** `WorkflowError`s are rendered as `application/problem+json`:

- An explicit, non-default status is honored, such as a raised `404`, `409` or `422`, or a function error with its own status.
- Otherwise validation maps to `400`, authentication to `401`, authorization to `403` and timeouts to `504`. Everything else maps to `500`.
- The `detail` of internal `5xx` errors that the workflow did not raise itself is replaced by a generic message, unless you call `.expose_internal_errors(true)`.
- Every problem carries an `instanceId` extension member.

Use `ows_axum::WorkflowErrorResponse` (`From<WorkflowError>`) in your own handlers.

## Generic runner API

The prefix defaults to `/flow`. Change it with `.runner_prefix("/q/flow")`, or turn the runner off with `.runner(false)`. Turn the custom routes off with `.custom_routes(false)`.

| Endpoint | Description |
| --- | --- |
| `POST {prefix}/exec/{ns}/{name}[/{version}]` | Executes the latest enabled semver version, or the given one. The request body is the workflow input (`{}` if empty). `?wait=true` returns `200` with the output. `?wait=false` returns `202` with `{instanceId, namespace, name, version, status}` and a `Location` header. With no `wait`, `.default_wait(bool)` decides, and it defaults to `false`. |
| `POST {prefix}/exec/{ns}/{name}[/{version}]/sync` | Synchronous shorthand. |
| `POST {prefix}/exec/{ns}/{name}[/{version}]/{instanceId}/cancel` | Cancels a running execution and returns `202`. The response is `404` for an unknown instance or a workflow mismatch, and `409` if the execution already finished. |
| `POST .../{instanceId}/suspend`, `.../resume` | `501 Not Implemented` (problem+json). The `ows` runtime cannot suspend running executions yet. |
| `GET {prefix}/definitions` | Lists every definition: namespace, name, version, title, summary, enabled and the http binding. |
| `GET {prefix}/definitions/{ns}/{name}[/{version}]` | Returns the latest or the given definition. Send `Accept: application/yaml` for YAML. JSON is the default. |
| `GET {prefix}/instances?namespace=&name=&version=&status=` | Lists execution records. `status` is one of `running`, `completed`, `faulted` or `cancelled`. |
| `GET {prefix}/instances/{ns}/{name}[/{version}]` | Lists the executions of one workflow. |
| `GET {prefix}/instances/{instanceId}` | Returns status, trigger, input, output, error and timestamps, or `404`. |
| `GET {prefix}/health` | Returns `{"status":"UP","workflows":n}`. Turn it off with `.health(false)`. |
| `GET /openapi.json` | The OpenAPI document. Move it with `.openapi(Some("/docs/openapi.json"))` or turn it off with `.openapi(None)`. |

Executions started through custom routes are recorded too, with `"trigger": "http"`.

`ows_core::ExecutionStore` has no listing API, so records are kept in an `InstanceStore`. The default is a bounded in-memory store. Plug in your own with `.instance_store(...)`. The instance id is also used as the runtime execution id, so records line up with the runtime's `ExecutionStore` checkpoints.

## Intercepting executions

Implement `WorkflowExecutor` to add database logging, tenant context or input/output rewriting. Then delegate to `RuntimeExecutor`:

```rust,ignore
#[async_trait::async_trait]
impl WorkflowExecutor for Audited {
    async fn execute(&self, runtime: &ows::Runtime, mut req: ExecutionRequest)
        -> Result<serde_json::Value, ows_core::WorkflowError> {
        // req.instance_id, req.workflow, req.input, req.trigger, req.headers, req.cancellation
        let out = RuntimeExecutor.execute(runtime, req).await;
        // persist `out` ...
        out
    }
}
WorkflowRouterBuilder::new(runtime).executor(Audited);
```

A closure `Fn(Runtime, ExecutionRequest) -> impl Future<Output = Result<Value, WorkflowError>>` also works as an executor.

## Hot reload and directory loading

```rust,ignore
let loader = WorkflowDirectoryLoader::new("/etc/workflows")
    .follow_symlinks(false)                     // default
    .watch_interval(Duration::from_secs(5));    // default
let dynamic = WorkflowRouterBuilder::new(runtime)
    .workflows(loader.load().definitions())
    .build_dynamic()?;
let app = Router::new().merge(dynamic.router());
let _watch = loader.watch(dynamic.clone());     // dropping the handle stops the watcher
// or call it yourself:
dynamic.sync(new_definitions)?;
```

- `DynamicWorkflowRouter::sync` builds a new router and swaps it in atomically. In-flight requests finish on the router they started on. If the new set is invalid (bad binding, route conflict, compile error), the sync returns an error and the previous router stays active.
- Execution records survive reloads.
- The loader recursively reads `.yaml`, `.yml` and `.json` files and skips hidden entries.
- Symlinks are skipped by default. This avoids double-loading Kubernetes ConfigMap mounts. Use `.follow_symlinks(true)` to follow them.
- Malformed or partially written files are logged and skipped. They are retried when they change.
- The watcher polls file modification times and sizes, and syncs whenever a file is added, changed or removed.
- `dynamic.router()` dispatches through a fallback service, so do not merge it into a router that sets its own fallback.

## OpenAPI 3.1

`generate_openapi(defs, &OpenApiInfo)` emits one operation per enabled workflow that has a binding. The generated `/openapi.json` route serves this document.

- `paths[path][method]` comes from `document.metadata.http`.
- `operationId` is `{namespace}_{name}`.
- `{param}` segments become required path parameters.
- For `POST`, `PUT` and `PATCH`, `input.schema` becomes the request body schema (JSON and form). Path parameter properties are removed from it, because flat input merges them in. For other methods, the remaining schema properties become query parameters.
- `output.schema` becomes the `2XX` response schema. If it describes an `httpResponse` envelope, its `body` schema is used. Errors are documented as `application/problem+json`.
