//! Regression test for T-FIX-2021314 (ISS-MYCD08NM-5AFD0A): the
//! `siblingProposalConflict` creation probe must be symmetric for a
//! freeze + DeviceParam SetParam pair. Merging freeze first strands the
//! SetParam proposal (frozen tracks reject content params), while
//! merging SetParam first lets both land. Whichever proposal is created
//! second, its receipt must disclose the sibling conflict and mark both
//! proposals conflicted; previously only SetParam-then-freeze warned and
//! freeze-then-SetParam silently reported `warnings=[]`,
//! `conflictCount=0`. A mix-lane SetParam (TrackVolume) stays mergeable
//! after freeze and must not warn in either order.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::{Value, json};
use std::path::PathBuf;
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

struct Fixture {
    dispatcher: Dispatcher,
    authorization: String,
    dir: PathBuf,
    track_id: String,
    seq: u64,
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2021314-{tag}-{}-{}",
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

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = scratch_dir(tag);
        let token = BearerToken::generate().token;
        let authorization = format!("Bearer {}", token.expose());
        let mut fixture = Self {
            dispatcher: Dispatcher::new(token, ScopeSet::all(), RunMode::Production),
            authorization,
            dir: dir.clone(),
            track_id: String::new(),
            seq: 0,
        };
        fixture.dispatcher.domain_mut().set_now_ms(0);
        let path = dir.join("proj.yeban");
        let opened = fixture.call(
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true,
                    "seed": { "trackCount": 1 } }),
        );
        assert_eq!(opened["status"], json!("success"), "open failed: {opened}");
        let query = fixture.call(
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["data"]["project"]["master_bus_track_id"]
            .as_str()
            .expect("master")
            .to_owned();
        fixture.track_id = query["data"]["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .keys()
            .find(|id| id.as_str() != master)
            .expect("seeded track")
            .clone();
        let seeded = fixture.call(
            "yeban_edit_notes",
            json!({ "autoMerge": true, "ops": [
                { "kind": "insertDevice", "trackId": fixture.track_id,
                  "device": { "name": "EQ", "kind": "InternalEffect",
                              "params": [{ "name": "eq_low_gain", "value": -3.0 }] } }
            ] }),
        );
        assert_eq!(seeded["status"], json!("success"), "seed EQ: {seeded}");
        fixture
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.seq += 1;
        let line = json!({
            "jsonrpc": "2.0",
            "id": self.seq,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        })
        .to_string();
        let outcome = self
            .dispatcher
            .handle_line(Channel::Http, Some(&self.authorization), &line);
        let response = outcome.response.expect("response");
        match response.result {
            Some(result) => result,
            None => response
                .error
                .map(|error| serde_json::to_value(error).expect("error value"))
                .unwrap_or(Value::Null),
        }
    }

    fn pending_device_setparam(&mut self) -> Value {
        self.call(
            "yeban_edit_notes",
            json!({ "autoMerge": false, "ops": [
                { "kind": "setParam", "trackId": self.track_id, "lane": "DeviceParam",
                  "slotIndex": 0, "paramName": "eq_low_gain", "value": 3.0 }
            ] }),
        )
    }

    fn pending_volume_setparam(&mut self) -> Value {
        self.call(
            "yeban_edit_notes",
            json!({ "autoMerge": false, "ops": [
                { "kind": "setParam", "trackId": self.track_id,
                  "lane": "TrackVolume", "value": -33.0 }
            ] }),
        )
    }

    fn pending_freeze(&mut self) -> Value {
        self.call(
            "yeban_freeze_track",
            json!({ "trackId": self.track_id, "autoMerge": false }),
        )
    }

    fn merge(&mut self, proposal_id: &str) -> Value {
        self.call("yeban_merge_proposal", json!({ "proposalId": proposal_id }))
    }
}

fn proposal_id(receipt: &Value) -> String {
    receipt["data"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned()
}

fn sibling_warning(receipt: &Value) -> Option<Value> {
    receipt["data"]["warnings"]
        .as_array()
        .and_then(|warnings| {
            warnings
                .iter()
                .find(|warning| warning["code"] == "siblingProposalConflict")
        })
        .cloned()
}

fn assert_pair_disclosed(receipt: &Value, sibling_id: &str, new_id: &str) {
    let warning = sibling_warning(receipt)
        .unwrap_or_else(|| panic!("second creation must warn siblingProposalConflict: {receipt}"));
    assert_eq!(warning["conflict"], true, "{warning}");
    assert_eq!(warning["proposalIds"], json!([sibling_id]), "{warning}");
    assert_eq!(warning["newProposalId"], json!(new_id), "{warning}");
    let hint = warning["hint"].as_str().expect("hint");
    assert!(
        !hint.contains("任一条都会"),
        "hint must disclose order dependence, not claim either order conflicts: {hint}"
    );
    let pending = &receipt["data"]["pendingProposals"];
    assert_eq!(pending["conflictCount"], json!(2), "{receipt}");
    let mut conflict_ids: Vec<&str> = pending["conflictProposalIds"]
        .as_array()
        .expect("conflictProposalIds")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    conflict_ids.sort_unstable();
    let mut expected = vec![sibling_id, new_id];
    expected.sort_unstable();
    assert_eq!(conflict_ids, expected, "{receipt}");
}

#[test]
fn device_setparam_then_freeze_warns_and_safe_order_merges() {
    let mut fx = Fixture::new("sp-freeze");
    let setparam = fx.pending_device_setparam();
    assert_eq!(setparam["status"], json!("success"), "{setparam}");
    let setparam_id = proposal_id(&setparam);
    let freeze = fx.pending_freeze();
    assert_eq!(freeze["status"], json!("success"), "{freeze}");
    let freeze_id = proposal_id(&freeze);
    assert_pair_disclosed(&freeze, &setparam_id, &freeze_id);

    // The disclosed order dependence is real: SetParam first lets both land.
    let merged = fx.merge(&setparam_id);
    assert_eq!(merged["status"], json!("success"), "{merged}");
    let merged = fx.merge(&freeze_id);
    assert_eq!(merged["status"], json!("success"), "{merged}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn freeze_then_device_setparam_warns_symmetrically() {
    let mut fx = Fixture::new("freeze-sp");
    let freeze = fx.pending_freeze();
    assert_eq!(freeze["status"], json!("success"), "{freeze}");
    let freeze_id = proposal_id(&freeze);
    let setparam = fx.pending_device_setparam();
    assert_eq!(setparam["status"], json!("success"), "{setparam}");
    let setparam_id = proposal_id(&setparam);
    assert_pair_disclosed(&setparam, &freeze_id, &setparam_id);

    // Freeze first really does strand the SetParam proposal, as disclosed.
    let merged = fx.merge(&freeze_id);
    assert_eq!(merged["status"], json!("success"), "{merged}");
    let stranded = fx.merge(&setparam_id);
    assert_ne!(stranded["status"], json!("success"), "{stranded}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn volume_setparam_and_freeze_do_not_warn_in_either_order() {
    for freeze_first in [false, true] {
        let mut fx = Fixture::new(if freeze_first { "vol-b" } else { "vol-a" });
        let (first, second) = if freeze_first {
            let freeze = fx.pending_freeze();
            let setparam = fx.pending_volume_setparam();
            (freeze, setparam)
        } else {
            let setparam = fx.pending_volume_setparam();
            let freeze = fx.pending_freeze();
            (setparam, freeze)
        };
        assert_eq!(first["status"], json!("success"), "{first}");
        assert_eq!(second["status"], json!("success"), "{second}");
        assert!(
            sibling_warning(&second).is_none(),
            "mix-lane SetParam merges after freeze; no sibling warning: {second}"
        );
        assert_eq!(
            second["data"]["pendingProposals"]["conflictCount"],
            json!(0),
            "{second}"
        );
        let _ = std::fs::remove_dir_all(&fx.dir);
    }
}
