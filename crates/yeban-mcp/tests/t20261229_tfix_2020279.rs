//! T-FIX-2020279 回归：export_stems 电平/插件归属、headroom 域、exportEnd marker、
//! tailSeconds 与 tick range 冲突、async render start 区间预检。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{
    ClipContent, DeviceDefinition, DeviceKind, EntityId, PlaybackMarker, SectionV3, YebanProjectV1,
};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} plan failed: {error:?}"));
    let resp = domain::apply(domain, plan)
        .unwrap_or_else(|error| panic!("{name} apply failed: {error:?}"));
    let value = resp.to_value();
    assert_eq!(value["status"].as_str(), Some("success"), "{name}: {value}");
    value["data"].clone()
}

fn run_tool_err(domain: &mut Domain, name: &str, args: Value) -> String {
    let call = call(name, args);
    match domain::plan(domain, &call) {
        Err(error) => format!("{error:?}"),
        Ok(plan) => match domain::apply(domain, plan) {
            Err(error) => format!("{error:?}"),
            Ok(resp) => panic!("{name} unexpectedly succeeded: {}", resp.to_value()),
        },
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tfix-2020279-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 创建带指定轨数与单音符内容长度的种子工程（120bpm/4/4，960 PPQ）。
fn seed_project(
    dir: &Path,
    tag: &str,
    track_count: u64,
    note_duration_ticks: u64,
) -> (PathBuf, YebanProjectV1) {
    let path = dir.join(format!("{tag}.yeban"));
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": {
                "trackCount": track_count,
                "notes": [{
                    "pitch": 69,
                    "startTick": 0,
                    "durationTicks": note_duration_ticks,
                    "velocity": 100
                }]
            }
        }),
    );
    let project = domain.active_project().expect("active project").clone();
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    (path, project)
}

fn open_project(path: &Path, project: YebanProjectV1) -> Domain {
    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path.to_path_buf(), project, false, BTreeMap::new())
        .expect("open in-memory project");
    domain
}

fn non_master_tracks(project: &mut YebanProjectV1) -> Vec<EntityId> {
    let master = project.master_bus_track_id;
    let mut ids: Vec<EntityId> = project
        .tracks
        .iter()
        .filter(|(id, _)| **id != master)
        .map(|(id, _)| *id)
        .collect();
    ids.sort_by_key(|id| project.tracks[id].name.clone());
    ids
}

fn find_stem<'a>(data: &'a Value, name: &str) -> &'a Value {
    data["stems"]
        .as_array()
        .expect("stems array")
        .iter()
        .find(|stem| stem["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("stem `{name}` missing in {data}"))
}

fn external_effect(name: &str) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::ExternalEffect,
        bypassed: false,
        params: Vec::new(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

#[test]
fn export_stems_does_not_apply_master_auto_headroom_per_stem_and_discloses_trim() {
    let dir = scratch_dir("stems-headroom");
    let (path, mut project) = seed_project(&dir, "song", 2, 1920);
    let ids = non_master_tracks(&mut project);
    let (lead_id, bass_id) = (ids[0], ids[1]);
    let lead = project.tracks.get_mut(&lead_id).unwrap();
    lead.name = "Lead".to_owned();
    lead.volume_db = 0.0;
    let bass = project.tracks.get_mut(&bass_id).unwrap();
    bass.name = "Bass".to_owned();
    bass.volume_db = -20.0;
    project.set_master_auto_headroom_peak_db(Some(-6.0));
    project.set_master_input_trim_db(Some(-3.0));

    let mut domain = open_project(&path, project);
    let out = dir.join("stems");
    let data = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": out.display().to_string() }),
    );
    let lead_db = find_stem(&data, "Lead")["peakDbfs"].as_f64().unwrap();
    let bass_db = find_stem(&data, "Bass")["peakDbfs"].as_f64().unwrap();
    assert!(
        lead_db - bass_db > 10.0,
        "Bass -20dB 轨间平衡必须保留，不能被 autoHeadroom 逐轨拉齐: lead={lead_db}, bass={bass_db}"
    );
    let disclosure = &data["headroomCalibration"];
    assert_eq!(disclosure["masterAutoHeadroomPeakDb"].as_f64(), Some(-6.0));
    assert_eq!(
        disclosure["masterAutoHeadroomApplied"].as_bool(),
        Some(false)
    );
    assert_eq!(disclosure["masterInputTrimDb"].as_f64(), Some(-3.0));
    assert_eq!(disclosure["applied"]["appliedTrimDb"].as_f64(), Some(-3.0));

    let manifest_path = PathBuf::from(data["manifestPath"].as_str().expect("manifestPath"));
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(manifest_path).expect("read manifest"))
            .expect("manifest json");
    assert_eq!(
        manifest["headroomCalibration"]["masterAutoHeadroomApplied"].as_bool(),
        Some(false)
    );
    assert_eq!(
        manifest["headroomCalibration"]["masterInputTrimDb"].as_f64(),
        Some(-3.0)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_contributions_keep_master_auto_headroom_gain_fixed() {
    let dir = scratch_dir("contrib-headroom");
    let (path, mut project) = seed_project(&dir, "contrib", 2, 1920);
    let ids = non_master_tracks(&mut project);
    let (lead_id, bass_id) = (ids[0], ids[1]);
    let lead = project.tracks.get_mut(&lead_id).unwrap();
    lead.name = "Lead".to_owned();
    lead.volume_db = 0.0;
    let bass = project.tracks.get_mut(&bass_id).unwrap();
    bass.name = "Bass".to_owned();
    bass.volume_db = -20.0;
    let bass_clip_id = bass.clips.values().next().expect("bass clip").clip_id;
    if let Some(entry) = project.clip_pool.get_mut(&bass_clip_id)
        && let ClipContent::Midi { notes } = &mut entry.content
    {
        for note in notes.values_mut() {
            note.pitch = 33;
        }
    }
    project.set_master_auto_headroom_peak_db(Some(-6.0));
    let mut control_project = project.clone();

    let mut domain = open_project(&path, project.clone());
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("contrib.wav").display().to_string(),
            "format": "wav",
            "frames": 48000,
            "autoHeadroomPeakDb": -6.0,
            "contributions": true
        }),
    );
    let auto_rows = data["contributions"]
        .as_array()
        .expect("contributions array");
    let auto_lead = auto_rows
        .iter()
        .find(|row| row["name"].as_str() == Some("Lead"))
        .and_then(|row| row["deltaRmsDbfs"].as_f64())
        .expect("Lead auto delta");
    let auto_bass = auto_rows
        .iter()
        .find(|row| row["name"].as_str() == Some("Bass"))
        .and_then(|row| row["deltaRmsDbfs"].as_f64())
        .expect("Bass auto delta");
    let applied_trim = data["headroomCalibration"]["appliedTrimDb"]
        .as_f64()
        .expect("auto appliedTrimDb");

    // 对照：把同一校准增益钉死成 masterInputTrimDb（无 auto）后的 delta 才是同一把尺子的真值。
    control_project.set_master_auto_headroom_peak_db(None);
    control_project.set_master_input_trim_db(Some(applied_trim as f32));
    let mut control_domain = open_project(&path, control_project);
    let control = run_tool(
        &mut control_domain,
        "yeban_render_master",
        json!({
            "path": dir.join("control.wav").display().to_string(),
            "format": "wav",
            "frames": 48000,
            "contributions": true
        }),
    );
    let control_rows = control["contributions"]
        .as_array()
        .expect("control contributions array");
    let control_lead = control_rows
        .iter()
        .find(|row| row["name"].as_str() == Some("Lead"))
        .and_then(|row| row["deltaRmsDbfs"].as_f64())
        .expect("Lead control delta");
    let control_bass = control_rows
        .iter()
        .find(|row| row["name"].as_str() == Some("Bass"))
        .and_then(|row| row["deltaRmsDbfs"].as_f64())
        .expect("Bass control delta");
    assert!(
        (auto_lead - control_lead).abs() < 0.2 && (auto_bass - control_bass).abs() < 0.2,
        "contributions 必须固定母带校准增益再测 delta，不能把静音轨重新拉回同一峰值: auto=({auto_lead}, {auto_bass}) fixed=({control_lead}, {control_bass})"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_stems_attributes_plugins_not_executed_per_track_and_discloses_master() {
    let dir = scratch_dir("stems-plugins");
    let (path, mut project) = seed_project(&dir, "plugins", 2, 1920);
    let ids = non_master_tracks(&mut project);
    let (lead_id, bass_id) = (ids[0], ids[1]);
    project.tracks.get_mut(&lead_id).unwrap().name = "Lead".to_owned();
    project.tracks.get_mut(&bass_id).unwrap().name = "Bass".to_owned();
    project
        .tracks
        .get_mut(&lead_id)
        .unwrap()
        .devices
        .push(external_effect("LeadOnlyVST"));
    project
        .tracks
        .get_mut(&project.master_bus_track_id)
        .unwrap()
        .devices
        .push(external_effect("MasterOnlyVST"));

    let mut domain = open_project(&path, project);
    let out = dir.join("stems");
    let data = run_tool(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": out.display().to_string() }),
    );

    let lead_plugins = find_stem(&data, "Lead")["pluginsNotExecuted"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let bass_plugins = find_stem(&data, "Bass")["pluginsNotExecuted"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert!(
        lead_plugins
            .iter()
            .any(|line| line.starts_with("Lead: LeadOnlyVST")),
        "Lead 必须归属自己的未执行插件: {lead_plugins:?}"
    );
    assert!(
        bass_plugins.is_empty(),
        "无设备轨不能复制 Lead 的未执行插件: {bass_plugins:?}"
    );

    let top_plugins = data["pluginsNotExecuted"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert!(
        top_plugins.iter().any(|line| {
            line.contains("Master: MasterOnlyVST")
                && line.contains("master-bus-external-plugin-unhosted")
        }),
        "export_stems 顶层必须与 render_master 同口径披露 Master 外部插件: {top_plugins:?}"
    );
    let manifest: Value = serde_json::from_slice(
        &std::fs::read(data["manifestPath"].as_str().unwrap()).expect("read manifest"),
    )
    .expect("manifest json");
    let manifest_top = manifest["pluginsNotExecuted"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .any(|line| line.contains("MasterOnlyVST"));
    assert!(
        manifest_top,
        "manifest 顶层必须披露 Master 未执行插件: {manifest}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn master_auto_headroom_config_domain_matches_render_parameter() {
    let dir = scratch_dir("headroom-domain");
    let (path, project) = seed_project(&dir, "cfg", 1, 1920);
    let mut domain = open_project(&path, project);

    for bad in [13.0, 24.0] {
        let err = run_tool_err(
            &mut domain,
            "yeban_export_diagnostics",
            json!({ "setProjectConfig": { "masterAutoHeadroomPeakDb": bad } }),
        );
        assert!(err.contains("InvalidParameterRange"), "bad={bad}: {err}");
        assert!(err.contains("-24..=12"), "错误必须说明统一合法域: {err}");
    }
    run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "masterAutoHeadroomPeakDb": 12.0 } }),
    );
    let err = run_tool_err(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("x.wav").display().to_string(),
            "format": "wav",
            "autoHeadroomPeakDb": 13.0
        }),
    );
    assert!(err.contains("InvalidParameterRange"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_end_marker_resolves_sections_and_rejects_missing_names() {
    let dir = scratch_dir("export-end-marker");
    let (path, mut project) = seed_project(&dir, "marker", 1, 3840);
    let section_id = EntityId::new();
    project.sections.insert(
        section_id,
        SectionV3 {
            id: section_id,
            name: "E1".to_owned(),
            start_tick: 3840,
            end_tick: 7680,
            color: None,
        },
    );
    project.markers.push(PlaybackMarker {
        id: EntityId::new(),
        tick: 1920,
        label: "Drop".to_owned(),
    });
    let mut domain = open_project(&path, project);

    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["markers", "sections"] }),
    );
    assert_eq!(
        query["project"]["markers"][0]["label"].as_str(),
        Some("Drop")
    );
    assert_eq!(
        query["project"]["sections"][section_id.to_canonical_string()]["name"].as_str(),
        Some("E1")
    );

    let err = run_tool_err(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "setProjectConfig": {
                "exportEnd": { "endMode": "marker", "endMarkerName": "NOPE" }
            }
        }),
    );
    assert!(
        err.contains("InvalidParameterRange"),
        "未知 marker 必须设置时拒绝: {err}"
    );
    assert!(err.contains("E1"), "错误要列出可用段落名: {err}");

    run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "setProjectConfig": {
                "exportEnd": { "endMode": "marker", "endMarkerName": "E1" }
            }
        }),
    );
    let out = dir.join("marker.wav");
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": out.display().to_string(), "format": "wav" }),
    );
    assert_eq!(
        data["frames"].as_u64(),
        Some(192_000),
        "E1 段落末端 = 7680t = 192000 帧: {data}"
    );
    assert_eq!(
        data["durationSource"].as_str(),
        Some("project.exportEnd.marker"),
        "{data}"
    );
    let warnings = data["warnings"].as_array().cloned().unwrap_or_default();
    assert!(
        !warnings
            .iter()
            .any(|warning| warning["code"].as_str() == Some("exportEndMarkerNotFound")),
        "找到段落时不得回退/告警: {warnings:?}"
    );

    let tools = yeban_mcp::tools::tools_list(None).expect("tools/list");
    let export_diag = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"].as_str() == Some("yeban_export_diagnostics"))
        .expect("export diagnostics tool");
    let description = export_diag.to_string();
    assert!(description.contains("exportEnd"), "{description}");
    assert!(description.contains("endMarkerName"), "{description}");
    assert!(description.contains("marker"), "{description}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_tail_seconds_with_tick_range_is_rejected_loudly() {
    let dir = scratch_dir("tail-range");
    let (path, project) = seed_project(&dir, "tail", 1, 3840);
    let mut domain = open_project(&path, project);

    let ok = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("ok.wav").display().to_string(),
            "format": "wav",
            "startTick": 0,
            "endTick": 3840,
            "tailSeconds": 0
        }),
    );
    assert_eq!(ok["frames"].as_u64(), Some(96_000), "{ok}");

    let err = run_tool_err(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("bad.wav").display().to_string(),
            "format": "wav",
            "startTick": 0,
            "endTick": 3840,
            "tailSeconds": 2.0
        }),
    );
    assert!(err.contains("InvalidParameterRange"), "{err}");
    assert!(err.contains("tailSeconds"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn async_render_start_rejects_out_of_project_range_and_frames_conflict_at_submit() {
    let dir = scratch_dir("async-range");
    let (path, project) = seed_project(&dir, "async", 1, 3840);
    let mut domain = open_project(&path, project);

    let err = run_tool_err(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "path": dir.join("bad_range.wav").display().to_string(),
            "format": "wav",
            "startTick": 7680,
            "endTick": 11520
        }),
    );
    assert!(
        err.contains("RenderFailed") || err.contains("RENDER_FAILED"),
        "越界区间异步 start 必须提交即拒绝: {err}"
    );
    assert!(err.contains("startFrame"), "错误保留帧号明细: {err}");

    let err_frames = run_tool_err(
        &mut domain,
        "yeban_render_master_start",
        json!({
            "path": dir.join("bad_frames.wav").display().to_string(),
            "format": "wav",
            "frames": 48000,
            "startTick": 0,
            "endTick": 3840
        }),
    );
    assert!(
        err_frames.contains("RenderFailed") || err_frames.contains("RENDER_FAILED"),
        "frames 与区间冲突异步 start 必须提交即拒绝: {err_frames}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
