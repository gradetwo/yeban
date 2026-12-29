//! T-FIX-2020307：谱面投影超限的真实 detail + partial overview，以及 loop 状态 slim selector。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::write_project_container;
use yeban_model::project::{
    ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, RoutingEdge, RoutingKind,
};
use yeban_model::{EntityId, MidiNote};

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261229-overview-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = call(name, args);
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

struct BuildSpec {
    tracks: usize,
    notes_per_clip: usize,
    placements_per_track: usize,
    placement_duration: u64,
    loop_config: LoopConfig,
}

impl BuildSpec {
    fn tiled(tracks: usize, notes: usize, placements: usize) -> Self {
        Self {
            tracks,
            notes_per_clip: notes,
            placements_per_track: placements,
            placement_duration: 3840,
            loop_config: LoopConfig::default(),
        }
    }
}

fn build_project(path: &Path, spec: &BuildSpec) -> Vec<EntityId> {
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
    for index in 0..spec.notes_per_clip {
        let id = EntityId::new();
        notes.insert(
            id,
            MidiNote::new(id, (index as u64) * 3, (48 + index % 24) as u8, 30),
        );
    }
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "big".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let mut placement_ids = Vec::new();
    for track_index in 0..spec.tracks {
        let track_id = EntityId::new();
        let mut track = template.clone();
        track.id = track_id;
        track.name = format!("T{track_index:03}");
        for device in &mut track.devices {
            device.id = EntityId::new();
        }
        track.automation_lanes.clear();
        track.clips.clear();
        track.mute = false;
        track.solo = false;
        track.solo_safe = false;
        for placement_index in 0..spec.placements_per_track {
            let placement_id = EntityId::new();
            placement_ids.push(placement_id);
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick: (placement_index as u64) * spec.placement_duration,
                    duration_ticks: spec.placement_duration,
                    loop_config: spec.loop_config,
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
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    let bytes = write_project_container(&project, &[], &BTreeMap::new()).expect("write container");
    std::fs::write(path, bytes).expect("write project");
    placement_ids
}

fn open_project(dir: &Path, tag: &str, spec: &BuildSpec) -> (Domain, PathBuf, Vec<EntityId>) {
    let path = dir.join(format!("{tag}.yeban"));
    let placements = build_project(&path, spec);
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    (domain, path, placements)
}

fn chars(value: &Value) -> usize {
    serde_json::to_string(value)
        .expect("serialize value")
        .chars()
        .count()
}

#[test]
fn t20261229_overview_at_cap_reports_projection_and_exact_cap_is_complete() {
    let dir = scratch_dir("at-cap");
    let spec = BuildSpec::tiled(64, 256, 4); // 65,536 projected note events exactly
    let (mut domain, _path, _) = open_project(&dir, "at-cap", &spec);
    let overview = run_tool(
        &mut domain,
        "get_song_overview",
        json!({ "scoreOnly": true }),
    );
    let projection = &overview["projection"];
    assert_eq!(projection["projectedNotes"], 65_536);
    assert_eq!(projection["cap"], 65_536);
    assert_eq!(projection["materializedNotes"], 65_536);
    assert_eq!(projection["truncated"], false);
    assert_eq!(projection["partial"], false);
    assert_eq!(projection["loopEnabled"], false);
    assert_eq!(projection["loopEnabledPlacements"], 0);
    assert_eq!(projection["placementTiling"], true);
    assert_eq!(projection["audibleMidiPlacements"], 256);
    assert_eq!(projection["maxClipPlacementReuse"], 256);
    assert_eq!(projection["causes"], json!(["placementTiling"]));
    let hint = projection["hint"].as_str().expect("hint");
    assert!(
        !hint.contains("循环") && !hint.contains("loopExpansion"),
        "no-loop project must not blame loop: {hint}"
    );
    assert!(overview.get("partial").is_none());
    assert!(
        overview["bar_series"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t20261229_overview_over_cap_returns_loud_partial_and_accurate_no_loop_detail() {
    let dir = scratch_dir("over-cap");
    let spec = BuildSpec::tiled(64, 257, 4); // 65,792 projected note events > 65,536
    let (mut domain, _path, _) = open_project(&dir, "over-cap", &spec);
    let overview = run_tool(
        &mut domain,
        "get_song_overview",
        json!({ "scoreOnly": true }),
    );
    assert_eq!(overview["partial"], true);
    assert_eq!(overview["partialReason"], "noteProjectionCap");
    assert_eq!(overview["scoreOnly"], true);
    assert_eq!(overview["audioUnavailable"], true);
    let projection = &overview["projection"];
    assert_eq!(projection["projectedNotes"], 65_792);
    assert_eq!(projection["materializedNotes"], 65_536);
    assert_eq!(projection["cap"], 65_536);
    assert_eq!(projection["truncated"], true);
    assert_eq!(projection["partial"], true);
    assert_eq!(projection["loopEnabled"], false);
    assert_eq!(projection["placementTiling"], true);
    assert_eq!(projection["causes"], json!(["placementTiling"]));
    assert_eq!(projection["maxClipPlacementReuse"], 256);
    let hint = projection["hint"].as_str().expect("hint");
    assert!(
        hint.contains("65792") && hint.contains("65536"),
        "real counts: {hint}"
    );
    assert!(
        !hint.contains("循环") && !hint.contains("loopExpansion"),
        "no-loop project must not blame loop: {hint}"
    );
    assert!(
        overview["bar_series"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "partial overview must still produce bar_series"
    );
    let overview_chars = chars(&overview);
    println!(
        "T-FIX-2020307 over-cap partial overview chars={overview_chars} projected=65792 cap=65536"
    );
    assert!(
        overview_chars < 20_000,
        "partial overview unexpectedly large: {overview_chars}"
    );

    // scoreOnly:false 在超限时也必须给 partial 并响亮标明音频被跳过，而不是失败。
    let audio_overview = run_tool(
        &mut domain,
        "get_song_overview",
        json!({ "scoreOnly": false }),
    );
    assert_eq!(audio_overview["partial"], true);
    assert_eq!(audio_overview["requestedScoreOnly"], false);
    assert_eq!(audio_overview["audioUnavailable"], true);
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t20261229_overview_loop_enabled_cause_is_loop_expansion_not_tiling() {
    let dir = scratch_dir("loop");
    let spec = BuildSpec {
        tracks: 1,
        notes_per_clip: 64,
        placements_per_track: 1,
        placement_duration: 1_000_000,
        loop_config: LoopConfig {
            enabled: true,
            start_tick: 0,
            end_tick: 960,
        },
    };
    let (mut domain, _path, _) = open_project(&dir, "loop", &spec);
    let overview = run_tool(
        &mut domain,
        "get_song_overview",
        json!({ "scoreOnly": true }),
    );
    assert_eq!(overview["partial"], true);
    let projection = &overview["projection"];
    assert_eq!(projection["loopEnabled"], true);
    assert_eq!(projection["loopEnabledPlacements"], 1);
    assert_eq!(projection["placementTiling"], false);
    assert_eq!(projection["truncated"], true);
    assert!(projection["projectedNotes"].as_u64().unwrap() > 65_536);
    let causes = projection["causes"].as_array().expect("causes");
    assert!(causes.iter().any(|c| c == "loopExpansion"));
    assert!(!causes.iter().any(|c| c == "placementTiling"));
    let hint = projection["hint"].as_str().expect("hint");
    assert!(hint.contains("loopExpansion"));
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t20261229_render_master_overflow_detail_reports_real_projection_and_no_loop_blame() {
    let dir = scratch_dir("render");
    // 单轨自身超过 65,536 个音符副本（257 个摆放 × 256 音符 = 65,792），
    // 且未启用任何循环 → render_master 的 detail 必须报真实投影数并点名 placement tiling。
    let spec = BuildSpec::tiled(1, 256, 257);
    let (mut domain, _path, _) = open_project(&dir, "render", &spec);
    let tool = call(
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 0.05,
            "path": dir.join("out.wav").to_string_lossy(),
        }),
    );
    let error = domain::plan(&domain, &tool).expect_err("projection overflow must fail render");
    let debug = format!("{error:?}");
    let message = debug.clone();
    assert!(
        debug.contains("\"reason\": String(\"noteProjectionTooLarge\")"),
        "{debug}"
    );
    assert!(
        debug.contains("\"projectedNotes\": Number(65792)"),
        "{debug}"
    );
    assert!(debug.contains("\"cap\": Number(65536)"), "{debug}");
    assert!(debug.contains("\"placementTiling\": Bool(true)"), "{debug}");
    assert!(debug.contains("\"loopEnabled\": Bool(false)"), "{debug}");
    assert!(debug.contains("placementTiling"), "{debug}");
    assert!(
        message.contains("65792") && message.contains("65536"),
        "{message}"
    );
    assert!(
        !message.contains("循环") && !debug.contains("loopExpansionTooLarge"),
        "no-loop render error must not blame loop: {message} / {debug}"
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t20261229_query_placements_loop_slim_selector_is_pageable_and_small() {
    let dir = scratch_dir("loop-slim");
    let spec = BuildSpec {
        tracks: 2,
        notes_per_clip: 8,
        placements_per_track: 512, // 1024 placements
        placement_duration: 960,
        loop_config: LoopConfig {
            enabled: true,
            start_tick: 0,
            end_tick: 480,
        },
    };
    let (mut domain, _path, placement_ids) = open_project(&dir, "loop-slim", &spec);
    assert_eq!(placement_ids.len(), 1024);

    // 全部轨道都要取到（limit 现在也窗口化 fields=tracks 映射）：保留完整 tracks 倾倒下界作对比基线。
    let old_full = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks"], "limit": 10 }),
    );
    let old_tracks_chars = chars(&old_full["project"]["tracks"]);
    println!("T-FIX-2020307 1024-placements full tracks chars={old_tracks_chars}");
    assert!(
        old_tracks_chars > 200_000,
        "expected old full tracks dump to be large, got {old_tracks_chars}"
    );

    let page1 = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["placements.loop"], "limit": 50, "offset": 0 }),
    );
    let placements = &page1["project"]["placements"];
    assert_eq!(placements["selector"], "placements.loop");
    assert_eq!(placements["page"]["total"], 1024);
    assert_eq!(placements["page"]["limit"], 50);
    assert_eq!(placements["page"]["offset"], 0);
    assert_eq!(placements["page"]["returned"], 50);
    assert_eq!(placements["page"]["hasMore"], true);
    assert_eq!(placements["page"]["nextOffset"], 50);
    let items = placements["items"].as_array().expect("items");
    assert_eq!(items.len(), 50);
    for item in items {
        let object = item.as_object().expect("item object");
        assert_eq!(
            object.len(),
            2,
            "slim item must only have placementId + loop: {item}"
        );
        assert!(object.contains_key("placementId"));
        let loop_obj = object["loop"].as_object().expect("loop object");
        assert_eq!(loop_obj.len(), 3, "loop triple only: {item}");
        assert_eq!(loop_obj["enabled"], true);
        assert_eq!(loop_obj["startTick"], 0);
        assert_eq!(loop_obj["endTick"], 480);
    }
    let page1_chars = chars(&page1);
    println!("T-FIX-2020307 placements.loop page limit=50 chars={page1_chars} total=1024");
    assert!(page1_chars < 15_000, "slim page too large: {page1_chars}");

    let last = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["placements.loop"], "limit": 50, "offset": 1000 }),
    );
    let last_placements = &last["project"]["placements"];
    assert_eq!(last_placements["page"]["returned"], 24);
    assert_eq!(last_placements["page"]["hasMore"], false);
    assert_eq!(last_placements["page"]["nextOffset"], Value::Null);

    let big = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["placements.loop"], "limit": 1000, "offset": 0 }),
    );
    let big_placements = &big["project"]["placements"];
    assert_eq!(big_placements["page"]["returned"], 1000);
    assert_eq!(big_placements["page"]["hasMore"], true);
    assert_eq!(big_placements["page"]["nextOffset"], 1000);
    let big_chars = chars(&big);
    println!("T-FIX-2020307 placements.loop limit=1000 chars={big_chars}");
    assert!(
        big_chars * 2 < old_tracks_chars,
        "slim 1000 page should be far smaller than old tracks dump: slim={big_chars} old={old_tracks_chars}"
    );

    let clamped = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["placements.loop"], "limit": 2000 }),
    );
    assert_eq!(clamped["project"]["placements"]["page"]["limit"], 1000);
    assert_eq!(
        clamped["project"]["placements"]["page"]["limitClamped"],
        true
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
