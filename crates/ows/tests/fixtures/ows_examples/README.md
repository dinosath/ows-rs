# Vendored official OWS examples

These `*.yaml` workflow definitions are the official examples from the Open
Workflow Specification repository, vendored so the data-driven examples suite
(`crates/ows/tests/examples.rs`) and the case suite
(`crates/ows/tests/fixtures/cases/`) run in offline CI.

- Source: https://github.com/open-workflow-specification/specification
- Path: `examples`
- Revision: `65df6bbc0ce656ab843fa7146f9705ac81f28016` (2026-11-24)
- License: Apache-2.0

Every example is validated and compiled; deterministic examples are executed.
Set `OWS_SPEC_REPO` to run against a different revision instead.
