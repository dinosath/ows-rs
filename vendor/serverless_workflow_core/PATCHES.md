# Local copy of `serverless_workflow_core`

Copied from the `core` crate of
<https://github.com/open-workflow-specification/sdk-rust> at
`12d7c5b2ef76bc5186f949e3a3d649db6a3f3ba5` (Apache-2.0, see `LICENSE`), the
newest revision when it was taken. The upstream models drop or reject parts of
the specification, so this copy changes them:

| Model | Change |
|---|---|
| `ProcessTypeDefinition` | added `return_` (`run.return`) |
| `ShellProcessDefinition` | added `stdin` and `directory` |
| `ContainerProcessDefinition` | added `lifetime` and `pull_policy` |
| `ScriptProcessDefinition` | `arguments` may be a list or a map of variables |
| `ErrorCatcherDefinition` | added `then` |
| `WorkflowProcessDefinition` | `version` defaults to `latest` |
| `WorkflowScheduleDefinition` | added `read` |
| retry, jitter, backoff and schedule durations | accept ISO 8601 strings and expressions |
| `OAuth2TokenDefinition` | `token` was serialized as `encoding` |
| `ErrorDefinition` | `title` is optional |
| `TaskDefinition` deserialization | reads each variant in its own stack frame, and `Map` reads its values into boxes, so nested tasks overflow much later |

Once upstream covers these, delete this directory and restore the `git`
dependency in the workspace `Cargo.toml`.
