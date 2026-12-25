//! Regression tests for Wave 4 P3-2 (`yeban_list_presets` compact/query/limit/offset).

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::{self, ToolCall};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

#[test]
fn list_presets_supports_compact_query_and_pagination_and_catalog_stays_compact() {
    let catalog = tools::catalog();
    let bytes = serde_json::to_vec(&catalog).expect("serialize catalog");
    assert!(
        bytes.len() < 200_000,
        "tools/list catalog should stay < 200 KB, got {} bytes",
        bytes.len()
    );

    let mut domain = Domain::new();
    let full = run_tool(
        &mut domain,
        "yeban_list_presets",
        json!({ "kind": "system" }),
    );
    let total = full["total"].as_u64().expect("total count") as usize;
    assert_eq!(total, full["count"].as_u64().unwrap() as usize);
    assert!(total >= 2, "expected multiple system presets");

    let page = run_tool(
        &mut domain,
        "yeban_list_presets",
        json!({ "kind": "system", "compact": true, "limit": 2, "offset": 0 }),
    );
    let rows = page["presets"].as_array().expect("presets array");
    assert_eq!(rows.len(), 2);
    assert_eq!(page["total"].as_u64().unwrap() as usize, total);
    assert_eq!(page["hasMore"], json!(total > 2));
    for row in rows {
        assert!(row.get("sends").is_none());
        assert!(row.get("macros").is_none());
        assert!(row.get("sampleStatus").is_none());
        assert!(row.get("id").is_some());
        assert!(row.get("name").is_some());
    }

    let filtered = run_tool(
        &mut domain,
        "yeban_list_presets",
        json!({ "kind": "system", "query": "fm", "compact": true }),
    );
    let frows = filtered["presets"].as_array().expect("filtered rows");
    assert!(!frows.is_empty(), "expected FM presets to match query='fm'");
    for row in frows {
        let hay = format!(
            "{} {} {}",
            row["id"].as_str().unwrap_or(""),
            row["name"].as_str().unwrap_or(""),
            row["instrument"].as_str().unwrap_or("")
        )
        .to_ascii_lowercase();
        assert!(hay.contains("fm"), "row did not match query: {hay}");
    }
}
