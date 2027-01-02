//! 回归判据（T-FIX-2021444 / ISS-MYCVAYAS-4892C3）：
//! `highGainHeadroomRisk` 警告 message 必须按会话 locale 本地化
//! （此前九语固定英文、硬编码一位小数，并拼出字面 `autoMax None dB`）。
//! 覆盖 zh-CN 与 de-DE（逗号小数）两形态，且 autoMax 缺失时
//! message 不得含 `None`，结构化 `automationVolumeMaxDb` 为 null。

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Locale;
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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/high-gain-i18n-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 在给定 locale 下以 setParam TrackVolume=24 触发警告，返回警告对象。
fn high_gain_warning(locale: Locale, tag: &str) -> Value {
    let dir = scratch_dir(tag);
    let path = dir.join("gain.yeban");
    let mut domain = Domain::new();
    domain.set_locale(locale);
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
                "value": 24.0
            }]
        }),
    );
    let warning = edited["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .find(|w| w["code"] == json!("highGainHeadroomRisk"))
        .unwrap_or_else(|| panic!("expected highGainHeadroomRisk warning: {edited}"))
        .clone();
    let _ = run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = std::fs::remove_dir_all(&dir);
    warning
}

#[test]
fn high_gain_message_localized_zh_and_de_without_none_db() {
    let zh = high_gain_warning(Locale::ZhCn, "zh");
    let zh_msg = zh["message"].as_str().expect("zh message");
    assert!(zh_msg.contains("累计正增益"), "{zh_msg}");
    assert!(zh_msg.contains("+24.0 dB"), "{zh_msg}");
    assert!(zh_msg.contains("无自动化音量最大值"), "{zh_msg}");
    assert!(!zh_msg.contains("None"), "{zh_msg}");
    assert_eq!(zh["automationVolumeMaxDb"], Value::Null, "{zh}");

    let de = high_gain_warning(Locale::DeDe, "de");
    let de_msg = de["message"].as_str().expect("de message");
    assert!(
        de_msg.contains("kumulative positive Verstärkung"),
        "{de_msg}"
    );
    // de-DE 数值按 locale 格式：逗号小数点。
    assert!(de_msg.contains("+24,0 dB"), "{de_msg}");
    assert!(
        de_msg.contains("kein Automations-Lautstärkemaximum"),
        "{de_msg}"
    );
    assert!(!de_msg.contains("None"), "{de_msg}");
    assert_eq!(de["automationVolumeMaxDb"], Value::Null, "{de}");

    assert_ne!(zh_msg, de_msg);
}
