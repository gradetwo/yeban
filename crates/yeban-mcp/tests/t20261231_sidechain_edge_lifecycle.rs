//! T-FIX-2020546: Sidechain routing-edge lifecycle disclosure
//! (ISS-MY9XCN5Q-43280B / ISS-MY9VI2IP-3127E7 / ISS-MY9VI1DT-277F7B).
//!
//! - removeTrack cascades Sidechain edges: receipt warns with edge id/endpoints.
//! - connectRouting Sidechain without an enabled key consumer warns immediately,
//!   and query_engine_state exposes consumerConnected status for the track.
//! - removeDevice deleting the last enabled key consumer disconnects inbound
//!   Sidechain edges atomically and warns; deleting one of two keeps the edge.

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::EntityId;

const DRUM: &str = "01J8Z5Q0R7K3M9X2V4B6N8P0T1";
const BASS: &str = "01J8Z5Q0R7K3M9X2V4B6N8P0T2";

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-sidechain-lifecycle-{tag}-{}-{}",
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

fn open_demo(domain: &mut Domain, _dir: &std::path::Path) -> std::path::PathBuf {
    let _ = run_tool(domain, "yeban_open_project", json!({ "sample": "demo" }));
    let q = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    assert!(
        q["project"]["tracks"].get(DRUM).is_some(),
        "demo track DRUM missing: {q}"
    );
    assert!(
        q["project"]["tracks"].get(BASS).is_some(),
        "demo track BASS missing: {q}"
    );
    std::path::PathBuf::new()
}

fn insert_compressor(domain: &mut Domain, track_id: &str) -> String {
    let edited = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": track_id,
                "device": {
                    "name": "Compressor",
                    "kind": "InternalEffect",
                    "params": [
                        { "name": "threshold_db", "value": -30.0 },
                        { "name": "ratio", "value": 20.0 },
                        { "name": "attack_s", "value": 0.001 },
                        { "name": "release_s", "value": 0.05 }
                    ]
                }
            }]
        }),
    );
    let q = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    );
    let devices = q["project"]["tracks"][track_id]["devices"]
        .as_array()
        .expect("devices array");
    devices
        .last()
        .and_then(|device| device.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("compressor id missing after insert: {edited} / {q}"))
        .to_owned()
}

fn connect_sidechain(domain: &mut Domain, source: &str, destination: &str) -> (String, Value) {
    let edge_id = EntityId::new().to_canonical_string();
    let data = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "connectRouting",
                "edgeId": edge_id,
                "sourceNode": source,
                "destinationNode": destination,
                "edgeKind": "Sidechain",
                "gainDb": -6.0
            }]
        }),
    );
    (edge_id, data)
}

fn warnings_with_code(data: &Value, code: &str) -> Vec<Value> {
    data["warnings"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|item| item["code"] == json!(code))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn routing_edges(domain: &mut Domain) -> Vec<Value> {
    let q = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["routing_graph"], "limit": 200 }),
    );
    q["project"]["routing_graph"]["edges"]
        .as_array()
        .cloned()
        .expect("routing_graph.edges array")
}

fn has_edge(edges: &[Value], edge_id: &str) -> bool {
    edges
        .iter()
        .any(|edge| edge["id"].as_str() == Some(edge_id))
}

fn sidechain_view(domain: &mut Domain, track_id: &str) -> Value {
    run_tool(
        domain,
        "yeban_query_engine_state",
        json!({ "trackId": track_id }),
    )["track"]["sidechain"]
        .clone()
}

#[test]
fn remove_track_warns_sidechain_edge_cascade() {
    let dir = scratch_dir("remove-track");
    let mut domain = Domain::new();
    open_demo(&mut domain, &dir);
    let _ = insert_compressor(&mut domain, BASS);
    let (edge_id, connected) = connect_sidechain(&mut domain, DRUM, BASS);
    assert!(
        warnings_with_code(&connected, "sidechainMissingKeyConsumer").is_empty(),
        "active compressor destination must not warn missing consumer: {connected}"
    );

    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "removeTrack", "trackId": DRUM }]
        }),
    );
    let warnings = warnings_with_code(&removed, "sidechainEdgeCascadeRemoved");
    assert_eq!(
        warnings.len(),
        1,
        "removeTrack must disclose the cascaded Sidechain edge: {removed}"
    );
    let warning = &warnings[0];
    assert_eq!(warning["reason"], json!("trackRemoved"), "{warning}");
    assert_eq!(warning["edgeId"], json!(edge_id), "{warning}");
    assert_eq!(warning["edgeKind"], json!("Sidechain"), "{warning}");
    assert_eq!(warning["sourceNode"], json!(DRUM), "{warning}");
    assert_eq!(warning["destinationNode"], json!(BASS), "{warning}");
    assert_eq!(warning["removedTrackId"], json!(DRUM), "{warning}");
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|h| h.contains("Sidechain")),
        "warning hint must explain the cascade: {warning}"
    );
    let edges = routing_edges(&mut domain);
    assert!(
        !has_edge(&edges, &edge_id),
        "cascaded Sidechain edge must be absent after removeTrack: {edges:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn connect_sidechain_without_consumer_warns_and_engine_state_reports_connection() {
    let dir = scratch_dir("connect-consumer");
    let mut domain = Domain::new();
    open_demo(&mut domain, &dir);

    let before = sidechain_view(&mut domain, BASS);
    assert_eq!(before["hasEnabledKeyConsumer"], json!(false), "{before}");
    assert_eq!(before["incomingCount"], json!(0), "{before}");
    assert_eq!(before["outgoingCount"], json!(0), "{before}");

    let (edge_id, connected) = connect_sidechain(&mut domain, DRUM, BASS);
    let warnings = warnings_with_code(&connected, "sidechainMissingKeyConsumer");
    assert_eq!(
        warnings.len(),
        1,
        "connectRouting Sidechain to a target without key consumer must warn now: {connected}"
    );
    assert_eq!(warnings[0]["edgeId"], json!(edge_id), "{warnings:?}");
    assert_eq!(warnings[0]["edgeKind"], json!("Sidechain"), "{warnings:?}");
    assert_eq!(warnings[0]["sourceNode"], json!(DRUM), "{warnings:?}");
    assert_eq!(warnings[0]["destinationNode"], json!(BASS), "{warnings:?}");
    assert_eq!(
        warnings[0]["consumerConnected"],
        json!(false),
        "{warnings:?}"
    );
    assert!(
        warnings[0]["hint"]
            .as_str()
            .is_some_and(|h| h.contains("不会改变声音")),
        "warning must explain no audible effect: {warnings:?}"
    );

    let missing = sidechain_view(&mut domain, BASS);
    assert_eq!(missing["hasEnabledKeyConsumer"], json!(false), "{missing}");
    assert_eq!(missing["incomingCount"], json!(1), "{missing}");
    assert_eq!(
        missing["incoming"][0]["edgeId"],
        json!(edge_id),
        "{missing}"
    );
    assert_eq!(
        missing["incoming"][0]["consumerConnected"],
        json!(false),
        "{missing}"
    );
    assert_eq!(missing["outgoingCount"], json!(0), "{missing}");

    let comp = insert_compressor(&mut domain, BASS);
    let connected_view = sidechain_view(&mut domain, BASS);
    assert_eq!(
        connected_view["hasEnabledKeyConsumer"],
        json!(true),
        "{connected_view}"
    );
    assert_eq!(
        connected_view["enabledKeyConsumerDeviceIds"],
        json!([comp]),
        "{connected_view}"
    );
    assert_eq!(
        connected_view["incomingCount"],
        json!(1),
        "{connected_view}"
    );
    assert_eq!(
        connected_view["incoming"][0]["consumerConnected"],
        json!(true),
        "{connected_view}"
    );

    // Fresh project with a compressor already present: connecting must not warn.
    let dir2 = scratch_dir("connect-with-consumer");
    let mut domain2 = Domain::new();
    open_demo(&mut domain2, &dir2);
    let _ = insert_compressor(&mut domain2, BASS);
    let (_edge_id2, connected_ok) = connect_sidechain(&mut domain2, DRUM, BASS);
    assert!(
        warnings_with_code(&connected_ok, "sidechainMissingKeyConsumer").is_empty(),
        "active key consumer must suppress missing-consumer warning: {connected_ok}"
    );
    let ok_view = sidechain_view(&mut domain2, BASS);
    assert_eq!(ok_view["incomingCount"], json!(1), "{ok_view}");
    assert_eq!(
        ok_view["incoming"][0]["consumerConnected"],
        json!(true),
        "{ok_view}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn remove_last_key_consumer_disconnects_sidechain_and_warns() {
    let dir = scratch_dir("remove-device");
    let mut domain = Domain::new();
    open_demo(&mut domain, &dir);
    let comp = insert_compressor(&mut domain, BASS);
    let (edge_id, connected) = connect_sidechain(&mut domain, DRUM, BASS);
    assert!(
        warnings_with_code(&connected, "sidechainMissingKeyConsumer").is_empty(),
        "compressor destination should accept sidechain without warning: {connected}"
    );

    let removed = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "removeDevice",
                "trackId": BASS,
                "deviceId": comp
            }]
        }),
    );
    let warnings = warnings_with_code(&removed, "sidechainEdgeCascadeRemoved");
    assert_eq!(
        warnings.len(),
        1,
        "removing last key consumer must warn about disconnected Sidechain edge: {removed}"
    );
    assert_eq!(
        warnings[0]["reason"],
        json!("keyConsumerDeviceRemoved"),
        "{warnings:?}"
    );
    assert_eq!(warnings[0]["edgeId"], json!(edge_id), "{warnings:?}");
    assert_eq!(warnings[0]["edgeKind"], json!("Sidechain"), "{warnings:?}");
    assert_eq!(warnings[0]["sourceNode"], json!(DRUM), "{warnings:?}");
    assert_eq!(warnings[0]["destinationNode"], json!(BASS), "{warnings:?}");
    let edges = routing_edges(&mut domain);
    assert!(
        !has_edge(&edges, &edge_id),
        "dangling Sidechain edge must be removed atomically: {edges:?}"
    );
    let view = sidechain_view(&mut domain, BASS);
    assert_eq!(view["hasEnabledKeyConsumer"], json!(false), "{view}");
    assert_eq!(view["incomingCount"], json!(0), "{view}");
    let _ = std::fs::remove_dir_all(&dir);

    // Two enabled key consumers: removing one keeps the Sidechain edge and does
    // not warn; removing the last one cleans it up and warns.
    let dir2 = scratch_dir("remove-two-devices");
    let mut domain2 = Domain::new();
    open_demo(&mut domain2, &dir2);
    let first = insert_compressor(&mut domain2, BASS);
    let second = insert_compressor(&mut domain2, BASS);
    assert_ne!(first, second, "two compressor ids must differ");
    let (edge_id2, _connected2) = connect_sidechain(&mut domain2, DRUM, BASS);
    let remove_first = run_tool(
        &mut domain2,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "removeDevice",
                "trackId": BASS,
                "deviceId": first
            }]
        }),
    );
    assert!(
        warnings_with_code(&remove_first, "sidechainEdgeCascadeRemoved").is_empty(),
        "removing one of two key consumers must not disconnect Sidechain edge: {remove_first}"
    );
    let edges_mid = routing_edges(&mut domain2);
    assert!(
        has_edge(&edges_mid, &edge_id2),
        "Sidechain edge must remain while another key consumer exists: {edges_mid:?}"
    );
    let remove_last = run_tool(
        &mut domain2,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "removeDevice",
                "trackId": BASS,
                "deviceId": second
            }]
        }),
    );
    let last_warnings = warnings_with_code(&remove_last, "sidechainEdgeCascadeRemoved");
    assert_eq!(last_warnings.len(), 1, "{remove_last}");
    assert_eq!(
        last_warnings[0]["edgeId"],
        json!(edge_id2),
        "{last_warnings:?}"
    );
    let edges_final = routing_edges(&mut domain2);
    assert!(
        !has_edge(&edges_final, &edge_id2),
        "Sidechain edge must be removed with the last key consumer: {edges_final:?}"
    );
    let _ = std::fs::remove_dir_all(&dir2);
}
