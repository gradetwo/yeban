//! 模态乐器（`ModalVoice`）在 MCP 面上**可建、可调、无假警告**。
//!
//! 建：`insertDevice` 带 `modal_model`；调：`setParam` 的
//! `lane:"DeviceParam"` + `paramName:"modal_damping"`。判据只读模型层落盘值，
//! 音频是否发声由 `yeban-engine` 的 `four_modal_models_are_audible_and_distinct`
//! 与实时/离线同声判据钉住。

use std::path::PathBuf;
use std::str::FromStr as _;

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::builtin_instrument::{BUILTIN_MODAL_NAME, BUILTIN_MODAL_PARAMS};
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, YebanProjectV1};

/// `filled_project` 的 bass 轨（无设备、无采样器）。
const BASS: &str = "01J8ZQ00000000000000000003";

fn dispatcher_with_project(project: YebanProjectV1) -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(unique_path("modal"), project, false)
        .expect("注入规范工程");
    dispatcher
}

fn unique_path(tag: &str) -> PathBuf {
    std::env::temp_dir()
        .join(format!(
            "yeban-mcp-modal-{}-{tag}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ))
        .join("demo.yeban")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let auth = format!("Bearer {}", dispatcher.expected_token().expose());
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    assert_eq!(outcome.error_code(), None, "`{name}` JSON-RPC 层错误");
    outcome.response.expect("响应").result.expect("result")
}

#[test]
fn modal_device_can_be_inserted_and_tuned_by_name() {
    let mut dispatcher = dispatcher_with_project(filled_project());
    let bass = EntityId::from_str(BASS).expect("bass id");
    let slot = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .get(&bass)
        .expect("bass 轨")
        .devices
        .len();

    let params: Vec<Value> = BUILTIN_MODAL_PARAMS
        .iter()
        .map(|(name, value, unit)| {
            json!({
                "name": name,
                "value": value,
                "unit": unit,
            })
        })
        .collect();
    let inserted = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": BASS,
            "autoMerge": true,
            "ops": [{
                "kind": "insertDevice",
                "trackId": BASS,
                "slotIndex": slot,
                "device": {
                    "deviceId": EntityId::new().to_canonical_string(),
                    "name": BUILTIN_MODAL_NAME,
                    "kind": "InternalInstrument",
                    "bypassed": false,
                    "latencySamples": 0,
                    "params": params,
                },
            }],
        }),
    );
    assert_eq!(inserted["status"], "success", "{inserted}");
    if let Some(warnings) = inserted["data"]["warnings"].as_array() {
        assert!(
            !warnings
                .iter()
                .any(|warning| warning["code"] == "unrecognisedInstrumentParam"),
            "模态参数不许被当成未知乐器参数: {warnings:?}"
        );
    }

    let before = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .get(&bass)
        .expect("bass 轨")
        .devices
        .get(slot)
        .expect("刚插入的设备");
    assert_eq!(before.name, BUILTIN_MODAL_NAME);
    let old = before
        .params
        .iter()
        .find(|param| param.name == "modal_damping")
        .expect("modal_damping")
        .value;

    let tuned = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": BASS,
            "autoMerge": true,
            "ops": [{
                "kind": "setParam",
                "trackId": BASS,
                "lane": "DeviceParam",
                "slotIndex": slot,
                "paramName": "modal_damping",
                "value": 0.02,
            }],
        }),
    );
    assert_eq!(tuned["status"], "success", "{tuned}");
    let after = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .get(&bass)
        .expect("bass 轨")
        .devices
        .get(slot)
        .expect("设备仍在")
        .params
        .iter()
        .find(|param| param.name == "modal_damping")
        .expect("modal_damping")
        .value;
    assert!(
        (after - 0.02).abs() < 1e-6,
        "调参必须落盘: {old} -> {after}"
    );
}

/// WAV 的 `data` 块字节（找不到返回空）——只用于判"有信号 / 无信号"。
fn wav_data(bytes: &[u8]) -> &[u8] {
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]])
            as usize;
        if id == b"data" {
            return &bytes[at + 8..(at + 8 + len).min(bytes.len())];
        }
        at += 8 + len;
    }
    &[]
}

#[test]
fn new_modal_instrument_track_plays_and_exports() {
    let mut dispatcher = dispatcher_with_project(filled_project());
    let lead = EntityId::from_str("01J8ZQ00000000000000000002").expect("lead id");
    let lead_clip = EntityId::from_str("01J8ZQ00000000000000000010").expect("lead clip id");
    let modal_track = EntityId::new();

    let params: Vec<Value> = BUILTIN_MODAL_PARAMS
        .iter()
        .map(|(name, value, unit)| json!({"name": name, "value": value, "unit": unit}))
        .collect();
    let built = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": lead,
            "clipId": lead_clip.to_canonical_string(),
            "autoMerge": true,
            "ops": [
                {"kind": "addTrack", "trackId": modal_track.to_canonical_string(),
                 "name": "Modal Lead", "trackKind": "Midi"},
                {"kind": "duplicateClip",
                 "trackId": modal_track.to_canonical_string(), "startTick": 0},
                {"kind": "insertDevice", "trackId": modal_track.to_canonical_string(),
                 "device": {
                    "deviceId": EntityId::new().to_canonical_string(),
                    "name": BUILTIN_MODAL_NAME, "kind": "InternalInstrument",
                    "bypassed": false, "latencySamples": 0, "params": params,
                 }},
            ],
        }),
    );
    assert_eq!(built["status"], "success", "{built}");

    let export = |dispatcher: &mut Dispatcher, tag: &str| -> Vec<u8> {
        let dir = std::env::temp_dir().join(format!(
            "yeban-modal-export-{}-{tag}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        let data = call_tool(
            dispatcher,
            "yeban_export_stems",
            json!({"outDir": dir.to_string_lossy(), "trackIds": [modal_track.to_canonical_string()]}),
        );
        assert_eq!(data["status"], "success", "{data}");
        let stems = data["data"]["stems"].as_array().expect("stems 数组");
        assert_eq!(stems.len(), 1, "只导新建的模态轨: {stems:?}");
        let path = stems[0]["path"].as_str().expect("path");
        std::fs::read(path).expect("读导出 WAV")
    };

    let soft = export(&mut dispatcher, "soft");
    assert!(
        wav_data(&soft).iter().any(|byte| *byte != 0),
        "新建模态轨必须真的出声（导出 WAV 的 data 块全零 ⇒ 没演奏）"
    );

    let tuned = call_tool(
        &mut dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": modal_track.to_canonical_string(),
            "autoMerge": true,
            "ops": [{"kind": "setParam", "lane": "DeviceParam",
                     "slotIndex": 0, "paramName": "modal_damping", "value": 0.05}],
        }),
    );
    assert_eq!(tuned["status"], "success", "{tuned}");
    let damped = export(&mut dispatcher, "damped");
    assert_ne!(soft, damped, "调 modal_damping 后导出的波形必须真的变");
}

/// `insertDevice.device.params.items` 必须把 13 个模态旋钮广播给外部 Agent；
/// 只靠 `yeban_edit_notes` 的长 description 抄名字不算"可建"。
#[test]
fn insert_device_schema_advertises_modal_params() {
    let schema = yeban_mcp::op_schema::ops_items().to_string();
    assert!(schema.contains("insertDevice"), "ops schema 必须含插入设备");
    for (name, _, _) in BUILTIN_MODAL_PARAMS {
        assert!(
            schema.contains(&format!("\"{name}\"")),
            "device.params.items 缺 `{name}` 分支"
        );
    }
    assert!(
        schema.contains("模态模型"),
        "模态识别键必须有可读的模型说明"
    );
}
