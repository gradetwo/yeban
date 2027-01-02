//! T-FIX-2020543 regression coverage for nine automation issues:
//! Step semantics/schema, duplicate-tick batch rejection, post-write read.values,
//! DeviceParam enum/integer validation, DeviceParam slot binding drift,
//! TrackVolume static shading in offline render, MidiCc inert disclosure,
//! inapplicable lane fields and SendGain wrong-track rejection.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const DEV_A: &str = "01J8ZQ000000000000000000DA";
const DEV_B: &str = "01J8ZQ000000000000000000DB";

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": method,
        "params": params,
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let resp = call_raw(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    );
    resp["result"].clone()
}

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20261231-automation-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join(format!("{tag}.yeban"))
}

fn open_created(dispatcher: &mut Dispatcher, tag: &str) -> (String, String) {
    let path = scratch_path(tag);
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string(), "title": tag }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");
    let queried = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &queried["data"]["project"];
    let master_id = project["master_bus_track_id"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let track_id = project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("non-master track");
    (track_id, master_id)
}

fn edit_notes(dispatcher: &mut Dispatcher, track_id: &str, ops: Value) -> Value {
    call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({ "trackId": track_id, "autoMerge": true, "ops": ops }),
    )
}

fn insert_eq(dispatcher: &mut Dispatcher, track_id: &str, device_id: &str) -> Value {
    edit_notes(
        dispatcher,
        track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": {
                "deviceId": device_id,
                "name": "EQ",
                "kind": "InternalEffect",
                "params": [{ "name": "eq_low_gain", "value": 0.0 }]
            }
        }]),
    )
}

fn error_text(resp: &Value) -> String {
    format!("{resp}")
}

#[test]
fn step_hold_semantics_are_in_tool_schema() {
    let mut d = new_dispatcher();
    let listed = call_raw(&mut d, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == "yeban_edit_automation")
        .expect("edit_automation tool");
    let point = &tool["inputSchema"]["properties"]["point"];
    let points = &tool["inputSchema"]["properties"]["points"];
    let all = format!("{point}{points}");
    assert!(
        all.contains("Hold") && all.contains("Step"),
        "curve names present: {all}"
    );
    assert!(
        all.contains("保持起点值到下一节点") && all.contains("在起点立即跳到终点值"),
        "Hold/Step semantics must be explicit in both point and points schemas: {all}"
    );
}

#[test]
fn duplicate_ticks_reject_whole_batch_without_writing() {
    let mut d = new_dispatcher();
    let (track_id, _) = open_created(&mut d, "dup-tick");
    let dup = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [
                { "tick": 0, "value": -3.0 },
                { "tick": 0, "value": -9.0 }
            ]
        }),
    );
    assert_ne!(
        dup["status"], "success",
        "duplicate tick must reject: {dup}"
    );
    let text = error_text(&dup);
    assert!(text.contains("duplicatePointTicksInBatch"), "{text}");
    assert!(
        text.contains("duplicatedTicks")
            && text.contains("firstPointIndex")
            && text.contains("occurrences"),
        "{text}"
    );
    let read = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "ticks": [0] }),
    );
    assert_eq!(read["status"], "success", "{read}");
    assert_eq!(
        read["data"]["read"]["values"][0]["automationValue"],
        Value::Null,
        "atomic reject wrote nothing: {read}"
    );
}

#[test]
fn receipt_read_values_reflect_post_write_state() {
    let mut d = new_dispatcher();
    let (track_id, _) = open_created(&mut d, "read-after");
    let wrote = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "ticks": [0],
            "point": { "tick": 0, "value": -6.0 }
        }),
    );
    assert_eq!(wrote["status"], "success", "{wrote}");
    let reading = &wrote["data"]["read"]["values"][0];
    assert_eq!(
        reading["automationValue"], -6.0,
        "read.values must be post-write: {wrote}"
    );
    assert_eq!(reading["effectiveValue"], -6.0, "{wrote}");
    assert_eq!(reading["source"], "automation", "{wrote}");
}

#[test]
fn device_param_enum_and_integer_validation() {
    let mut d = new_dispatcher();
    let (track_id, _) = open_created(&mut d, "device-validate");
    let inserted = edit_notes(
        &mut d,
        &track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": {
                "deviceId": DEV_A,
                "name": "Synth",
                "kind": "InternalInstrument",
                "params": [
                    { "name": "cutoff", "value": 1200.0 },
                    { "name": "resonance", "value": 0.1 },
                    { "name": "osc1_wave", "value": 5.0 }
                ]
            }
        }]),
    );
    assert_eq!(inserted["status"], "success", "insert synth: {inserted}");
    // integer enum param: 0.5 is inside 0..=8 but not an integer
    let frac = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "osc1_wave",
            "point": { "tick": 0, "value": 0.5 }
        }),
    );
    assert_ne!(
        frac["status"], "success",
        "fractional enum must reject: {frac}"
    );
    assert!(
        error_text(&frac).contains("deviceParamOutOfRange"),
        "{frac}"
    );

    // continuous param still accepts fractional values
    let ok = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "resonance",
            "point": { "tick": 0, "value": 0.5 }
        }),
    );
    assert_eq!(
        ok["status"], "success",
        "continuous fractional value accepted: {ok}"
    );
}

#[test]
fn device_param_lane_discloses_slot_device_replacement_and_refuses_write() {
    let mut d = new_dispatcher();
    let (track_id, _) = open_created(&mut d, "device-drift");
    assert_eq!(insert_eq(&mut d, &track_id, DEV_A)["status"], "success");
    let wrote = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "paramName": "eq_low_gain",
            "point": { "tick": 0, "value": -3.0 }
        }),
    );
    assert_eq!(wrote["status"], "success", "{wrote}");
    // Insert B at slot 1, then move B onto slot 0 (A shifts to slot 1):
    // the lane bound to A must not silently retarget to B.
    let inserted_b = edit_notes(
        &mut d,
        &track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": { "deviceId": DEV_B, "name": "EQ2", "kind": "InternalEffect",
                        "params": [{ "name": "eq_low_gain", "value": 0.0 }] }
        }]),
    );
    assert_eq!(inserted_b["status"], "success", "insert B: {inserted_b}");
    let moved = edit_notes(
        &mut d,
        &track_id,
        json!([{ "kind": "moveDevice", "trackId": track_id, "fromSlot": 1, "toSlot": 0 }]),
    );
    assert_eq!(moved["status"], "success", "move B to slot 0: {moved}");
    // The lane bound to A must follow A to slot 1, and B at slot 0 must not inherit it.
    let read_b = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "ticks": [0]
        }),
    );
    assert_eq!(
        read_b["status"], "success",
        "read B slot0 should succeed: {read_b}"
    );
    assert_eq!(
        read_b["data"]["lane"]["exists"], false,
        "B must not inherit A's lane: {read_b}"
    );
    let read_a = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 1,
            "ticks": [0]
        }),
    );
    assert_eq!(
        read_a["status"], "success",
        "read A slot1 should succeed: {read_a}"
    );
    assert_eq!(
        read_a["data"]["lane"]["exists"], true,
        "A's lane must follow A: {read_a}"
    );
    assert_eq!(
        read_a["data"]["lane"]["points"][0]["value"].as_f64(),
        Some(-3.0),
        "A lane value must follow A: {read_a}"
    );
    let write_a = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 1,
            "paramName": "eq_low_gain",
            "point": { "tick": 480, "value": -6.0 }
        }),
    );
    assert_eq!(
        write_a["status"], "success",
        "write lane on followed A slot1: {write_a}"
    );
}

#[test]
fn device_param_lane_follows_device_when_earlier_slot_removed() {
    let mut d = new_dispatcher();
    let (track_id, _) = open_created(&mut d, "device-remove-drift");
    assert_eq!(insert_eq(&mut d, &track_id, DEV_A)["status"], "success");
    let inserted_b = edit_notes(
        &mut d,
        &track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "device": { "deviceId": DEV_B, "name": "EQ2", "kind": "InternalEffect",
                        "params": [{ "name": "eq_low_gain", "value": 0.0 }] }
        }]),
    );
    assert_eq!(inserted_b["status"], "success", "insert B: {inserted_b}");
    let wrote = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 1,
            "paramName": "eq_low_gain",
            "point": { "tick": 0, "value": 2.5 }
        }),
    );
    assert_eq!(wrote["status"], "success", "{wrote}");
    let removed = edit_notes(
        &mut d,
        &track_id,
        json!([{ "kind": "removeDevice", "trackId": track_id, "deviceId": DEV_A }]),
    );
    assert_eq!(removed["status"], "success", "remove A: {removed}");
    let read_b = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 0,
            "ticks": [0]
        }),
    );
    assert_eq!(
        read_b["status"], "success",
        "read shifted B slot0: {read_b}"
    );
    assert_eq!(
        read_b["data"]["lane"]["exists"], true,
        "B's lane must follow to slot0: {read_b}"
    );
    assert_eq!(
        read_b["data"]["read"]["values"][0]["effectiveValue"].as_f64(),
        Some(2.5),
        "B lane value: {read_b}"
    );
    let inserted_c = edit_notes(
        &mut d,
        &track_id,
        json!([{
            "kind": "insertDevice",
            "trackId": track_id,
            "slotIndex": 1,
            "device": { "deviceId": DEV_A, "name": "EQ3", "kind": "InternalEffect",
                        "params": [{ "name": "eq_low_gain", "value": 0.0 }] }
        }]),
    );
    assert_eq!(
        inserted_c["status"], "success",
        "insert C slot1: {inserted_c}"
    );
    let read_c = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "DeviceParam",
            "slotIndex": 1,
            "ticks": [0]
        }),
    );
    assert_eq!(read_c["status"], "success", "read new C slot1: {read_c}");
    assert_eq!(
        read_c["data"]["lane"]["exists"], false,
        "new device must not inherit lane: {read_c}"
    );
}

#[test]
fn lane_inapplicable_top_level_fields_are_rejected_not_swallowed() {
    let mut d = new_dispatcher();
    let (track_id, _) = open_created(&mut d, "lane-fields");
    let resp = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "slotIndex": 0,
            "paramName": "cutoff",
            "channel": 1,
            "controller": 7,
            "edgeId": DEV_A,
            "macroIndex": 0,
            "point": { "tick": 0, "value": -3.0 }
        }),
    );
    assert_ne!(
        resp["status"], "success",
        "inapplicable fields must reject: {resp}"
    );
    let text = error_text(&resp);
    assert!(text.contains("laneFieldNotApplicable"), "{text}");
    assert!(text.contains("unsupportedFields"), "{text}");
    // removeAutomationPoint path shares LaneTargetSpec::parse
    let first = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "point": { "tick": 0, "value": -3.0 } }),
    );
    assert_eq!(first["status"], "success", "{first}");
    let point_id = first["data"]["written"]["pointId"].as_str().unwrap_or("");
    assert!(!point_id.is_empty(), "{first}");
    let remove = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{
                "kind": "removeAutomationPoint",
                "point": {
                    "lane": "TrackVolume",
                    "slotIndex": 0,
                    "pointId": point_id
                }
            }]
        }),
    );
    assert_ne!(
        remove["status"], "success",
        "removePoint inapplicable field must reject: {remove}"
    );
    assert!(
        error_text(&remove).contains("laneFieldNotApplicable"),
        "{remove}"
    );
}

#[test]
fn send_gain_wrong_track_is_rejected() {
    let mut d = new_dispatcher();
    let opened = call_tool(&mut d, "yeban_open_project", json!({ "sample": "demo" }));
    assert_eq!(opened["status"], "success", "open demo: {opened}");
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id", "routing_graph"], "limit": 100 }),
    );
    let project = &q["data"]["project"];
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    let edges = project["routing_graph"]["edges"].as_array().expect("edges");
    let edge = edges
        .iter()
        .find(|edge| {
            let source = edge["source_node"].as_str().unwrap_or("");
            let target = edge["target_node"].as_str().unwrap_or("");
            !source.is_empty() && source != master_id && target != source
        })
        .expect("demo routing edge from non-master source");
    let edge_id = edge["id"].as_str().expect("edge id");
    let source = edge["source_node"].as_str().expect("source");
    let wrong_track = if source == master_id {
        source
    } else {
        master_id
    };
    let wrong = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": wrong_track,
            "lane": "SendGain",
            "edgeId": edge_id,
            "point": { "tick": 0, "value": -3.0 }
        }),
    );
    assert_ne!(
        wrong["status"], "success",
        "wrong-track SendGain must reject: {wrong}"
    );
    let text = error_text(&wrong);
    assert!(text.contains("sendGainTrackMismatch"), "{text}");
    assert!(text.contains("edgeSourceNode"), "{text}");
}

fn build_single_track_project(
    path: &PathBuf,
    static_volume_db: f32,
    lane: Option<(&str, f32)>,
    cc_lane: Option<(u8, f32)>,
) {
    use yeban_model::project::{
        AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode,
    };
    use yeban_model::{CurveType, EntityId};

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
    let mut project = demo.clone();
    for (id, track) in project.tracks.iter_mut() {
        if *id == master_id || *id == template_id {
            continue;
        }
        track.mute = true;
        track.automation_lanes.clear();
    }

    let track = project
        .tracks
        .get_mut(&template_id)
        .expect("template track");
    track.mute = false;
    track.volume_db = static_volume_db;
    track.sampler = None;
    track.automation_lanes.clear();
    if let Some((lane_name, value)) = lane {
        assert_eq!(lane_name, "TrackVolume");
        let target = AutomationTarget::TrackVolume {
            track_id: template_id,
        };
        let mut points = std::collections::BTreeMap::new();
        for tick in [0_u64, 100_000] {
            let id = EntityId::new();
            points.insert(
                id,
                AutomationPoint {
                    id,
                    tick,
                    value,
                    curve: CurveType::Linear,
                },
            );
        }
        track.automation_lanes.insert(
            target,
            AutomationLane {
                target,
                points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
                domain: None,
                bound_device_id: None,
            },
        );
    }
    if let Some((controller, value)) = cc_lane {
        let target = AutomationTarget::MidiCc {
            track_id: template_id,
            controller,
            channel: None,
        };
        let id = EntityId::new();
        let mut points = std::collections::BTreeMap::new();
        points.insert(
            id,
            AutomationPoint {
                id,
                tick: 0,
                value,
                curve: CurveType::Linear,
            },
        );
        track.automation_lanes.insert(
            target,
            AutomationLane {
                target,
                points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
                domain: None,
                bound_device_id: None,
            },
        );
    }

    let assets: std::collections::BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes =
        yeban_model::container::write_project_container(&project, &[], &assets).expect("container");
    std::fs::write(path, bytes).expect("write project");
}

fn render_peak(dispatcher: &mut Dispatcher, path: &std::path::Path, out: &std::path::Path) -> f64 {
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "open render project: {opened}");
    let rendered = call_tool(
        dispatcher,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 2.0,
            "path": out.display().to_string()
        }),
    );
    assert_eq!(rendered["status"], "success", "render failed: {rendered}");
    let peak = rendered["data"]["peak"]["before"]
        .as_f64()
        .unwrap_or_else(|| panic!("no peak in render response: {rendered}"));
    let _ = call_tool(dispatcher, "yeban_close_project", json!({}));
    peak
}

#[test]
fn trackvolume_automation_is_not_shadowed_by_static_volume_in_offline_render() {
    let mut d = new_dispatcher();
    let dir = scratch_path("trackvolume").parent().unwrap().to_path_buf();
    let p_ref0 = dir.join("ref0.yeban");
    let p_ref6 = dir.join("ref6.yeban");
    let p_lane0_static6 = dir.join("lane0-static6.yeban");
    let p_lane6_static0 = dir.join("lane6-static0.yeban");
    build_single_track_project(&p_ref0, 0.0, Some(("TrackVolume", 0.0)), None);
    build_single_track_project(&p_ref6, -6.0, Some(("TrackVolume", -6.0)), None);
    build_single_track_project(&p_lane0_static6, -6.0, Some(("TrackVolume", 0.0)), None);
    build_single_track_project(&p_lane6_static0, 0.0, Some(("TrackVolume", -6.0)), None);
    let peak_ref0 = render_peak(&mut d, &p_ref0, &dir.join("ref0.wav"));
    let peak_ref6 = render_peak(&mut d, &p_ref6, &dir.join("ref6.wav"));
    let peak_lane0_static6 = render_peak(&mut d, &p_lane0_static6, &dir.join("a.wav"));
    let peak_lane6_static0 = render_peak(&mut d, &p_lane6_static0, &dir.join("b.wav"));
    eprintln!(
        "peaks: ref0={peak_ref0} ref6={peak_ref6} lane0+static6={peak_lane0_static6} lane6+static0={peak_lane6_static0}"
    );
    assert!(
        peak_ref0 > 1e-6 && peak_ref6 > 1e-6,
        "reference peaks silent"
    );
    assert!(
        (peak_lane0_static6 - peak_ref0).abs() / peak_ref0 < 0.02,
        "TrackVolume automation 0 dB must override static -6 dB: lane={peak_lane0_static6} ref0={peak_ref0}"
    );
    assert!(
        (peak_lane6_static0 - peak_ref6).abs() / peak_ref6 < 0.02,
        "TrackVolume automation -6 dB must override static 0 dB: lane={peak_lane6_static0} ref6={peak_ref6}"
    );
}

#[test]
fn trackvolume_static_setparam_after_lane_keeps_offline_render_identical() {
    let mut d = new_dispatcher();
    let dir = scratch_path("trackvolume_setparam")
        .parent()
        .unwrap()
        .to_path_buf();
    let path = dir.join("static_setparam.yeban");
    build_single_track_project(&path, -12.0, None, None);
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &q["data"]["project"];
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    let track_id = project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("track");
    let write = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [
                {"tick": 0, "value": -6.0},
                {"tick": 1920, "value": -24.0},
                {"tick": 3840, "value": -6.0}
            ]
        }),
    );
    assert_eq!(write["status"], "success", "lane write: {write}");
    let wav_a = dir.join("before_static.yeban.wav");
    let rendered_a = call_tool(
        &mut d,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 2.0,
            "path": wav_a.display().to_string()
        }),
    );
    assert_eq!(rendered_a["status"], "success", "render a: {rendered_a}");
    let bytes_a = std::fs::read(&wav_a).expect("wav a");
    let edited = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{"kind": "setTrackVolume", "volumeDb": 0.0}]
        }),
    );
    assert_eq!(edited["status"], "success", "static volume edit: {edited}");
    let warnings = edited["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == "parameterShadowedByAutomation"),
        "warning must disclose static shadowed: {edited}"
    );
    let wav_b = dir.join("after_static.yeban.wav");
    let rendered_b = call_tool(
        &mut d,
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 2.0,
            "path": wav_b.display().to_string()
        }),
    );
    assert_eq!(rendered_b["status"], "success", "render b: {rendered_b}");
    let bytes_b = std::fs::read(&wav_b).expect("wav b");
    if bytes_a != bytes_b {
        eprintln!(
            "static volume changed offline render despite shadow warning: lenA={} lenB={} peakA={} peakB={}",
            bytes_a.len(),
            bytes_b.len(),
            rendered_a["data"]["peak"]["before"],
            rendered_b["data"]["peak"]["before"]
        );
    }
    assert_eq!(
        bytes_a, bytes_b,
        "TrackVolume automation must shadow static volume; offline render must be byte-identical"
    );
    let _ = call_tool(&mut d, "yeban_close_project", json!({}));
}

#[test]
fn midicc_lane_on_non_sfz_track_discloses_inert_not_applied() {
    let mut d = new_dispatcher();
    let dir = scratch_path("midicc").parent().unwrap().to_path_buf();
    let path = dir.join("midicc.yeban");
    // 内置 PolySynth 现原生消费 CC1/11/64/71/74；用未支持的 CC99 守护 inert 披露契约。
    build_single_track_project(&path, 0.0, None, Some((99, 64.0)));
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let project = &q["data"]["project"];
    let master_id = project["master_bus_track_id"].as_str().unwrap_or("");
    let track_id = project["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("track");
    let write = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "MidiCc",
            "controller": 99,
            "ticks": [0]
        }),
    );
    assert_eq!(
        write["status"], "success",
        "read should succeed with loud disclosure: {write}"
    );
    assert_eq!(
        write["data"]["appliedInOfflineRender"], false,
        "MidiCc on non-SFZ track must not claim applied: {write}"
    );
    let warnings = write["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == "automationLanesNotApplied" && w["reason"] == "midiCcInert"),
        "midiCcInert warning missing: {write}"
    );
    let _ = call_tool(&mut d, "yeban_close_project", json!({}));
    let rendered = {
        let opened = call_tool(
            &mut d,
            "yeban_open_project",
            json!({ "path": path.display().to_string() }),
        );
        assert_eq!(opened["status"], "success", "{opened}");
        call_tool(
            &mut d,
            "yeban_render_master",
            json!({
                "format": "wav",
                "durationSeconds": 0.5,
                "path": dir.join("midicc.wav").display().to_string()
            }),
        )
    };
    assert_eq!(rendered["status"], "success", "render: {rendered}");
    let automation = &rendered["data"]["automation"];
    eprintln!("midicc render automation: {automation}");
    let unsupported = automation["unsupportedLanes"].as_u64().unwrap_or(0);
    let applied = automation["appliedLanes"].as_u64().unwrap_or(0);
    assert!(
        unsupported >= 1,
        "unsupportedLanes must include midiCcInert: {automation}"
    );
    assert_eq!(applied, 0, "MidiCc lane must not be applied: {automation}");
}
