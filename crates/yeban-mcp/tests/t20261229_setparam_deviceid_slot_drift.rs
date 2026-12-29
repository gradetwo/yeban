//! T-FIX-2020348 (ISS-MY8LNPTV-8CC6D1): `setParam` DeviceParam must support
//! stable `deviceId` addressing, and `insertDevice`/`moveDevice` responses
//! must disclose slot drift instead of silently retargeting queued
//! `slotIndex` writes.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV_A: &str = "01J8ZQ000000000000000000DA";
const DEV_B: &str = "01J8ZQ000000000000000000DB";
const DEV_C: &str = "01J8ZQ000000000000000000DC";
const DEV_UNKNOWN: &str = "01J8ZQ000000000000000000DZ";

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args }
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(&resp).expect("serialize response");
    value["result"].clone()
}

fn open_project(dispatcher: &mut Dispatcher) -> String {
    let path = std::env::temp_dir().join(format!(
        "yeban-setparam-deviceid-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": "DeviceId" }),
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

fn edit(dispatcher: &mut Dispatcher, track_id: &str, ops: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    )
}

fn insert_eq(dispatcher: &mut Dispatcher, track_id: &str, device_id: &str, gain: f64) -> Value {
    edit(
        dispatcher,
        track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": {
                "deviceId": device_id,
                "name": "EQ",
                "kind": "InternalEffect",
                "params": [{ "name": "eq_low_gain", "value": gain }]
            }
        }]),
    )
}

/// (slotIndex, eq_low_gain) for `device_id` on `track_id`, via engine state.
fn device_state(dispatcher: &mut Dispatcher, track_id: &str, device_id: &str) -> (u64, f64) {
    let state = call_tool(
        dispatcher,
        "yeban_query_engine_state",
        json!({ "trackId": track_id }),
    );
    assert_eq!(state["status"], "success", "engine state failed: {state}");
    let track = &state["data"]["track"];
    assert_eq!(track["id"], track_id, "track in engine state: {state}");
    let device = track["devices"]
        .as_array()
        .expect("devices array")
        .iter()
        .find(|d| d["deviceId"] == device_id)
        .unwrap_or_else(|| panic!("device {device_id} not on track: {track}"));
    let gain = device["params"]
        .as_array()
        .expect("params array")
        .iter()
        .find(|p| p["name"] == "eq_low_gain")
        .expect("eq_low_gain param")["value"]
        .as_f64()
        .expect("gain value");
    (device["slotIndex"].as_u64().expect("slotIndex"), gain)
}

fn drift_warnings(resp: &Value) -> Vec<Value> {
    resp["data"]["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|w| w["code"] == "deviceSlotDrift")
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn error_data(resp: &Value) -> Value {
    if resp["error"]["data"].is_object() {
        resp["error"]["data"].clone()
    } else {
        panic!("no error data in response: {resp}");
    }
}

#[test]
fn device_id_addressing_survives_insert_and_move_slot_drift() {
    let mut dispatcher = new_dispatcher();
    let track_id = open_project(&mut dispatcher);

    // Two EQs appended: A then B (after any seeded devices).
    for (id, gain) in [(DEV_A, 1.0), (DEV_B, 2.0)] {
        let resp = insert_eq(&mut dispatcher, &track_id, id, gain);
        assert_eq!(resp["status"], "success", "insert {id} failed: {resp}");
        assert!(
            drift_warnings(&resp).is_empty(),
            "appending at chain tail must not warn about drift: {resp}"
        );
    }
    let (slot_a, _) = device_state(&mut dispatcher, &track_id, DEV_A);
    let (slot_b, _) = device_state(&mut dispatcher, &track_id, DEV_B);
    assert_eq!(slot_b, slot_a + 1);

    // Insert C at A's slot: A and B shift by one. The response must
    // disclose the drift mapping instead of staying silent.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "slotIndex": slot_a,
            "device": {
                "deviceId": DEV_C,
                "name": "EQ",
                "kind": "InternalEffect",
                "params": [{ "name": "eq_low_gain", "value": 9.0 }]
            }
        }]),
    );
    assert_eq!(resp["status"], "success", "insert C failed: {resp}");
    let warnings = drift_warnings(&resp);
    assert_eq!(warnings.len(), 1, "insert must disclose drift: {resp}");
    let shifted = warnings[0]["shiftedDevices"]
        .as_array()
        .expect("shiftedDevices mapping");
    let mapping = |id: &str| {
        shifted
            .iter()
            .find(|entry| entry["deviceId"] == id)
            .unwrap_or_else(|| panic!("{id} missing from drift mapping {shifted:?}"))
            .clone()
    };
    assert_eq!(mapping(DEV_A)["fromSlotIndex"], slot_a);
    assert_eq!(mapping(DEV_A)["toSlotIndex"], slot_a + 1);
    assert_eq!(mapping(DEV_B)["fromSlotIndex"], slot_b);
    assert_eq!(mapping(DEV_B)["toSlotIndex"], slot_b + 1);
    assert_eq!(warnings[0]["trackId"], track_id);

    // Red control (pre-fix behaviour): a queued slotIndex write aimed at
    // A's old slot now lands on C. This documents why slotIndex alone is
    // unsafe; the deviceId form below must hit A instead.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "slotIndex": slot_a, "paramName": "eq_low_gain", "value": 5.5
        }]),
    );
    assert_eq!(resp["status"], "success", "slotIndex write failed: {resp}");
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_C).1, 5.5);
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_A).1, 1.0);

    // Stable identity form: deviceId write hits A wherever it now sits,
    // and the echo names the resolved device and slot.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "deviceId": DEV_A, "paramName": "eq_low_gain", "value": 3.5
        }]),
    );
    assert_eq!(resp["status"], "success", "deviceId write failed: {resp}");
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_A).1, 3.5);
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_C).1, 5.5);
    let echoes = resp["data"]["resolvedParams"]
        .as_array()
        .expect("resolvedParams echo");
    assert_eq!(echoes.len(), 1, "echo: {resp}");
    assert_eq!(echoes[0]["deviceId"], DEV_A);
    assert_eq!(echoes[0]["slotIndex"], slot_a + 1);

    // Both forms given and agreeing: accepted.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "slotIndex": slot_a + 1, "deviceId": DEV_A,
            "paramName": "eq_low_gain", "value": 4.5
        }]),
    );
    assert_eq!(resp["status"], "success", "agreeing pair failed: {resp}");
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_A).1, 4.5);

    // Both forms given but disagreeing: loud rejection naming both sides,
    // nothing written.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "slotIndex": slot_a, "deviceId": DEV_A,
            "paramName": "eq_low_gain", "value": 7.5
        }]),
    );
    assert_ne!(resp["status"], "success", "mismatch must reject: {resp}");
    let data = error_data(&resp);
    assert_eq!(data["reason"], "deviceIdSlotMismatch", "data: {data}");
    assert_eq!(data["deviceId"], DEV_A);
    assert_eq!(data["slotIndex"], slot_a);
    assert_eq!(data["actualDeviceId"], DEV_C);
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_A).1, 4.5);
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_C).1, 5.5);

    // Unknown deviceId: loud rejection naming id and track, no slot
    // fallback even when a valid slotIndex rides along.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "slotIndex": slot_a, "deviceId": DEV_UNKNOWN,
            "paramName": "eq_low_gain", "value": 7.5
        }]),
    );
    assert_ne!(resp["status"], "success", "unknown id must reject: {resp}");
    let data = error_data(&resp);
    assert_eq!(data["reason"], "deviceNotFound", "data: {data}");
    assert_eq!(data["deviceId"], DEV_UNKNOWN);
    assert_eq!(data["trackId"], track_id);
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_C).1, 5.5);

    // Neither addressing form: loud rejection, not a silent default slot.
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "paramName": "eq_low_gain", "value": 7.5
        }]),
    );
    assert_ne!(
        resp["status"], "success",
        "missing address must reject: {resp}"
    );
    assert_eq!(error_data(&resp)["reason"], "deviceAddressRequired");

    // moveDevice reorders C after B: response discloses every shifted
    // device, and a later deviceId write still hits A.
    let (slot_c, _) = device_state(&mut dispatcher, &track_id, DEV_C);
    let (slot_b_now, _) = device_state(&mut dispatcher, &track_id, DEV_B);
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "moveDevice", "trackId": track_id,
            "fromSlot": slot_c, "toSlot": slot_b_now
        }]),
    );
    assert_eq!(resp["status"], "success", "moveDevice failed: {resp}");
    let warnings = drift_warnings(&resp);
    assert_eq!(warnings.len(), 1, "move must disclose drift: {resp}");
    let shifted = warnings[0]["shiftedDevices"]
        .as_array()
        .expect("shiftedDevices mapping");
    for id in [DEV_A, DEV_B, DEV_C] {
        assert!(
            shifted.iter().any(|entry| entry["deviceId"] == id),
            "{id} missing from move drift mapping {shifted:?}"
        );
    }
    let resp = edit(
        &mut dispatcher,
        &track_id,
        json!([{
            "kind": "setParam", "trackId": track_id, "lane": "DeviceParam",
            "deviceId": DEV_A, "paramIndex": 0, "value": 6.5
        }]),
    );
    assert_eq!(resp["status"], "success", "post-move write failed: {resp}");
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_A).1, 6.5);
    assert_eq!(device_state(&mut dispatcher, &track_id, DEV_B).1, 2.0);
}
