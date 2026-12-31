//! T-FIX-2020897 回归：`setProjectConfig exportEnd.fixedDuration` 的
//! `endDurationSeconds` 不得只校验 > 0——不足 1 帧（1e-9 / 1e-5）与超过单次
//! 渲染帧数上限（1e308）必须在写入时响亮拒绝且不改工程，与 render 的
//! `durationSeconds` 同口径，不再持久化后由 render 静默取整为 1 帧。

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

fn run_tool_err_debug(domain: &mut Domain, name: &str, args: Value) -> String {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let err = domain::plan(domain, &call).expect_err("expected plan to fail");
    format!("{err:?}")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/t2020897-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn export_end_fixed_duration_rejects_sub_frame_and_over_cap_seconds() {
    let dir = scratch_dir("export-end-duration");
    let proj_path = dir.join("cfg.yeban");

    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj_path.to_string_lossy(), "create": true }),
    );

    // 不足 1 帧与远超单次上限的值：写入时拒绝，错误带 stateChanged=false。
    for seconds in [1e-9, 1e-5, 1e308] {
        let err = run_tool_err_debug(
            &mut domain,
            "yeban_export_diagnostics",
            json!({
                "setProjectConfig": {
                    "exportEnd": { "endMode": "fixedDuration", "endDurationSeconds": seconds }
                }
            }),
        );
        assert!(err.contains("InvalidParameterRange"), "{seconds}: {err}");
        assert!(err.contains("endDurationSeconds"), "{seconds}: {err}");
        assert!(err.contains("stateChanged"), "{seconds}: {err}");
    }

    // 三次拒绝都没有把极小/极大值持久化进工程。
    let queried = run_tool(&mut domain, "yeban_query_project", json!({}));
    assert!(
        queried["projectConfig"]["exportEnd"].is_null(),
        "rejected writes must not persist exportEnd: {}",
        queried["projectConfig"]
    );

    // 同一极小值走 durationSeconds 直接调用同样被拒绝（口径一致）。
    let err = run_tool_err_debug(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": dir.join("tiny.wav").to_string_lossy(),
            "format": "wav",
            "durationSeconds": 1e-5
        }),
    );
    assert!(err.contains("durationSeconds"), "{err}");

    // 合法时长仍可写入。
    let receipt = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({
            "setProjectConfig": {
                "exportEnd": { "endMode": "fixedDuration", "endDurationSeconds": 1.5 }
            }
        }),
    );
    assert_eq!(receipt["exportEnd"]["endMode"], "fixedDuration");
    assert_eq!(receipt["exportEnd"]["endDurationSeconds"], 1.5);
}
