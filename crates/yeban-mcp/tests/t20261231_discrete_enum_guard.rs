//! T-FIX-2020734 regression coverage:
//! - ISS-MYADJWZF-496102: discrete-enum params amp_cab_model, mb_solo_band,
//!   mb_sc_band_mask, exc_oversample, deesser_listen and limiter_true_peak
//!   accepted fractional values on insert, setParam and automation because
//!   no discrete guard was defined for them.
//! - ISS-MYAD47OC-ADA871: automation point/batch already refuse fractional
//!   discrete values at this tip (kept as a guard); the macro cascade still
//!   manufactured fractional discrete endpoints (reverb_kind, amp_cab_model)
//!   with no refusal.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV_A: &str = "01J8ZQ000000000000000000DA";

/// The six params from ISS-MYADJWZF-496102 with a fractional probe value
/// inside each documented range.
const SIX: [(&str, f64); 6] = [
    ("amp_cab_model", 2.5),
    ("mb_solo_band", 1.5),
    ("mb_sc_band_mask", 2.5),
    ("exc_oversample", 0.5),
    ("deesser_listen", 0.5),
    ("limiter_true_peak", 0.5),
];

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
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261231-discrete-{tag}-{}",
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

fn edit_notes(dispatcher: &mut Dispatcher, track_id: &str, ops: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    )
}

fn insert_device(dispatcher: &mut Dispatcher, track_id: &str, params: Value) -> Value {
    edit_notes(
        dispatcher,
        track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": {
                "deviceId": DEV_A,
                "name": "Discrete Probe",
                "kind": "InternalEffect",
                "params": params
            }
        }]),
    )
}

fn assert_discrete_refusal(resp: &Value, param: &str, face: &str) {
    assert_ne!(
        resp["status"], "success",
        "{face}: fractional {param} must refuse: {resp}"
    );
    let rendered = resp.to_string();
    assert!(
        rendered.contains("deviceParamOutOfRange") && rendered.contains(param),
        "{face}: refusal must name {param} with deviceParamOutOfRange: {resp}"
    );
}

#[test]
fn six_discrete_params_refuse_fractional_on_insert_setparam_automation() {
    let mut d = new_dispatcher();
    let track_id = open_created(&mut d, "six-discrete");

    // Insert face: every one of the six refuses a fractional value.
    for (param, probe) in SIX {
        let resp = insert_device(
            &mut d,
            &track_id,
            json!([{ "name": param, "value": probe }]),
        );
        assert_discrete_refusal(&resp, param, "insert");
    }

    // Integer values for all six still insert cleanly (zero-mutation proof:
    // the refused inserts above left no device behind to collide with).
    let inserted = insert_device(
        &mut d,
        &track_id,
        json!([
            { "name": "amp_cab_model", "value": 2.0 },
            { "name": "mb_solo_band", "value": 1.0 },
            { "name": "mb_sc_band_mask", "value": 5.0 },
            { "name": "exc_oversample", "value": 1.0 },
            { "name": "deesser_listen", "value": 0.0 },
            { "name": "limiter_true_peak", "value": 1.0 },
            { "name": "reverb_kind", "value": 1.0 }
        ]),
    );
    assert_eq!(inserted["status"], "success", "integer insert: {inserted}");

    // setParam face.
    for (param, probe) in SIX {
        let resp = edit_notes(
            &mut d,
            &track_id,
            json!([{
                "kind": "setParam",
                "trackId": track_id,
                "lane": "DeviceParam",
                "slotIndex": 0,
                "paramName": param,
                "value": probe
            }]),
        );
        assert_discrete_refusal(&resp, param, "setParam");
    }
    let ok = edit_notes(
        &mut d,
        &track_id,
        json!([{
            "kind": "setParam",
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "amp_cab_model",
            "value": 3.0
        }]),
    );
    assert_eq!(ok["status"], "success", "integer setParam: {ok}");

    // Automation point face (six params) and batch face (reverb_kind,
    // the ISS-MYAD47OC-ADA871 control that must stay refused).
    for (param, probe) in SIX {
        let resp = call_tool(
            &mut d,
            "yeban_edit_automation",
            json!({
                "trackId": track_id,
                "lane": "DeviceParam",
                "slotIndex": 0,
                "paramName": param,
                "point": { "tick": 0, "value": probe }
            }),
        );
        assert_discrete_refusal(&resp, param, "automation point");
    }
    let batch = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "reverb_kind",
            "points": [
                { "tick": 0, "value": 1.0 },
                { "tick": 960, "value": 1.5 }
            ]
        }),
    );
    assert_discrete_refusal(&batch, "reverb_kind", "automation batch");
    let point_ok = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "amp_cab_model",
            "point": { "tick": 0, "value": 4.0 }
        }),
    );
    assert_eq!(
        point_ok["status"], "success",
        "integer automation point: {point_ok}"
    );
}

#[test]
fn macro_cascade_refuses_fractional_discrete_endpoints() {
    let mut d = new_dispatcher();
    let opened = call_tool(&mut d, "yeban_open_project", json!({ "sample": "default" }));
    assert_eq!(opened["status"], "success", "open default: {opened}");
    let query = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    );
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object")
        .keys()
        .find(|id| id.ends_with("T4"))
        .expect("lead track")
        .clone();
    // Preset gives the track macros so set_macro has a knob to sweep.
    let applied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "presetId": "sys:yeban-synth:warm-analog-pad",
            "trackId": track_id,
            "autoMerge": true,
        }),
    );
    assert_eq!(applied["status"], "success", "apply preset: {applied}");
    let inserted = insert_device(
        &mut d,
        &track_id,
        json!([
            { "name": "reverb_kind", "value": 1.0 },
            { "name": "amp_cab_model", "value": 0.0 }
        ]),
    );
    assert_eq!(inserted["status"], "success", "insert probe: {inserted}");

    // Locate each probe param by name across the track devices (insert
    // may expand/backfill params, and preset devices also carry
    // reverb_kind, so slot and index are resolved, never assumed).
    let query = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 50 }),
    );
    let devices = query["data"]["project"]["tracks"][&track_id]["devices"]
        .as_array()
        .expect("devices array")
        .clone();
    let locate = |name: &str| {
        devices
            .iter()
            .enumerate()
            .find_map(|(slot, device)| {
                device["params"]
                    .as_array()?
                    .iter()
                    .position(|p| p["name"] == name)
                    .map(|index| (slot, index))
            })
            .unwrap_or_else(|| panic!("param {name} not stored on any device: {devices:?}"))
    };
    let (reverb_slot, reverb_index) = locate("reverb_kind");
    let (amp_cab_slot, amp_cab_index) = locate("amp_cab_model");

    let sweep = |d: &mut Dispatcher, slot: usize, param_index: usize, depth: f64, value: f64| {
        call_tool(
            d,
            "yeban_set_macro",
            json!({
                "trackId": track_id,
                "macroIndex": 0,
                "value": value,
                "autoMerge": true,
                "mappings": [{
                    "target": { "DeviceParam": {
                        "param_index": param_index,
                        "slot_index": slot,
                        "track_id": track_id
                    } },
                    "depth": depth,
                }],
            }),
        )
    };

    // ISS-MYAD47OC-ADA871 macro face: reverb_kind baseline 1, depth 3,
    // sweep to 0.5 manufactures endpoint 2.5 and must refuse loudly.
    let refused = sweep(&mut d, reverb_slot, reverb_index, 3.0, 0.5);
    assert_discrete_refusal(&refused, "reverb_kind", "macro sweep");

    // ISS-MYADJWZF-496102 macro face: amp_cab_model baseline 0, depth 5,
    // sweep to 0.5 manufactures endpoint 2.5 and must refuse loudly.
    let refused = sweep(&mut d, amp_cab_slot, amp_cab_index, 5.0, 0.5);
    assert_discrete_refusal(&refused, "amp_cab_model", "macro sweep");

    // Integer endpoint control: reverb_kind 1 + 3 * 1.0 = 4 stays legal.
    let ok = sweep(&mut d, reverb_slot, reverb_index, 3.0, 1.0);
    assert_eq!(ok["status"], "success", "integer macro endpoint: {ok}");
}
