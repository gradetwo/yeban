//! T-FIX-2003537：常用创作任务（建轨 / 写音符 / 设参数 / 导出）的失败必须
//! 带可执行的定位字段、合法值域或下一步动作。这里只钉错误信封，不跑渲染。

use serde_json::{Value, json};
use yeban_mcp::domain::Domain;
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::notes;
use yeban_mcp::domain::render;
use yeban_mcp::domain::stems;
use yeban_mcp::recovery;
use yeban_mcp::tools::{ErrorCode, ToolCall};

fn data(fault: &Fault) -> Value {
    let response = fault
        .to_tool_response()
        .expect("这些用例都是领域失败，不应是实现级错误");
    response["error"]["data"].clone()
}

fn message(fault: &Fault) -> String {
    fault
        .to_tool_response()
        .expect("领域失败")
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn add_track_missing_kind_names_the_legal_track_kinds() {
    let err = notes::parse_ops(&json!([{
        "kind": "addTrack",
        "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
        "name": "Guitar"
    }]))
    .expect_err("缺 trackKind 必须拒绝");
    assert_eq!(err.domain_code(), Some(ErrorCode::InvalidParameterRange));
    let data = data(&err);
    assert_eq!(data["reason"], "missingTrackKind");
    assert_eq!(data["field"], "trackKind");
    let allowed = data["allowed"].as_array().expect("allowed 必须是数组");
    for kind in ["Midi", "Audio", "AuxReturn", "Master"] {
        assert!(
            allowed.iter().any(|item| item == kind),
            "{kind} 必须在 allowed 里"
        );
        assert!(message(&err).contains(kind), "message 必须点名 {kind}");
    }
    assert!(data["hint"].as_str().unwrap().contains("trackKind"));
}

#[test]
fn add_note_missing_pitch_states_the_midi_range() {
    let err = notes::parse_ops(&json!([{
        "kind": "add",
        "note": {"startTick": 0, "durationTicks": 480}
    }]))
    .expect_err("缺 pitch 必须拒绝");
    let data = data(&err);
    assert_eq!(data["reason"], "missingField");
    assert_eq!(data["field"], "pitch");
    assert_eq!(data["min"], 0);
    assert_eq!(data["max"], 127);
    assert!(message(&err).contains("0..=127"));
}

#[test]
fn add_note_missing_duration_states_the_positive_tick_floor() {
    let err = notes::parse_ops(&json!([{
        "kind": "add",
        "note": {"startTick": 0, "pitch": 60}
    }]))
    .expect_err("缺 durationTicks 必须拒绝");
    let data = data(&err);
    assert_eq!(data["reason"], "missingNoteDuration");
    assert_eq!(data["field"], "durationTicks");
    assert_eq!(data["min"], 1);
    assert!(message(&err).contains("≥1 tick"));
}

#[test]
fn set_param_missing_lane_names_the_legal_static_targets() {
    let err = notes::parse_ops(&json!([{
        "kind": "setParam",
        "value": -6.0
    }]))
    .expect_err("缺 lane 必须拒绝");
    let data = data(&err);
    assert_eq!(data["reason"], "missingField");
    assert_eq!(data["field"], "lane");
    let allowed = data["allowed"].as_array().expect("allowed 必须是数组");
    for lane in ["TrackVolume", "TrackPan", "DeviceParam"] {
        assert!(
            allowed.iter().any(|item| item == lane),
            "{lane} 必须在 allowed 里"
        );
        assert!(message(&err).contains(lane), "message 必须点名 {lane}");
    }
}

#[test]
fn export_stems_missing_out_dir_says_what_to_supply() {
    let err = stems::validate(&serde_json::Map::new()).expect_err("缺 outDir 必须拒绝");
    let data = data(&err);
    assert_eq!(data["reason"], "missingOutDir");
    assert_eq!(data["field"], "outDir");
    assert!(
        data["expected"]
            .as_str()
            .unwrap()
            .contains("directory path")
    );
    assert!(data["hint"].as_str().unwrap().contains("outDir"));
}

#[test]
fn export_stems_file_as_out_dir_names_the_conflict_and_fix() {
    let dir = std::env::temp_dir();
    let path = dir.join(format!(
        "yeban-t2003537-not-a-dir-{}.tmp",
        std::process::id()
    ));
    std::fs::write(&path, b"x").expect("写临时文件");
    let err = stems::validate(
        json!({"outDir": path.display().to_string()})
            .as_object()
            .unwrap(),
    )
    .expect_err("文件当 outDir 必须拒绝");
    let data = data(&err);
    assert_eq!(data["reason"], "notADirectory");
    assert_eq!(data["field"], "outDir");
    assert!(
        data["expected"]
            .as_str()
            .unwrap()
            .contains("directory path")
    );
    assert!(data["hint"].as_str().unwrap().contains("目录"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn render_master_bad_format_lists_the_five_formats() {
    // T-FIX-2005108：`mp3` / `ogg` 已是合法格式 ⇒ 用真正不支持的 `flac` 触发拒绝。
    let err = render::validate(
        json!({"format": "flac", "sampleRate": 48_000})
            .as_object()
            .unwrap(),
    )
    .expect_err("flac 不在支持格式里");
    let data = data(&err);
    assert_eq!(data["reason"], "unsupportedRenderFormat");
    assert_eq!(data["field"], "format");
    let formats = data["supportedFormats"]
        .as_array()
        .expect("supportedFormats");
    assert_eq!(formats.len(), 5, "合法格式是五种: {formats:?}");
    for format in ["wav", "rf64", "bw64", "mp3", "ogg"] {
        assert!(
            formats.iter().any(|item| item == format),
            "{format} 必须在清单里"
        );
        assert!(message(&err).contains(format), "message 必须点名 {format}");
    }
}

#[test]
fn render_master_missing_format_is_named_as_required() {
    let err = render::validate(json!({"sampleRate": 48_000}).as_object().unwrap())
        .expect_err("缺 format 必须拒绝");
    let data = data(&err);
    assert_eq!(data["reason"], "missingRenderFormat");
    assert_eq!(data["field"], "format");
    assert!(message(&err).contains("缺少 `format`"));
}

#[test]
fn add_track_error_next_step_carries_the_hint() {
    let arguments = json!({
        "ops": [{
            "kind": "addTrack",
            "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "name": "Guitar"
        }]
    });
    let call = ToolCall::from_params(Some(&json!({
        "name": "yeban_edit_notes",
        "arguments": arguments
    })))
    .expect("调用形状合法，错误发生在 ops 解析里");
    let fault = notes::parse_ops(&json!([{
        "kind": "addTrack",
        "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
        "name": "Guitar"
    }]))
    .expect_err("缺 trackKind 必须拒绝");
    let value = recovery::enrich_tool_value(
        fault.to_tool_response().expect("领域失败"),
        &call,
        &Domain::new(),
    );
    let action = value["error"]["data"]["nextStep"]["action"]
        .as_str()
        .expect("nextStep.action 必须是字符串");
    assert!(
        action.contains("trackKind"),
        "nextStep 必须指向 trackKind: {action}"
    );
}
