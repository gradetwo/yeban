//! Regression tests (T-FIX-2021209, ISS-MYC9K018-29D6D9): `yeban_set_macro`
//! with the value (and mappings) already in effect must be a disclosed
//! no-op: no dead history commits, `applied:false` plus a `noOp` warning,
//! and a dryRun preview whose `wouldChangeState` / `projectChanges` /
//! commit counts agree with the unchanged digest. A different value must
//! still land for real.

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

fn set_macro(dispatcher: &mut Dispatcher, track_id: &str, extra: Value) -> Value {
    let mut args = json!({
        "trackId": track_id,
        "macroIndex": 0,
        "autoMerge": true,
    });
    args.as_object_mut()
        .expect("args object")
        .extend(extra.as_object().expect("extra object").clone());
    let result = call_tool(dispatcher, "yeban_set_macro", args);
    assert_eq!(result["status"], "success", "set_macro: {result}");
    result["data"].clone()
}

fn assert_noop(data: &Value, commits_before: &Value) {
    assert_eq!(data["applied"], json!(false), "no-op applied: {data}");
    assert_eq!(
        data["projectUnchanged"],
        json!(true),
        "no-op projectUnchanged: {data}"
    );
    assert_eq!(data["created"], json!(false), "no-op created: {data}");
    assert_eq!(
        data["proposalCreated"],
        json!(false),
        "no-op proposalCreated: {data}"
    );
    assert_eq!(
        data["warnings"][0]["code"],
        json!("noOp"),
        "no-op must disclose a noOp warning, not warnings=[]: {data}"
    );
    assert_eq!(
        &data["commitCount"], commits_before,
        "no-op must not add history commits: {data}"
    );
}

#[test]
fn set_macro_same_value_is_disclosed_noop_without_dead_history() {
    let mut d = new_dispatcher();
    let track_id = lead_track_with_macros(&mut d);

    // First sweep lands for real.
    let first = set_macro(&mut d, &track_id, json!({ "value": 0.5 }));
    assert_eq!(
        first["projectUnchanged"],
        json!(false),
        "first set_macro must change the project: {first}"
    );

    // Dry-run of the exact same call: wouldChangeState, projectChanges and
    // the commit counts must agree with the unchanged digest.
    let dry = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": track_id,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "dryRun": true,
        }),
    );
    assert_eq!(dry["status"], "success", "dryRun: {dry}");
    let dry_data = &dry["data"];
    assert_eq!(
        dry_data["wouldChangeState"],
        json!(false),
        "same-value dryRun wouldChangeState: {dry_data}"
    );
    let preview = &dry_data["preview"];
    assert_eq!(
        preview["projectChanges"],
        json!(false),
        "same-value dryRun projectChanges: {preview}"
    );
    assert_eq!(
        preview["projectDigestAfter"], preview["projectDigestBefore"],
        "same-value dryRun digests: {preview}"
    );
    assert_eq!(
        preview["commitCountAfter"], preview["commitCountBefore"],
        "same-value dryRun must not plan dead commits: {preview}"
    );
    let commits_before = preview["commitCountBefore"].clone();

    // Exact repeat: disclosed no-op, history untouched.
    let repeat = set_macro(&mut d, &track_id, json!({ "value": 0.5 }));
    assert_noop(&repeat, &commits_before);

    // Identical mappings replace at the same value: also a no-op.
    let mappings = json!([{
        "target": { "TrackVolume": { "track_id": track_id } },
        "depth": 0.25,
    }]);
    let rebind = set_macro(
        &mut d,
        &track_id,
        json!({ "value": 0.5, "mappings": mappings }),
    );
    assert_eq!(
        rebind["projectUnchanged"],
        json!(false),
        "mappings replace must land: {rebind}"
    );
    let dry2 = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": track_id,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "dryRun": true,
        }),
    );
    let commits2 = dry2["data"]["preview"]["commitCountBefore"].clone();
    let repeat_mappings = set_macro(
        &mut d,
        &track_id,
        json!({ "value": 0.5, "mappings": mappings }),
    );
    assert_noop(&repeat_mappings, &commits2);

    // Clearing mappings lands once; repeating the clear at the same value
    // is a no-op.
    let cleared = set_macro(&mut d, &track_id, json!({ "value": 0.5, "mappings": [] }));
    assert_eq!(
        cleared["projectUnchanged"],
        json!(false),
        "mappings clear must land: {cleared}"
    );
    let dry3 = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": track_id,
            "macroIndex": 0,
            "value": 0.5,
            "autoMerge": true,
            "dryRun": true,
        }),
    );
    let commits3 = dry3["data"]["preview"]["commitCountBefore"].clone();
    let repeat_clear = set_macro(&mut d, &track_id, json!({ "value": 0.5, "mappings": [] }));
    assert_noop(&repeat_clear, &commits3);

    // 0.0 then -0.0: numerically the same value, no dead commit.
    let zero = set_macro(&mut d, &track_id, json!({ "value": 0.0 }));
    assert_eq!(
        zero["projectUnchanged"],
        json!(false),
        "value change to 0.0 must land: {zero}"
    );
    let dry4 = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": track_id,
            "macroIndex": 0,
            "value": 0.0,
            "autoMerge": true,
            "dryRun": true,
        }),
    );
    let commits4 = dry4["data"]["preview"]["commitCountBefore"].clone();
    let neg_zero = set_macro(&mut d, &track_id, json!({ "value": -0.0 }));
    assert_noop(&neg_zero, &commits4);

    // Contrast: a different value still lands and its dryRun says so.
    let dry5 = call_tool(
        &mut d,
        "yeban_set_macro",
        json!({
            "trackId": track_id,
            "macroIndex": 0,
            "value": 0.75,
            "autoMerge": true,
            "dryRun": true,
        }),
    );
    assert_eq!(dry5["status"], "success", "dryRun contrast: {dry5}");
    assert_eq!(
        dry5["data"]["wouldChangeState"],
        json!(true),
        "different-value dryRun wouldChangeState: {dry5}"
    );
    assert_eq!(
        dry5["data"]["preview"]["projectChanges"],
        json!(true),
        "different-value dryRun projectChanges: {dry5}"
    );
    let moved = set_macro(&mut d, &track_id, json!({ "value": 0.75 }));
    assert_eq!(
        moved["projectUnchanged"],
        json!(false),
        "different value must land: {moved}"
    );
    assert_ne!(
        moved["applied"],
        json!(false),
        "different value must not report applied:false: {moved}"
    );
}
