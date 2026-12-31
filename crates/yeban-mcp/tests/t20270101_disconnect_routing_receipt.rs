//! Regression tests (T-FIX-2020975, ISS-MYBDFPMY-E9B3B1): disconnectRouting
//! deleted a Sidechain edge but the success receipt disclosed nothing about
//! the removed edge (all-zero notes counts, created=true, bare opSummary).
//! The receipt must name every removed edge with kind/endpoints/gainDb and
//! an explicit deletion count, and a pure deletion must not report
//! created=true.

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-disconnect-routing-receipt-{tag}-{}-{}",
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
    master: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 2 } }),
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
        master,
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

    fn edges(&mut self) -> Vec<Value> {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["routing_graph"], "limit": 200 }),
        );
        query["project"]["routing_graph"]["edges"]
            .as_array()
            .cloned()
            .expect("routing_graph.edges array")
    }
}

fn removed_by_id(data: &Value, edge_id: &str) -> Value {
    data["removedEdges"]
        .as_array()
        .unwrap_or_else(|| panic!("removedEdges must be disclosed: {data}"))
        .iter()
        .find(|edge| edge["edgeId"] == json!(edge_id))
        .unwrap_or_else(|| panic!("removedEdges must name {edge_id}: {data}"))
        .clone()
}

#[test]
fn disconnect_routing_batch_receipt_discloses_every_removed_edge() {
    let mut fx = fixture("batch");
    let aux_id = "01J8ZQ000000000000000000AX";
    let send_edge = "01J8ZQ000000000000000000EG";
    let sidechain_edge = "01MBSS00000000000000000001";
    let connected = fx.edit(
        true,
        json!([
            { "kind": "addTrack", "name": "Aux", "trackKind": "AuxReturn", "trackId": aux_id },
            { "kind": "connectRouting", "edgeId": send_edge, "sourceNode": fx.tracks[0],
              "destinationNode": aux_id, "edgeKind": "SendToAux", "gainDb": -9.0 },
            { "kind": "connectRouting", "edgeId": sidechain_edge, "sourceNode": fx.tracks[0],
              "destinationNode": fx.tracks[1], "edgeKind": "Sidechain", "gainDb": -6.0 }
        ]),
    );
    // Regression: connectRouting receipt shape is unchanged.
    assert_eq!(connected["created"], json!(true), "{connected}");
    assert!(
        connected.get("removedEdges").is_none(),
        "connect must not claim removals: {connected}"
    );

    let bus_edge = fx
        .edges()
        .into_iter()
        .find(|edge| edge["kind"] == json!("TrackToBus"))
        .expect("seeded TrackToBus edge");
    let bus_edge_id = bus_edge["id"].as_str().expect("bus edge id").to_owned();

    let disconnected = fx.edit(
        true,
        json!([
            { "kind": "disconnectRouting", "edgeId": sidechain_edge },
            { "kind": "disconnectRouting", "edgeId": send_edge },
            { "kind": "disconnectRouting", "edgeId": bus_edge_id }
        ]),
    );

    assert_eq!(
        disconnected["disconnectedRoutingEdgeCount"],
        json!(3),
        "{disconnected}"
    );
    assert_eq!(
        disconnected["removedEdges"].as_array().map(Vec::len),
        Some(3),
        "batch deletion must list every removed edge: {disconnected}"
    );
    let sidechain = removed_by_id(&disconnected, sidechain_edge);
    assert_eq!(sidechain["edgeKind"], json!("Sidechain"), "{sidechain}");
    assert_eq!(sidechain["sourceNode"], json!(fx.tracks[0]), "{sidechain}");
    assert_eq!(
        sidechain["destinationNode"],
        json!(fx.tracks[1]),
        "{sidechain}"
    );
    assert_eq!(sidechain["gainDb"], json!(-6.0), "{sidechain}");
    let send = removed_by_id(&disconnected, send_edge);
    assert_eq!(send["edgeKind"], json!("SendToAux"), "{send}");
    assert_eq!(send["sourceNode"], json!(fx.tracks[0]), "{send}");
    assert_eq!(send["destinationNode"], json!(aux_id), "{send}");
    assert_eq!(send["gainDb"], json!(-9.0), "{send}");
    let bus = removed_by_id(&disconnected, &bus_edge_id);
    assert_eq!(bus["edgeKind"], json!("TrackToBus"), "{bus}");
    assert_eq!(
        bus["sourceNode"], bus_edge["source_node"],
        "bus endpoints must match the deleted edge: {bus} vs {bus_edge}"
    );
    assert_eq!(
        bus["destinationNode"], bus_edge["destination_node"],
        "{bus} vs {bus_edge}"
    );

    // A pure deletion creates nothing; the proposal itself is still named.
    assert_eq!(disconnected["created"], json!(false), "{disconnected}");
    assert_eq!(
        disconnected["proposalCreated"],
        json!(true),
        "{disconnected}"
    );
    // Existing notes counts stay as they were (all zero for routing edits).
    assert_eq!(disconnected["addedNoteCount"], json!(0), "{disconnected}");
    assert_eq!(disconnected["deletedNoteCount"], json!(0), "{disconnected}");
    assert_eq!(disconnected["changedNoteCount"], json!(0), "{disconnected}");

    // The nested proposal summary discloses the same removals, and each
    // opSummary entry names its edge instead of a bare op name.
    let proposal = &disconnected["proposal"];
    assert_eq!(
        proposal["disconnectedRoutingEdgeCount"],
        json!(3),
        "{proposal}"
    );
    assert_eq!(
        proposal["removedEdges"].as_array().map(Vec::len),
        Some(3),
        "{proposal}"
    );
    let summary = proposal["opSummary"].as_array().expect("opSummary");
    for entry in summary {
        assert_eq!(entry["op"], json!("DisconnectRouting"), "{entry}");
        assert!(entry["edgeId"].is_string(), "opSummary edgeId: {entry}");
        assert!(entry["edgeKind"].is_string(), "opSummary edgeKind: {entry}");
        assert!(entry["sourceNode"].is_string(), "{entry}");
        assert!(entry["destinationNode"].is_string(), "{entry}");
    }

    let remaining = fx.edges();
    for gone in [sidechain_edge, send_edge, bus_edge_id.as_str()] {
        assert!(
            remaining.iter().all(|edge| edge["id"] != json!(gone)),
            "edge {gone} must be gone after disconnect: {remaining:?}"
        );
    }
    let _ = fx.master;
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn pending_disconnect_proposal_receipt_discloses_removed_edge() {
    let mut fx = fixture("pending");
    let sidechain_edge = "01MBSS00000000000000000002";
    let _ = fx.edit(
        true,
        json!([{ "kind": "connectRouting", "edgeId": sidechain_edge,
                 "sourceNode": fx.tracks[0], "destinationNode": fx.tracks[1],
                 "edgeKind": "Sidechain", "gainDb": -3.0 }]),
    );
    let proposed = fx.edit(
        false,
        json!([{ "kind": "disconnectRouting", "edgeId": sidechain_edge }]),
    );
    assert_eq!(proposed["created"], json!(false), "{proposed}");
    assert_eq!(proposed["proposalCreated"], json!(true), "{proposed}");
    assert_eq!(proposed["pendingMerge"], json!(true), "{proposed}");
    assert_eq!(
        proposed["disconnectedRoutingEdgeCount"],
        json!(1),
        "{proposed}"
    );
    let removed = removed_by_id(&proposed, sidechain_edge);
    assert_eq!(removed["edgeKind"], json!("Sidechain"), "{removed}");
    assert_eq!(removed["gainDb"], json!(-3.0), "{removed}");
    assert_eq!(
        proposed["proposal"]["disconnectedRoutingEdgeCount"],
        json!(1),
        "{proposed}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}
