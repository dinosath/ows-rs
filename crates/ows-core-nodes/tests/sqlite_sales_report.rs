//! The multi step SQLite example in `examples/workflows` does what it says.
#![cfg(not(target_family = "wasm"))]

use std::sync::Arc;

use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn the_sales_report_is_built_from_the_paid_orders() {
    let folder = std::env::temp_dir().join(format!("ows-sales-report-{}", std::process::id()));
    let session = ows_core_nodes::Session::default().with_files_in(folder.clone());
    let runtime = ows_core_nodes::register(
        ows::Runtime::builder(),
        Arc::new(session),
        Arc::new(ows_core_nodes::host::Headless::default()),
    )
    .build()
    .unwrap();
    let definition = ows_dsl::from_yaml(include_str!(
        "../../../examples/workflows/sqlite-sales-report.yaml"
    ))
    .unwrap();
    let workflow = runtime.register_definition(&definition).unwrap();
    let row = |position, customer: &str, region: &str, orders, total, average, tier: &str| {
        json!({
            "position": position, "customer": customer, "region": region,
            "orders": orders, "total": total, "average": average, "tier": tier
        })
    };
    let expected = json!([
        row(1, "grace", "south", 1, 990.0, 990.0, "gold"),
        row(2, "ada", "north", 2, 600.5, 300.25, "silver"),
        row(3, "barbara", "west", 2, 570.0, 285.0, "silver"),
        row(4, "linus", "east", 1, 75.25, 75.25, "bronze"),
    ]);
    // Twice, since it starts its tables afresh.
    for _ in 0..2 {
        let report = runtime.run(workflow.clone(), Value::Null).await.unwrap();
        assert_eq!(report, expected);
    }
    let _ = std::fs::remove_dir_all(folder);
}
