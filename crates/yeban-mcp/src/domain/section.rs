//! `yeban_propose_section` 的**契约适配层** [MCP-TOOL-005]。
//!
//! ## 这一层只做两件事
//!
//! 1. 把 [`super::section_build`] 的领域失败（[`BuildFault`]）映射成契约失败（[`Fault`]）；
//! 2. 把 `Op` 序列化成 `dryRun` 预览与提交记录共用的 JSON 形状。
//!
//! 生成逻辑本身住在 [`super::section_build`]（**零重依赖**：只用 `yeban-model` + `serde_json`），
//! 因为 `yeban-mcp` 传递性地依赖 `yeban-render` / `yeban-decode`，本机编不动整个 crate；
//! 抽出去之后那部分能在本机用裸 `rustc --edition 2024 --test` **真的**跑
//! （脚手架 `crates/yeban-mcp/verify/section_pure.rs`，与 `ADR-0001` D28 第 1 条同一手法）。
//!
//! ## 曾经写在这里的两条**过期假设**（已删，`ADR-0001` D43）
//!
//! 本模块头曾经断言"`Op` 全集没有 `AddClip`/`AddRoutingNode`，因此配器骨架里没有片段、
//! 声部连接无法表达"，并在响应里上报
//! `unwired = ["clipPoolEntries","routingEdges"]`。这两句话在
//! `ADR-0001` **D27**（= `HD-12`，2026-10-04 追认，`Op` 23 → 27）之后**已经不成立**：
//! 四个变体都在 `crates/yeban-model/src/ops.rs` 里，§7.2 的两种能力都能表达。
//! 过期的自我限制会主动误导下一个读者（Agent 会相信 `unwired` 然后绕开 `Op` 日志），
//! 因此按 D43"没有兼容包袱 ⇒ 旧假设该删就删"处理：断言删掉、`unwired` 改为
//! **由真实 op 推导**（见 [`super::section_build::unwired_for_section_op_kinds`]）。
//!
//! ## `CYCLE_DETECTED` 在哪里
//!
//! T-FIX-52 起模型层也判环（[`yeban_model::RoutingGraph::validate_acyclic`]），
//! 打开/保存一份成环工程会先被模型响亮拒绝。本层的
//! [`super::section_build::detect_cycle`] 仍保留：`plan` 直接消费调用方给的工程，
//! 不假定它一定刚过 `validate()`；在非法输入上叠加配器只会掩盖问题。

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
///
/// 穷举匹配：`section_build` 新增一个失败类别时这里会**编译失败**，
/// 而不是悄悄落进某个兜底码。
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
///
/// # Errors
///
/// - 未知风格预设 → `STYLE_NOT_FOUND`；
/// - `bars` 为 0 或超过 [`MAX_BARS`] → `OUT_OF_RANGE`；`scale` 写法非法 →
///   `INVALID_PARAMETER_RANGE`；
/// - 现有路由图已经成环 → `CYCLE_DETECTED`；
/// - 没有主总线音轨 → `TRACK_NOT_FOUND`；
/// - `clip_pool` 里没有可用材料（MIDI 且至少一个音符）→ `CLIP_NOT_FOUND`，
///   `data.missing = "usableClipPoolEntries"` 说明缺什么；
/// - 施加到克隆体后模型层校验失败 → [`super::error::code_for_model`] 给出的契约码。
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
///
/// `materialSource: "theory"` 时由 `yeban-theory` 的走向展开与声部连接生成
/// 3/4 声部骨架；`includeDrums` / `includeMelody` 再追加鼓组／旋律声部。
/// 缺省（`"project"` 且两项都不给）时行为与 [`plan`] 逐字节相同。
///
/// # Errors
///
/// 同 [`plan`]；理论路径的走向 / 音阶 / 声部连接 / 鼓组 / 旋律失败映射到
/// `INVALID_PARAMETER_RANGE`（`data.theoryStep` 说明是哪一步）；在 `'project'`
/// 路径上给 `includeDrums` / `includeMelody` 也映射到 `INVALID_PARAMETER_RANGE`。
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
