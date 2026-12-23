//! Example workflows and the starter definition of the playground. The example files live in `examples/workflows`.

pub(crate) const STARTER_WORKFLOW: &str = r#"{
  "document": {
    "dsl": "1.0.3",
    "namespace": "examples",
    "name": "hello-playground",
    "version": "1.0.0"
  },
  "do": [
    {
      "hello": {
        "set": {
          "greeting": "Hello, Open Workflow Specification!"
        }
      }
    }
  ]
}"#;

pub(crate) const WORKFLOW_EXAMPLES: &[(&str, &str, &str)] = &[
    (
        "call",
        "HTTP call",
        include_str!("../../examples/workflows/call.yaml"),
    ),
    (
        "do",
        "Do sequence",
        include_str!("../../examples/workflows/do.yaml"),
    ),
    (
        "emit",
        "Emit event",
        include_str!("../../examples/workflows/emit.yaml"),
    ),
    (
        "for",
        "For loop",
        include_str!("../../examples/workflows/for.yaml"),
    ),
    (
        "fork",
        "Fork branches",
        include_str!("../../examples/workflows/fork.yaml"),
    ),
    (
        "listen",
        "Listen for event",
        include_str!("../../examples/workflows/listen.yaml"),
    ),
    (
        "raise",
        "Raise error",
        include_str!("../../examples/workflows/raise.yaml"),
    ),
    (
        "run",
        "Run command",
        include_str!("../../examples/workflows/run.yaml"),
    ),
    (
        "set",
        "Set values",
        include_str!("../../examples/workflows/set.yaml"),
    ),
    (
        "switch",
        "Switch",
        include_str!("../../examples/workflows/switch.yaml"),
    ),
    (
        "try",
        "Try and catch",
        include_str!("../../examples/workflows/try.yaml"),
    ),
    (
        "wait",
        "Wait",
        include_str!("../../examples/workflows/wait.yaml"),
    ),
    (
        "run_workflow_json",
        "Greeting (JSON)",
        include_str!("../../examples/workflows/run_workflow.json"),
    ),
    (
        "run_workflow_yaml",
        "Greeting (YAML)",
        include_str!("../../examples/workflows/run_workflow.yaml"),
    ),
];
