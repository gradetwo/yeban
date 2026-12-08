//! `yeban_set_macro` 的宏旋钮与**级联平滑自动化展开** [MCP-TOOL-007]。
//!
//! ## 级联点的**真实量纲**（任务单 `#297`）
//!
//! 级联点写的是**目标原生单位**，公式逐字为
//!
//! ```text
//! 获得值 = 目标当前值 + depth × macro_value
//! ```
//!
//! - `macro_value` 是宏位置（`0.0..=1.0`）；
//! - `depth` 是**目标单位的振幅**（`MacroMapping::depth`）：增益是 dB、声相是位置、
//!   设备参数是它自己的单位。`depth = 6.0` 的增益映射走到 `macro_value = 1.0`
//!   ⇒ 相对目标当前值 `+6 dB`（⛔ 不再是 `depth × value` 的归一化标量）；
//! - **基线** = 目标的当前值（[`AutomationTarget::static_value`]）。`DeviceParam`
//!   没有单独的"设备默认值"字段，它的当前 `ParameterValue.value` 就是基线
//!   （⛔ 不是设备出厂默认值）—— 这一点在响应里也如实写出。
//!
//! 级联点仍然**物化**进 `mapping.target` 的泳道：离线渲染器消费目标泳道的既有路径
//! 不变。另一条动态路径（`AutomationTarget::Macro` 泳道）只在**存在该泳道**时才
//! 级联，因此没有宏泳道的工程不会与这里的物化双计。⚠ 同一个宏**同时**有 `Macro`
//! 泳道与物化点时，渲染侧只认**物化点**（`MacroCascade::for_target` 按本文件的
//! 确定性 id 识别并跳过对应映射）；两条路径不会叠加。
//!
//! ## 级联的跨度 = **工程拍号**下的"一小节"
//!
//! "平滑落在一小节上"是这条策略的全部内容，因此那一小节必须由工程的
//! `time_signature` 算出（[`super::section_build::ticks_per_bar`]，与配器段落长度、
//! 种子摆放长度共用同一个函数），而不是一条写死 `4/4` 的常量：`4/4` 是 `3840` tick，
//! `3/4` 是 `2880` tick。缺省（`4/4`）逐字节等于常量时代的行为。
//!
//! ## 同值重放不得改写级联的起点（类别⑤ 幂等性）
//!
//! 级联起点（tick 0）的幅值是 `目标当前值 + old_value × depth`，它的意思是"参数
//! **此刻**在哪"。旋钮**没有移动**时（`old_value` 与本次请求的目标逐位同值）这条公式
//! 会让第二次调用把它**自己在第一次调用里写下**的起点改写掉：一次 `set_macro(0.33)`
//! 从 0.5 落下时写下的是 `静态值 + 0.5 × depth`，紧接着再来一次同参调用会把它改成
//! `静态值 + 0.33 × depth` ⇒ 那一小节的斜坡被压平，工程 digest 变了 ——
//! 同一份请求第二次改变了文档。`Op::SetMacro` 的注释把"值没变要不要提交"交给
//! **调用方**决定（`crates/yeban-model/src/ops.rs`：`new_* == old_*` 是合法的无操作），
//! 而这里是那个调用方：因此同值时**保留文档现值**（有既有起点就用它，没有才退化成平线），
//! 只有旋钮真的移动过才按 `目标当前值 + old_value × depth` 重算起点。
//! 判据 `same_value_replay_leaves_the_document_byte_identical`（模块内）与
//! `set_macro_same_value_replay_leaves_the_project_byte_identical`（`tests/tools_e2e.rs`）
//! 钉住这条；`a_changed_value_still_ramps_from_the_current_knob_position` 钉住
//! 它**没有**把"旋钮移动过"的那条路一起改掉。

use serde_json::Value;

use yeban_model::{
    AutomationPoint, AutomationTarget, CurveType, EntityId, MacroMapping, Op, YebanProjectV1,
};

use super::error::{Fault, from_model};
use super::section::ops_to_value;
use yeban_model::ids::macro_cascade_point_id;

/// 一次已校验的宏规划（**只读计算的产物**）。
#[derive(Clone, Debug, PartialEq)]
pub struct MacroPlan {
    /// 目标音轨。
    pub track_id: EntityId,
    /// 宏下标。
    pub macro_index: usize,
    /// 修改前的宏位置。
    pub old_value: f32,
    /// 修改后的宏位置。
    pub new_value: f32,
    /// 级联展开的时间跨度（tick）：**工程拍号**下的一小节
    /// （[`super::section_build::ticks_per_bar`]；"平滑"落在一小节上是可听的最小单位）。
    ///
    /// 为什么不是常量：拍号可设之后，"一小节"就不再只有 `3840` 这一个值
    /// （`3/4` ⇒ `2880`）。写死一条只对 `4/4` 成立的跨度，会让本工具在别的拍号里
    /// 与它自己的文档（"一小节"）不符。
    pub cascade_ticks: u64,
    /// 展开出来的级联自动化点身份（顺序 = 映射顺序）。
    pub cascade_points: Vec<EntityId>,
    /// 将要施加的领域操作。
    pub ops: Vec<Op>,
}

impl MacroPlan {
    /// `dryRun` 预览用的 JSON。
    #[must_use]
    pub fn preview(&self) -> Value {
        serde_json::json!({
            "trackId": self.track_id.to_canonical_string(),
            "macroIndex": self.macro_index,
            "oldValue": self.old_value,
            "newValue": self.new_value,
            "cascadeTicks": self.cascade_ticks,
            "cascadePoints": self
                .cascade_points
                .iter()
                .map(EntityId::to_canonical_string)
                .collect::<Vec<_>>(),
            "normalized": false,
            "normalizedReason": "级联点已是目标原生单位: 目标当前值 + depth × macroValue（depth 是目标单位的振幅；DeviceParam 的基线是当前参数值，不是设备默认值）",
            "ops": ops_to_value(&self.ops),
        })
    }
}

/// 规划一次宏映射的整体替换（`Op::SetMacroMappings`；T-FIX-93 同批，解锁宏映射面板改绑）。
///
/// 陈旧载荷在**模型层**校验（`old` 必须与文档现值逐项相等），域层只提前给两个响亮错误：
/// 轨/下标不存在（与 [`plan`] 同款）与 `depth` 非有限。
///
/// # Errors
///
/// - 音轨不存在 → `TRACK_NOT_FOUND`；
/// - `macroIndex` 越界 → `INDEX_OUT_OF_BOUNDS`；
/// - 任一映射 `depth` 非有限 → `INVALID_PARAMETER_RANGE`；
/// - 模拟施加后模型层校验失败 → [`super::error::code_for_model`] 契约码。
pub fn plan_set_macro_mappings(
    project: &YebanProjectV1,
    track_id: &EntityId,
    macro_index: usize,
    new_mappings: Vec<MacroMapping>,
) -> Result<Vec<Op>, Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    if macro_index >= track.macros.len() {
        return Err(fault_json!(index_out_of_bounds, format!(
                "宏下标 {macro_index} 越界: 音轨 {track_id} 只有 {} 个宏",
                track.macros.len()
            ), "trackId": track_id.to_canonical_string(),
                "macroIndex": macro_index,
                "macroCount": track.macros.len(),));
    }
    for mapping in &new_mappings {
        if !mapping.depth.is_finite() {
            return Err(
                fault_json!(invalid_param, format!("映射 depth 必须有限, 实际 {}", mapping.depth), "depth": mapping.depth),
            );
        }
        // T-FIX-254：前置对账映射目标，拒绝悬空目标（track / 路由边 / 设备槽+参数 /
        // 宏下标不存在）。与自动化泳道同口径，用唯一的存在性入口 validate_against，
        // 在规划阶段就响亮拒绝，不让悬空 target 走到 Op 提交。
        mapping
            .target
            .validate_against(project)
            .map_err(|error| from_model("宏映射目标对账", &error))?;
    }
    let old_mappings = track.macros[macro_index].mappings.clone();
    Ok(vec![Op::SetMacroMappings {
        track_id: *track_id,
        macro_index,
        old_mappings,
        new_mappings,
    }])
}

/// 规划一次宏调整（含级联自动化展开）。
///
/// # Errors
///
/// - 音轨不存在 → `TRACK_NOT_FOUND`；
/// - `macroIndex` 越界 → `INDEX_OUT_OF_BOUNDS`；
/// - `value` 非有限或不在 `0.0..=1.0` → `OUT_OF_RANGE`；
/// - 模拟施加后模型层校验失败 → [`super::error::code_for_model`] 给出的契约码。
pub fn plan(
    project: &YebanProjectV1,
    track_id: &EntityId,
    macro_index: usize,
    value: f32,
) -> Result<MacroPlan, Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    if macro_index >= track.macros.len() {
        return Err(MacroPlan::index_out_of_bounds(
            track_id,
            macro_index,
            track.macros.len(),
        ));
    }
    let mappings = track.macros[macro_index].mappings.clone();
    plan_inner(project, track_id, macro_index, value, &mappings, false)
}

/// 规划一次**同批改绑**：级联必须按 `new_mappings` 展开，而不是按文档里的旧映射。
///
/// 调用方必须已经通过 [`plan_set_macro_mappings`] 对 `new_mappings` 做过目标对账；
/// 本函数只负责求值与生成 op。`rebind` 会多生成 `RemoveAutomationPoint`，
/// 只删本宏旧 `macro-cascade:` 确定性 id；用户手写的点不是这些 id，不会被删。
pub(crate) fn plan_with_mappings(
    project: &YebanProjectV1,
    track_id: &EntityId,
    macro_index: usize,
    value: f32,
    new_mappings: &[MacroMapping],
) -> Result<MacroPlan, Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    if macro_index >= track.macros.len() {
        return Err(MacroPlan::index_out_of_bounds(
            track_id,
            macro_index,
            track.macros.len(),
        ));
    }
    plan_inner(project, track_id, macro_index, value, new_mappings, true)
}

/// `0..N-1` 形式的合法宏下标区间；`count == 0` ⇒ `无`。
fn valid_macro_range(count: usize) -> String {
    if count == 0 {
        "无".to_owned()
    } else {
        format!("0..={}", count - 1)
    }
}

impl MacroPlan {
    fn index_out_of_bounds(track_id: &EntityId, macro_index: usize, macro_count: usize) -> Fault {
        fault_json!(index_out_of_bounds, format!(
                "宏下标 {macro_index} 越界: 音轨 {track_id} 只有 {macro_count} 个宏\
                 （合法下标 {}）",
                valid_macro_range(macro_count)
            ), "trackId": track_id.to_canonical_string(),
                "macroIndex": macro_index,
                "macroCount": macro_count,
                "validRange": if macro_count == 0 {
                    Value::Null
                } else {
                    serde_json::json!({ "min": 0, "max": macro_count - 1 })
                },
                "hint": "`macroIndex` 取 0..=macroCount-1；每轨宏的条数见 `yeban_query_project` 该轨 `macros` 长度",)
    }
}

fn plan_inner(
    project: &YebanProjectV1,
    track_id: &EntityId,
    macro_index: usize,
    value: f32,
    mappings: &[MacroMapping],
    rebind: bool,
) -> Result<MacroPlan, Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    if macro_index >= track.macros.len() {
        return Err(MacroPlan::index_out_of_bounds(
            track_id,
            macro_index,
            track.macros.len(),
        ));
    }
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(
            fault_json!(out_of_range, format!("宏值必须在 0.0..=1.0 且有限, 实际 {value}"), "value": value),
        );
    }

    let macro_parameter = &track.macros[macro_index];
    let old_value = macro_parameter.value;
    let mut ops = vec![Op::SetMacro {
        track_id: *track_id,
        macro_index,
        old_val: old_value,
        new_val: value,
    }];

    let mut cascade_points = Vec::with_capacity(mappings.len() * 2);
    // "一小节"由**工程拍号**算出（与配器段落长度、种子摆放长度同一个函数）：
    // 早先这里是一条写死的 `4/4` 常量，拍号可设之后它就成了同一份算法里的第二个真相。
    let cascade_ticks = super::section_build::ticks_per_bar(project);
    // 旋钮**有没有真的移动**（逐位比较，与模型 `same_f32` 同口径：`-0.0` 与 `0.0` 不是同一个值）。
    // 为什么它决定级联起点：起点的幅值 `基线 + old_value * depth` 是"参数此刻在哪"。
    // 同值重放时旋钮没有移动 ⇒ 若照此重算，第二次调用会把它自己在第一次调用里写下的那个
    // 起点**改写**掉（一小节的斜坡被压平）—— 同一份请求第二次改变了文档，类别⑤ 不成立。
    // 因此同值时保留文档现值（既有起点），既不改写自己写的，也不覆盖别人写的自动化。
    // ⚠ 同批改绑是结构变更：mapping 的目标/depth/顺序变了，旧起点不再是"此刻在哪"
    // ⇒ 必须按新映射重算，不能沿用旧点。否则同值改 depth 会留下一条假斜坡。
    let knob_moved = old_value.to_bits() != value.to_bits();
    let mappings_changed = mappings != macro_parameter.mappings.as_slice();
    let recompute_start = knob_moved || mappings_changed;
    for (mapping_index, mapping) in mappings.iter().enumerate() {
        let target: AutomationTarget = mapping.target;
        // `#297`：基线 = 目标的**当前值**（`DeviceParam` 的当前 `ParameterValue.value`
        // 就是能拿到的"默认值"；模型里没有单独的出厂默认字段）。
        let baseline = target
            .static_value(project)
            .map_err(|error| from_model("宏级联基线", &error))?;
        // 级联的形状: 本小节起点 → 一小节后, S 曲线平滑过渡;
        // 幅值 = 基线 + mapping.depth × 宏位置（depth 是目标单位的振幅）。
        for (step, tick) in [0_u64, cascade_ticks].into_iter().enumerate() {
            let point_id = macro_cascade_point_id(*track_id, macro_index, mapping_index, step);
            let old_point = track
                .automation_lanes
                .get(&target)
                .and_then(|lane| lane.points.get(&point_id))
                .copied();
            // 终点永远跟随本次请求的目标；起点只在旋钮移动或映射改绑时才重算。
            let level = if step == 0 {
                if recompute_start {
                    baseline + old_value * mapping.depth
                } else {
                    old_point.map_or(baseline + old_value * mapping.depth, |point| point.value)
                }
            } else {
                baseline + value * mapping.depth
            };
            cascade_points.push(point_id);
            ops.push(Op::SetAutomationPoint {
                target,
                point_id,
                old_point,
                new_point: AutomationPoint {
                    id: point_id,
                    tick,
                    value: level,
                    curve: CurveType::SCurve,
                },
            });
        }
    }

    if rebind {
        // 旧映射上的点：只有"新列表同一位置仍是同一 target"才算复用（新点会覆盖它）。
        // 其余（目标改绑 / 列表变短 / 重排）都删掉；id 仍由同一个确定性公式生成，
        // 所以只可能命中本宏写下的 cascade 点，不会碰用户手写点。
        for (mapping_index, old_mapping) in macro_parameter.mappings.iter().enumerate() {
            let reused = mappings
                .get(mapping_index)
                .is_some_and(|mapping| mapping.target == old_mapping.target);
            if reused {
                continue;
            }
            for step in [0_usize, 1] {
                let point_id = macro_cascade_point_id(*track_id, macro_index, mapping_index, step);
                let previous_point = track
                    .automation_lanes
                    .get(&old_mapping.target)
                    .and_then(|lane| lane.points.get(&point_id))
                    .copied();
                if let Some(previous_point) = previous_point {
                    ops.push(Op::RemoveAutomationPoint {
                        target: old_mapping.target,
                        point_id,
                        previous_point,
                    });
                }
            }
        }
    }

    let mut simulated = project.clone();
    Op::Batch {
        ops: ops.clone(),
        description: format!("set_macro {track_id}#{macro_index}"),
    }
    .apply(&mut simulated)
    .map_err(|error| from_model("宏级联模拟", &error))?;
    simulated
        .validate()
        .map_err(|error| from_model("宏级联校验", &error))?;

    Ok(MacroPlan {
        track_id: *track_id,
        macro_index,
        old_value,
        new_value: value,
        cascade_ticks,
        cascade_points,
        ops,
    })
}
