//! T-FIX-2020300：`yeban_render_master` 的 `automationDetail` 摘要出口回归。
//!
//! 64 轨复现工程：每轨 TrackVolume 32 点，前 16 轨再加 TrackPan 32 点（共 64 轨 / 80 条 applied 泳道）。
//! 默认 `summary` 必须折叠已应用逐轨详情并在 `detailHint` 指出 `automationDetail:"full"` 取回；
//! 全量模式仍返回所有逐轨逐 lane 详情；两种模式的音频产物与 peak/loudness 结果逐字段一致。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::write_project_container;
use yeban_model::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, RoutingEdge,
    RoutingKind,
};
use yeban_model::{CurveType, EntityId};

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261229-automation-summary-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn build_project(path: &PathBuf, track_count: usize, pan_lanes: usize, macro_lane: bool) {
    let demo = yeban_model::samples::demo_project();
    let master_id = demo.master_bus_track_id;
    let template_id = demo
        .tracks
        .keys()
        .copied()
        .find(|id| {
            *id != master_id
                && demo.tracks[id].kind == yeban_model::TrackKind::Midi
                && !demo.tracks[id].clips.is_empty()
        })
        .expect("demo has audible midi track");
    let template = demo.tracks[&template_id].clone();

    let mut project = demo.clone();
    project.tracks.clear();
    project.routing_graph.nodes.clear();
    project.routing_graph.edges.clear();
    project
        .tracks
        .insert(master_id, demo.tracks[&master_id].clone());
    project.routing_graph.nodes.push(master_id);

    for index in 0..track_count {
        let track_id = EntityId::new();
        let mut track = template.clone();
        track.id = track_id;
        track.name = format!("Track {:03}", index + 1);
        track.devices.clear();
        track.automation_lanes.clear();
        track.clips.clear();

        let volume_target = AutomationTarget::TrackVolume { track_id };
        let mut volume_points = BTreeMap::new();
        for point in 0..32_u64 {
            let id = EntityId::new();
            volume_points.insert(
                id,
                AutomationPoint {
                    id,
                    tick: point * 30,
                    value: -18.0 + (point as f32) * 0.2,
                    curve: CurveType::Linear,
                },
            );
        }
        track.automation_lanes.insert(
            volume_target,
            AutomationLane {
                target: volume_target,
                points: volume_points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
                domain: None,
                bound_device_id: None,
            },
        );

        if index < pan_lanes {
            let pan_target = AutomationTarget::TrackPan { track_id };
            let mut pan_points = BTreeMap::new();
            for point in 0..32_u64 {
                let id = EntityId::new();
                pan_points.insert(
                    id,
                    AutomationPoint {
                        id,
                        tick: point * 30,
                        value: -0.8 + (point as f32) * 0.05,
                        curve: CurveType::Linear,
                    },
                );
            }
            track.automation_lanes.insert(
                pan_target,
                AutomationLane {
                    target: pan_target,
                    points: pan_points,
                    read_enabled: true,
                    write_mode: AutomationWriteMode::Off,
                    domain: None,
                    bound_device_id: None,
                },
            );
        }

        if macro_lane && index == 0 {
            let macro_target = AutomationTarget::Macro {
                track_id,
                macro_index: 0,
            };
            let mut macro_points = BTreeMap::new();
            for point in 0..2_u64 {
                let id = EntityId::new();
                macro_points.insert(
                    id,
                    AutomationPoint {
                        id,
                        tick: point * 480,
                        value: 0.25,
                        curve: CurveType::Linear,
                    },
                );
            }
            track.automation_lanes.insert(
                macro_target,
                AutomationLane {
                    target: macro_target,
                    points: macro_points,
                    read_enabled: true,
                    write_mode: AutomationWriteMode::Off,
                    domain: None,
                    bound_device_id: None,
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

    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &[], &assets).expect("write container");
    std::fs::write(path, bytes).expect("write project file");
}

fn chars(value: &Value) -> usize {
    serde_json::to_string(value)
        .expect("serialize value")
        .chars()
        .count()
}

#[test]
fn t20261229_render_master_automation_summary_64_tracks() {
    let dir = scratch_dir("64");
    let project_path = dir.join("automation-64.yeban");
    build_project(&project_path, 64, 16, false);

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy() }),
    );

    let summary = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 2.0,
            "path": dir.join("summary.wav").to_string_lossy(),
        }),
    );
    let full = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 2.0,
            "path": dir.join("full.wav").to_string_lossy(),
            "automationDetail": "full",
        }),
    );

    let summary_automation = &summary["automation"];
    let full_automation = &full["automation"];
    assert_eq!(summary_automation["lanes"], 80);
    assert_eq!(summary_automation["evaluableLanes"], 80);
    assert_eq!(summary_automation["appliedLanes"], 80);
    assert_eq!(summary_automation["unsupportedLanes"], 0);
    assert_eq!(summary_automation["detail"], "summary");
    assert_eq!(summary_automation["tracksTotal"], 64);
    assert_eq!(summary_automation["tracksReturned"], 0);
    assert_eq!(summary_automation["tracksOmitted"], 64);
    assert_eq!(summary_automation["tracksOmittedLanes"], 80);
    assert_eq!(
        summary_automation["tracks"]
            .as_array()
            .expect("tracks array")
            .len(),
        0
    );
    assert!(
        summary_automation["detailHint"]
            .as_str()
            .expect("detailHint")
            .contains("automationDetail:\"full\"")
    );
    assert_eq!(summary["request"]["automationDetail"], "summary");

    assert_eq!(full_automation["detail"], "full");
    assert_eq!(full_automation["tracksTotal"], 64);
    assert_eq!(full_automation["tracksReturned"], 64);
    assert_eq!(full_automation["tracksOmitted"], 0);
    assert_eq!(full_automation["tracksOmittedLanes"], 0);
    assert_eq!(
        full_automation["tracks"]
            .as_array()
            .expect("tracks array")
            .len(),
        64
    );
    assert_eq!(full["request"]["automationDetail"], "full");

    // 音频与实测结果字段在两种粒度下必须一致。
    for key in [
        "masterDigest",
        "sha256",
        "bytes",
        "peak",
        "peakDb",
        "loudness",
    ] {
        assert_eq!(summary[key], full[key], "mismatch in {key}");
    }

    let summary_chars = chars(&summary);
    let full_chars = chars(&full);
    let summary_automation_chars = chars(summary_automation);
    let full_automation_chars = chars(full_automation);
    let summary_tracks_chars = chars(&summary_automation["tracks"]);
    let full_tracks_chars = chars(&full_automation["tracks"]);
    println!(
        "T-FIX-2020300 64-track chars: total summary={summary_chars} full={full_chars}; automation summary={summary_automation_chars} full={full_automation_chars}; tracks summary={summary_tracks_chars} full={full_tracks_chars}"
    );
    assert!(
        summary_chars * 2 < full_chars,
        "summary response must be less than half of full: summary={summary_chars} full={full_chars}"
    );
    assert!(
        summary_tracks_chars < 100,
        "summary automation.tracks must be empty array, got {summary_tracks_chars} chars"
    );
    assert!(
        full_tracks_chars > 20_000,
        "full automation.tracks should retain all 64 tracks, got {full_tracks_chars} chars"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t20261229_render_master_automation_summary_keeps_unapplied_lanes_and_rejects_unknown_detail() {
    let dir = scratch_dir("unapplied");
    let project_path = dir.join("automation-unapplied.yeban");
    build_project(&project_path, 2, 1, true);

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy() }),
    );

    let summary = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 0.25,
            "path": dir.join("summary.wav").to_string_lossy(),
        }),
    );
    let automation = &summary["automation"];
    assert_eq!(automation["unsupportedLanes"], 1);
    assert_eq!(automation["tracksTotal"], 2);
    assert_eq!(automation["tracksReturned"], 1);
    assert_eq!(automation["tracksOmitted"], 1);
    assert_eq!(automation["tracksOmittedLanes"], 3);
    let kept = automation["tracks"]
        .as_array()
        .expect("tracks array")
        .first()
        .expect("unapplied track retained");
    let lanes = kept["lanes"].as_array().expect("lanes");
    assert_eq!(lanes.len(), 1);
    assert_eq!(lanes[0]["target"], "Macro");
    assert_eq!(lanes[0]["evaluable"], true);
    assert_eq!(lanes[0]["applied"], false);
    assert_eq!(lanes[0]["supported"], false);
    let warnings = summary["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|warning| warning["code"] == "automationLanesNotApplied")
    );

    let full = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 0.25,
            "path": dir.join("full.wav").to_string_lossy(),
            "automationDetail": "full",
        }),
    );
    let full_automation = &full["automation"];
    assert_eq!(full_automation["detail"], "full");
    assert_eq!(full_automation["tracksReturned"], 2);
    assert_eq!(full_automation["tracksOmitted"], 0);
    assert_eq!(
        full_automation["tracks"]
            .as_array()
            .expect("tracks")
            .iter()
            .map(|track| track["lanes"].as_array().expect("lanes").len())
            .sum::<usize>(),
        4
    );

    let call = ToolCall::from_params(Some(&json!({
        "name": "yeban_render_master",
        "arguments": {
            "format": "wav",
            "durationSeconds": 0.25,
            "automationDetail": "bogus"
        }
    })))
    .expect("parse invalid call");
    let error =
        domain::plan(&domain, &call).expect_err("unknown automationDetail must be rejected");
    let text = format!("{error:?}");
    assert!(
        text.contains("automationDetail"),
        "error must name field: {text}"
    );
    assert!(
        text.contains("summary") && text.contains("full"),
        "error must list accepted values: {text}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t20261229_render_master_automation_summary_small_project_no_regression() {
    let dir = scratch_dir("small");
    let project_path = dir.join("automation-small.yeban");
    build_project(&project_path, 1, 0, false);

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy() }),
    );
    let summary = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 0.25,
            "path": dir.join("summary.wav").to_string_lossy(),
        }),
    );
    let full = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 0.25,
            "path": dir.join("full.wav").to_string_lossy(),
            "automationDetail": "full",
        }),
    );
    assert_eq!(summary["automation"]["appliedLanes"], 1);
    assert_eq!(summary["automation"]["tracksReturned"], 0);
    assert_eq!(summary["automation"]["tracksOmitted"], 1);
    assert_eq!(summary["automation"]["tracksOmittedLanes"], 1);
    assert_eq!(full["automation"]["tracksReturned"], 1);
    assert_eq!(
        full["automation"]["tracks"][0]["lanes"]
            .as_array()
            .expect("lanes")
            .len(),
        1
    );
    for key in ["masterDigest", "sha256", "bytes", "peak", "loudness"] {
        assert_eq!(summary[key], full[key], "small project mismatch in {key}");
    }
    println!(
        "T-FIX-2020300 1-track chars: total summary={} full={}; automation summary={} full={}; tracks summary={} full={}",
        chars(&summary),
        chars(&full),
        chars(&summary["automation"]),
        chars(&full["automation"]),
        chars(&summary["automation"]["tracks"]),
        chars(&full["automation"]["tracks"]),
    );
    assert!(chars(&summary) <= chars(&full));

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
