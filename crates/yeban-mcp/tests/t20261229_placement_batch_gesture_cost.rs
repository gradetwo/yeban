//! T-FIX-2020329：批量 placement move（原子整组校验 + 一个提交）、
//! placement 手势合并（32×60 选中拖动一步撤销）、修剪后最近手势可撤销与
//! 撤销到底明确深度耗尽错误、大工程单发 move 固定成本/紧凑回执。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::write_project_container;
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, CommitGraph, EntityId, MidiNote, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_raw(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_raw(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn run_error(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_raw(domain, name, args);
    assert_eq!(
        value["status"],
        json!("error"),
        "{name} unexpectedly ok: {value}"
    );
    value["error"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020329-{tag}-{}-{}",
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

fn query_project(domain: &mut Domain) -> Value {
    run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 100 }),
    )["project"]
        .clone()
}

fn counters(domain: &mut Domain) -> (u64, u64) {
    let data = run_tool(domain, "yeban_query_project", json!({ "fields": [] }));
    (
        data["snapshotRevision"].as_u64().expect("snapshotRevision"),
        data["historyCommits"].as_u64().unwrap_or(0),
    )
}

fn open_seed(domain: &mut Domain, dir: &Path, name: &str, tracks: u64) -> Value {
    let path = dir.join(format!("{name}.yeban"));
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": { "trackCount": tracks }
        }),
    );
    query_project(domain)
}

fn placements(project: &Value) -> Vec<(String, String, u64)> {
    let master = project["master_bus_track_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let mut out = Vec::new();
    for (track_id, track) in project["tracks"].as_object().expect("tracks map") {
        if track_id == &master {
            continue;
        }
        for (placement_id, placement) in track["clips"].as_object().expect("clips map") {
            out.push((
                track_id.clone(),
                placement_id.clone(),
                placement["start_tick"].as_u64().expect("start_tick"),
            ));
        }
    }
    out.sort();
    out
}

fn start_ticks(project: &Value) -> BTreeMap<(String, String), u64> {
    placements(project)
        .into_iter()
        .map(|(track, placement, start)| ((track, placement), start))
        .collect()
}

fn selected_ids(entries: &[(String, String, u64)], range: std::ops::Range<usize>) -> Vec<String> {
    entries[range]
        .iter()
        .map(|(_, placement, _)| placement.clone())
        .collect()
}

#[test]
fn batch_move_is_atomic_names_bogus_and_commits_once() {
    let dir = scratch_dir("batch");
    let mut domain = Domain::new();
    let project = open_seed(&mut domain, &dir, "batch", 8);
    let entries = placements(&project);
    assert_eq!(entries.len(), 8, "seed must give 8 placements");
    let ids = selected_ids(&entries, 0..8);
    let before_starts = start_ticks(&project);
    let (_, history_before) = counters(&mut domain);

    let moved = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "move", "placementIds": ids, "deltaTick": 120 }
        }),
    );
    assert_eq!(moved["movedCount"], json!(8), "{moved}");
    assert_eq!(moved["movedPlacementCount"], json!(8), "{moved}");
    assert_eq!(moved["deltaTick"], json!(120), "{moved}");
    assert_eq!(
        moved["historyCommits"],
        json!(history_before + 2),
        "{moved}"
    );
    let compact_len = serde_json::to_string(&moved).unwrap().chars().count();
    println!("batch move 8 placements response chars={compact_len}");
    assert!(
        compact_len < 1600,
        "batch move receipt must stay compact: {compact_len} ({moved})"
    );

    let after_move = start_ticks(&query_project(&mut domain));
    for (key, before) in &before_starts {
        assert_eq!(
            after_move.get(key).copied(),
            Some(before + 120),
            "placement {key:?} did not move by deltaTick=120"
        );
    }

    let bogus = EntityId::new().to_canonical_string();
    let mut mixed = ids.clone();
    mixed.insert(3, bogus.clone());
    let error = run_error(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "move", "placementIds": mixed, "deltaTick": 120 }
        }),
    );
    let data = &error["data"];
    assert_eq!(data["reason"], json!("placementNotFound"), "{error}");
    assert_eq!(
        data["placementId"],
        json!(bogus),
        "must name bogus id: {error}"
    );
    assert_eq!(data["batchIndex"], json!(3), "{error}");
    assert_eq!(data["movedCount"], json!(0), "{error}");
    assert_eq!(data["movedPlacementCount"], json!(0), "{error}");
    assert_eq!(data["stateChanged"], json!(false), "{error}");
    assert_eq!(
        start_ticks(&query_project(&mut domain)),
        after_move,
        "atomic batch failure must leave every placement unchanged"
    );
    let (_, history_after_error) = counters(&mut domain);
    assert_eq!(
        history_after_error,
        history_before + 2,
        "failed batch must not commit"
    );

    // 负位移同样走批量相对移动；跨轨选区即使带 anchor 顶层 trackId/clipId 也接受
    // （选区跨越 8 条轨，顶层信封只需命中至少一条选中摆放）。
    let anchor_clip =
        project["tracks"][entries[0].0.as_str()]["clips"][entries[0].1.as_str()]["clip_id"].clone();
    let moved_back = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": entries[0].0.as_str(),
            "clipId": anchor_clip,
            "ops": [],
            "autoMerge": true,
            "placement": { "kind": "move", "placementIds": ids, "deltaTick": -120 }
        }),
    );
    assert_eq!(moved_back["deltaTick"], json!(-120), "{moved_back}");
    assert_eq!(
        start_ticks(&query_project(&mut domain)),
        before_starts,
        "negative batch move must restore every placement"
    );
}

#[test]
fn placement_gesture_sel32x60_coalesces_and_undoes_once() {
    let dir = scratch_dir("sel32x60");
    let mut domain = Domain::new();
    let project = open_seed(&mut domain, &dir, "sel32x60", 8);
    let first = placements(&project);
    assert_eq!(first.len(), 8);
    let clip_id = project["tracks"][&first[0].0]["clips"][&first[0].1]["clip_id"]
        .as_str()
        .expect("seed clip id")
        .to_owned();
    let anchor_track = first[0].0.clone();
    // 8 个种子摆放 + 24 个同片段新摆放 = 32 个选中目标。
    for index in 0..24u64 {
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": anchor_track,
                "clipId": clip_id,
                "ops": [],
                "autoMerge": true,
                "placement": {
                    "kind": "add",
                    "startTick": 20_000 + index * 2_000,
                    "durationTicks": 480
                }
            }),
        );
    }
    let project = query_project(&mut domain);
    let entries = placements(&project);
    assert_eq!(entries.len(), 32, "selection must contain 32 placements");
    let ids = selected_ids(&entries, 0..32);
    let before_starts = start_ticks(&project);
    let (_, history_before) = counters(&mut domain);

    for step in 1..=60u64 {
        let moved = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "ops": [],
                "autoMerge": true,
                "gestureId": "sel32x60-drag",
                "gesturePhase": "move",
                "placement": { "kind": "move", "placementIds": ids, "deltaTick": 8 }
            }),
        );
        assert_eq!(moved["gesture"]["phase"], json!("move"), "{moved}");
        assert_eq!(moved["gesture"]["steps"], json!(step), "{moved}");
        assert_eq!(moved["gesture"]["committed"], json!(false), "{moved}");
        assert_eq!(
            moved["historyCommits"],
            json!(history_before),
            "preview step {step} must not grow history: {moved}"
        );
    }
    let during = start_ticks(&query_project(&mut domain));
    for (key, before) in &before_starts {
        assert_eq!(
            during.get(key).copied(),
            Some(before + 480),
            "preview net +480 for {key:?}"
        );
    }

    let ended = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "gestureId": "sel32x60-drag",
            "gesturePhase": "end"
        }),
    );
    assert_eq!(ended["gesture"]["committed"], json!(true), "{ended}");
    assert_eq!(ended["gesture"]["composedOps"], json!(32), "{ended}");
    assert_eq!(
        ended["historyCommits"],
        json!(history_before + 2),
        "{ended}"
    );
    assert_eq!(ended["commitModel"], json!("proposalAutoMerged"), "{ended}");

    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    let after_undo = start_ticks(&query_project(&mut domain));
    assert_eq!(
        after_undo, before_starts,
        "one undo after a 32x60 drag must restore all 32 placements"
    );
}

#[test]
fn placement_gesture_cancel_rolls_back_preview_without_history() {
    let dir = scratch_dir("gesture-cancel");
    let mut domain = Domain::new();
    let project = open_seed(&mut domain, &dir, "gesture-cancel", 8);
    let entries = placements(&project);
    let ids = selected_ids(&entries, 0..4);
    let before = start_ticks(&project);
    let (_, history_before) = counters(&mut domain);
    for _ in 0..5 {
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "ops": [],
                "autoMerge": true,
                "gestureId": "cancel-me",
                "gesturePhase": "move",
                "placement": { "kind": "move", "placementIds": ids, "deltaTick": 16 }
            }),
        );
    }
    assert_ne!(start_ticks(&query_project(&mut domain)), before);
    let cancelled = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "gestureId": "cancel-me",
            "gesturePhase": "cancel"
        }),
    );
    assert_eq!(
        cancelled["gesture"]["committed"],
        json!(false),
        "{cancelled}"
    );
    assert_eq!(
        cancelled["historyCommits"],
        json!(history_before),
        "{cancelled}"
    );
    assert_eq!(start_ticks(&query_project(&mut domain)), before);
}

#[test]
fn prune_keeps_latest_gesture_undoable_and_bottom_undo_is_depth_exhausted() {
    let dir = scratch_dir("prune");
    let mut domain = Domain::new();
    let project = open_seed(&mut domain, &dir, "prune", 8);
    let entries = placements(&project);
    assert!(entries.len() >= 5);
    let padding = entries[0].1.clone();
    let selected = selected_ids(&entries, 1..5);
    let (_, base_history) = counters(&mut domain);
    let target = if base_history.is_multiple_of(2) {
        1278
    } else {
        1279
    };
    let mut history = base_history;
    let mut toggle = 0i64;
    while history < target {
        toggle = if toggle == 0 { 1 } else { -toggle };
        let moved = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "ops": [],
                "autoMerge": true,
                "placement": { "kind": "move", "placementIds": [padding], "deltaTick": toggle }
            }),
        );
        let next = moved["historyCommits"].as_u64().expect("historyCommits");
        assert_eq!(
            next,
            history + 2,
            "single move must commit exactly 2 history commits"
        );
        history = next;
    }
    assert_eq!(history, target);
    let before_gesture = start_ticks(&query_project(&mut domain));

    for _ in 0..3 {
        let moved = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "ops": [],
                "autoMerge": true,
                "gestureId": "prune-boundary-drag",
                "gesturePhase": "move",
                "placement": { "kind": "move", "placementIds": selected, "deltaTick": 24 }
            }),
        );
        assert_eq!(moved["historyCommits"], json!(target));
    }
    let ended = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [],
            "autoMerge": true,
            "gestureId": "prune-boundary-drag",
            "gesturePhase": "end"
        }),
    );
    let after_end = ended["historyCommits"].as_u64().expect("historyCommits");
    println!("prune-boundary gesture end history: {target} -> {after_end}");
    assert!(
        after_end < target,
        "gesture end must have crossed the prune threshold: {ended}"
    );
    assert_eq!(ended["gesture"]["composedOps"], json!(4), "{ended}");

    let _ = run_tool(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    let after_undo = start_ticks(&query_project(&mut domain));
    assert_eq!(
        after_undo, before_gesture,
        "the most recent gesture must remain fully undoable after pruning"
    );

    let mut undone_steps = 0usize;
    let bottom = loop {
        let value = run_raw(&mut domain, "yeban_undo", json!({ "steps": 1 }));
        if value["status"] == json!("error") {
            break value["error"].clone();
        }
        assert_eq!(
            value["status"],
            json!("success"),
            "unexpected undo response: {value}"
        );
        undone_steps += 1;
        assert!(undone_steps < 2_000, "undo never reached history bottom");
    };
    println!("undo bottom after {undone_steps} steps: {bottom}");
    assert_ne!(
        bottom["code"],
        json!("CONFLICT"),
        "undo bottom after pruning must be an explicit depth-exhausted error, not CONFLICT: {bottom}"
    );
    assert_eq!(
        bottom["data"]["reason"],
        json!("undoDepthExhausted"),
        "{bottom}"
    );
    assert_eq!(
        bottom["data"]["historyDepthExhausted"],
        json!(true),
        "{bottom}"
    );
    assert_eq!(bottom["data"]["historyPruned"], json!(true), "{bottom}");
    assert_eq!(bottom["data"]["stateChanged"], json!(false), "{bottom}");
    let message = bottom["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("深度耗尽") && message.contains("裁剪"),
        "message must state depth exhaustion + pruning: {bottom}"
    );
}

fn write_large_fixture(
    dir: &Path,
    name: &str,
    track_count: usize,
    per_track: usize,
) -> (PathBuf, String, String, u64) {
    let mut project = YebanProjectV1::default();
    project.tracks.clear();
    project.clip_pool.clear();
    project.routing_graph.nodes.clear();
    project.routing_graph.edges.clear();
    let clip_id = EntityId::new();
    let mut notes = BTreeMap::new();
    let note_id = EntityId::new();
    notes.insert(
        note_id,
        MidiNote {
            id: note_id,
            start_tick: 0,
            duration_ticks: 240,
            pitch: 60,
            velocity: 96,
            ..MidiNote::default()
        },
    );
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "BigClip".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let master_id = EntityId::new();
    let mut first_track = None;
    let mut first_placement = None;
    let mut first_start = 0u64;
    for track_index in 0..track_count {
        let track_id = EntityId::new();
        let mut clips = BTreeMap::new();
        for index in 0..per_track {
            let placement_id = EntityId::new();
            let start_tick = 48 + (track_index as u64) * 100_000 + (index as u64) * 480;
            clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick,
                    duration_ticks: 240,
                    ..ClipPlacement::default()
                },
            );
            if first_placement.is_none() {
                first_track = Some(track_id);
                first_placement = Some(placement_id);
                first_start = start_tick;
            }
        }
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: format!("Track {:02}", track_index + 1),
                kind: TrackKind::Midi,
                clips,
                ..TrackV3::default()
            },
        );
        project.routing_graph.nodes.push(track_id);
        let edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project.tracks.insert(
        master_id,
        TrackV3 {
            id: master_id,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(master_id);
    project.master_bus_track_id = master_id;

    let path = dir.join(format!("{name}.yeban"));
    let history = serde_json::to_vec(&CommitGraph::new()).expect("empty history");
    let assets: BTreeMap<_, _> = BTreeMap::new();
    let bytes = write_project_container(&project, &history, &assets).expect("write big fixture");
    std::fs::write(&path, bytes).expect("write fixture file");
    (
        path,
        first_track.expect("first track").to_canonical_string(),
        first_placement
            .expect("first placement")
            .to_canonical_string(),
        first_start,
    )
}

#[test]
fn large_project_single_move_is_compact_and_not_proportional_to_placements() {
    let dir = scratch_dir("large-move");
    let (path, track_id, placement_id, start) = write_large_fixture(&dir, "big", 16, 64);
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    let project = query_project(&mut domain);
    assert_eq!(
        placements(&project).len(),
        16 * 64,
        "fixture must contain 1024 placements"
    );
    let mut target = start + 120;
    let mut lengths = Vec::new();
    let mut elapsed_us = Vec::new();
    for call_index in 0..5 {
        let began = std::time::Instant::now();
        let moved = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": project["tracks"][&track_id]["clips"][&placement_id]["clip_id"],
                "ops": [],
                "autoMerge": true,
                "placement": { "kind": "move", "placementId": placement_id, "startTick": target }
            }),
        );
        elapsed_us.push(began.elapsed().as_micros());
        lengths.push(serde_json::to_string(&moved).unwrap().chars().count());
        assert_eq!(moved["movedCount"], json!(1), "{moved}");
        assert_eq!(moved["placement"]["startTick"], json!(target), "{moved}");
        assert_eq!(
            moved["placement"]["placementId"],
            json!(placement_id),
            "{moved}"
        );
        assert!(
            !moved.as_object().unwrap().contains_key("proposal")
                && !moved.as_object().unwrap().contains_key("merge")
                && !moved.as_object().unwrap().contains_key("projectDigest"),
            "compact receipt must not embed proposal/merge/digest: {moved}"
        );
        target = if call_index % 2 == 0 {
            start
        } else {
            start + 120
        };
    }
    let max_len = lengths.iter().copied().max().unwrap_or(0);
    let mut sorted = elapsed_us.clone();
    sorted.sort_unstable();
    let median_us = sorted[sorted.len() / 2];
    println!(
        "1024 placement single move: response chars={lengths:?}, elapsed_us={elapsed_us:?}, median_us={median_us}"
    );
    assert!(
        max_len < 1600,
        "single move receipt on 1024-placement project must stay compact (old ~3195 chars): {lengths:?}"
    );
    assert!(
        median_us < 5_000,
        "single move on 1024 placements must not scale into tens of ms: median {median_us}us"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
