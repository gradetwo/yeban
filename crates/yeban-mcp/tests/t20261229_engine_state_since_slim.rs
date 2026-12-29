//! T-FIX-2020354: `yeban_query_engine_state` since cursor slimming and
//! transport-only playhead polling (64 tracks x 16 placements = 1024).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Value, json};
use yeban_mcp::domain::engine_state::EngineReadings;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::write_project_container;
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, RoutingEdge, RoutingKind};
use yeban_model::{EntityId, MidiNote};

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261229-engine-slim-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn chars(value: &Value) -> usize {
    serde_json::to_string(value)
        .expect("serialize value")
        .chars()
        .count()
}

/// 64 non-master tracks, each with 16 placements of one shared clip (1024
/// placements total), plus one SendToAux edge out of the first track.
fn build_project(path: &Path) -> EntityId {
    let demo = yeban_model::samples::demo_project();
    let master_id = demo.master_bus_track_id;
    let mut project = demo.clone();
    project.tracks.clear();
    project.routing_graph.nodes.clear();
    project.routing_graph.edges.clear();
    project.clip_pool.clear();
    project
        .tracks
        .insert(master_id, demo.tracks[&master_id].clone());
    project.routing_graph.nodes.push(master_id);
    let template = demo
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("demo midi track")
        .clone();
    let clip_id = EntityId::new();
    let mut notes = BTreeMap::new();
    for index in 0..16_u64 {
        let id = EntityId::new();
        notes.insert(id, MidiNote::new(id, index * 3, 48, 30));
    }
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "big".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let mut first_track = None;
    let mut second_track = None;
    for track_index in 0..64_usize {
        let track_id = EntityId::new();
        if first_track.is_none() {
            first_track = Some(track_id);
        } else if second_track.is_none() {
            second_track = Some(track_id);
        }
        let mut track = template.clone();
        track.id = track_id;
        if track_index == 1 {
            // SendToAux destination must be an AuxReturn track.
            track.kind = yeban_model::TrackKind::AuxReturn;
        }
        track.name = format!("T{track_index:03}");
        for device in &mut track.devices {
            device.id = EntityId::new();
        }
        track.automation_lanes.clear();
        track.clips.clear();
        track.mute = false;
        track.solo = false;
        track.solo_safe = false;
        for placement_index in 0..16_u64 {
            let placement_id = EntityId::new();
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick: placement_index * 3840,
                    duration_ticks: 3840,
                    loop_config: yeban_model::project::LoopConfig::default(),
                    muted: false,
                    solo: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
        }
        project.tracks.insert(track_id, track);
        project.routing_graph.nodes.push(track_id);
        let edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master_id,
                kind: if track_index == 1 {
                    RoutingKind::BusToMaster
                } else {
                    RoutingKind::TrackToBus
                },
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    let send_id = EntityId::new();
    project.routing_graph.edges.insert(
        send_id,
        RoutingEdge {
            id: send_id,
            source_node: first_track.expect("first track"),
            destination_node: second_track.expect("second track"),
            kind: RoutingKind::SendToAux,
            gain_db: Some(-6.0),
            source_lane: None,
            dest_lane: None,
        },
    );
    let bytes = write_project_container(&project, &[], &BTreeMap::new()).expect("write container");
    std::fs::write(path, bytes).expect("write project");
    first_track.expect("first track")
}

#[test]
fn t20261229_engine_state_since_and_transport_only_are_slim() {
    let dir = scratch_dir("slim");
    let path = dir.join("slim.yeban");
    let first_track = build_project(&path);
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );

    // No-since full snapshot shape is unchanged.
    let started = Instant::now();
    let full = run_tool(&mut domain, "yeban_query_engine_state", json!({}));
    let full_elapsed = started.elapsed();
    let full_chars = chars(&full);
    assert_eq!(
        full["gainStaging"]["tracks"].as_array().map(Vec::len),
        Some(64)
    );
    assert!(full["stateSources"].is_object(), "full keeps stateSources");
    assert!(
        full["track"].is_null(),
        "full without trackId keeps track null"
    );
    assert!(full["session"]["taskCount"].is_number());
    assert_eq!(full["engine"]["readingsRevision"], 0);

    // Future cursor: full snapshot, but loudly labelled as a cursor reset,
    // never silently passed off as a delta.
    let future = run_tool(
        &mut domain,
        "yeban_query_engine_state",
        json!({ "since": 999_999 }),
    );
    println!(
        "T-FIX-2020354 full_chars={full_chars} full_us={} future_chars={} future_agedOut={} future_cursorReset={}",
        full_elapsed.as_micros(),
        chars(&future),
        future["agedOut"],
        future["cursorReset"]
    );
    assert_eq!(
        future["agedOut"], true,
        "future cursor must be explicit: {future}"
    );
    assert_eq!(future["futureCursor"], true);
    assert_eq!(future["cursorReset"], true);
    assert!(
        future["gainStaging"].is_object(),
        "reset gives the full snapshot"
    );
    assert!(
        future["hint"].as_str().is_some_and(|hint| !hint.is_empty()),
        "reset carries guidance"
    );

    // Transport-only polling: hundreds of chars, no per-track segments.
    let started = Instant::now();
    let transport = run_tool(
        &mut domain,
        "yeban_query_engine_state",
        json!({ "transportOnly": true }),
    );
    let transport_elapsed = started.elapsed();
    let transport_chars = chars(&transport);
    println!(
        "T-FIX-2020354 transport_chars={transport_chars} transport_us={}",
        transport_elapsed.as_micros()
    );
    assert_eq!(transport["transportOnly"], true);
    assert_eq!(transport["session"]["playheadTicks"], 0);
    assert!(transport["session"]["transportState"].is_string());
    assert!(
        transport.get("gainStaging").is_none(),
        "slim must not carry gainStaging"
    );
    assert!(transport.get("stateSources").is_none());
    assert!(transport.get("cueMonitor").is_none());
    assert!(
        transport_chars < 1_000,
        "transport poll must be hundreds of chars, got {transport_chars} vs full {full_chars}"
    );

    // Inject one readings revision, then poll with the previous cursor:
    // delta carries only the new readings plus the transport subset.
    domain.set_engine_readings(Some(EngineReadings {
        sample_rate: 48_000,
        buffer_frames: 256,
        integrated_lufs: Some(-14.0),
        ..EngineReadings::default()
    }));
    let delta = run_tool(
        &mut domain,
        "yeban_query_engine_state",
        json!({ "since": 0 }),
    );
    let delta_chars = chars(&delta);
    println!("T-FIX-2020354 delta_chars={delta_chars}");
    assert_eq!(delta["unchanged"], false);
    assert_eq!(
        delta["readingsStream"]["updates"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(delta["readingsStream"]["agedOut"], false);
    assert_eq!(delta["engine"]["readingsRevision"], 1);
    assert_eq!(delta["session"]["playheadTicks"], 0);
    assert!(
        delta.get("gainStaging").is_none(),
        "delta must not carry gainStaging"
    );
    assert!(
        delta_chars < 1_500,
        "delta must stay slim, got {delta_chars}"
    );

    // Poll again with the current cursor: unchanged, hundreds of chars.
    let started = Instant::now();
    let unchanged = run_tool(
        &mut domain,
        "yeban_query_engine_state",
        json!({ "since": 1 }),
    );
    let unchanged_elapsed = started.elapsed();
    let unchanged_chars = chars(&unchanged);
    println!(
        "T-FIX-2020354 unchanged_chars={unchanged_chars} unchanged_us={}",
        unchanged_elapsed.as_micros()
    );
    assert_eq!(unchanged["unchanged"], true);
    assert_eq!(
        unchanged["readingsStream"]["updates"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    assert_eq!(unchanged["session"]["playheadTicks"], 0);
    assert!(unchanged.get("gainStaging").is_none());
    assert!(
        unchanged_chars < 1_000,
        "unchanged poll must be hundreds of chars, got {unchanged_chars} vs full {full_chars}"
    );

    // trackId with a current cursor still returns that track and its sends.
    let tracked = run_tool(
        &mut domain,
        "yeban_query_engine_state",
        json!({ "since": 1, "trackId": first_track.to_canonical_string() }),
    );
    assert_eq!(tracked["track"]["id"], first_track.to_canonical_string());
    assert_eq!(tracked["track"]["sends"].as_array().map(Vec::len), Some(1));
    assert_eq!(tracked["sends"].as_array().map(Vec::len), Some(1));
    assert!(tracked.get("gainStaging").is_none());

    // Aged-out cursor (window is 64 revisions): loud reset with full snapshot.
    for step in 0..70 {
        domain.set_engine_readings(Some(EngineReadings {
            sample_rate: 48_000,
            buffer_frames: 256,
            integrated_lufs: Some(-14.0 - step as f32 * 0.1),
            ..EngineReadings::default()
        }));
    }
    let aged = run_tool(
        &mut domain,
        "yeban_query_engine_state",
        json!({ "since": 1 }),
    );
    assert_eq!(aged["agedOut"], true, "aged-out cursor must be explicit");
    assert_eq!(aged["cursorReset"], true);
    assert_eq!(aged["readingsStream"]["agedOut"], true);
    assert!(
        aged["gainStaging"].is_object(),
        "aged-out reset gives full snapshot"
    );

    // Output schema accepts full, delta, unchanged and transport-only shapes.
    let schema = yeban_mcp::output_schema::for_tool("yeban_query_engine_state")
        .expect("engine state output schema");
    for (label, data) in [
        ("full", &full),
        ("future", &future),
        ("transport", &transport),
        ("delta", &delta),
        ("unchanged", &unchanged),
        ("tracked", &tracked),
        ("aged", &aged),
    ] {
        yeban_mcp::output_schema::validate(&schema, data)
            .unwrap_or_else(|violation| panic!("{label} must validate: {violation}"));
    }

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
