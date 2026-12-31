//! Regression tests (T-FIX-2020564): pending-proposal merge/reject
//! disclosure.
//!
//! - ISS-MY9ZPWP8-B2262A: merging a pending `removeDevice` proposal must
//!   not leave a dangling DeviceParam automation lane that was created on
//!   the mainline after the proposal base; the lane is removed in the
//!   same merge batch and disclosed via
//!   `danglingDeviceParamLaneRemoved`.
//! - ISS-MY9ZCQL0-BEF58A: `yeban_reject_proposal` receipts carry
//!   `persisted` + `nextStep` with the same semantics as merge, so a
//!   discard-close cannot silently resurrect the proposal.
//! - ISS-MY9POED4-5B21AA (propose_section idempotent replay dropping
//!   `data.proposalId`) was already fixed on tip by T-FIX-2020698; the
//!   replay envelope mirrors the first receipt, covered by
//!   `t20261231_proposal_replay_receipt.rs`.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const DEV_A: &str = "01J8ZQ000000000000000000DA";

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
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
        "yeban-pending-merge-reject-{tag}-{}-{}",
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

    fn propose_remove_device(&mut self) -> String {
        let data = self.edit(
            false,
            json!([{ "kind": "removeDevice", "trackId": self.track_id, "deviceId": DEV_A }]),
        );
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }
}

#[test]
fn merge_remove_device_removes_dangling_lane_with_warning() {
    let mut fx = fixture("dangling-lane");
    // Mainline: insert the device.
    let _ = fx.edit(
        true,
        json!([{
            "kind": "insertDevice", "trackId": fx.track_id,
            "device": { "deviceId": DEV_A, "name": "GainX", "kind": "InternalEffect",
                        "params": [{ "name": "input_gain_db", "value": -12.0 }] }
        }]),
    );
    // Pending proposal: remove it.
    let proposal_id = fx.propose_remove_device();
    // Mainline after the proposal base: DeviceParam lane bound to DEV_A.
    let _ = run_tool(
        &mut fx.domain,
        "yeban_edit_automation",
        json!({ "trackId": fx.track_id, "lane": "DeviceParam",
                "slotIndex": 0, "paramName": "input_gain_db",
                "point": { "tick": 0, "value": -30.0 } }),
    );
    // Merge: device gone, lane cleaned in the same batch, disclosed.
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    let codes: Vec<&str> = merged["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter_map(|w| w["code"].as_str())
        .collect();
    assert!(
        codes.contains(&"danglingDeviceParamLaneRemoved"),
        "merge warnings must disclose lane cleanup: {merged}"
    );
    // The lane no longer exists: a fresh device at slot 0 must not
    // inherit it, and reading the lane yields no points.
    let _ = fx.edit(
        true,
        json!([{
            "kind": "insertDevice", "trackId": fx.track_id,
            "device": { "deviceId": DEV_A, "name": "GainX", "kind": "InternalEffect",
                        "params": [{ "name": "input_gain_db", "value": -12.0 }] }
        }]),
    );
    let lane = run_tool(
        &mut fx.domain,
        "yeban_edit_automation",
        json!({ "trackId": fx.track_id, "lane": "DeviceParam",
                "slotIndex": 0, "paramName": "input_gain_db",
                "pointsLimit": 16 }),
    );
    let points = lane["lane"]["points"].as_array().map_or(0, Vec::len);
    assert_eq!(points, 0, "dangling lane survived merge: {lane}");
}

#[test]
fn reject_receipt_discloses_persisted_and_next_step() {
    let mut fx = fixture("reject-persisted");
    let _ = fx.edit(
        true,
        json!([{
            "kind": "insertDevice", "trackId": fx.track_id,
            "device": { "deviceId": DEV_A, "name": "GainX", "kind": "InternalEffect",
                        "params": [{ "name": "input_gain_db", "value": -12.0 }] }
        }]),
    );
    let proposal_id = fx.propose_remove_device();
    let rejected = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "no longer needed" }),
    );
    assert_eq!(rejected["rejected"], json!(true), "{rejected}");
    assert_eq!(
        rejected["persisted"],
        json!(false),
        "reject only mutates in-memory records; receipt must say so: {rejected}"
    );
    assert_eq!(
        rejected["nextStep"]["tool"],
        json!("yeban_save_project"),
        "reject receipt must give the save next step: {rejected}"
    );
    // Idempotent re-reject carries the same disclosure fields.
    let again = run_tool(
        &mut fx.domain,
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "again" }),
    );
    assert_eq!(again["alreadyRejected"], json!(true), "{again}");
    assert!(again.get("persisted").is_some(), "{again}");
    assert!(again.get("nextStep").is_some(), "{again}");
}
