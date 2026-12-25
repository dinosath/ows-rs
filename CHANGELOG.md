# Changelog

## [Unreleased]

### Added

- Database nodes modelled on n8n's: `core.postgres`, `core.mysql`, `core.sqlite`,
  `core.microsoftSql`, `core.oracle` (behind the `oracle` feature), `core.redis` and
  `core.mongodb` (search indexes included), with shared credentials, TLS, SSH tunnels,
  connection reuse, bulk inserts and settings panels in the editor.
- A PostgreSQL trigger: `ows listen` and `ows_core_nodes::PostgresTrigger`.
- The `core.*` nodes run in `ows run` (`--files-dir`) and in any runtime through
  `ows_core_nodes::register`, not only in the playground. The crate `ows-nodes` is now
  `ows-core-nodes`.
- The editor can load schema, table and column names, for a host that answers
  `EditorEvent::ListDatabase`.
- The editor gives each query parameter of a database node its own input.
- `examples/workflows/sqlite-sales-report.yaml` shows a multi step SQLite workflow.

### Fixed

- `input.from`, `output.as` and `export.as` written as objects were ignored.
- Expressions nested in a `set` object, in gRPC `arguments` and in `listen` filters were
  not evaluated.
- A task skipped by `if` still followed its `then`.
- OpenAPI calls ignored a Swagger 2 `host` and `basePath`, and relative server URLs.
- `ows run` could not make the specification's gRPC call (`grpc-native` is now on).

### Changed

- `startswith` and `endswith` answer `false` for a value that is not a text, where jq
  fails.
- JavaScript scripts that call `readLine()` get one that reads standard input.
- `ows-axum`: Axum 0.8 integration. Workflows declaring
  `document.metadata.http` become custom routes (flat input mapping,
  `httpResponse` envelopes, RFC 9457 problem responses); a generic `/flow`
  runner API (exec sync/async, cancel, definitions, instances, health);
  pluggable `WorkflowExecutor` hook; `DynamicWorkflowRouter` hot reload;
  `WorkflowDirectoryLoader` with polling watcher; OpenAPI 3.1 generation; and
  an authors CRUD example that doubles as the test suite.
- `ows`: `Runtime::execute_with_id` and `ExecutionHandle::canceller`. Executions
  started with `Runtime::execute` now persist under the same id as the
  returned handle.
- `ows-dsl`: `document.metadata` is preserved by lifting it into the SDK's
  root `metadata` field during parsing.

### Fixed

- `ows` builds without warnings with `--no-default-features`.

- OWS runtime workspace with library-first architecture.
- `ows-core`: typed errors (ProblemDetails, WorkflowError), injectable
  clocks/RNG/UUIDs, `RuntimePolicy`, `ExecutionStore`, service/event/scheduler
  traits.
- `ows-expressions`: sandboxed jq-subset interpreter with strict/loose
  expression handling, interpolation, and property-based tests.
- `ows-dsl`: parsing (YAML/JSON), validation, and default normalization
  on top of the official `serverless_workflow_core` SDK.
- `ows`: scope-based execution engine, all twelve OWS task types,
  data-flow pipeline, flow directives, retries, timeouts, cancellation, and
  HTTP/OpenAPI function invokers.
- `ows-events`: CloudEvents, event matching, and an in-memory broker.
- `ows-scheduler`: scheduling abstractions and cron parsing.
- `ows-observability`: tracing and OWS lifecycle event emission.
- `ows-testing`: deterministic test helpers and fakes.
- `ows-cli`: `validate`, `compile`, `run`, `conformance` subcommands with
  a Gherkin CTK runner.
- `use.extensions` support: extension `before`/`after` tasks are compiled and
  executed around tasks of the extended type, guarded by `when`, with
  `then: exit` short-circuiting the extended task.
- `use.catalogs` support: a `CatalogResolver` trait plus static, filesystem and
  HTTP resolvers; imported components (including nested catalogs) are merged
  before compilation. `Runtime::resolve_definition` /
  `register_definition_resolved`.
- `use.secrets` support: a `SecretResolver` trait plus in-memory and
  environment resolvers; declared secrets are exposed as `$secrets` and
  references to undeclared secrets are rejected at compile time.
- End-to-end scheduling: `Runtime::start_schedules` fires `every`/`after`/
  `cron`/`on` triggers, returning a cancellable `ScheduleSet`.
- Listen correlation grouping: `expect` is evaluated against the workflow
  context and first-seen correlation values are shared across `all` filters.
- `listen.until` stop conditions (expression and strategy forms).
- Durable checkpoint/resume: the engine persists a per-top-level-task
  checkpoint and `Runtime::resume` continues a non-terminal execution.
- OpenTelemetry OTLP/HTTP JSON spans and metrics (in addition to logs) in
  `ows-observability-otel`.
- OTLP/gRPC exporters for logs, spans and metrics behind the `otlp-grpc`
  feature (`opentelemetry-proto` + `tonic`).
- Broker-based AsyncAPI transport (`transport.broker`) over the runtime's event
  publisher/consumer.
- Opt-in `TokioProcessRunner` that executes `run` shell/script tasks (and
  containers via Docker); the default stays deny-by-default.
- Native protobuf/HTTP-2 gRPC transport behind the `grpc-native` feature:
  runtime `.proto` compilation (`protox`), dynamic messages (`prost-reflect`)
  and unary calls over `tonic`. The `grpc` function dispatches to it when the
  call supplies a `proto` descriptor, else to the JSON/gateway adapter.
- Inline `for.in` collections are normalized so the official examples parse.
- CLI `run` opt-ins mirroring the library: `--allow-network`, `--allow-scripts`,
  `--allow-containers`, `--secret NAME=VALUE`, `--catalog ENDPOINT=PATH` and
  `--catalog-files`; catalogs are resolved through `register_definition_resolved`.
- HTTP catalog endpoints are now subject to the runtime network policy
  (deny-by-default); the `CatalogResolver` trait exposes `requires_network`.
- Acceptance tests driving the public CLI binary (validate/compile/run/secrets/
  catalogs/scripts/faults) and HTTP catalog boundary tests against a loopback
  server.
- Data-driven tests: the official OWS CTK features and examples are vendored
  and executed in offline CI, plus a case-file suite under
  `crates/ows/tests/fixtures/cases`.

### Conformance

- 12/12 deterministic OWS CTK scenarios pass against the vendored CTK, with no
  external checkout required.
- Network-dependent scenarios are skipped by default and can be enabled with
  `--include-network`.
