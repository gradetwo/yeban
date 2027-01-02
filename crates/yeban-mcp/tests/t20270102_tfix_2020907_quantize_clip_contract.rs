//! T-FIX-2020907 (ISS-MYB4V06U-9B85C4 + ISS-MYB4UZJD-2AA697):
//! quantizeClip validation errors must point at quantizeClip's own fields,
//! tools/list must advertise every supported key, and swingPermille's
//! 0=straight / 500=+25% grid semantics must be explicitly disclosed.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::Locale;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher(locale: Locale) -> Dispatcher {
    let mut dispatcher = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    dispatcher.set_locale(locale);
    dispatcher
}

fn call_json(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response")
        .result
        .expect("result")
}

/// Fresh demo project plus a placed clip holding `notes` as
/// (startTick, pitch) pairs; returns (track_id, clip_id).
fn create_clip(dispatcher: &mut Dispatcher, notes: &[(u64, u8)]) -> (String, String) {
    let opened = call_json(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(opened["status"], "success", "open demo failed: {opened}");
    let queried = call_json(
        dispatcher,
        "q",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = queried["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let track_id = queried["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master demo track");
    let ops: Vec<Value> = notes
        .iter()
        .map(|(start, pitch)| {
            json!({
                "kind": "add",
                "note": {
                    "pitch": pitch,
                    "startTick": start,
                    "durationTicks": 120,
                    "velocity": 100
                }
            })
        })
        .collect();
    let created = call_json(
        dispatcher,
        "create",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "QuantizeContract",
            "autoMerge": true,
            "ops": ops,
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    assert_eq!(created["status"], "success", "create failed: {created}");
    let clip_id = created["data"]["clip"]["clipId"]
        .as_str()
        .expect("created clip id")
        .to_owned();
    (track_id, clip_id)
}

fn project_meta(dispatcher: &mut Dispatcher) -> Value {
    let queried = call_json(
        dispatcher,
        "meta",
        "yeban_query_project",
        json!({ "fields": ["dirty", "historyCommits", "snapshotRevision", "pendingProposals"], "limit": 1 }),
    );
    let data = &queried["data"];
    json!({
        "dirty": data.get("dirty").cloned().unwrap_or(Value::Null),
        "historyCommits": data.get("historyCommits").cloned().unwrap_or(Value::Null),
        "snapshotRevision": data.get("snapshotRevision").cloned().unwrap_or(Value::Null),
        "pendingProposals": data.get("pendingProposals").cloned().unwrap_or(Value::Null),
    })
}

fn note_starts(dispatcher: &mut Dispatcher, clip_id: &str) -> Vec<(i64, i64)> {
    let readback = call_json(
        dispatcher,
        "readback",
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    let notes = readback["data"]["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes");
    let mut starts: Vec<(i64, i64)> = notes
        .values()
        .map(|note| {
            (
                note["start_tick"].as_i64().expect("start_tick"),
                note["pitch"].as_i64().expect("pitch"),
            )
        })
        .collect();
    starts.sort_unstable();
    starts
}

#[test]
fn bad_values_name_quantize_clip_fields_in_both_locales() {
    for locale in [Locale::ZhCn, Locale::EnUs] {
        let mut dispatcher = new_dispatcher(locale);
        let (track_id, clip_id) = create_clip(&mut dispatcher, &[(0, 60), (240, 62)]);
        let cases = [
            ("strengthPermille", json!(-1), "INVALID_PARAMETER_RANGE"),
            ("strengthPermille", json!(500.5), "INVALID_PARAMETER_RANGE"),
            ("strengthPermille", json!(1001), "OUT_OF_RANGE"),
            ("swingPermille", json!(-1), "INVALID_PARAMETER_RANGE"),
            ("swingPermille", json!(750.5), "INVALID_PARAMETER_RANGE"),
            ("swingPermille", json!(1001), "OUT_OF_RANGE"),
            ("startTick", json!(-1), "INVALID_PARAMETER_RANGE"),
            ("endTick", json!(-5), "INVALID_PARAMETER_RANGE"),
        ];
        for (field, bad, expected_code) in cases {
            let before = project_meta(&mut dispatcher);
            let mut op = json!({ "kind": "quantizeClip", "gridTicks": 240 });
            op[field] = bad.clone();
            let resp = call_json(
                &mut dispatcher,
                &format!("bad-{field}"),
                "yeban_edit_notes",
                json!({
                    "trackId": track_id,
                    "clipId": clip_id,
                    "autoMerge": true,
                    "ops": [op]
                }),
            );
            let path = format!("quantizeClip.{field}");
            assert_eq!(
                resp["isError"],
                true,
                "{} {field}={bad} must fail: {resp}",
                locale.code()
            );
            assert_eq!(
                resp["error"]["code"],
                expected_code,
                "{} {field}={bad} wrong code: {resp}",
                locale.code()
            );
            let data = &resp["error"]["data"];
            assert_eq!(
                data["field"],
                path,
                "{} {field}={bad} must attribute error to {path}: {resp}",
                locale.code()
            );
            assert_eq!(
                data["path"],
                path,
                "{} {field}={bad} must expose path {path}: {resp}",
                locale.code()
            );
            assert_eq!(
                data["stateChanged"],
                false,
                "{} {field}={bad} rejected parse must not change state: {resp}",
                locale.code()
            );
            let detail = data["detail"].as_str().unwrap_or("");
            assert!(
                detail.contains(&format!("`{path}`")),
                "{} {field}={bad} detail must name `{path}`: {resp}",
                locale.code()
            );
            assert!(
                !detail.contains("placement."),
                "{} {field}={bad} detail must not mention placement.*: {resp}",
                locale.code()
            );
            assert_eq!(
                project_meta(&mut dispatcher),
                before,
                "{} {field}={bad} rejected parse must leave project metadata unchanged",
                locale.code()
            );
        }
    }
}

#[test]
fn schema_declares_all_supported_quantize_clip_fields_and_swing_contract() {
    let items = yeban_mcp::op_schema::ops_items();
    let branches = items["oneOf"].as_array().expect("oneOf branches");
    let branch = branches
        .iter()
        .find(|branch| branch["properties"]["kind"]["const"] == "quantizeClip")
        .expect("missing quantizeClip branch");
    let props = branch["properties"]
        .as_object()
        .expect("quantizeClip properties");
    let expected_keys = [
        "kind",
        "gridTicks",
        "strengthPermille",
        "swingPermille",
        "noteIds",
        "startTick",
        "endTick",
    ];
    for key in expected_keys {
        assert!(
            props.get(key).is_some(),
            "quantizeClip schema missing supported key {key}: {branch}"
        );
        if key != "kind" {
            assert!(
                props[key]["description"]
                    .as_str()
                    .is_some_and(|d| !d.trim().is_empty()),
                "quantizeClip.{key} must carry a non-empty semantics description: {branch}"
            );
        }
    }
    assert_eq!(
        props.len(),
        expected_keys.len(),
        "quantizeClip schema must declare exactly the parser-supported keys: {branch}"
    );

    let branch_desc = branch["description"].as_str().unwrap_or("");
    let swing_desc = props["swingPermille"]["description"].as_str().unwrap_or("");
    for (label, desc) in [("branch", branch_desc), ("swingPermille", swing_desc)] {
        assert!(
            desc.contains("0 = 平直"),
            "{label} must state 0 = straight: {desc}"
        );
        assert!(
            desc.contains("500"),
            "{label} must explain the 500 point: {desc}"
        );
        assert!(
            desc.contains("25%"),
            "{label} must state +25% grid at 500: {desc}"
        );
        assert!(
            desc.contains("gridTicks*swingPermille/2000"),
            "{label} must state the swing formula: {desc}"
        );
        assert!(
            desc.contains("500 = 平直"),
            "{label} must contrast drum/propose where 500 = straight: {desc}"
        );
        assert!(
            desc.contains("generate_drum_pattern") && desc.contains("propose_section"),
            "{label} must name the differing drum/propose tools: {desc}"
        );
    }

    // Runtime unknown-key rejection advertises the same key set as the schema.
    let mut dispatcher = new_dispatcher(Locale::ZhCn);
    let (track_id, clip_id) = create_clip(&mut dispatcher, &[(0, 60)]);
    let resp = call_json(
        &mut dispatcher,
        "unknown-key",
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "quantizeClip", "gridTicks": 240, "bogus": 1 }]
        }),
    );
    assert_eq!(resp["isError"], true, "unknown key must fail: {resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["reason"], "unknownQuantizeClipField", "{resp}");
    let supported: Vec<&str> = data["supportedFields"]
        .as_array()
        .expect("supportedFields array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut expected_sorted = expected_keys.to_vec();
    expected_sorted.sort_unstable();
    let mut supported_sorted = supported.clone();
    supported_sorted.sort_unstable();
    assert_eq!(
        supported_sorted, expected_sorted,
        "runtime supportedFields must match the declared quantizeClip schema: {resp}"
    );
}

#[test]
fn swing_500_is_plus_25_percent_grid_not_straight_in_both_locales() {
    for locale in [Locale::ZhCn, Locale::EnUs] {
        let mut dispatcher = new_dispatcher(locale);
        let (track_id, clip_id) = create_clip(
            &mut dispatcher,
            &[(0, 60), (240, 62), (480, 64), (720, 66), (1200, 68)],
        );
        let resp = call_json(
            &mut dispatcher,
            "swing-500",
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [{
                    "kind": "quantizeClip",
                    "gridTicks": 240,
                    "strengthPermille": 1000,
                    "swingPermille": 500
                }]
            }),
        );
        assert_eq!(
            resp["status"],
            "success",
            "{} quantize swing=500 failed: {resp}",
            locale.code()
        );
        assert_eq!(
            note_starts(&mut dispatcher, &clip_id),
            vec![(0, 60), (300, 62), (480, 64), (780, 66), (1260, 68)],
            "{} swing=500 moves odd grid lines by 25% of grid (240->300, 720->780, 1200->1260): {resp}",
            locale.code()
        );
    }
}
