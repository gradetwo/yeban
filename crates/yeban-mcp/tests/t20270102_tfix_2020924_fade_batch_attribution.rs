//! T-FIX-2020924 (ISS-MYB5ZOI0-F7CCCF): a batch `setClipPlacementFade`
//! expanded from `placementIds` must attribute every failing member back
//! to the caller's original `ops[i]` and exact `placementIds[j]` element,
//! keep `field`/`path` on the actual placement field (never `clipId`),
//! and stay atomic.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const BOGUS: &str = "00000000000000000000000000";

fn bogus(n: u32) -> String {
    format!("{n:026}")
}

fn new_dispatcher() -> Dispatcher {
    Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::all(),
        RunMode::Production,
    )
}

fn call_tool(dispatcher: &mut Dispatcher, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    let response = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(&response).expect("serialize response");
    value["result"].clone()
}

fn write_wav(path: &Path) {
    let frames = 24_000u32;
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&96_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(44 + data_len as usize, 0);
    std::fs::write(path, bytes).expect("write wav");
}

struct Fixture {
    dispatcher: Dispatcher,
    dir: PathBuf,
    track_id: String,
    clip_id: String,
    p1: String,
    p2: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(tag: &str) -> Fixture {
    let mut dispatcher = new_dispatcher();
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020924-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("project.yeban");
    let opened = call_tool(
        &mut dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 2, "notes": [] }
        }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_tool(
        &mut dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["data"]["project"];
    let master = project["master_bus_track_id"].as_str().unwrap_or("");
    let track_id = project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master).cloned())
        .expect("content track");
    let wav = dir.join("tone.wav");
    write_wav(&wav);
    let import = |dispatcher: &mut Dispatcher, start_tick: u64, name: &str| {
        let imported = call_tool(
            dispatcher,
            "yeban_import_audio",
            json!({
                "path": wav.to_string_lossy(),
                "name": name,
                "license": "CC0-1.0",
                "trackId": track_id,
                "startTick": start_tick,
                "durationTicks": 480
            }),
        );
        assert_eq!(imported["status"], "success", "import failed: {imported}");
        (
            imported["data"]["clip"]["clipId"]
                .as_str()
                .expect("clipId")
                .to_owned(),
            imported["data"]["placement"]["placementId"]
                .as_str()
                .expect("placementId")
                .to_owned(),
        )
    };
    let (clip_id, p1) = import(&mut dispatcher, 0, "ToneA");
    let (_, p2) = import(&mut dispatcher, 480, "ToneB");
    Fixture {
        dispatcher,
        dir,
        track_id,
        clip_id,
        p1,
        p2,
    }
}

fn snapshot(dispatcher: &mut Dispatcher) -> Value {
    let meta = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({
            "fields": ["dirty", "historyCommits", "snapshotRevision", "pendingProposals"],
            "limit": 1
        }),
    );
    let tracks = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 200 }),
    );
    json!({
        "meta": meta["data"],
        "tracks": tracks["data"]["project"]["tracks"],
    })
}

fn error_data(response: &Value) -> &Value {
    let data = &response["error"]["data"];
    assert!(data.is_object(), "missing error data: {response}");
    data
}

fn assert_single_missing(
    fx: &mut Fixture,
    args: Value,
    expected_op: usize,
    expected_element: usize,
) {
    let before = snapshot(&mut fx.dispatcher);
    let response = call_tool(&mut fx.dispatcher, "yeban_edit_notes", args);
    assert_eq!(response["isError"], true, "{response}");
    let data = error_data(&response);
    let expected_path = format!("ops[{expected_op}].placementIds[{expected_element}]");
    assert_eq!(data["reason"], "clipPlacementNotFound", "{data}");
    assert_eq!(data["opIndex"], expected_op, "{data}");
    assert_eq!(data["field"], "placementIds", "{data}");
    assert_eq!(data["path"], expected_path, "{data}");
    assert_eq!(data["batchField"], "placementIds", "{data}");
    assert_eq!(data["batchId"], BOGUS, "{data}");
    assert_eq!(data["batchIndex"], expected_element, "{data}");
    assert_eq!(data["placementId"], BOGUS, "{data}");
    assert_eq!(data["received"], BOGUS, "{data}");
    assert_ne!(data["field"], "clipId", "{data}");
    assert_eq!(data["stateChanged"], false, "{data}");
    assert_eq!(snapshot(&mut fx.dispatcher), before, "atomic reject");
}

#[test]
fn single_op_missing_at_each_placement_ids_position() {
    let mut fx = fixture("positions");
    let p1 = fx.p1.clone();
    let p2 = fx.p2.clone();
    let track = fx.track_id.clone();
    let cases = [
        (vec![BOGUS.to_owned(), p1.clone()], 0usize),
        (vec![p1.clone(), BOGUS.to_owned()], 1),
        (vec![p1.clone(), p2.clone(), BOGUS.to_owned()], 2),
    ];
    for (ids, expected_element) in cases {
        assert_single_missing(
            &mut fx,
            json!({
                "trackId": track,
                "autoMerge": true,
                "ops": [{
                    "kind": "setClipPlacementFade",
                    "trackId": track,
                    "placementIds": ids,
                    "fadeInTicks": 10,
                    "fadeOutTicks": 10
                }]
            }),
            0,
            expected_element,
        );
    }
}

#[test]
fn multi_op_fade_points_at_original_ops_index() {
    let mut fx = fixture("multi-op");
    let p1 = fx.p1.clone();
    let clip = fx.clip_id.clone();
    let track = fx.track_id.clone();
    assert_single_missing(
        &mut fx,
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [
                { "kind": "setClipGain", "clipId": clip, "gainDb": -1.0 },
                {
                    "kind": "setClipPlacementFade",
                    "trackId": track,
                    "placementIds": [p1, BOGUS],
                    "fadeInTicks": 10,
                    "fadeOutTicks": 10
                }
            ]
        }),
        1,
        1,
    );
}

#[test]
fn two_fade_ops_each_point_at_their_original_index_and_element() {
    let mut fx = fixture("two-fade-ops");
    let p1 = fx.p1.clone();
    let p2 = fx.p2.clone();
    let b1 = bogus(1);
    let b2 = bogus(2);
    let track = fx.track_id.clone();
    let before = snapshot(&mut fx.dispatcher);
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [
                {
                    "kind": "setClipGain",
                    "clipId": fx.clip_id,
                    "gainDb": -2.0
                },
                {
                    "kind": "setClipPlacementFade",
                    "trackId": track,
                    "placementIds": [p1, b1],
                    "fadeInTicks": 10
                },
                {
                    "kind": "setClipPlacementFade",
                    "trackId": track,
                    "placementIds": [b2, p2],
                    "fadeOutTicks": 10
                }
            ]
        }),
    );
    assert_eq!(response["isError"], true, "{response}");
    let data = error_data(&response);
    assert_eq!(data["reason"], "opsValidationFailed", "{data}");
    assert_eq!(data["opIndex"], 1, "{data}");
    assert_eq!(data["stateChanged"], false, "{data}");
    let errors = data["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 2, "{data}");
    for (entry, (op_index, element, id)) in errors
        .iter()
        .zip([(1usize, 1usize, b1.as_str()), (2usize, 0usize, b2.as_str())])
    {
        assert_eq!(entry["reason"], "clipPlacementNotFound", "{entry}");
        assert_eq!(entry["opIndex"], op_index, "{entry}");
        assert_eq!(entry["field"], "placementIds", "{entry}");
        assert_eq!(
            entry["path"],
            format!("ops[{op_index}].placementIds[{element}]"),
            "{entry}"
        );
        assert_eq!(entry["batchField"], "placementIds", "{entry}");
        assert_eq!(entry["batchId"], id, "{entry}");
        assert_eq!(entry["batchIndex"], element, "{entry}");
        assert_eq!(entry["placementId"], id, "{entry}");
    }
    assert_eq!(snapshot(&mut fx.dispatcher), before, "atomic reject");
}

#[test]
fn multiple_failures_in_one_fade_op_keep_original_index_and_element_paths() {
    let mut fx = fixture("multi-fail-one-op");
    let track = fx.track_id.clone();
    let b1 = bogus(11);
    let b2 = bogus(12);
    let b3 = bogus(13);
    let before = snapshot(&mut fx.dispatcher);
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [
                { "kind": "setClipGain", "clipId": fx.clip_id, "gainDb": -3.0 },
                {
                    "kind": "setClipPlacementFade",
                    "trackId": track,
                    "placementIds": [b1, b2, b3],
                    "fadeInTicks": 10
                }
            ]
        }),
    );
    assert_eq!(response["isError"], true, "{response}");
    let data = error_data(&response);
    assert_eq!(data["reason"], "opsValidationFailed", "{data}");
    assert_eq!(data["opIndex"], 1, "{data}");
    assert_eq!(data["stateChanged"], false, "{data}");
    let errors = data["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 3, "{data}");
    for (entry, (element, id)) in
        errors
            .iter()
            .zip([(0usize, b1.as_str()), (1, b2.as_str()), (2, b3.as_str())])
    {
        assert_eq!(entry["reason"], "clipPlacementNotFound", "{entry}");
        assert_eq!(entry["opIndex"], 1, "{entry}");
        assert_eq!(entry["field"], "placementIds", "{entry}");
        assert_eq!(
            entry["path"],
            format!("ops[1].placementIds[{element}]"),
            "{entry}"
        );
        assert_eq!(entry["batchIndex"], element, "{entry}");
        assert_eq!(entry["placementId"], id, "{entry}");
    }
    assert_eq!(snapshot(&mut fx.dispatcher), before, "atomic reject");
}

#[test]
fn out_of_range_batch_members_name_each_placement_ids_element() {
    let mut fx = fixture("out-of-range");
    let p1 = fx.p1.clone();
    let p2 = fx.p2.clone();
    let track = fx.track_id.clone();
    let before = snapshot(&mut fx.dispatcher);
    let response = call_tool(
        &mut fx.dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementFade",
                "trackId": track,
                "placementIds": [p1, p2],
                "fadeInTicks": 480,
                "fadeOutTicks": 480
            }]
        }),
    );
    assert_eq!(response["isError"], true, "{response}");
    let data = error_data(&response);
    assert_eq!(data["reason"], "opsValidationFailed", "{data}");
    assert_eq!(data["opIndex"], 0, "{data}");
    assert_eq!(data["stateChanged"], false, "{data}");
    let errors = data["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 2, "{data}");
    for (entry, (element, placement)) in errors
        .iter()
        .zip([(0usize, p1.as_str()), (1usize, p2.as_str())])
    {
        assert_eq!(entry["reason"], "clipFadeOutOfRange", "{entry}");
        assert_eq!(entry["opIndex"], 0, "{entry}");
        assert_eq!(entry["field"], "placementIds", "{entry}");
        assert_eq!(
            entry["path"],
            format!("ops[0].placementIds[{element}]"),
            "{entry}"
        );
        assert_eq!(entry["batchField"], "placementIds", "{entry}");
        assert_eq!(entry["batchId"], placement, "{entry}");
        assert_eq!(entry["batchIndex"], element, "{entry}");
        assert_eq!(entry["placementId"], placement, "{entry}");
    }
    assert_eq!(snapshot(&mut fx.dispatcher), before, "atomic reject");
}
