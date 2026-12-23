//! `evaluate.language: js`.
#![cfg(feature = "js")]

use ows::Runtime;
use serde_json::{json, Value};

async fn run(source: &str, input: Value) -> Result<Value, ows_core::WorkflowError> {
    let runtime = Runtime::new();
    let workflow = runtime.register_definition(&serde_yaml::from_str(source).unwrap())?;
    runtime.run(workflow, input).await
}

const HEADER: &str = "
document: { dsl: '1.0.3', namespace: test, name: js, version: '0.1.0' }
evaluate: { language: js }
";

#[tokio::test]
async fn expressions_are_javascript_everywhere_they_stand() {
    let output = run(
        &format!(
            "{HEADER}
input: {{ from: '${{ {{ numbers: $.values }} }}' }}
do:
  - total:
      set:
        sum: ${{ $.numbers.reduce((a, b) => a + b, 0) }}
        text: there are ${{ $.numbers.length }} of them
      export: {{ as: '${{ {{ first: $.sum }} }}' }}
  - pick:
      if: ${{ $.sum > 3 }}
      switch:
        - big:
            when: $.sum > 5
            then: loop
        - other:
            then: end
  - loop:
      for: {{ each: n, in: '${{ [1, 2] }}' }}
      do:
        - both:
            fork:
              compete: false
              branches:
                - a: {{ set: {{ a: '${{ $n + $context.first }}' }} }}
                - b: {{ set: {{ b: '${{ `n${{$n}}` }}' }} }}
"
        ),
        json!({"values": [1, 2, 3]}),
    )
    .await
    .unwrap();
    // The fork's branches run on tasks of their own, still in JavaScript.
    assert_eq!(output, json!([{"a": 8}, {"b": "n2"}]));
}

#[tokio::test]
async fn jq_workflows_on_the_same_runtime_stay_jq() {
    let runtime = Runtime::new();
    for (name, language, expression, expected) in [
        ("a", "js", "${ [1, 2].map(x => x + 1) }", json!([2, 3])),
        ("b", "jq", "${ [1, 2] | map(. + 1) }", json!([2, 3])),
        ("c", "javascript", "${ typeof $ }", json!("object")),
    ] {
        let source = format!(
            "
document: {{ dsl: '1.0.3', namespace: test, name: {name}, version: '0.1.0' }}
evaluate: {{ language: {language} }}
do:
  - one: {{ set: {{ out: '{expression}' }} }}
"
        );
        let workflow = runtime
            .register_definition(&serde_yaml::from_str(&source).unwrap())
            .unwrap();
        let output = runtime.run(workflow, json!({})).await.unwrap();
        assert_eq!(output, json!({ "out": expected }), "{language}");
    }
}

#[tokio::test]
async fn faults_name_the_expression_and_bad_syntax_is_refused() {
    let broken = format!("{HEADER}do:\n  - one: {{ set: {{ out: '${{ 1 + }}' }} }}\n");
    assert!(run(&broken, json!({})).await.is_err());

    let failing = format!("{HEADER}do:\n  - one: {{ set: {{ out: '${{ nope() }}' }} }}\n");
    let error = run(&failing, json!({})).await.unwrap_err();
    assert!(error.problem.detail.unwrap_or_default().contains("nope"));
}
