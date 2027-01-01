//! T-FIX-2021046 (ISS-MYBT62SF-F08CD6): same-value `setRoutingGain`
//! (including null -> null on an edge that never had a gain) is a loud
//! no-op through the shared same-value path: no history commits, no
//! proposal, no dirty flip, no phantom undo step. Real changes, clearing
//! to null, mixed batches and out-of-range rejection still behave.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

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
        "yeban-routing-gain-noop-{}-{}-{seq}",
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
    tracks: Vec<String>,
}

fn fixture() -> Fixture {
    let dir = scratch_dir();
    let path = dir.join("routing-gain-noop.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2 } }),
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
    assert_eq!(tracks.len(), 2, "seeded tracks: {query}");
    Fixture {
        domain,
        dir,
        tracks,
    }
}

impl Fixture {
    fn edit(&mut self, auto_merge: bool, ops: Value) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": self.tracks[0], "autoMerge": auto_merge, "ops": ops }),
        )
    }

    fn gain(&mut self, edge_id: &str) -> Value {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["routing_graph"], "limit": 200 }),
        );
        let edge = query["project"]["routing_graph"]["edges"]
            .as_array()
            .expect("routing_graph.edges array")
            .iter()
            .find(|edge| edge["id"] == json!(edge_id))
            .unwrap_or_else(|| panic!("edge {edge_id} missing: {query}"))
            .clone();
        edge.get("gain_db").cloned().unwrap_or(Value::Null)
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
fn set_routing_gain_same_value_and_null_null_are_noops() {
    let mut fx = fixture();
    let aux_id = "01J8ZQ000000000000000000AX";
    let edge_id = "01J8ZQ000000000000000000EG";
    let edge2_id = "01J8ZQ000000000000000000EH";
    let _ = fx.edit(
        true,
        json!([
            { "kind": "addTrack", "name": "Ret A", "trackKind": "AuxReturn", "trackId": aux_id },
            { "kind": "connectRouting", "edgeId": edge_id, "sourceNode": fx.tracks[0],
              "destinationNode": aux_id, "edgeKind": "SendToAux" },
            { "kind": "connectRouting", "edgeId": edge2_id, "sourceNode": fx.tracks[1],
              "destinationNode": aux_id, "edgeKind": "SendToAux" }
        ]),
    );
    assert_eq!(fx.gain(edge_id), Value::Null, "fresh send has unit gain");

    // null -> null on a never-set edge: no-op in both modes.
    fx.assert_noop(
        true,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": null }]),
        "null to null autoMerge",
    );
    fx.assert_noop(
        false,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": null }]),
        "null to null proposal mode",
    );

    // Real change lands.
    let commits = fx.domain.commit_count();
    let first = fx.edit(
        true,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": -6 }]),
    );
    assert_eq!(first["warnings"], json!([]), "{first}");
    assert!(
        fx.domain.commit_count() > commits,
        "real change must commit"
    );
    assert_eq!(fx.gain(edge_id), json!(-6.0));

    // Exact same-value repeat: no-op, no phantom history.
    fx.assert_noop(
        true,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": -6 }]),
        "same value autoMerge",
    );
    fx.assert_noop(
        false,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": -6 }]),
        "same value proposal mode",
    );
    assert_eq!(fx.gain(edge_id), json!(-6.0));

    // One undo reverts the real -6 change (no phantom step on top).
    let _ = run_tool(&mut fx.domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(fx.gain(edge_id), Value::Null, "undo must reach real change");
    let _ = run_tool(&mut fx.domain, "yeban_redo", json!({ "steps": 1 }));
    assert_eq!(fx.gain(edge_id), json!(-6.0));

    // Mixed batch: same-value op skipped with disclosure, real op lands.
    let commits = fx.domain.commit_count();
    let mixed = fx.edit(
        true,
        json!([
            { "kind": "setRoutingGain", "edgeId": edge_id, "value": -6 },
            { "kind": "setRoutingGain", "edgeId": edge2_id, "value": -3 }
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
    assert_eq!(fx.gain(edge2_id), json!(-3.0));

    // Clearing to null is a real change; clearing again no-ops.
    let cleared = fx.edit(
        true,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": null }]),
    );
    // T-FIX-2020989: clearing discloses the unity reset (was -6 dB).
    assert!(
        cleared["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|w| w["code"] == json!("routingGainResetToUnity")
                && w["previousGainDb"] == json!(-6.0)
                && w["effectiveGainDb"] == json!(0.0)),
        "clearing must disclose unity reset: {cleared}"
    );
    assert_eq!(fx.gain(edge_id), Value::Null);
    fx.assert_noop(
        true,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": null }]),
        "clear already-null gain",
    );

    // Out-of-range still fails loudly and changes nothing.
    let commits = fx.domain.commit_count();
    let rejected = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.tracks[0],
            "autoMerge": true,
            "ops": [{ "kind": "setRoutingGain", "edgeId": edge_id, "value": 25 }]
        }),
    );
    assert_ne!(rejected["status"], json!("success"), "{rejected}");
    assert_eq!(
        fx.domain.commit_count(),
        commits,
        "rejected op grew history"
    );
    assert_eq!(fx.gain(edge_id), Value::Null);

    let _ = run_tool(&mut fx.domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&fx.dir);
}
