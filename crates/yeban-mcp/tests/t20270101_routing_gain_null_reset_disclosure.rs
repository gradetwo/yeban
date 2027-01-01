//! T-FIX-2020989 (ISS-MYBHLJUO-4CFD35): `setRoutingGain value:null`
//! clearing an existing send gain resets the edge to unity; the receipt
//! must disclose that reset (edge, previous gain, effective unity)
//! instead of a bare success with empty warnings. Numeric writes and
//! null -> null no-ops must not carry the reset warning.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir() -> PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-routing-gain-null-reset-{}-{}-{seq}",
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
    tracks: Vec<String>,
}

fn fixture() -> Fixture {
    let dir = scratch_dir();
    let path = dir.join("routing-gain-null-reset.yeban");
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
    Fixture { domain, tracks }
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
}

fn reset_warnings(data: &Value) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .filter(|w| w["code"] == json!("routingGainResetToUnity"))
        .cloned()
        .collect()
}

#[test]
fn clearing_routing_gain_with_null_discloses_unity_reset() {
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

    // Numeric write: no reset warning.
    let set = fx.edit(
        true,
        json!([
            { "kind": "setRoutingGain", "edgeId": edge_id, "value": -6 },
            { "kind": "setRoutingGain", "edgeId": edge2_id, "value": -12 }
        ]),
    );
    assert!(reset_warnings(&set).is_empty(), "{set}");
    assert_eq!(fx.gain(edge_id), json!(-6.0));

    // Clearing both edges with null in one batch discloses each reset
    // with its previous gain; the edges really return to unity.
    let cleared = fx.edit(
        true,
        json!([
            { "kind": "setRoutingGain", "edgeId": edge_id, "value": null },
            { "kind": "setRoutingGain", "edgeId": edge2_id, "value": null }
        ]),
    );
    let resets = reset_warnings(&cleared);
    assert_eq!(resets.len(), 2, "each cleared edge disclosed: {cleared}");
    let first = resets
        .iter()
        .find(|w| w["edgeId"] == json!(edge_id))
        .expect("edge_id reset warning");
    assert_eq!(first["previousGainDb"], json!(-6.0), "{first}");
    assert_eq!(first["effectiveGainDb"], json!(0.0), "{first}");
    let second = resets
        .iter()
        .find(|w| w["edgeId"] == json!(edge2_id))
        .expect("edge2_id reset warning");
    assert_eq!(second["previousGainDb"], json!(-12.0), "{second}");
    assert_eq!(fx.gain(edge_id), Value::Null);
    assert_eq!(fx.gain(edge2_id), Value::Null);

    // Proposal mode discloses the reset too (before merge).
    let _ = fx.edit(
        true,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": -3 }]),
    );
    let proposal = fx.edit(
        false,
        json!([{ "kind": "setRoutingGain", "edgeId": edge_id, "value": null }]),
    );
    let resets = reset_warnings(&proposal);
    assert_eq!(resets.len(), 1, "proposal reset disclosed: {proposal}");
    assert_eq!(resets[0]["previousGainDb"], json!(-3.0), "{proposal}");
    // Mainline still carries -3 until the proposal merges.
    assert_eq!(fx.gain(edge_id), json!(-3.0));

    // null -> null stays a no-op without a reset warning.
    let noop = fx.edit(
        true,
        json!([{ "kind": "setRoutingGain", "edgeId": edge2_id, "value": null }]),
    );
    assert_eq!(noop["applied"], json!(false), "{noop}");
    assert!(reset_warnings(&noop).is_empty(), "{noop}");
}
