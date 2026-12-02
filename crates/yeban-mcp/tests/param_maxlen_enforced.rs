//! T-FIX-2003068：20 个自由文本 / 路径参数长度上界的**行为判据**。
//!
//! 每个判据证明同一件事（R142 精神："契约说有界就必须真的判"）：
//!
//! 1. **正常长度通过**：恰好 `max_len` 个 Unicode 码点的实参被 `validate_arguments`
//!    接受（闸门含端点，不误伤合法输入）；
//! 2. **超长被拒**：`max_len + 1` 个码点返回 [`ToolCallError::ParamLengthOutOfRange`]，
//!    且 `name` 点名该参数、`max` 等于声明的上界（错误能用于纠正）。
//!
//! 红→绿：在修复前基线（这些参数是裸 `param`、`max_len: None`）上，超长实参会被
//! 静默接受 ⇒ 本文件的"超长被拒"断言红；修复后绿。
//!
//! 每条判据函数名与 `param_bounds_guard.rs` 的 `ENFORCED_BOUNDS` 注册表一一对应，
//! 由 `the_registered_criteria_really_exist_in_the_sources` 机械核对。

use serde_json::{Map, Value};
use yeban_mcp::samples::call_sample;
use yeban_mcp::tools::{TOOLS, ToolCallError};

/// 找到第一个声明了 `param` 且带 `max_len` 的工具规格。
fn spec_for(param: &str) -> &'static yeban_mcp::tools::ToolSpec {
    TOOLS
        .iter()
        .find(|spec| {
            spec.all_params()
                .iter()
                .any(|p| p.name == param && p.max_len.is_some())
        })
        .unwrap_or_else(|| panic!("没有工具声明带 max_len 的 `{param}`"))
}

/// 参数化断言：正常长度通过、超长（max+1 码点）被拒且点名参数与上界。
fn assert_max_len_enforced(param: &str, max: usize) {
    let spec = spec_for(param);
    let declared = spec
        .all_params()
        .into_iter()
        .find(|p| p.name == param)
        .expect("param 必须在 spec 里");
    assert_eq!(
        declared.max_len,
        Some(max),
        "`{param}` 的声明上界与判据表不一致"
    );

    // 用该工具的合法实参做底，避免必填参数缺失引入其它错误。
    let sample = call_sample(spec);
    let mut args: Map<String, Value> = sample["arguments"]
        .as_object()
        .expect("call_sample 必有 arguments 对象")
        .clone();

    // ① 恰好 max 个码点：必须被接受（端点含在界内）。
    let at_bound = "界".repeat(max);
    assert_eq!(at_bound.chars().count(), max, "夹具：多字节按码点计");
    args.insert(param.to_owned(), Value::String(at_bound));
    assert!(
        spec.validate_arguments(&args).is_ok(),
        "`{param}` 恰好 {max} 码点必须被接受，实际被拒"
    );

    // ② max+1 个码点：必须被拒，且点名参数与上界。
    let over = "界".repeat(max + 1);
    args.insert(param.to_owned(), Value::String(over));
    match spec.validate_arguments(&args) {
        Err(ToolCallError::ParamLengthOutOfRange {
            name, max: seen, ..
        }) => {
            assert_eq!(name, param, "错误必须点名 `{param}`");
            assert_eq!(seen, Some(max), "错误必须点名上界 {max}");
        }
        other => panic!("`{param}` 超长必须返回 ParamLengthOutOfRange，实际：{other:?}"),
    }
}

#[test]
fn a_too_long_title_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("title", 200);
}

#[test]
fn a_too_long_clip_name_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("clipName", 200);
}

/// ⭐ T-FIX-563：按名寻址的轨名与片段名同一个上界（超长在参数层就拒，不进领域层）。
#[test]
fn a_too_long_track_name_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("trackName", 200);
}

#[test]
fn a_too_long_commit_message_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("commitMessage", 2000);
}

#[test]
fn a_too_long_merge_commit_message_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("mergeCommitMessage", 2000);
}

#[test]
fn a_too_long_section_name_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("sectionName", 200);
}

#[test]
fn a_too_long_reason_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("reason", 1000);
}

#[test]
fn a_too_long_part_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("part", 200);
}

#[test]
fn a_too_long_instrument_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("instrument", 200);
}

#[test]
fn a_too_long_scale_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("scale", 200);
}

#[test]
fn a_too_long_style_preset_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("stylePreset", 200);
}

#[test]
fn a_too_long_param_name_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("paramName", 200);
}

#[test]
fn a_too_long_port_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("port", 200);
}

#[test]
fn a_too_long_session_id_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("sessionId", 200);
}

#[test]
fn a_too_long_path_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("path", 1024);
}

#[test]
fn a_too_long_out_dir_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("outDir", 1024);
}

#[test]
fn a_too_long_directory_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("directory", 1024);
}

#[test]
fn a_too_long_plugin_path_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("pluginPath", 1024);
}

#[test]
fn a_too_long_wav_path_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("wavPath", 1024);
}

#[test]
fn a_too_long_out_path_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("outPath", 1024);
}

#[test]
fn a_too_long_plugin_id_is_rejected_at_the_parameter_layer() {
    assert_max_len_enforced("pluginId", 256);
}
