//! Regression tests (T-FIX-2020674, ISS-MYA9E3OO-1DBE37): a pending
//! proposal carrying slot-addressed `setParam` / automation ops must not
//! silently retarget to a different device when the mainline inserts or
//! moves devices before the merge. The merge must retarget to the device
//! the proposal was authored against (with a disclosure warning), warn
//! when a structural merge rewires an existing automation lane, and
//! conflict loudly when the authored device is gone or the same param
//! was changed to a third value on the mainline.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const DEV_A: &str = "01J8ZQ000000000000000000DA";
const DEV_B: &str = "01J8ZQ000000000000000000DB";
const HEAD: &str = "01J8ZQ000000000000000000DH";

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-pending-slot-retarget-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("non-master track")
        .clone();
    Fixture {
        domain,
        dir,
        track_id,
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn edit(&mut self, auto_merge: bool, ops: Value) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": self.track_id, "autoMerge": auto_merge, "ops": ops }),
        )
    }

    fn propose(&mut self, ops: Value) -> String {
        let data = self.edit(false, ops);
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }

    fn mainline(&mut self, ops: Value) -> Value {
        self.edit(true, ops)
    }

    fn insert_gain(&mut self, device_id: &str, slot: Option<u64>, gain: f64) -> Value {
        let mut op = json!({
            "kind": "insertDevice", "trackId": self.track_id,
            "device": { "deviceId": device_id, "name": "Gain", "kind": "InternalEffect",
                        "params": [{ "name": "input_gain_db", "value": gain }] }
        });
        if let Some(slot) = slot {
            op["slotIndex"] = json!(slot);
        }
        self.mainline(json!([op]))
    }

    /// (slotIndex, input_gain_db) for `device_id` via engine state.
    fn device_state(&mut self, device_id: &str) -> (u64, f64) {
        let state = run_tool(
            &mut self.domain,
            "yeban_query_engine_state",
            json!({ "trackId": self.track_id }),
        );
        let device = state["track"]["devices"]
            .as_array()
            .expect("devices array")
            .iter()
            .find(|d| d["deviceId"] == device_id)
            .unwrap_or_else(|| panic!("device {device_id} not on track: {state}"))
            .clone();
        let gain = device["params"]
            .as_array()
            .expect("params")
            .iter()
            .find(|p| p["name"] == "input_gain_db")
            .expect("input_gain_db param")["value"]
            .as_f64()
            .expect("gain value");
        (device["slotIndex"].as_u64().expect("slotIndex"), gain)
    }

    fn automation_point(&mut self, slot: u64, value: f64) {
        let _ = run_tool(
            &mut self.domain,
            "yeban_edit_automation",
            json!({ "trackId": self.track_id, "lane": "DeviceParam",
                    "slotIndex": slot, "paramName": "input_gain_db",
                    "point": { "tick": 0, "value": value } }),
        );
    }

    /// Point values on the DeviceParam lane at `slot` (empty when no lane).
    fn lane_values(&mut self, slot: u64) -> Vec<f64> {
        let data = run_tool(
            &mut self.domain,
            "yeban_edit_automation",
            json!({ "trackId": self.track_id, "lane": "DeviceParam",
                    "slotIndex": slot, "paramName": "input_gain_db",
                    "pointsLimit": 16 }),
        );
        data["lane"]["points"]
            .as_array()
            .map(|points| points.iter().filter_map(|p| p["value"].as_f64()).collect())
            .unwrap_or_default()
    }

    fn listed(&mut self, proposal_id: &str) -> Value {
        let listed = run_tool(&mut self.domain, "yeban_list_proposals", json!({}));
        listed["proposals"]
            .as_array()
            .expect("proposals")
            .iter()
            .find(|entry| entry["proposalId"].as_str() == Some(proposal_id))
            .unwrap_or_else(|| panic!("proposal {proposal_id} not listed: {listed}"))
            .clone()
    }

    fn merge(&mut self, proposal_id: &str) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id }),
        )
    }

    fn merge_result(&mut self, proposal_id: &str) -> Value {
        run_result(
            &mut self.domain,
            "yeban_merge_proposal",
            json!({ "proposalId": proposal_id }),
        )
    }
}

fn warning_codes(data: &Value) -> Vec<String> {
    data["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter_map(|w| w["code"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Variant A: pending slot-addressed setParam, mainline inserts a device
/// at that slot, merge must land on the authored device, not the newcomer.
#[test]
fn pending_set_param_retargets_after_mainline_insert() {
    let mut fx = fixture("a-setparam");
    fx.insert_gain(DEV_A, None, 0.0);
    let (slot_a, _) = fx.device_state(DEV_A);
    let proposal_id = fx.propose(json!([{
        "kind": "setParam", "trackId": fx.track_id, "lane": "DeviceParam",
        "slotIndex": slot_a, "paramName": "input_gain_db", "value": -20.0
    }]));
    fx.insert_gain(HEAD, Some(slot_a), 0.0);
    let entry = fx.listed(&proposal_id);
    assert_eq!(entry["baseCommitMoved"], json!(true), "{entry}");
    assert_eq!(entry["conflict"], json!(false), "{entry}");
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        warning_codes(&merged)
            .iter()
            .any(|code| code == "proposalSlotRetargeted"),
        "merge must disclose the retarget: {merged}"
    );
    assert_eq!(fx.device_state(DEV_A).1, -20.0, "authored device edited");
    assert_eq!(fx.device_state(HEAD).1, 0.0, "newcomer untouched");
}

/// Variant A (automation form): pending DeviceParam lane edit, mainline
/// inserts at that slot, merge must keep the lane on the authored device.
#[test]
fn pending_automation_lane_retargets_after_mainline_insert() {
    let mut fx = fixture("a-lane");
    fx.insert_gain(DEV_A, None, 0.0);
    let (slot_a, _) = fx.device_state(DEV_A);
    fx.automation_point(slot_a, -6.0);
    let proposal_id = fx.propose(json!([{
        "kind": "setAutomationLane",
        "lane": { "lane": "DeviceParam", "slotIndex": slot_a,
                  "paramIndex": 0, "readEnabled": false }
    }]));
    fx.insert_gain(HEAD, Some(slot_a), 0.0);
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        warning_codes(&merged)
            .iter()
            .any(|code| code == "proposalSlotRetargeted"),
        "merge must disclose the retarget: {merged}"
    );
    // The lane (with its point) follows DevA to its new slot; no lane
    // materializes on Head's slot.
    let (new_slot_a, _) = fx.device_state(DEV_A);
    assert_eq!(new_slot_a, slot_a + 1);
    assert_eq!(fx.lane_values(new_slot_a), vec![-6.0]);
    assert!(
        fx.lane_values(slot_a).is_empty(),
        "lane must not drive Head"
    );
}

/// Variant B: pending insert at slot 0, mainline writes automation on the
/// device currently there, merge must not rewire the lane silently.
#[test]
fn pending_insert_does_not_silently_rewire_mainline_lane() {
    let mut fx = fixture("b-insert");
    fx.insert_gain(DEV_A, None, 0.0);
    let (slot_a, _) = fx.device_state(DEV_A);
    let proposal_id = fx.propose(json!([{
        "kind": "insertDevice", "trackId": fx.track_id, "slotIndex": slot_a,
        "device": { "deviceId": HEAD, "name": "Head", "kind": "InternalEffect",
                    "params": [{ "name": "input_gain_db", "value": 0.0 }] }
    }]));
    fx.automation_point(slot_a, -20.0);
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        !warning_codes(&merged).is_empty(),
        "merge receipt must carry warnings disclosing the slot change: {merged}"
    );
    let (new_slot_a, _) = fx.device_state(DEV_A);
    assert_eq!(
        fx.lane_values(new_slot_a),
        vec![-20.0],
        "lane must still drive the authored device"
    );
}

/// Variant C: pending move, mainline writes automation on the device
/// being moved, merge must disclose the lane impact.
#[test]
fn pending_move_discloses_lane_impact() {
    let mut fx = fixture("c-move");
    fx.insert_gain(DEV_A, None, 0.0);
    fx.insert_gain(DEV_B, None, 0.0);
    let (slot_a, _) = fx.device_state(DEV_A);
    let (slot_b, _) = fx.device_state(DEV_B);
    let proposal_id = fx.propose(json!([{
        "kind": "moveDevice", "trackId": fx.track_id,
        "fromSlot": slot_a, "toSlot": slot_b
    }]));
    fx.automation_point(slot_a, -20.0);
    let merged = fx.merge(&proposal_id);
    assert_eq!(merged["merged"], json!(true), "{merged}");
    assert!(
        warning_codes(&merged)
            .iter()
            .any(|code| code == "automationLaneAffected"),
        "merge must warn the lane rewires: {merged}"
    );
}

/// Contrast: mainline changed the same param to a third value — merge
/// conflicts loudly and writes nothing (synth cutoff behaviour).
#[test]
fn pending_set_param_conflicts_when_mainline_changed_same_param() {
    let mut fx = fixture("contrast");
    fx.insert_gain(DEV_A, None, 0.0);
    let (slot_a, _) = fx.device_state(DEV_A);
    let proposal_id = fx.propose(json!([{
        "kind": "setParam", "trackId": fx.track_id, "lane": "DeviceParam",
        "slotIndex": slot_a, "paramName": "input_gain_db", "value": -20.0
    }]));
    fx.mainline(json!([{
        "kind": "setParam", "trackId": fx.track_id, "lane": "DeviceParam",
        "deviceId": DEV_A, "paramName": "input_gain_db", "value": 5.0
    }]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(true));
    let result = fx.merge_result(&proposal_id);
    assert_ne!(
        result["status"],
        json!("success"),
        "must conflict: {result}"
    );
    assert_eq!(fx.device_state(DEV_A).1, 5.0, "nothing written on conflict");
}

/// Authored device removed on the mainline: merge must conflict loudly
/// instead of writing whichever device now occupies the slot.
#[test]
fn pending_set_param_conflicts_when_authored_device_removed() {
    let mut fx = fixture("removed");
    fx.insert_gain(DEV_A, None, 0.0);
    let (slot_a, _) = fx.device_state(DEV_A);
    let proposal_id = fx.propose(json!([{
        "kind": "setParam", "trackId": fx.track_id, "lane": "DeviceParam",
        "slotIndex": slot_a, "paramName": "input_gain_db", "value": -20.0
    }]));
    fx.insert_gain(HEAD, Some(slot_a), 0.0);
    fx.mainline(json!([{
        "kind": "removeDevice", "trackId": fx.track_id, "deviceId": DEV_A
    }]));
    assert_eq!(fx.listed(&proposal_id)["conflict"], json!(true));
    let result = fx.merge_result(&proposal_id);
    assert_ne!(
        result["status"],
        json!("success"),
        "must conflict: {result}"
    );
    assert_eq!(fx.device_state(HEAD).1, 0.0, "slot occupant untouched");
}
