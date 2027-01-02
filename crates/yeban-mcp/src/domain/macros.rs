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

/// 跨宏目标的映射基线：目标宏的 `value` 可能已被先前的级联写高，
/// 直接用 `static_value` 当基线会把旧级联量当成本底而单向锁存。
/// 若该映射上一条物化点（step 1 = 旧基线 + 旧源值 × depth）存在，则反推出
/// 目标宏自己的基线，源值回 0 时目标值/下游泳道/渲染都能回到基线。
#[allow(clippy::too_many_arguments)]
fn macro_mapping_baseline(
    project: &YebanProjectV1,
    target: AutomationTarget,
    source_track: EntityId,
    source_macro: usize,
    mapping_index: usize,
    old_source_value: f32,
    depth: f32,
    current: f32,
) -> f32 {
    if !matches!(target, AutomationTarget::Macro { .. }) {
        return current;
    }
    let previous = project
        .tracks
        .get(&target.track_id())
        .and_then(|track| track.automation_lanes.get(&target))
        .and_then(|lane| {
            lane.points.get(&macro_cascade_point_id(
                source_track,
                source_macro,
                mapping_index,
                1,
            ))
        });
    match previous {
        Some(point) => (point.value - old_source_value * depth).clamp(0.0, 1.0),
        None => current,
    }
}

/// 宏级联终点（step 1 = 基线 + 新宏值 × depth）必须过与 insert/setParam/
/// 自动化点同一道离散守卫：级联不得制造小数枚举/位掩码状态。起点（step 0）
/// 镜像旧宏位，不在此校验，以免旧状态锁死恢复性扫动；终点不合法时整单
/// 规划失败、零改动（规划期纯计算，尚未施加任何 op）。
fn validate_macro_cascade_endpoint(
    project: &YebanProjectV1,
    target: AutomationTarget,
    level: f32,
) -> Result<(), Fault> {
    let AutomationTarget::DeviceParam {
        track_id,
        slot_index,
        param_index,
    } = target
    else {
        return Ok(());
    };
    let Some(param_name) = project
        .tracks
        .get(&track_id)
        .and_then(|track| track.devices.get(slot_index))
        .and_then(|device| device.params.get(param_index))
        .map(|param| param.name.as_str())
    else {
        return Ok(());
    };
    super::notes::validate_device_param_value(param_name, level)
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

    if rebind {
        // Cascade point ids are keyed by mapping index, not by target, so a
        // retargeted mapping reuses the same ids in the new lane. The stale
        // points in the old lane must be removed before the new points are
        // set, otherwise the model rejects the insert as a duplicate entity
        // id while the old lane still holds them (T-FIX-2020692).
        for (mapping_index, old_mapping) in macro_parameter.mappings.iter().enumerate() {
            let reused = mappings
                .get(mapping_index)
                .is_some_and(|mapping| mapping.target == old_mapping.target);
            if reused {
                continue;
            }
            let old_target_track = project.tracks.get(&old_mapping.target.track_id());
            for step in [0_usize, 1] {
                let point_id = macro_cascade_point_id(*track_id, macro_index, mapping_index, step);
                let previous_point = old_target_track
                    .and_then(|t| t.automation_lanes.get(&old_mapping.target))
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

    let mut cascade_points = Vec::with_capacity(mappings.len() * 2);
    let cascade_ticks = super::section_build::ticks_per_bar(project);
    let knob_moved = old_value.to_bits() != value.to_bits();
    let mappings_changed = mappings != macro_parameter.mappings.as_slice();
    let recompute_start = knob_moved || mappings_changed;
    let mut visited: std::collections::BTreeSet<(EntityId, usize)> =
        std::collections::BTreeSet::new();
    visited.insert((*track_id, macro_index));
    // Track cross-macro value updates to emit after direct mappings (cycle-guarded, depth <= 8).
    let mut pending_macros: Vec<(EntityId, usize, f32, f32, usize)> = Vec::new();
    for (mapping_index, mapping) in mappings.iter().enumerate() {
        let target: AutomationTarget = mapping.target;
        let target_current = target
            .static_value(project)
            .map_err(|error| from_model("宏级联基线", &error))?;
        let baseline = macro_mapping_baseline(
            project,
            target,
            *track_id,
            macro_index,
            mapping_index,
            old_value,
            mapping.depth,
            target_current,
        );
        let target_track = project.tracks.get(&target.track_id());
        let is_macro_target = matches!(target, AutomationTarget::Macro { .. });
        let mut final_level = baseline + value * mapping.depth;
        if is_macro_target {
            final_level = final_level.clamp(0.0, 1.0);
        }
        validate_macro_cascade_endpoint(project, target, final_level)?;
        // A mapping that is new at this index (retargeted, depth-changed
        // or newly added) has no previous cascade position on this
        // target: its lane must start at the target's static baseline
        // (the macro-at-0 position), like a fresh mapping. Starting it
        // at baseline + old_value * depth while the macro sits away
        // from 0 bakes a flat lane at the endpoint and poisons the
        // baseline (T-FIX-2021453).
        let fresh_mapping = rebind
            && macro_parameter
                .mappings
                .get(mapping_index)
                .is_none_or(|old| {
                    old.target != mapping.target || old.depth.to_bits() != mapping.depth.to_bits()
                });
        for (step, tick) in [0_u64, cascade_ticks].into_iter().enumerate() {
            let point_id = macro_cascade_point_id(*track_id, macro_index, mapping_index, step);
            let old_point = target_track
                .and_then(|t| t.automation_lanes.get(&target))
                .and_then(|lane| lane.points.get(&point_id))
                .copied();
            let raw_level = if step == 0 {
                if fresh_mapping {
                    baseline
                } else if recompute_start {
                    baseline + old_value * mapping.depth
                } else {
                    old_point.map_or(baseline + old_value * mapping.depth, |point| point.value)
                }
            } else {
                baseline + value * mapping.depth
            };
            let level = if is_macro_target {
                raw_level.clamp(0.0, 1.0)
            } else {
                raw_level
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
        if let AutomationTarget::Macro {
            track_id: dst_track,
            macro_index: dst_idx,
        } = target
            && visited.insert((dst_track, dst_idx))
        {
            pending_macros.push((dst_track, dst_idx, target_current, final_level, 1));
        }
    }
    // 修复 ISS-MXW3S3Z1-B58227：跨宏映射 Macro#A -> Macro#B 同步更新目标宏 value
    // 并递归展开下游叶子级联点（带环检测与最大深度 8 护栏）。
    const MAX_MACRO_CASCADE_DEPTH: usize = 8;
    let mut queue = std::collections::VecDeque::from(pending_macros);
    while let Some((dst_track_id, dst_macro_idx, dst_old, dst_new, depth)) = queue.pop_front() {
        if depth > MAX_MACRO_CASCADE_DEPTH {
            break;
        }
        let Some(dst_track) = project.tracks.get(&dst_track_id) else {
            continue;
        };
        let Some(dst_mp) = dst_track.macros.get(dst_macro_idx) else {
            continue;
        };
        ops.push(Op::SetMacro {
            track_id: dst_track_id,
            macro_index: dst_macro_idx,
            old_val: dst_old,
            new_val: dst_new,
        });
        for (sub_idx, sub_mapping) in dst_mp.mappings.iter().enumerate() {
            let sub_target = sub_mapping.target;
            let Ok(sub_current) = sub_target.static_value(project) else {
                continue;
            };
            let sub_base = macro_mapping_baseline(
                project,
                sub_target,
                dst_track_id,
                dst_macro_idx,
                sub_idx,
                dst_old,
                sub_mapping.depth,
                sub_current,
            );
            let sub_track = project.tracks.get(&sub_target.track_id());
            let sub_is_macro = matches!(sub_target, AutomationTarget::Macro { .. });
            let mut sub_final = sub_base + dst_new * sub_mapping.depth;
            if sub_is_macro {
                sub_final = sub_final.clamp(0.0, 1.0);
            }
            validate_macro_cascade_endpoint(project, sub_target, sub_final)?;
            for (step, tick) in [0_u64, cascade_ticks].into_iter().enumerate() {
                let point_id = macro_cascade_point_id(dst_track_id, dst_macro_idx, sub_idx, step);
                let old_point = sub_track
                    .and_then(|t| t.automation_lanes.get(&sub_target))
                    .and_then(|lane| lane.points.get(&point_id))
                    .copied();
                let raw_val = if step == 0 {
                    sub_base + dst_old * sub_mapping.depth
                } else {
                    sub_base + dst_new * sub_mapping.depth
                };
                let level = if sub_is_macro {
                    raw_val.clamp(0.0, 1.0)
                } else {
                    raw_val
                };
                cascade_points.push(point_id);
                ops.push(Op::SetAutomationPoint {
                    target: sub_target,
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
            if let AutomationTarget::Macro {
                track_id: next_track,
                macro_index: next_idx,
            } = sub_target
                && visited.insert((next_track, next_idx))
            {
                queue.push_back((next_track, next_idx, sub_current, sub_final, depth + 1));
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

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::project::MacroParameter;

    fn apply(plan: &MacroPlan, project: &mut YebanProjectV1) {
        Op::Batch {
            ops: plan.ops.clone(),
            description: "test".to_owned(),
        }
        .apply(project)
        .expect("apply macro plan");
    }

    #[test]
    fn cross_macro_mapping_returns_to_baseline_when_source_returns_to_zero() {
        let mut project = yeban_model::samples::filled_project();
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != project.master_bus_track_id)
            .expect("non-master track");
        {
            let track = project.tracks.get_mut(&track_id).expect("track");
            let volume_target = AutomationTarget::TrackVolume { track_id };
            track.macros = vec![
                MacroParameter {
                    name: "source".to_owned(),
                    value: 0.0,
                    mappings: vec![MacroMapping {
                        target: AutomationTarget::Macro {
                            track_id,
                            macro_index: 1,
                        },
                        depth: 1.0,
                    }],
                },
                MacroParameter {
                    name: "target".to_owned(),
                    value: 0.0,
                    mappings: vec![MacroMapping {
                        target: volume_target,
                        depth: 12.0,
                    }],
                },
            ];
        }
        let baseline_volume = project.tracks[&track_id].volume_db;
        let up = plan(&project, &track_id, 0, 1.0).expect("source up");
        apply(&up, &mut project);
        assert_eq!(project.tracks[&track_id].macros[1].value, 1.0);
        let down = plan(&project, &track_id, 0, 0.0).expect("source down");
        apply(&down, &mut project);
        assert_eq!(
            project.tracks[&track_id].macros[1].value, 0.0,
            "源回到 0 时跨宏目标值必须回到基线，不得单向锁存"
        );
        let target_lane = project.tracks[&track_id]
            .automation_lanes
            .get(&AutomationTarget::TrackVolume { track_id })
            .expect("target lane");
        let point_id = macro_cascade_point_id(track_id, 1, 0, 1);
        assert_eq!(
            target_lane.points[&point_id].value, baseline_volume,
            "源回到 0 时下游泳道点也必须回到基线"
        );
    }

    /// T-FIX-2020692 fixture: macro 0 mapped to TrackPan, optionally swept
    /// once so the cascade points materialize in the pan lane.
    fn pan_mapped_project(swept: bool) -> (YebanProjectV1, EntityId) {
        let mut project = yeban_model::samples::filled_project();
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != project.master_bus_track_id)
            .expect("non-master track");
        project.tracks.get_mut(&track_id).expect("track").macros = vec![MacroParameter {
            name: "source".to_owned(),
            value: 0.0,
            mappings: vec![MacroMapping {
                target: AutomationTarget::TrackPan { track_id },
                depth: 0.5,
            }],
        }];
        if swept {
            let sweep = plan(&project, &track_id, 0, 0.5).expect("initial sweep");
            apply(&sweep, &mut project);
        }
        (project, track_id)
    }

    /// Mirror `plan_set_macro` with `mappings`: cascade plan plus the
    /// trailing `SetMacroMappings`, applied as one batch.
    fn rebind(
        project: &mut YebanProjectV1,
        track_id: &EntityId,
        value: f32,
        new_mappings: Vec<MacroMapping>,
    ) -> Result<(), Fault> {
        let mapping_ops = plan_set_macro_mappings(project, track_id, 0, new_mappings.clone())?;
        let mut ops = plan_with_mappings(project, track_id, 0, value, &new_mappings)?.ops;
        ops.extend(mapping_ops);
        Op::Batch {
            ops,
            description: "test rebind".to_owned(),
        }
        .apply(project)
        .map_err(|error| from_model("test rebind", &error))
    }

    fn volume_mapping(track_id: EntityId) -> Vec<MacroMapping> {
        vec![MacroMapping {
            target: AutomationTarget::TrackVolume { track_id },
            depth: 10.0,
        }]
    }

    #[test]
    fn t2020692_replace_mappings_after_sweep_succeeds() {
        let (mut project, track_id) = pan_mapped_project(true);
        rebind(&mut project, &track_id, 0.5, volume_mapping(track_id))
            .expect("mappings replacement after a cascade sweep must succeed");
        assert_eq!(
            project.tracks[&track_id].macros[0].mappings,
            volume_mapping(track_id)
        );
        let point_id = macro_cascade_point_id(track_id, 0, 0, 1);
        assert!(
            project.tracks[&track_id]
                .automation_lanes
                .get(&AutomationTarget::TrackVolume { track_id })
                .is_some_and(|lane| lane.points.contains_key(&point_id)),
            "cascade point must land in the new target lane"
        );
        assert!(
            project.tracks[&track_id]
                .automation_lanes
                .get(&AutomationTarget::TrackPan { track_id })
                .is_none_or(|lane| !lane.points.contains_key(&point_id)),
            "stale cascade point must leave the old target lane"
        );
        project.validate().expect("project stays valid");
    }

    #[test]
    fn t2020692_replace_mappings_with_value_change_after_sweep_succeeds() {
        let (mut project, track_id) = pan_mapped_project(true);
        rebind(&mut project, &track_id, 0.6, volume_mapping(track_id))
            .expect("value change plus mappings replacement after sweep must succeed");
        assert_eq!(project.tracks[&track_id].macros[0].value, 0.6);
        project.validate().expect("project stays valid");
    }

    #[test]
    fn t2020692_identical_mappings_replace_after_sweep_still_succeeds() {
        let (mut project, track_id) = pan_mapped_project(true);
        let same = vec![MacroMapping {
            target: AutomationTarget::TrackPan { track_id },
            depth: 0.5,
        }];
        rebind(&mut project, &track_id, 0.5, same).expect("identical replacement contrast");
        project.validate().expect("project stays valid");
    }

    #[test]
    fn t2020692_clear_then_set_after_sweep_still_succeeds() {
        let (mut project, track_id) = pan_mapped_project(true);
        rebind(&mut project, &track_id, 0.5, Vec::new()).expect("clear contrast");
        rebind(&mut project, &track_id, 0.5, volume_mapping(track_id))
            .expect("set after clear contrast");
        project.validate().expect("project stays valid");
    }

    fn cascade_lane_values(
        project: &YebanProjectV1,
        track_id: EntityId,
        target: AutomationTarget,
    ) -> (f32, f32) {
        let lane = project.tracks[&track_id]
            .automation_lanes
            .get(&target)
            .expect("cascade lane");
        (
            lane.points[&macro_cascade_point_id(track_id, 0, 0, 0)].value,
            lane.points[&macro_cascade_point_id(track_id, 0, 0, 1)].value,
        )
    }

    /// T-FIX-2021453: retargeting at macro value 0.5 must capture the new
    /// target's static baseline as the lane start, not bake a flat lane at
    /// baseline + depth * value.
    #[test]
    fn t2021453_retarget_at_nonzero_value_captures_new_target_baseline() {
        let mut project = yeban_model::samples::filled_project();
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != project.master_bus_track_id)
            .expect("non-master track");
        {
            let track = project.tracks.get_mut(&track_id).expect("track");
            track.volume_db = -12.0;
            track.pan = 0.0;
            track.macros = vec![MacroParameter {
                name: "source".to_owned(),
                value: 0.0,
                mappings: volume_mapping(track_id),
            }];
        }
        let sweep = plan(&project, &track_id, 0, 0.5).expect("initial sweep");
        apply(&sweep, &mut project);
        assert_eq!(
            cascade_lane_values(
                &project,
                track_id,
                AutomationTarget::TrackVolume { track_id }
            ),
            (-12.0, -7.0),
            "fresh volume mapping sweeps from its baseline"
        );
        rebind(
            &mut project,
            &track_id,
            0.5,
            vec![MacroMapping {
                target: AutomationTarget::TrackPan { track_id },
                depth: 0.8,
            }],
        )
        .expect("retarget at value 0.5");
        assert_eq!(
            cascade_lane_values(&project, track_id, AutomationTarget::TrackPan { track_id }),
            (0.0, 0.4),
            "retargeted pan lane starts at the pan baseline, not flat at 0.4"
        );
        project.validate().expect("project stays valid");
    }

    /// T-FIX-2021453 cross-target face: retarget at value 1, then sweep
    /// back to 0; the endpoint returns to the new target's baseline.
    #[test]
    fn t2021453_retarget_at_value_one_then_sweep_to_zero_returns_to_baseline() {
        let (mut project, track_id) = pan_mapped_project(false);
        project.tracks.get_mut(&track_id).expect("track").volume_db = -10.0;
        let sweep = plan(&project, &track_id, 0, 1.0).expect("sweep to 1");
        apply(&sweep, &mut project);
        rebind(&mut project, &track_id, 1.0, volume_mapping(track_id))
            .expect("retarget at value 1");
        assert_eq!(
            cascade_lane_values(
                &project,
                track_id,
                AutomationTarget::TrackVolume { track_id }
            ),
            (-10.0, 0.0),
            "retargeted volume lane spans baseline to baseline + depth"
        );
        let back = plan(&project, &track_id, 0, 0.0).expect("sweep back to 0");
        apply(&back, &mut project);
        assert_eq!(
            cascade_lane_values(
                &project,
                track_id,
                AutomationTarget::TrackVolume { track_id }
            ),
            (0.0, -10.0),
            "sweep to macro 0 ends at the volume baseline"
        );
        project.validate().expect("project stays valid");
    }

    /// Contrast: an unchanged mapping still starts a sweep at the previous
    /// macro position, and a depth-only change re-captures the baseline.
    #[test]
    fn t2021453_unchanged_mapping_sweep_and_depth_change_contrast() {
        let (mut project, track_id) = pan_mapped_project(true);
        project.tracks.get_mut(&track_id).expect("track").pan = 0.0;
        let sweep = plan(&project, &track_id, 0, 0.0).expect("sweep back");
        apply(&sweep, &mut project);
        assert_eq!(
            cascade_lane_values(&project, track_id, AutomationTarget::TrackPan { track_id }),
            (0.25, 0.0),
            "unchanged mapping starts at the previous position"
        );
        let up = plan(&project, &track_id, 0, 0.5).expect("sweep up again");
        apply(&up, &mut project);
        rebind(
            &mut project,
            &track_id,
            0.5,
            vec![MacroMapping {
                target: AutomationTarget::TrackPan { track_id },
                depth: 0.8,
            }],
        )
        .expect("depth-only change at value 0.5");
        assert_eq!(
            cascade_lane_values(&project, track_id, AutomationTarget::TrackPan { track_id }),
            (0.0, 0.4),
            "depth change re-captures the baseline as lane start"
        );
        project.validate().expect("project stays valid");
    }

    #[test]
    fn t2020692_replace_mappings_before_sweep_still_succeeds() {
        let (mut project, track_id) = pan_mapped_project(false);
        rebind(&mut project, &track_id, 0.5, volume_mapping(track_id))
            .expect("replacement before any sweep contrast");
        project.validate().expect("project stays valid");
    }
}
