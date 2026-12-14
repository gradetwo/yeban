//! `yeban_set_macro` 的宏旋钮与**级联平滑自动化展开** [MCP-TOOL-007]。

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
    pub cascade_ticks: u64,
    /// 展开出来的级联自动化点身份（顺序 = 映射顺序）。
    pub cascade_points: Vec<EntityId>,
    /// 将要施加的领域操作。
    pub ops: Vec<Op>,
    /// 已通过模拟与校验的工程副本（供 `propose_draft_impl` 复用，免去二次整库深拷贝与重放）。
    pub(crate) simulated: Option<YebanProjectV1>,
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
    let cascade_ticks = super::section_build::ticks_per_bar(project);
    let knob_moved = old_value.to_bits() != value.to_bits();
    let mappings_changed = mappings != macro_parameter.mappings.as_slice();
    let recompute_start = knob_moved || mappings_changed;
    for (mapping_index, mapping) in mappings.iter().enumerate() {
        let target: AutomationTarget = mapping.target;
        let baseline = target
            .static_value(project)
            .map_err(|error| from_model("宏级联基线", &error))?;
        for (step, tick) in [0_u64, cascade_ticks].into_iter().enumerate() {
            let point_id = macro_cascade_point_id(*track_id, macro_index, mapping_index, step);
            let old_point = track
                .automation_lanes
                .get(&target)
                .and_then(|lane| lane.points.get(&point_id))
                .copied();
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
        simulated: Some(simulated),
    })
}
