//! `yeban_propose_section` 的**契约适配层** [MCP-TOOL-005]。

use serde_json::Value;

use yeban_model::{Op, YebanProjectV1};

use super::error::{Fault, from_model};
use super::section_build::{BuildCode, BuildFault};
use crate::tools::ErrorCode;

pub use super::section_build::{
    MAX_BARS, MAX_PARTS, NOTE_NAMES, NOTE_PITCH_CLASSES, PlanOptions, Scale, SectionPlan,
    available_presets, detect_cycle, mode_names, parse_scale, preset_parts, ticks_per_bar,
    unwired_for_section_op_kinds,
};

/// [`BuildCode`] → 契约错误码（`ADR-0001` D25 的 20 值联集，**不发明新码**）。
#[must_use]
pub const fn error_code(code: BuildCode) -> ErrorCode {
    match code {
        BuildCode::StyleNotFound => ErrorCode::StyleNotFound,
        BuildCode::CycleDetected => ErrorCode::CycleDetected,
        BuildCode::OutOfRange => ErrorCode::OutOfRange,
        BuildCode::InvalidParameterRange => ErrorCode::InvalidParameterRange,
        BuildCode::Conflict => ErrorCode::Conflict,
        BuildCode::ClipNotFound => ErrorCode::ClipNotFound,
        BuildCode::TrackNotFound => ErrorCode::TrackNotFound,
    }
}

/// 规划一个章节骨架（真实生成逻辑见 [`super::section_build::plan`]）。
pub fn plan(
    project: &YebanProjectV1,
    section_name: &str,
    style_preset: &str,
    bars: u64,
    scale: Option<&str>,
) -> Result<SectionPlan, Fault> {
    plan_with_options(
        project,
        section_name,
        style_preset,
        bars,
        scale,
        PlanOptions::default(),
    )
}

/// 规划一个章节骨架（带 [`PlanOptions`]，`ADR-0016` / `ADR-0017`）。
pub fn plan_with_options(
    project: &YebanProjectV1,
    section_name: &str,
    style_preset: &str,
    bars: u64,
    scale: Option<&str>,
    options: PlanOptions<'_>,
) -> Result<SectionPlan, Fault> {
    super::section_build::plan_with_options(
        project,
        section_name,
        style_preset,
        bars,
        scale,
        options,
    )
    .map_err(|fault| match fault {
        BuildFault::Domain {
            code,
            message,
            data,
        } => Fault::domain_with_data(error_code(code), message, data),
        BuildFault::Model { context, error } => from_model(context, &error),
    })
}

/// 一组 `Op` 的 JSON 列表（`dryRun` 预览与提交记录共用同一份形状）。
#[must_use]
pub fn ops_to_value(ops: &[Op]) -> Value {
    Value::Array(
        ops.iter()
            .map(|op| serde_json::to_value(op).unwrap_or(Value::Null))
            .collect(),
    )
}
