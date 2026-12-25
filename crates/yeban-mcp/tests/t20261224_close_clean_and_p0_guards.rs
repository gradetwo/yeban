//! 回归判据（2026-12-24 黑盒 P0-1）：
//! - 零编辑 `yeban_close_project` 不得重写工程文件（字节/mtime 不变，saved=false）；
//! - `yeban_import_audio` 拒绝 `.yeban` 工程容器而不是静默抽取内嵌 WAV；
//! - `yeban_export_diagnostics` 单独给 `alignMasterToReference` 时响亮拒绝，不假成功。

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn plan_error(domain: &Domain, name: &str, args: Value) -> Fault {
    domain::plan(domain, &call(name, args)).expect_err("必须响亮拒绝")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/close-clean-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn clean_close_project_skips_rewriting_the_container() {
    let dir = scratch_dir("clean-close");
    let path = dir.join("clean.yeban");
    let mut domain = Domain::new();
    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 0 } }),
    );
    assert_eq!(opened["created"], json!(true));
    std::thread::sleep(std::time::Duration::from_millis(80));
    let before_bytes = std::fs::read(&path).expect("read project");
    let before_mtime = std::fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime");
    let closed = run_tool(&mut domain, "yeban_close_project", json!({}));
    let after_bytes = std::fs::read(&path).expect("read project after close");
    let after_mtime = std::fs::metadata(&path)
        .expect("metadata after close")
        .modified()
        .expect("mtime after close");
    assert_eq!(
        closed["saved"],
        json!(false),
        "零编辑关闭不得报已保存: {closed}"
    );
    assert_eq!(
        closed["saveSkipped"],
        json!(true),
        "零编辑关闭必须声明跳过保存: {closed}"
    );
    assert_eq!(before_bytes, after_bytes, "零编辑关闭不得改动工程字节");
    assert_eq!(before_mtime, after_mtime, "零编辑关闭不得刷新 mtime");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_audio_rejects_yeban_project_container() {
    let dir = scratch_dir("import-container");
    let path = dir.join("container.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 0 } }),
    );
    let err = plan_error(
        &domain,
        "yeban_import_audio",
        json!({
            "path": path.to_string_lossy(),
            "name": "container",
            "license": "CC0-1.0"
        }),
    );
    match err {
        Fault::Domain {
            data: Some(data),
            message,
            ..
        } => {
            assert_eq!(data["reason"], json!("projectContainerNotAudio"), "{data}");
            assert!(message.contains(".yeban"), "{message}");
        }
        other => panic!("期望结构化 projectContainerNotAudio 错误，实际 {other:?}"),
    }
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_diagnostics_align_master_without_match_reference_dir_is_rejected() {
    let dir = scratch_dir("align-alone");
    let path = dir.join("align.yeban");
    let ref_wav = dir.join("ref.wav");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 0 } }),
    );
    let err = plan_error(
        &domain,
        "yeban_export_diagnostics",
        json!({ "alignMasterToReference": ref_wav.to_string_lossy() }),
    );
    match err {
        Fault::Domain {
            data: Some(data),
            message,
            ..
        } => {
            assert_eq!(
                data["reason"],
                json!("alignMasterRequiresMatchReferenceDir"),
                "{data}"
            );
            assert!(message.contains("alignMasterToReference"), "{message}");
        }
        other => panic!("期望 alignMasterRequiresMatchReferenceDir，实际 {other:?}"),
    }
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bulk_add_track_keeps_request_order_in_track_order() {
    let dir = scratch_dir("bulk-add-track");
    let path = dir.join("bulk.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 0 } }),
    );
    let requested: Vec<String> = (1..=16).map(|i| format!("A{i:03}")).collect();
    let ops: Vec<Value> = requested
        .iter()
        .map(|name| json!({ "kind": "addTrack", "name": name, "trackKind": "Midi" }))
        .collect();
    let _ = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({ "ops": ops, "autoMerge": true }),
    );
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "track_order"], "limit": 1000 }),
    );
    let project = &queried["project"];
    let tracks = project["tracks"].as_object().expect("tracks");
    let order = project["track_order"]
        .as_array()
        .expect("track_order array");
    let names: Vec<&str> = order
        .iter()
        .filter_map(|id| id.as_str())
        .filter_map(|id| tracks.get(id))
        .filter_map(|track| track["name"].as_str())
        .collect();
    assert_eq!(
        names,
        requested.iter().map(String::as_str).collect::<Vec<_>>(),
        "批量 addTrack 的显示顺序必须与请求顺序一致"
    );
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn drum_note_map_rejects_fractional_keys_and_collisions() {
    let dir = scratch_dir("drum-note-map");
    let path = dir.join("drums.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 1000 }),
    );
    let master = queried["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let track_id = queried["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|id| *id != &master)
        .cloned()
        .expect("seeded track");
    let drum_device = |params: Value| {
        json!({
            "kind": "insertDevice",
            "trackId": track_id,
            "device": {
                "deviceId": "01J8ZQ000000000000000000DR",
                "name": "Drums",
                "kind": "InternalInstrument",
                "bypassed": false,
                "latencySamples": 0,
                "params": params,
            }
        })
    };
    let fractional = plan_error(
        &domain,
        "yeban_edit_notes",
        json!({ "ops": [drum_device(json!([
            {"name": "kick_note", "value": 36.5},
            {"name": "snare_note", "value": 38},
            {"name": "closed_hat_note", "value": 42},
            {"name": "open_hat_note", "value": 46},
            {"name": "clap_note", "value": 39}
        ]))] }),
    );
    match fractional {
        Fault::Domain {
            data: Some(data), ..
        } => {
            assert_eq!(data["reason"], json!("deviceParamOutOfRange"), "{data}");
        }
        other => panic!("expected deviceParamOutOfRange, got {other:?}"),
    }
    let collision = plan_error(
        &domain,
        "yeban_edit_notes",
        json!({ "ops": [drum_device(json!([
            {"name": "kick_note", "value": 36},
            {"name": "snare_note", "value": 36},
            {"name": "closed_hat_note", "value": 42},
            {"name": "open_hat_note", "value": 46},
            {"name": "clap_note", "value": 39}
        ]))] }),
    );
    match collision {
        Fault::Domain {
            data: Some(data), ..
        } => {
            assert_eq!(data["reason"], json!("drumNoteMapCollision"), "{data}");
        }
        other => panic!("expected drumNoteMapCollision, got {other:?}"),
    }
    let long_decay = plan_error(
        &domain,
        "yeban_edit_notes",
        json!({ "ops": [drum_device(json!([
            {"name": "kick_note", "value": 36},
            {"name": "snare_note", "value": 38},
            {"name": "closed_hat_note", "value": 42},
            {"name": "open_hat_note", "value": 46},
            {"name": "clap_note", "value": 39},
            {"name": "kick_decay_s", "value": 100}
        ]))] }),
    );
    match long_decay {
        Fault::Domain {
            data: Some(data), ..
        } => {
            assert_eq!(data["reason"], json!("deviceParamOutOfRange"), "{data}");
            assert_eq!(data["paramName"], json!("kick_decay_s"), "{data}");
        }
        other => panic!("expected deviceParamOutOfRange, got {other:?}"),
    }
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_master_rejects_placeholder_output_paths() {
    let dir = scratch_dir("placeholder-output");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 0 } }),
    );
    for bad in ["<output.wav>", "<master.wav>", "{output.wav}"] {
        let bad_path = dir.join(bad);
        let _ = plan_error(
            &domain,
            "yeban_render_master",
            json!({ "path": bad_path.to_string_lossy(), "format": "wav" }),
        );
        assert!(
            !bad_path.exists(),
            "placeholder output path must never be created: {bad}"
        );
    }
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn frozen_track_note_op_rejects_unfrozen_track_id_spoof() {
    use yeban_model::ops::Op;
    use yeban_model::{EntityId, MidiNote};

    let dir = scratch_dir("frozen-note-bypass");
    let path = dir.join("frozen.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 1000 }),
    );
    let master_id: EntityId = queried["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let tracks = queried["project"]["tracks"].as_object().unwrap();
    let (track_id_str, track_val) = tracks
        .iter()
        .find(|(id, _)| id.as_str() != master_id.to_canonical_string())
        .unwrap();
    let track_id: EntityId = track_id_str.parse().unwrap();
    let clip_id: EntityId = track_val["clips"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()["clip_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let mut proj = domain.active_project().unwrap().clone();
    proj.tracks.get_mut(&track_id).unwrap().frozen = Some(true);
    let spoof = Op::AddNote {
        track_id: master_id,
        clip_id,
        note: MidiNote::new(EntityId::new(), 0, 60, 480),
    };
    let err = spoof.apply(&mut proj).expect_err("must reject frozen clip");
    assert!(
        format!("{err}").to_ascii_lowercase().contains("frozen"),
        "expected frozen error, got: {err}"
    );
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn high_gain_proposal_emits_headroom_warning() {
    let dir = scratch_dir("high-gain-warning");
    let path = dir.join("gain.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let queried = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 1000 }),
    );
    let master = queried["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let track_id = queried["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|id| *id != &master)
        .cloned()
        .unwrap();
    let edited = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [{
                "kind": "setParam",
                "trackId": track_id,
                "lane": "TrackVolume",
                "value": 12.0
            }]
        }),
    );
    let warnings = edited["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == json!("highGainHeadroomRisk")),
        "expected highGainHeadroomRisk warning, got: {warnings:?}"
    );
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
