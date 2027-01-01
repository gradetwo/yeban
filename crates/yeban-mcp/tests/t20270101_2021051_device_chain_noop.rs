//! T-FIX-2021051 (ISS-MYBSP80Q-8CD911): no-op device-chain edits are a
//! loud no-op through the shared same-value path: `moveDevice` with
//! fromSlot == toSlot and same-value `setDeviceBypassed` create no
//! history commits, no proposal, no dirty flip, no phantom undo step,
//! and the receipt states unchanged. Real moves, real toggles, mixed
//! batches and out-of-range rejection still behave.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

const DEV_A: &str = "01J8ZQ000000000000000000DA";
const DEV_B: &str = "01J8ZQ000000000000000000DB";
const DEV_C: &str = "01J8ZQ000000000000000000DC";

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

fn scratch_dir() -> PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-device-chain-noop-{}-{}-{seq}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track: String,
}

fn fixture() -> Fixture {
    let dir = scratch_dir();
    let path = dir.join("device-chain-noop.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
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
    let mut tracks: Vec<String> = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    assert_eq!(tracks.len(), 1, "seeded tracks: {query}");
    let track = tracks.pop().expect("one track");
    let mut fx = Fixture { domain, dir, track };
    for (id, name) in [(DEV_A, "EQ-A"), (DEV_B, "EQ-B"), (DEV_C, "EQ-C")] {
        let _ = fx.edit(
            true,
            json!([{
                "kind": "insertDevice",
                "trackId": fx.track,
                "device": { "deviceId": id, "name": name, "kind": "InternalEffect",
                            "bypassed": false, "params": [] }
            }]),
        );
    }
    assert_eq!(fx.order(), vec![DEV_A, DEV_B, DEV_C], "insert order");
    fx
}

impl Fixture {
    fn edit(&mut self, auto_merge: bool, ops: Value) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": self.track, "autoMerge": auto_merge, "ops": ops }),
        )
    }

    fn devices(&mut self) -> Vec<Value> {
        let state = run_tool(
            &mut self.domain,
            "yeban_query_engine_state",
            json!({ "trackId": self.track }),
        );
        state["track"]["devices"]
            .as_array()
            .expect("devices array")
            .clone()
    }

    fn order(&mut self) -> Vec<String> {
        let mut devices = self.devices();
        devices.sort_by_key(|d| d["slotIndex"].as_u64().unwrap_or_default());
        devices
            .iter()
            .map(|d| d["deviceId"].as_str().expect("deviceId").to_owned())
            .collect()
    }

    fn bypassed(&mut self, device_id: &str) -> bool {
        self.devices()
            .iter()
            .find(|d| d["deviceId"] == json!(device_id))
            .unwrap_or_else(|| panic!("device {device_id} missing"))["bypassed"]
            .as_bool()
            .expect("bypassed bool")
    }

    fn assert_noop(&mut self, auto_merge: bool, ops: Value, label: &str) {
        let commits = self.domain.commit_count();
        let proposals = self.domain.proposal_count();
        let dirty = self.domain.is_dirty();
        let data = self.edit(auto_merge, ops);
        assert_eq!(data["applied"], json!(false), "{label}: {data}");
        assert_eq!(data["unchanged"], json!(true), "{label}: {data}");
        assert_eq!(data["projectUnchanged"], json!(true), "{label}: {data}");
        assert_eq!(data["proposalCreated"], json!(false), "{label}: {data}");
        assert_eq!(data["noOpCount"], json!(1), "{label}: {data}");
        assert_eq!(
            data["warnings"][0]["code"],
            json!("noOp"),
            "{label}: {data}"
        );
        assert!(data.get("proposalId").is_none(), "{label}: {data}");
        assert_eq!(self.domain.commit_count(), commits, "{label} grew history");
        assert_eq!(
            self.domain.proposal_count(),
            proposals,
            "{label} grew proposals"
        );
        assert_eq!(self.domain.is_dirty(), dirty, "{label} flipped dirty");
    }
}

#[test]
fn move_device_same_slot_and_set_bypassed_same_value_are_noops() {
    let mut fx = fixture();

    // Same-slot move: no-op in both modes, order untouched.
    fx.assert_noop(
        true,
        json!([{ "kind": "moveDevice", "trackId": fx.track, "fromSlot": 1, "toSlot": 1 }]),
        "same-slot move autoMerge",
    );
    fx.assert_noop(
        false,
        json!([{ "kind": "moveDevice", "trackId": fx.track, "fromSlot": 0, "toSlot": 0 }]),
        "same-slot move proposal mode",
    );
    assert_eq!(fx.order(), vec![DEV_A, DEV_B, DEV_C]);

    // Same-value bypass rewrite (false -> false): no-op in both modes.
    fx.assert_noop(
        true,
        json!([{ "kind": "setDeviceBypassed", "trackId": fx.track,
                 "deviceId": DEV_B, "bypassed": false }]),
        "same-value bypass false autoMerge",
    );
    fx.assert_noop(
        false,
        json!([{ "kind": "setDeviceBypassed", "trackId": fx.track,
                 "deviceId": DEV_B, "bypassed": false }]),
        "same-value bypass false proposal mode",
    );
    assert!(!fx.bypassed(DEV_B));

    // Real toggle lands; repeating it no-ops (true -> true).
    let commits = fx.domain.commit_count();
    let toggled = fx.edit(
        true,
        json!([{ "kind": "setDeviceBypassed", "trackId": fx.track,
                 "deviceId": DEV_B, "bypassed": true }]),
    );
    assert_eq!(toggled["warnings"], json!([]), "{toggled}");
    assert!(
        fx.domain.commit_count() > commits,
        "real toggle must commit"
    );
    assert!(fx.bypassed(DEV_B));
    fx.assert_noop(
        true,
        json!([{ "kind": "setDeviceBypassed", "trackId": fx.track,
                 "deviceId": DEV_B, "bypassed": true }]),
        "same-value bypass true autoMerge",
    );

    // One undo reverts the real toggle (no phantom step on top).
    let _ = run_tool(&mut fx.domain, "yeban_undo", json!({ "steps": 1 }));
    assert!(!fx.bypassed(DEV_B), "undo must reach real toggle");
    let _ = run_tool(&mut fx.domain, "yeban_redo", json!({ "steps": 1 }));
    assert!(fx.bypassed(DEV_B));

    // Real move lands and reorders the chain.
    let commits = fx.domain.commit_count();
    let moved = fx.edit(
        true,
        json!([{ "kind": "moveDevice", "trackId": fx.track, "fromSlot": 0, "toSlot": 2 }]),
    );
    assert_ne!(moved["applied"], json!(false), "{moved}");
    assert!(fx.domain.commit_count() > commits, "real move must commit");
    assert_eq!(fx.order(), vec![DEV_B, DEV_C, DEV_A]);

    // Mixed batch: same-slot move skipped with disclosure, real toggle lands.
    let commits = fx.domain.commit_count();
    let mixed = fx.edit(
        true,
        json!([
            { "kind": "moveDevice", "trackId": fx.track, "fromSlot": 1, "toSlot": 1 },
            { "kind": "setDeviceBypassed", "trackId": fx.track,
              "deviceId": DEV_A, "bypassed": true }
        ]),
    );
    assert!(
        mixed["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|w| w["code"] == json!("noOp") && w["count"] == json!(1)),
        "mixed batch must disclose skipped no-op: {mixed}"
    );
    assert!(fx.domain.commit_count() > commits, "real op must commit");
    assert!(fx.bypassed(DEV_A));
    assert_eq!(fx.order(), vec![DEV_B, DEV_C, DEV_A]);

    // Out-of-range same slot still fails loudly and changes nothing.
    let commits = fx.domain.commit_count();
    let rejected = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track,
            "autoMerge": true,
            "ops": [{ "kind": "moveDevice", "trackId": fx.track, "fromSlot": 5, "toSlot": 5 }]
        }),
    );
    assert_ne!(rejected["status"], json!("success"), "{rejected}");
    assert_eq!(
        fx.domain.commit_count(),
        commits,
        "rejected op grew history"
    );
    assert_eq!(fx.order(), vec![DEV_B, DEV_C, DEV_A]);

    let _ = run_tool(&mut fx.domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&fx.dir);
}
