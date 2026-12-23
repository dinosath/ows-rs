# Vendored OWS Conformance Test Kit

These `.feature` files are the official OWS Conformance Test Kit, vendored from
the Open Workflow Specification repository so the data-driven conformance suite
runs in offline CI (previously it was skipped without an external checkout).

- Source: https://github.com/open-workflow-specification/specification
- Path: `ctk/features`
- Revision: `65df6bbc0ce656ab843fa7146f9705ac81f28016` (2026-11-24)
- License: Apache-2.0

The runner (`ows-cli/src/conformance.rs`) executes them;
`crates/ows-cli/tests/conformance.rs` asserts the deterministic
(non-network) scenarios pass. Set `CTK_DIR` or `OWS_SPEC_REPO` to test against a
different revision.

CI runs this copy, so a change upstream arrives only when the files here are updated:
copy `ctk/features` from the new revision and record it above.
