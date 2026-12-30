//! T-FIX-2020530: export_stems must retain a sidechain-targeted track's
//! Compressor, and connectRouting must reject Sidechain self-loops loudly.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

const DRUM: &str = "01J8Z5Q0R7K3M9X2V4B6N8P0T1";
const BASS: &str = "01J8Z5Q0R7K3M9X2V4B6N8P0T2";

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn ok(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let value = call_tool(dispatcher, name, arguments);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-sidechain-{tag}-{}-{}",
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

fn open_demo() -> Dispatcher {
    let mut dispatcher = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    );
    let _opened = ok(
        &mut dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    let query = ok(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let tracks = query["project"]["tracks"]
        .as_object()
        .expect("demo project exposes tracks");
    assert!(
        tracks.contains_key(DRUM),
        "demo drum track missing: {query}"
    );
    assert!(
        tracks.contains_key(BASS),
        "demo bass track missing: {query}"
    );
    dispatcher
}

fn export_bass(dispatcher: &mut Dispatcher, out_dir: &std::path::Path) -> Vec<u8> {
    let exported = ok(
        dispatcher,
        "yeban_export_stems",
        json!({ "outDir": out_dir.to_string_lossy(), "trackIds": [BASS] }),
    );
    let stem = &exported["stems"][0];
    let path = stem["path"]
        .as_str()
        .or_else(|| stem["file"].as_str())
        .expect("stem path in export receipt");
    std::fs::read(path).expect("read exported bass stem")
}

fn insert_compressor(dispatcher: &mut Dispatcher) {
    let edited = ok(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": BASS,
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
    assert_eq!(edited["autoMerged"], json!(true), "{edited}");
}

#[test]
fn export_stems_keeps_compressor_when_sidechain_edge_exists() {
    let dir = scratch("stems");
    let mut dispatcher = open_demo();

    let baseline = export_bass(&mut dispatcher, &dir.join("baseline"));

    insert_compressor(&mut dispatcher);
    let no_sidechain = export_bass(&mut dispatcher, &dir.join("compressor-only"));
    assert_ne!(
        no_sidechain, baseline,
        "sanity: compressor without sidechain must change the bass stem"
    );

    let edge_id = EntityId::new().to_canonical_string();
    let connected = ok(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{
                "kind": "connectRouting",
                "edgeId": edge_id,
                "sourceNode": DRUM,
                "destinationNode": BASS,
                "edgeKind": "Sidechain"
            }]
        }),
    );
    assert_eq!(connected["autoMerged"], json!(true), "{connected}");

    let with_sidechain = export_bass(&mut dispatcher, &dir.join("with-sidechain"));
    assert_ne!(
        with_sidechain, baseline,
        "bass stem with a sidechain edge must not silently revert to the uncompressed baseline"
    );
    assert_ne!(
        with_sidechain, no_sidechain,
        "bass stem with external sidechain key must actually be processed by the sidechain-aware Compressor"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn connect_routing_rejects_sidechain_self_loop_atomically() {
    let mut dispatcher = open_demo();
    for node in [DRUM, BASS] {
        let before = ok(
            &mut dispatcher,
            "yeban_query_project",
            json!({ "fields": ["routing_graph"], "limit": 100 }),
        );
        let before_edges = before["project"]["routing_graph"]["edges"].clone();
        let valid_edge_id = EntityId::new().to_canonical_string();
        let edge_id = EntityId::new().to_canonical_string();
        let resp = call_tool(
            &mut dispatcher,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [
                    {
                        "kind": "connectRouting",
                        "edgeId": valid_edge_id,
                        "sourceNode": DRUM,
                        "destinationNode": BASS,
                        "edgeKind": "Sidechain"
                    },
                    {
                        "kind": "connectRouting",
                        "edgeId": edge_id,
                        "sourceNode": node,
                        "destinationNode": node,
                        "edgeKind": "Sidechain"
                    }
                ]
            }),
        );
        assert_eq!(
            resp["isError"],
            json!(true),
            "self-loop must be rejected: {resp}"
        );
        assert_eq!(
            resp["error"]["code"],
            json!("INVALID_PARAMETER_RANGE"),
            "{resp}"
        );
        assert_eq!(
            resp["error"]["data"]["reason"],
            json!("sidechainSelfLoop"),
            "{resp}"
        );
        assert_eq!(
            resp["error"]["data"]["stateChanged"],
            json!(false),
            "{resp}"
        );
        let after = ok(
            &mut dispatcher,
            "yeban_query_project",
            json!({ "fields": ["routing_graph"], "limit": 100 }),
        );
        assert_eq!(
            after["project"]["routing_graph"]["edges"], before_edges,
            "rejected self-loop must not touch routing_graph.edges"
        );
    }
}
