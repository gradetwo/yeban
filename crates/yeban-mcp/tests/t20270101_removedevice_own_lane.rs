//! Regression tests (T-FIX-2021238, ISS-MYCAGUPJ-C4F7DF): removing a
//! device that carries its own DeviceParam automation lane must remove
//! the device together with the lane and disclose it, instead of always
//! conflicting on a duplicate `RemoveAutomationLane` and leaving a stuck
//! pending proposal. Controls: removing a device without a lane, and
//! removing a device before the lane target (slot retarget), keep working.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{AutomationTarget, EntityId};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let debug = args.clone();
    let value = run_result(domain, name, args);
    assert_eq!(
        value["status"],
        json!("success"),
        "{name} {debug} failed: {value}"
    );
    value["data"].clone()
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-removedevice-own-lane-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    run_tool(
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
    let track = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("non-master track")
        .clone();
    run_tool(
        &mut domain,
        "yeban_apply_preset",
        json!({ "trackId": track, "presetId": "sys:yeban-synth:warm-analog-pad",
                "autoMerge": true }),
    );
    Fixture { domain, dir, track }
}

impl Fixture {
    fn track_id(&self) -> EntityId {
        self.track.parse().expect("track id")
    }

    fn device_id_at(&self, slot: usize) -> String {
        let project = self.domain.active_project().expect("active project");
        project.tracks[&self.track_id()].devices[slot]
            .id
            .to_canonical_string()
    }

    fn device_count(&self) -> usize {
        let project = self.domain.active_project().expect("active project");
        project.tracks[&self.track_id()].devices.len()
    }

    fn lane_targets(&self) -> Vec<AutomationTarget> {
        let project = self.domain.active_project().expect("active project");
        project.tracks[&self.track_id()]
            .automation_lanes
            .keys()
            .copied()
            .collect()
    }

    fn add_lane(&mut self, slot: u64, param_index: u64) {
        run_tool(
            &mut self.domain,
            "yeban_edit_automation",
            json!({ "trackId": self.track, "lane": "DeviceParam",
                    "slotIndex": slot, "paramIndex": param_index,
                    "point": { "tick": 0, "value": 0.7 } }),
        );
    }

    fn remove_device(&mut self, device_id: &str) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": self.track, "autoMerge": true,
                    "ops": [{ "kind": "removeDevice", "trackId": self.track,
                              "deviceId": device_id }] }),
        )
    }

    fn open_proposals(&mut self) -> usize {
        let listed = run_tool(&mut self.domain, "yeban_list_proposals", json!({}));
        listed["proposals"]
            .as_array()
            .map(|proposals| {
                proposals
                    .iter()
                    .filter(|entry| entry["status"] == json!("Open"))
                    .count()
            })
            .unwrap_or_default()
    }
}

fn has_lane_warning(data: &Value, reason: &str) -> bool {
    data["warnings"].as_array().is_some_and(|warnings| {
        warnings.iter().any(|warning| {
            warning["code"] == json!("automationLaneAffected") && warning["reason"] == json!(reason)
        })
    })
}

#[test]
fn remove_device_with_own_lane_removes_both_and_warns() {
    let mut fx = fixture("own-lane");
    let device_id = fx.device_id_at(3);
    let devices_before = fx.device_count();
    fx.add_lane(3, 2);
    let lanes_before = fx.lane_targets().len();

    let removed = fx.remove_device(&device_id);
    assert!(
        has_lane_warning(&removed, "targetDeviceRemoved"),
        "removal must disclose the dropped lane: {removed}"
    );
    assert_eq!(fx.device_count(), devices_before - 1, "device removed");
    assert_eq!(
        fx.lane_targets().len(),
        lanes_before - 1,
        "own lane removed with the device"
    );
    assert!(
        !fx.lane_targets().iter().any(|target| matches!(
            target,
            AutomationTarget::DeviceParam {
                slot_index: 3,
                param_index: 2,
                ..
            }
        )),
        "no lane may remain on the removed slot/param"
    );
    assert_eq!(fx.open_proposals(), 0, "no stuck pending proposal");
}

#[test]
fn remove_device_without_lane_still_succeeds() {
    let mut fx = fixture("no-lane");
    let device_id = fx.device_id_at(3);
    let devices_before = fx.device_count();
    let removed = fx.remove_device(&device_id);
    assert_eq!(fx.device_count(), devices_before - 1, "{removed}");
    assert_eq!(fx.open_proposals(), 0, "no stuck pending proposal");
}

#[test]
fn remove_device_before_lane_target_retargets_slot() {
    let mut fx = fixture("before-lane");
    fx.add_lane(3, 2);
    let lanes_before = fx.lane_targets().len();
    let earlier = fx.device_id_at(2);

    let removed = fx.remove_device(&earlier);
    assert!(
        has_lane_warning(&removed, "deviceSlotShifted"),
        "slot shift must be disclosed: {removed}"
    );
    assert_eq!(fx.lane_targets().len(), lanes_before, "lane retained");
    assert!(
        fx.lane_targets().iter().any(|target| matches!(
            target,
            AutomationTarget::DeviceParam {
                slot_index: 2,
                param_index: 2,
                ..
            }
        )),
        "lane retargeted slot 3 -> 2: {:?}",
        fx.lane_targets()
    );
    assert_eq!(fx.open_proposals(), 0, "no stuck pending proposal");
}
