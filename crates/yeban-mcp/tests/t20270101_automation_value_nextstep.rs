//! T-FIX-2021064 (ISS-MYBWK8KG-AE2649): `edit_automation` point.value
//! validation errors must distinguish type errors from numeric
//! out-of-range when generating `nextStep`:
//! - non-numeric value ("NaN" string / null) must NOT fabricate a
//!   replayable number (TrackVolume -60, DeviceParam 0); the template
//!   keeps the original value, is marked `needsReplacement`, and asks
//!   for a finite number;
//! - numeric out-of-range (incl. DeviceParam) must give the clamped
//!   legal value, and literal replay of `nextStep.arguments` succeeds.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV_A: &str = "01J8ZQ000000000000000000DA";

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let resp = serde_json::to_value(resp).expect("serialize response");
    resp["result"].clone()
}

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270101-automation-value-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join(format!("{tag}.yeban"))
}

fn open_created(dispatcher: &mut Dispatcher, tag: &str) -> String {
    let path = scratch_path(tag);
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": tag }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["data"]["project"];
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track")
}

fn insert_synth(dispatcher: &mut Dispatcher, track_id: &str) {
    let inserted = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_id,
                "device": {
                    "deviceId": DEV_A,
                    "name": "Synth",
                    "kind": "InternalInstrument",
                    "params": [
                        { "name": "cutoff", "value": 1200.0 },
                        { "name": "osc1_wave", "value": 5.0 }
                    ]
                }
            }]
        }),
    );
    assert_eq!(inserted["status"], "success", "insert synth: {inserted}");
}

fn error_data(resp: &Value) -> Value {
    assert_ne!(resp["status"], "success", "expected error: {resp}");
    resp["error"]["data"].clone()
}

/// Type errors: template keeps the rejected value verbatim, is marked
/// non-replayable, and asks for a finite number instead of inventing one.
fn assert_type_error_template(dispatcher: &mut Dispatcher, resp: &Value, bad: &Value) {
    let data = error_data(resp);
    assert_eq!(data["reason"], "valueMustBeNumber", "data: {data}");
    assert_eq!(data["received"], *bad, "data: {data}");
    let next = &data["nextStep"];
    assert_eq!(
        next["needsReplacement"], true,
        "type-error nextStep must be marked needsReplacement: {next}"
    );
    assert_eq!(
        next["arguments"]["point"]["value"], *bad,
        "nextStep must not fabricate a numeric value: {next}"
    );
    let action = next["action"].as_str().unwrap_or("");
    assert!(
        action.contains("有限数字") || action.to_lowercase().contains("finite"),
        "action must prompt for a finite number: {action}"
    );
    // Literal replay must not succeed (and therefore writes nothing).
    let replay = call_tool(
        dispatcher,
        "yeban_edit_automation",
        next["arguments"].clone(),
    );
    assert_ne!(
        replay["status"], "success",
        "verbatim type-error nextStep replay must not succeed: {replay}"
    );
}

#[test]
fn track_volume_string_value_next_step_does_not_fabricate_minus_60() {
    let mut d = new_dispatcher();
    let track_id = open_created(&mut d, "tv-string");
    for bad in [json!("NaN"), json!("Infinity"), json!("12")] {
        let resp = call_tool(
            &mut d,
            "yeban_edit_automation",
            json!({
                "trackId": track_id,
                "lane": "TrackVolume",
                "point": { "tick": 1000, "value": bad }
            }),
        );
        assert_type_error_template(&mut d, &resp, &bad);
    }
    // Nothing was written at tick 1000 by any replay above.
    let read = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [1000] }),
    );
    assert_eq!(read["status"], "success", "{read}");
    assert_eq!(
        read["data"]["read"]["values"][0]["automationValue"],
        Value::Null,
        "no fabricated point may land: {read}"
    );
}

#[test]
fn device_param_null_value_next_step_does_not_fabricate_zero() {
    let mut d = new_dispatcher();
    let track_id = open_created(&mut d, "dp-null");
    insert_synth(&mut d, &track_id);
    for bad in [Value::Null, json!("NaN"), json!(true)] {
        let resp = call_tool(
            &mut d,
            "yeban_edit_automation",
            json!({
                "trackId": track_id,
                "lane": "DeviceParam",
                "slotIndex": 0,
                "paramName": "cutoff",
                "point": { "tick": 480, "value": bad }
            }),
        );
        assert_type_error_template(&mut d, &resp, &bad);
    }
}

#[test]
fn device_param_numeric_out_of_range_next_step_clamps_and_replays() {
    let mut d = new_dispatcher();
    let track_id = open_created(&mut d, "dp-oob");
    insert_synth(&mut d, &track_id);
    // cutoff legal range is 20..=20000.
    for (bad, clamped) in [(-999.0, 20.0), (99_999.0, 20_000.0), (0.0, 20.0)] {
        let resp = call_tool(
            &mut d,
            "yeban_edit_automation",
            json!({
                "trackId": track_id,
                "lane": "DeviceParam",
                "slotIndex": 0,
                "paramName": "cutoff",
                "point": { "tick": 480, "value": bad }
            }),
        );
        let data = error_data(&resp);
        assert_eq!(data["reason"], "deviceParamOutOfRange", "data: {data}");
        let next = &data["nextStep"];
        assert_eq!(
            next["arguments"]["point"]["value"].as_f64(),
            Some(clamped),
            "nextStep must clamp {bad} to the legal bound: {next}"
        );
        assert_ne!(
            next["needsReplacement"], true,
            "clamped nextStep must be directly replayable: {next}"
        );
        let replay = call_tool(&mut d, "yeban_edit_automation", next["arguments"].clone());
        assert_eq!(
            replay["status"], "success",
            "clamped nextStep replay must succeed: {replay}"
        );
    }
}

#[test]
fn device_param_integer_param_fraction_next_step_resolves_and_replays() {
    let mut d = new_dispatcher();
    let track_id = open_created(&mut d, "dp-int");
    insert_synth(&mut d, &track_id);
    // osc1_wave is an integer enum 0..=8; 0.5 is in range but illegal.
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "osc1_wave",
            "point": { "tick": 0, "value": 0.5 }
        }),
    );
    let data = error_data(&resp);
    let next = &data["nextStep"];
    let resolved = next["arguments"]["point"]["value"]
        .as_f64()
        .expect("resolved numeric value");
    assert!(
        resolved.fract() == 0.0 && (0.0..=8.0).contains(&resolved),
        "nextStep must resolve to a legal integer step: {next}"
    );
    let replay = call_tool(&mut d, "yeban_edit_automation", next["arguments"].clone());
    assert_eq!(
        replay["status"], "success",
        "resolved nextStep replay must succeed: {replay}"
    );
}

#[test]
fn batch_points_type_error_and_device_param_oob_follow_same_rules() {
    let mut d = new_dispatcher();
    let track_id = open_created(&mut d, "batch");
    insert_synth(&mut d, &track_id);

    // Type error inside points[]: no fabricated number, needsReplacement.
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [{ "tick": 0, "value": -6.0 }, { "tick": 480, "value": "NaN" }]
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "valueMustBeNumber", "data: {data}");
    assert_eq!(data["field"], "points[1].value", "data: {data}");
    let next = &data["nextStep"];
    assert_eq!(next["needsReplacement"], true, "next: {next}");
    assert_eq!(
        next["arguments"]["points"][1]["value"], "NaN",
        "batch template must keep the rejected value: {next}"
    );

    // Numeric DeviceParam OOB inside points[]: clamped at the right index.
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "cutoff",
            "points": [{ "tick": 0, "value": 1200.0 }, { "tick": 480, "value": -999.0 }]
        }),
    );
    let data = error_data(&resp);
    assert_eq!(data["reason"], "deviceParamOutOfRange", "data: {data}");
    assert_eq!(data["field"], "points[1].value", "data: {data}");
    let next = &data["nextStep"];
    assert_eq!(
        next["arguments"]["points"][1]["value"].as_f64(),
        Some(20.0),
        "batch nextStep must clamp points[1].value: {next}"
    );
    let replay = call_tool(&mut d, "yeban_edit_automation", next["arguments"].clone());
    assert_eq!(replay["status"], "success", "batch replay: {replay}");
}

#[test]
fn track_volume_numeric_out_of_range_next_step_still_clamps() {
    let mut d = new_dispatcher();
    let track_id = open_created(&mut d, "tv-oob");
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "point": { "tick": 0, "value": -61.0 }
        }),
    );
    let data = error_data(&resp);
    let next = &data["nextStep"];
    assert_eq!(
        next["arguments"]["point"]["value"].as_f64(),
        Some(-60.0),
        "numeric OOB keeps the clamped template: {next}"
    );
    let replay = call_tool(&mut d, "yeban_edit_automation", next["arguments"].clone());
    assert_eq!(replay["status"], "success", "replay: {replay}");
}
