//! T-FIX-2020992: `yeban_set_macro` mappings schema disclosure + null.
//!
//! - ISS-MXSZ8MIX-A0BC97: mappings had no items/target/depth sub-schema, so
//!   the target variant shapes were undiscoverable from `tools/list`.
//! - ISS-MYBIINKB-E791A9: the description promised "missing / null = leave
//!   mappings unchanged" but `mappings: null` was rejected with -32602.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

/// Open the default project, apply a preset so the lead track has macros,
/// and return the lead track id.
fn lead_track_with_macros(dispatcher: &mut Dispatcher) -> String {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "default" }),
    );
    assert_eq!(opened["status"], "success", "open default: {opened}");
    let query = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    );
    assert_eq!(query["status"], "success", "query tracks: {query}");
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object")
        .keys()
        .find(|id| id.ends_with("T4"))
        .expect("lead track")
        .clone();
    let applied = call_tool(
        dispatcher,
        "yeban_apply_preset",
        json!({
            "presetId": "sys:yeban-synth:warm-analog-pad",
            "trackId": track_id,
            "autoMerge": true,
        }),
    );
    assert_eq!(applied["status"], "success", "apply preset: {applied}");
    track_id
}

#[test]
fn set_macro_mappings_null_is_omission_and_keeps_mappings() {
    let mut d = new_dispatcher();
    let track_id = lead_track_with_macros(&mut d);
    let legal = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": track_id,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "mappings": [{
                "target": { "TrackVolume": { "track_id": track_id } },
                "depth": 0.25,
            }],
        }),
    );
    assert_eq!(legal["status"], "success", "legal mappings: {legal}");
    // Explicit null must behave exactly like omission: value applies,
    // mappings stay as previously set.
    let null_call = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": track_id,
            "macroIndex": 0,
            "value": 0.75,
            "autoMerge": true,
            "mappings": null,
        }),
    );
    assert_eq!(
        null_call["status"], "success",
        "mappings:null must succeed like omission: {null_call}"
    );
    let query = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    );
    let rendered = query.to_string();
    assert!(
        rendered.contains("TrackVolume") && rendered.contains("0.25"),
        "mappings must survive the null call unchanged: {query}"
    );
}

#[test]
fn set_macro_mappings_illegal_shape_errors_with_shape_hint() {
    let mut d = new_dispatcher();
    let track_id = lead_track_with_macros(&mut d);
    for mappings in [
        // Unknown variant name.
        json!([{ "target": { "Bogus": { "track_id": track_id } }, "depth": 0.5 }]),
        // SendGain missing its required edge_id.
        json!([{ "target": { "SendGain": { "track_id": track_id } }, "depth": 0.5 }]),
        // camelCase field instead of the snake_case wire shape.
        json!([{ "target": { "TrackVolume": { "trackId": track_id } }, "depth": 0.5 }]),
        // Missing depth.
        json!([{ "target": { "TrackPan": { "track_id": track_id } } }]),
    ] {
        let result = call_tool(
            &mut d,
            "yeban_set_macro",
            json!({
                "trackId": track_id,
                "macroIndex": 0,
                "value": 0.5,
                "autoMerge": true,
                "mappings": mappings,
            }),
        );
        assert_ne!(
            result["status"], "success",
            "illegal mappings shape must reject: {result}"
        );
        let rendered = result.to_string();
        assert!(
            rendered.contains("SendGain")
                && rendered.contains("edge_id")
                && rendered.contains("track_id"),
            "rejection must hint the correct target shapes: {result}"
        );
    }
}

#[test]
fn set_macro_mappings_schema_discloses_target_variants() {
    let catalog = yeban_mcp::tools::catalog();
    let tools = catalog["tools"].as_array().expect("tools array");
    let entry = tools
        .iter()
        .find(|entry| entry["name"] == "yeban_set_macro")
        .expect("yeban_set_macro in tools/list");
    let mappings = &entry["inputSchema"]["properties"]["mappings"];
    assert_eq!(
        mappings["type"],
        json!(["array", "null"]),
        "mappings type must admit null: {mappings}"
    );
    let items = &mappings["items"];
    assert_eq!(items["type"], "object", "items schema: {items}");
    let required: Vec<&str> = items["required"]
        .as_array()
        .expect("items required")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        required.contains(&"target") && required.contains(&"depth"),
        "items must require target and depth: {items}"
    );
    assert_eq!(items["properties"]["depth"]["type"], "number");
    let branches = items["properties"]["target"]["oneOf"]
        .as_array()
        .expect("target oneOf branches");
    let mut variants: Vec<(String, Vec<String>)> = branches
        .iter()
        .map(|branch| {
            let props = branch["properties"].as_object().expect("branch properties");
            assert_eq!(props.len(), 1, "one variant per branch: {branch}");
            let (variant, inner) = props.iter().next().expect("variant");
            let mut inner_required: Vec<String> = inner["required"]
                .as_array()
                .expect("variant required fields")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            inner_required.sort();
            (variant.clone(), inner_required)
        })
        .collect();
    variants.sort();
    assert_eq!(
        variants,
        vec![
            (
                "DeviceParam".to_owned(),
                vec!["param_index".into(), "slot_index".into(), "track_id".into()]
            ),
            (
                "Macro".to_owned(),
                vec!["macro_index".into(), "track_id".into()]
            ),
            (
                "MidiCc".to_owned(),
                vec!["controller".into(), "track_id".into()]
            ),
            (
                "SendGain".to_owned(),
                vec!["edge_id".into(), "track_id".into()]
            ),
            ("TrackPan".to_owned(), vec!["track_id".into()]),
            ("TrackVolume".to_owned(), vec!["track_id".into()]),
        ],
        "every target variant with its required snake_case fields"
    );
}
