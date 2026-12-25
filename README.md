# ows-rust

A production-grade, library-first Rust runtime for the
[Open Workflow Specification](https://open-workflow-specification.org/) (OWS).

`ows-rust` loads OWS workflow definitions (YAML/JSON), validates them,
compiles them into an executable internal representation, and executes them
asynchronously with support for runtime expressions, tasks, events, scheduling,
retries, timeouts, cancellation and observability. The execution engine is
independent of HTTP frameworks, databases, message brokers and cloud providers;
those are adapters behind stable core traits.

## Status

- **Specification compliant**: core DSL model mirrors OWS **1.0.3**.
- **Implemented**: all twelve OWS task types (`set`, `do`, `for`, `fork`,
  `switch`, `try`, `emit`, `listen`, `raise`, `run`, `call`, `wait`), the jq
  runtime expression engine (and JavaScript behind the `js` feature), data-flow pipeline, retries, timeouts, flow
  directives, lifecycle events, and an in-memory event broker. The `listen`
  task supports `one`/`any`/`all` consumption with `foreach` iteration and
  correlation grouping, and the `call` task bundles HTTP, OpenAPI, gRPC,
  AsyncAPI, A2A and MCP function adapters. The full `use` component collection
  is honoured: reusable functions/errors/retries/timeouts, `extensions`,
  `catalogs` and `secrets`.
- **Scheduling**: `schedule.every`/`after`/`cron`/`on` triggers are executed
  end-to-end via `Runtime::start_schedules`.
- **Conformance**: the vendored deterministic OWS CTK scenarios (12/12) pass.
  Network scenarios are skipped by default and can be enabled with
  `--include-network`.
- **Durability & observability**: durable `ExecutionStore` adapters (SQLite,
  PostgreSQL, Redis) live in `ows-stores`, and the engine persists each
  execution's start record, per-task checkpoints, terminal phase and lifecycle
  events through the configured store, so interrupted executions can be resumed
  with `Runtime::resume`. `ows-observability-otel` exports lifecycle
  logs, spans and metrics over OTLP/HTTP JSON, and OTLP/gRPC behind the
  `otlp-grpc` feature.
- **Experimental / opt-in transports**: the `grpc` adapter targets gRPC services
  exposed through a JSON/gateway endpoint, and (behind the `grpc-native`
  feature) natively over protobuf/HTTP-2 by compiling the workflow's `.proto` at
  runtime. The AsyncAPI adapter publishes over an HTTP channel binding or a
  broker-based transport. Container/script/shell `run` processes are
  deny-by-default behind the `ProcessRunner` policy.

See [`docs/specification-coverage.md`](docs/specification-coverage.md) for the
full feature matrix.

## Architecture

This is a Cargo workspace. The runtime is library-first; a thin CLI and a
conformance runner sit on top of the library.

```text
ows/
├── crates/
│   ├── ows-core/          # core traits, errors, policy, clocks, stores
│   ├── ows-expressions/   # sandboxed jq-subset expression engine
│   ├── ows-dsl/           # parsing + validation on the official SDK
│   ├── ows-events/        # CloudEvents, matching, in-memory broker
│   ├── ows-scheduler/     # scheduling abstractions + cron
│   ├── ows-observability/ # tracing + lifecycle event emission
│   ├── ows-observability-otel/ # OTLP/HTTP + OTLP/gRPC exporters
│   ├── ows-stores/        # durable ExecutionStore adapters (SQLite/Postgres/Redis)
│   ├── ows/               # compilation + execution engine
│   ├── ows-testing/       # deterministic test helpers and fakes
│   ├── ows-axum/          # Axum routes, /flow runner API, hot reload, OpenAPI
│   └── ows-cli/           # validate / compile / run / conformance
├── tests/
│   ├── conformance/               # CTK runner and fixtures
│   ├── integration/               # workflow execution tests
│   └── regression/                # regression tests
├── benches/                       # criterion benchmarks
└── docs/
```

The definition model uses the official
[`serverless_workflow_core`](https://github.com/open-workflow-specification/sdk-rust)
SDK as the primary representation of OWS workflow definitions, as a
[patched copy](vendor/serverless_workflow_core/PATCHES.md) in `vendor/`. The runtime
introduces its own optimized, executable IR while preserving the exact semantics
of the original definition.

See [`docs/architecture.md`](docs/architecture.md) and
[`docs/execution-model.md`](docs/execution-model.md) for details.

## Supported OWS version

`1.0.3`

## Installation

Clone this repository and build the workspace; the SDK is included:

```sh
cargo build --workspace
cargo test --workspace
```

## Basic usage

```rust,ignore
use ows::{Runtime, Workflow};

let runtime = Runtime::new();
let workflow = Workflow::from_yaml(yaml)?;
let output = runtime.run(&workflow, input).await?;
```

For custom invokers, policies, clocks, or adapters, use the builder API:

```rust,ignore
use ows::Runtime;

let runtime = Runtime::builder().register_function("name", invoker).build()?;
```

## Example workflow

```yaml
document:
  dsl: '1.0.3'
  namespace: examples
  name: greet
  version: '0.1.0'
do:
  - buildGreeting:
      set:
        greeting: '${ "Hello, \(.name)!" }'
```

```rust,ignore
let def = ows_dsl::from_yaml(yaml)?;
let report = ows_dsl::validate(&def);
assert!(report.is_valid());

let runtime = Runtime::builder().build()?;
let wf = runtime.register_definition(&def)?;
let out = runtime.run(wf, json!({ "name": "World" })).await?;
assert_eq!(out, json!({ "greeting": "Hello, World!" }));
```

## CLI

```sh
# A thin wrapper around the library.
cargo run -p ows-cli -- validate workflow.yaml
cargo run -p ows-cli -- compile workflow.yaml
cargo run -p ows-cli -- run workflow.yaml --input input.yaml
cargo run -p ows-cli -- conformance --ctk <path-to-ctk-features>
```

`run` accepts the same opt-ins as the library, so capabilities stay
deny-by-default:

```sh
cargo run -p ows-cli -- run workflow.yaml \
  --allow-network \
  --allow-scripts \
  --allow-files \
  --allow-volumes \
  --default-catalog ./catalog \
  --secret token=abc123 \
  --catalog https://catalog.example/components=./catalog.yaml
```

## Playground

Open the [OWS workflow playground on GitHub Pages](https://dinosath.github.io/ows-rs/).
The playground is a GPUI app that runs in two ways from the repository root:

```sh
# Desktop app (needs a display)
cargo run -p ows-playground

# Web app, served at http://127.0.0.1:8080/ (needs Trunk and the wasm target)
cargo install trunk --locked
rustup target add wasm32-unknown-unknown
cd playground && trunk serve --open false
```

### n8n core nodes

The playground's node library offers n8n's core nodes in OWS form: an OWS task where one
fits (`set`, `switch`, `for`, `wait`, `raise`, `run`, `call: http`, `mcp`, `a2a`), and otherwise
`call: core.<name>`. The `core.*` functions come from `crates/ows-core-nodes` and run in
`ows run`, in the playground and in any program that embeds the runtime:

```rust
let session = ows_core_nodes::Session::default()
    .with_network(policy.clone()) // no network unless the policy allows it
    .with_files_in("data".into()); // otherwise files stay in memory
let runtime = ows_core_nodes::register(
    ows::Runtime::builder().with_policy(policy),
    std::sync::Arc::new(session),
    std::sync::Arc::new(ows_core_nodes::host::Headless::default()),
)
.build()?;
```

Pass that runtime to `ows_axum::WorkflowRouterBuilder::from_runtime` to serve the workflows.
`ows run` needs `--allow-network` for nodes that connect somewhere, `--allow-scripts` for
Execute Command and SSH, and `--files-dir` to keep files (SQLite databases among them). The
notes below about environment variables and the web are the playground's.

- **Code** runs JavaScript with no access to files or the page: QuickJS on the desktop, an
  isolated worker in the browser.
- **FTP, Git, LDAP, Send Email, SSH and the database nodes** need the desktop app.
- **Execute Command and SSH** are off until you start the desktop app with
  `OWS_PLAYGROUND_ALLOW_COMMANDS=1`. Only do that for workflows you trust.
- **Files** are kept in memory on the web, and on the desktop in
  `~/.local/share/ows-playground/files` (change it with `OWS_PLAYGROUND_FILES`).
- Passwords and keys typed into a node's settings are saved as plain text in the workflow.
- **AI Transform** runs the script in `code` and **Guardrails** applies rule-based checks;
  neither calls a language model.

### Database nodes

OWS has no database task, so these are `core.*` functions modelled on n8n's nodes:
`core.postgres`, `core.mysql` (also MariaDB), `core.sqlite`, `core.microsoftSql`,
`core.oracle`, `core.redis` and `core.mongodb`. They need a desktop or server build.

```yaml
use:
  secrets: [database]
do:
  - adults:
      call: core.postgres
      with:
        credentials: ${ $secrets.database }
        operation: select
        table: people
        where:
          - { column: age, condition: ">=", value: 18 }
```

```sh
export OWS_SECRET_DATABASE='{"host":"localhost","database":"app","user":"app","password":"..."}'
ows run people.yaml --allow-network
```

`credentials` is an object of connection settings, or the JSON text of a secret. A setting
written on the node itself wins. The playground (desktop) reads secrets from the same
`OWS_SECRET_*` variables.

#### SQL databases

| `operation` | Settings it reads |
| --- | --- |
| `select` (default) | `table`, `where`, `combineConditions`, `sort`, `limit` (50) or `returnAll`, `startAfter`, `outputColumns`, `selectDistinct` |
| `insert` | `table`, the values (below), `skipOnConflict`, `outputColumns` |
| `update`, `upsert` | `table`, the values and the columns to match on (below), `outputColumns` |
| `executeQuery` | `query`, `options.queryReplacement` |
| `deleteTable` | `table`, `deleteCommand` (`truncate`, `delete` or `drop`), `where`, `restartSequences`, `cascade` |
| `listSchemas`, `listTables`, `listColumns` | `schema`, `table` |

The values to write can be given as `dataMode` with `valuesToSend` and `columnsToMatchOn`, as
n8n's `columns` mapping (`mappingMode`, `value`, `matchingColumns`), or as its older
`valuesToSend.values` list. Microsoft SQL also reads that n8n node's `columns` text,
`updateKey`, `deleteKey` and `delete`; Oracle its `execute` and `params.values`.

A query is written as in n8n:

```yaml
- user:
    call: core.postgres
    with:
      operation: executeQuery
      query: SELECT $2:name FROM users WHERE email = $1
      options:
        queryReplacement: "={{ $json.email }}, name"
```

`$1` is a value and `$1:name` a table or column name. A `query` that starts with `=` may hold
`{{ }}`, which is pasted into the statement, so never put data there: use a parameter. `$json`
is the current item, and inside `{{ }}` go the same jq expressions as in `${ }`, not
JavaScript.

- **Items:** as in n8n, the operation runs once for each input item. In `where`,
  `queryReplacement` and `valuesToSend`, `.` is that item and `$input` the whole input;
  `$context` and `$secrets` are not available in these three.
- **Batching:** `queryBatching` is `single` (the default: all items succeed or none),
  `independently` or `transaction`. `continueOnFail` returns errors as items. MySQL commits
  `CREATE`, `DROP` and `TRUNCATE` at once, whatever the batching.
- **Bulk insert:** `useCopy` (PostgreSQL) or `useLoadData` (MySQL, whose server must have
  `local_infile` on). A `LOAD DATA LOCAL` written into a query is sent nothing.
- **Connection:** `ssl` (`disable`, `require`, or `allow` to encrypt when offered),
  `caCertificate`, `clientCertificate`, `clientPrivateKey` (PEM texts),
  `allowUnauthorizedCerts`, `connectionTimeout`, and `connectionLimit`, the number of idle
  connections kept between tasks (10).
- **SSH tunnel:** `sshTunnel: true`, `sshHost`, `sshPort`, `sshUser`, `sshAuthenticateWith`
  (`password` or `privateKey`), `sshPassword`, `privateKey`, `passphrase`. Oracle needs
  `host`, `port` and `database` rather than a `connectionString` to use it. Set
  `sshHostFingerprint` (`SHA256:...`): without it any server key is accepted, as in n8n.
- **Results:** rows as items. PostgreSQL returns `NUMERIC` and `BIGINT` as texts unless
  `largeNumbersOutput: numbers`; MySQL returns a `BIGINT` as a number when that keeps it
  exact, and `DECIMAL` as text unless `decimalNumbers`. MySQL and Oracle cannot return written
  rows. MariaDB returns `JSON` columns as text.
- **Microsoft SQL and Oracle:** Microsoft SQL's `OUTPUT` clause fails on tables with
  triggers, and a connection that ran `executeQuery` is not reused, since the driver cannot
  reset it. Oracle has not been tested against a server, and needs a build with the
  `ows-core-nodes/oracle` feature and Oracle's Instant Client on the machine.

#### Redis and MongoDB

`core.redis` has n8n's `delete`, `get`, `incr`, `info`, `keys`, `llen`, `pop`, `publish`,
`push` and `set` (a list or set is replaced as a whole). `core.mongodb` has `aggregate`,
`delete`, `find`, `findOneAndReplace`, `findOneAndUpdate`, `insert` and `update`, and n8n's
search index operations `createSearchIndex`, `updateSearchIndex`, `dropSearchIndex` and
`listSearchIndexes`, which need a server with Atlas Search (`indexName`, `indexType`,
`indexDefinition`, `indexDefinitionParameters`). Both reuse connections between tasks.

#### PostgreSQL trigger

`ows listen` runs a workflow for every notification, with the row or payload as its input:

```yaml
# trigger.yaml: n8n's Postgres Trigger settings
credentialsSecret: database
tableName: people # creates a trigger, and drops it on Ctrl-C
firesOn: INSERT
```

```sh
ows listen welcome.yaml --postgres trigger.yaml --allow-network
```

With `triggerMode: listenTrigger` and a `channelName` it only listens. Programs that embed the
runtime use `ows_core_nodes::PostgresTrigger`. Notifications sent while nothing listens are
lost.

The tests against real servers run when `OWS_TEST_POSTGRES`, `OWS_TEST_MYSQL`,
`OWS_TEST_MSSQL`, `OWS_TEST_REDIS`, `OWS_TEST_MONGO`, `OWS_TEST_MONGO_SEARCH` or
`OWS_TEST_SSH` is set; see
`crates/ows-core-nodes/src/database/tests.rs`.

## Testing

```sh
cargo test --workspace --all-features
cargo test --workspace --no-default-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo test --test conformance   # runs the CTK runner
```

Line coverage of the runtime library crates is measured with `cargo-llvm-cov` and
enforced at **>= 90%** in CI (`./scripts/coverage.sh`).

The runtime is deterministic in tests: clocks, RNG and UUIDs are injectable, and
the event subsystem uses an in-memory broker. See
[`docs/testing.md`](docs/testing.md).

## Conformance status

The runtime passes the deterministic OWS Conformance Test Kit scenarios and
executes the network-dependent scenarios when enabled. See
[`docs/conformance.md`](docs/conformance.md) for the report format and how to
pin the CTK version.

## Roadmap

Roadmap items implemented:

- gRPC, AsyncAPI, A2A and MCP `call` function adapters (bundled). gRPC supports
  both a JSON/gateway endpoint and, behind the `grpc-native` feature, a native
  protobuf/HTTP-2 transport that compiles the workflow's `.proto` at runtime
  with `protox` and calls it with dynamic messages (`prost-reflect`) over
  `tonic`. AsyncAPI supports an HTTP channel binding **or** a broker-based
  transport using the runtime's event publisher/consumer.
- `use.extensions`: extension tasks run `before`/`after` every task of the
  targeted type, guarded by `when`, with `then: exit` short-circuiting the
  extended task.
- `use.catalogs`: reusable components are imported from catalog endpoints via a
  `CatalogResolver` (static, filesystem and HTTP resolvers bundled), including
  nested catalogs.
- `use.secrets`: declared secrets are resolved through a `SecretResolver`
  (in-memory or environment-backed) and exposed as `$secrets`; references to
  undeclared secrets are rejected at compile time.
- End-to-end scheduling: `schedule.every`/`after`/`cron`/`on` triggers fire
  executions via `Runtime::start_schedules` on the injectable clock and event
  consumer, with a cancellable `ScheduleSet`.
- Process execution: an opt-in `TokioProcessRunner` runs `run` shell/script
  tasks (and containers via Docker). The default remains deny-by-default.
- Durable execution via `ExecutionStore` adapters in `ows-stores`
  (SQLite by default; PostgreSQL and Redis behind the `postgres`/`redis`
  features), including per-task **checkpointing and `Runtime::resume`**.
- OpenTelemetry integration crate (`ows-observability-otel`) that
  exports lifecycle events as OTLP/HTTP JSON **logs, spans and metrics**, plus
  OTLP/gRPC exporters behind the `otlp-grpc` feature.
- `listen` `one`/`any`/`all` with `foreach`, the `until` stop condition,
  correlation `from`/`expect` evaluated against the workflow context, and
  cross-event correlation *grouping* (first-seen key values shared across
  filters).
- Data-driven testing: the official OWS CTK features and examples are vendored
  and run in offline CI, alongside a case-file suite for extension, catalog,
  secret, scheduling, listen, flow and data-flow behavior.


## License

MIT. The official OWS SDK (`serverless_workflow_core`) is Apache-2.0; a patched copy
of it is kept in `vendor/`.
