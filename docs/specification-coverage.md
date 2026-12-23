# Specification Coverage

This matrix tracks OWS 1.0.3 feature coverage. Status legend:

- ✅ Implemented
- 🚧 Partial / experimental
- ❌ Not implemented
- — Not applicable

"CTK" refers to the OWS Conformance Test Kit; deterministic scenarios are the
non-network ones.

| OWS Feature | Spec Section | Implemented | Unit Tests | Integration Tests | CTK | Notes |
|---|:---:|:---:|:---:|:---:|:---:|---|
| Workflow (document, input, output, timeout, evaluate) | Workflow | ✅ | ✅ | ✅ | ✅ | |
| Workflow `do` scope | Workflow | ✅ | ✅ | ✅ | ✅ | |
| Flow directives (`continue`/`exit`/`end`/name) | Flow Directive | ✅ | ✅ | ✅ | ✅ | including `catch.then` |
| `Set` task | Set | ✅ | ✅ | ✅ | ✅ | |
| `Do` task | Do | ✅ | ✅ | ✅ | ✅ | |
| `For` task (each/in/at/while) | For | ✅ | ✅ | ✅ | ✅ | |
| `Fork` task (parallel, compete) | Fork | ✅ | ✅ | ✅ | ✅ | `compete` default injected by DSL normalization |
| `Switch` task (when/then/default) | Switch | ✅ | ✅ | ✅ | ✅ | |
| `Try` task (catch, retry, do) | Try | ✅ | ✅ | ✅ | ✅ | |
| `Raise` task | Raise | ✅ | ✅ | ✅ | ✅ | |
| `Emit` task | Emit | ✅ | ✅ | ✅ | ✅ | |
| `Listen` task | Listen | ✅ | ✅ | ✅ | ✅ | `one`/`any`/`all`, `until`, `foreach`, correlation `from`/`expect` + grouping |
| `Wait` task | Wait | ✅ | ✅ | ✅ | ✅ | |
| `Call` task — HTTP | Call/HTTP | ✅ | ✅ | ✅ | 🚧 | network scenarios skip by default |
| `Call` task — OpenAPI | Call/OpenAPI | ✅ | ✅ | ✅ | 🚧 | network |
| `Call` task — gRPC | Call/gRPC | ✅ | ✅ | ✅ | — | JSON/gateway + native protobuf/HTTP-2 (`grpc-native`) |
| `Call` task — AsyncAPI | Call/AsyncAPI | 🚧 | ✅ | ✅ | — | AsyncAPI 2 and 3; `http` publishes directly, other protocols use the embedder's broker; `subscription.foreach` runs for each message as it arrives |
| `Call` task — A2A | Call/A2A | ✅ | ✅ | ✅ | — | `server` or `agentCard`; JSON and event-stream replies |
| `Call` task — MCP | Call/MCP | ✅ | ✅ | ✅ | — | streamable HTTP and `stdio` (needs a runner that allows programs) |
| `Run` task — workflow | Run/Workflow | ✅ | ✅ | ✅ | — | |
| `Run` task — shell/script/container | Run | ✅ | ✅ | ✅ | — | deny-by-default; `return`, `stdin`, shell `directory`, container `lifetime`/`pullPolicy`, named script arguments (see below) |
| Runtime expressions (jq, js) | Runtime Expressions | ✅ | ✅ | ✅ | ✅ | jq: sandboxed subset; `js`: QuickJS behind the `js` feature, native only |
| Input validation/transform | Data Flow | ✅ | ✅ | ✅ | ✅ | |
| Output transform/validation | Data Flow | ✅ | ✅ | ✅ | ✅ | |
| Export/context | Data Flow | ✅ | ✅ | ✅ | ✅ | |
| Workflow input/output schema | Schema | ✅ | ✅ | 🚧 | — | JSON Schema via `validation` feature |
| Retry policy | Retry | ✅ | ✅ | ✅ | 🚧 | a policy with no `limit` retries until the task succeeds or is cancelled |
| Timeout | Timeout | ✅ | ✅ | 🚧 | — | |
| Cancellation | Cancellation | ✅ | ✅ | 🚧 | — | |
| Events (CloudEvents, lifecycle) | Events | ✅ | ✅ | ✅ | — | in-memory broker |
| Event-driven scheduling | Schedule | ✅ | ✅ | ✅ | — | `Runtime::start_schedules` fires `on` triggers |
| Cron / every / after scheduling | Schedule | ✅ | ✅ | ✅ | — | fired end-to-end by `Runtime::start_schedules` |
| Authentication | Authentication | ✅ | ✅ | ✅ | 🚧 | `basic`, `bearer`, `digest`, `oauth2`, `oidc`; inline, `use.authentications` or secrets; `$authorization` |
| Secrets | Secrets | ✅ | ✅ | ✅ | — | `SecretResolver` (map/env); undeclared refs rejected at compile |
| Extensions | Extensions | ✅ | ✅ | ✅ | — | `before`/`after`/`when`; `then: exit` short-circuits |
| Catalogs | Catalogs | ✅ | ✅ | ✅ | — | `CatalogResolver` (static/file/HTTP), nested catalogs; `call` by URL or `name:version@catalog`; `default` catalog when the runtime is given one |
| Runtime policy (deny-by-default) | Security | ✅ | ✅ | ✅ | — | |
| Persistence (`ExecutionStore`) | Persistence | ✅ | ✅ | ✅ | — | in-memory + SQLite/Postgres/Redis; per-task checkpoints + `Runtime::resume` |
| Observability (tracing, lifecycle events) | Observability | ✅ | ✅ | ✅ | — | OTLP/HTTP JSON + OTLP/gRPC (`otlp-grpc`) logs, spans and metrics |

## Documented limitations

- The `grpc` function dispatches on the call arguments: with a `proto`
  descriptor it uses the native protobuf/HTTP-2 transport (the `grpc-native`
  feature; the `.proto` is compiled at runtime with `protox`, messages are
  dynamic `prost-reflect` messages, and the call is a unary `tonic` request over
  plaintext HTTP/2 — TLS is not bundled). Without `proto` it falls back to the
  JSON transcoding/gateway adapter. AsyncAPI supports both an HTTP channel
  binding and a broker-based transport (`transport.broker`) over the runtime's
  event publisher/consumer; A2A/MCP use HTTP/JSON transports.
- `run` container/script/shell require a `ProcessRunner` adapter and are
  deny-by-default. The opt-in `TokioProcessRunner` executes shell/scripts with
  `allow_scripts`, containers (Docker CLI) with `allow_containers`, and container
  volumes only with `allow_volumes`. Named script arguments become variables in
  JavaScript, Python and shell scripts. A container with `lifetime.cleanup:
  eventually` is deleted only while the runtime's process is still alive.
- Reading a local file through a `file://` address (a script's `source`, or a
  function) needs `RuntimePolicy::allow_file_access` (`--allow-files`). A gRPC
  `proto` given as a path is read without it.
- `listen` filters support `correlate` `from`/`expect` (with `expect` evaluated
  against the workflow context) and cross-event correlation *grouping*: for
  `all`, a first-seen key value becomes the expected value shared by subsequent
  filters unless a filter declares an explicit `expect`. The `until` stop
  condition is honored: an expression is evaluated against the events consumed
  so far, and a strategy stops once its filters match (the matching event is
  consumed).
- Scheduling triggers (`every`/`after`/`cron`/`on`) fire end-to-end via
  `Runtime::start_schedules`, which also registers each schedule with the
  configured `Scheduler` trait. A durable/distributed scheduler can still be
  layered on the trait for multi-node coordination.
- `ows-stores` provides durable `ExecutionStore` backends (SQLite by
  default; PostgreSQL and Redis behind features). The engine persists an
  execution's start record, per-top-level-task checkpoints (next index + scope
  input + context), terminal phase and lifecycle events. `Runtime::resume`
  reloads a non-terminal record and continues from the checkpoint, reusing the
  execution id; checkpoints are at top-level task boundaries. Store failures are
  logged, not fatal. Integration tests cover in-memory and SQLite resume.
- `ows-observability-otel` exports lifecycle events to an
  OpenTelemetry collector over OTLP/HTTP JSON as **logs, spans and metrics**,
  verified end to end against a loopback OTLP/HTTP collector, and over
  **OTLP/gRPC** behind the `otlp-grpc` feature (verified end to end against a
  `tonic` collector implementing the generated `LogsService`).
- `evaluate.language` is `jq` unless a workflow says `js` (or `javascript`).
  JavaScript runs on QuickJS behind the `js` feature, which `ows-cli` and the
  desktop playground turn on; without it, and on wasm, such a workflow is
  refused when it is compiled. `$` is the value an expression is evaluated on,
  and the arguments keep their names (`$context`, `$input`, ...). Each
  evaluation is limited to 64 MB and 5 seconds.
- A function called by URL or as `name:version@catalog` is fetched when the call
  runs, under the network policy, and sees neither the workflow's secrets and
  context nor its reusable components. `name:version@default` needs a catalog
  declared as `default`, or one given to the runtime
  (`with_default_catalog`, `ows-cli --default-catalog`). Functions may call
  each other 8 deep.
- A runtime expression can give any duration. In a schedule it is evaluated
  once, when the schedules are started, and sees only `$workflow.definition`
  and `$runtime`.
- Authentication: a new token is requested for every call (no caching). The
  specification names no property for a refresh token or an authorization code,
  so both grants read `subject.token`. `digest` supports MD5 and SHA-256 with
  `qop=auth`.
- Task nesting is bounded by the stack. On a 2 MB thread an unoptimized build
  runs 20 nested `do` tasks and overflows at about 24.
- `ows` builds for `wasm32-unknown-unknown`. There it has no process runner or
  native gRPC, forks take turns on one thread, redirects are followed by the
  browser, and remote JSON Schema references are not resolved.

## The Rust SDK

The pinned `serverless_workflow_core` model drops or rejects parts of the
specification, so the workspace builds a patched copy of it. The changes are
listed in [`vendor/serverless_workflow_core/PATCHES.md`](../vendor/serverless_workflow_core/PATCHES.md).
