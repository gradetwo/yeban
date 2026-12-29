//! 回归判据：`yeban_audition_proposal` 渲染全静音时必须响亮说明，不能只回
//! `audible:false`（黑盒 P0-5：纯换音源/效果器的提案试听静音且无告警）。

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/audition-silent-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn silent_audition_reports_audition_silent_warning_and_note() {
    let dir = scratch_dir("silent");
    let proj_path = dir.join("silent.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true,
                "seed": { "trackCount": 1, "notes": [] } }),
    );
    let project = domain.active_project().expect("active project");
    let master_id = project.master_bus_track_id.to_string();
    let track_id = project
        .tracks
        .keys()
        .find(|id| id.to_string() != master_id)
        .expect("普通轨")
        .to_string();

    // 一条无音符的普通轨只套 EQ/压缩链预设 ⇒ 提案不引入发声源，渲染必然
    // 全静音。原 setup 把 track-scope 预设套在 Master 上，cf52bcd75 起产品
    // 响亮拒绝（presetTrackScopeUnsupportedOnMaster：整轨快照会覆盖主总线
    // 混音状态），故改套普通轨，断言不变。
    let _ = run_tool(
        &mut domain,
        "yeban_apply_preset",
        json!({
            "trackId": track_id,
            "presetId": "sys:internal:bus-drum-glue",
            "categories": ["strip"]
        }),
    );
    let listed = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    let proposal_id = listed["proposals"][0]["proposalId"]
        .as_str()
        .expect("未合并提案 id")
        .to_owned();
    let audition = run_tool(
        &mut domain,
        "yeban_audition_proposal",
        json!({ "proposalId": proposal_id, "seconds": 1.0 }),
    );
    assert_eq!(audition["audible"], json!(false), "{audition:?}");
    let warnings = audition["warnings"].as_array().expect("warnings 数组");
    assert!(
        warnings
            .iter()
            .any(|warning| warning["code"] == json!("auditionSilent")),
        "全静音试听必须给出 auditionSilent 告警: {warnings:?}"
    );
    assert!(
        audition["note"]
            .as_str()
            .is_some_and(|note| note.contains("全静音")),
        "note 必须响亮说明试听全静音: {:?}",
        audition["note"]
    );
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
