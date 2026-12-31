//! T-FIX-2020632: out-of-range disclosure must be truthful/copyable.
//! ISS-MYA4AUIR-416A78 (render endTick=2^63 saturation magnitude),
//! ISS-MYA30L97-3BEF46 (renderId unbounded echo),
//! ISS-MYA30K9F-DC17FA (offsetSamples nextStep clamps outside model range).

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn error_value(domain: &Domain, name: &str, args: Value) -> Value {
    match domain::plan(domain, &call(name, args)) {
        Err(fault) => fault
            .to_tool_response()
            .unwrap_or_else(|| panic!("{name} fault has no tool response: {fault:?}")),
        Ok(_) => panic!("{name} plan unexpectedly succeeded"),
    }
}

fn seeded() -> Domain {
    let mut domain = Domain::new();
    let value = domain::execute(
        &mut domain,
        &call("yeban_open_project", json!({ "sample": "default" })),
    )
    .expect("open sample");
    assert_eq!(value["status"], json!("success"), "{value}");
    domain
}

#[test]
fn render_saturated_end_tick_discloses_saturation_not_exact_magnitude() {
    let domain = seeded();
    let dir = std::env::temp_dir().join(format!("yeban-t2020632-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let err = error_value(
        &domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "startTick": 0,
            "endTick": 9_223_372_036_854_775_808u64,
            "preRollSeconds": 0,
            "overwrite": true,
            "path": dir.join("overflow.wav").display().to_string(),
        }),
    );
    let text = err.to_string();
    assert!(
        text.contains("requestedEndFrameSaturated"),
        "saturation must be disclosed, got: {text}"
    );
    assert!(
        !text.contains("换算为 18446744073709551615 帧"),
        "saturated value must not be presented as exact requested frames: {text}"
    );
}

#[test]
fn render_status_huge_render_id_is_bounded() {
    let domain = seeded();
    let huge = "A".repeat(100_000);
    // Either schema validation rejects it in ToolCall parsing, or the
    // error echo is truncated: total response must stay small.
    match ToolCall::from_params(Some(&json!({
        "name": "yeban_render_master_status",
        "arguments": { "renderId": huge },
    }))) {
        Err(_) => {}
        Ok(parsed) => {
            let err = match domain::plan(&domain, &parsed) {
                Err(fault) => fault.to_tool_response().expect("tool response"),
                Ok(_) => panic!("unknown renderId unexpectedly succeeded"),
            };
            let text = err.to_string();
            assert!(
                text.len() < 4_000,
                "error echo must be truncated, got {} bytes",
                text.len()
            );
        }
    }
    // Schema must advertise maxLength for renderId.
    let listed = yeban_mcp::tools::tools_list(None).expect("tools/list");
    let tool = listed["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|t| t["name"] == json!("yeban_render_master_status"))
        .expect("status tool listed")
        .clone();
    assert!(
        tool["inputSchema"]["properties"]["renderId"]["maxLength"].is_number(),
        "renderId schema needs maxLength: {tool}"
    );
}

#[test]
fn offset_samples_next_step_clamps_inside_model_range() {
    let domain = seeded();
    let err = error_value(
        &domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementOffset",
                "trackId": "01J8Z5Q0R7K3M9X2V4B6N8P0T2",
                "placementId": "01J8Z5Q0R7K3M9X2V4B6N8P1G6",
                "offsetSamples": 1_000_000_000_000_000i64,
            }],
        }),
    );
    let text = err.to_string();
    assert!(
        !text.contains("2147483647"),
        "nextStep must not clamp to i32 max outside model range: {text}"
    );
    assert!(
        text.contains("4800"),
        "error/nextStep must disclose model range +-4800: {text}"
    );
}
