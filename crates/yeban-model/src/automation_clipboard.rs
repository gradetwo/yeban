//! 自动化曲线剪贴板：复制载荷与粘贴 op 构造（T-FIX-2016159）。
//!
//! 活尖端没有泳道/点选区状态（框选只选片段，见 `crates/yeban-app/ui/arrangement.slint`），
//! 因此复制粒度取**选中轨的全部泳道点集**；粘贴落点取**播放头锚定**（首点 tick → 播放头，
//! 其余点按相对偏移落点），同 tick 已有点先删后贴；粘贴走既有 [`Op`] 通道提交，
//! 一次粘贴是一条 [`Op::Batch`]（一步撤销，结构化逆操作由 [`Op::invert`] 给出）。
//!
//! 跨轨选型（按模型实际约束定，理由见 REPORT.md §3）：
//! - 同类目标照搬：`TrackVolume` / `TrackPan` / `Macro` / `MidiCc` 只换 `track_id`，
//!   值钳制到目标泳道的有效域（[`AutomationLane::effective_domain`]，无覆盖时取
//!   [`AutomationTarget::nominal_domain`]）；`Macro` / `MidiCc` 换轨后仍走
//!   [`AutomationTarget::validate_against`]，不通过即拒绝。
//! - `DeviceParam` / `SendGain` 跨轨**明确拒绝**：设备参数身份（槽位/参数下标）与
//!   路由边身份都与源轨绑定，换轨后无意义；拒绝带原因，调用方以 toast 提示。
//! - 同轨粘贴一律允许（目标不变，`validate_against` 必然通过）。
//!
//! 本模块是纯模型逻辑（不依赖 UI），判据测试跑在 `yeban-model` 轻量 crate。

use std::collections::BTreeSet;

use crate::ids::EntityId;
use crate::ops::Op;
use crate::project::{AutomationPoint, AutomationTarget, YebanProjectV1};

/// 自动化剪贴板载荷：源轨全部泳道的点集（绝对 tick，拷贝时不改）。
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationClipboard {
    /// 复制来源轨道。
    pub source_track: EntityId,
    /// 锚点 tick：全部泳道点的最小 tick；粘贴时该点落在播放头上。
    pub anchor_tick: u64,
    /// 每条泳道的（目标，tick 升序点集）。空泳道不入列。
    pub lanes: Vec<(AutomationTarget, Vec<AutomationPoint>)>,
}

impl AutomationClipboard {
    /// 全部点数（判据与 toast 用）。
    #[must_use]
    pub fn point_count(&self) -> usize {
        self.lanes.iter().map(|(_, points)| points.len()).sum()
    }

    /// 是否没有任何泳道（复制入口不应产出这种载荷）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lanes.is_empty()
    }
}

/// 粘贴拒绝原因（调用方据此给用户提示）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationPasteRefusalKind {
    /// 跨轨不支持：`DeviceParam` / `SendGain` 与源轨绑定，换轨无意义。
    CrossTrackUnsupported,
    /// 目标不适用：重定向后的目标在目标轨上校验失败（如宏下标不存在）。
    TargetNotApplicable,
}

/// 一条泳道被拒绝粘贴的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationPasteRefusal {
    /// 被拒绝的源目标。
    pub target: AutomationTarget,
    /// 拒绝原因。
    pub kind: AutomationPasteRefusalKind,
}

/// 粘贴计划：待提交的 ops、已粘贴的（目标，点数）、被拒绝的泳道。
#[derive(Clone, Debug, Default)]
pub struct AutomationPastePlan {
    /// 先删（同 tick 已有点）后贴；整批一次提交即一步撤销。
    pub ops: Vec<Op>,
    /// 已粘贴的（重定向后目标，点数）。
    pub pasted: Vec<(AutomationTarget, usize)>,
    /// 被拒绝的泳道（目标+原因）。
    pub refused: Vec<AutomationPasteRefusal>,
}

/// 该轨是否有可复制的自动化点（与 [`automation_copy_payload`] 同一判据：
/// 主总线轨、轨道不存在、或没有任何带点的泳道时为 `false`）。编辑菜单
/// 复制/剪切的可用态与标题档位只读本判据，不另写一份条件（T-FIX-2019831）。
#[must_use]
pub fn track_has_automation_points(project: &YebanProjectV1, track_id: EntityId) -> bool {
    if track_id == project.master_bus_track_id {
        return false;
    }
    project.tracks.get(&track_id).is_some_and(|track| {
        track
            .automation_lanes
            .values()
            .any(|lane| !lane.points.is_empty())
    })
}

/// 复制选中轨的全部自动化泳道点集。
///
/// 返回 `None` 的情形：轨道不存在、是主总线轨、或没有任何带点的泳道。
/// 空泳道不入列；锚点取全部泳道点的最小 tick。
#[must_use]
pub fn automation_copy_payload(
    project: &YebanProjectV1,
    track_id: EntityId,
) -> Option<AutomationClipboard> {
    if track_id == project.master_bus_track_id {
        return None;
    }
    let track = project.tracks.get(&track_id)?;
    let mut lanes = Vec::new();
    let mut anchor_tick = u64::MAX;
    for (target, lane) in &track.automation_lanes {
        let points = lane.points_in_tick_order();
        if points.is_empty() {
            continue;
        }
        anchor_tick = anchor_tick.min(points[0].tick);
        lanes.push((*target, points));
    }
    if lanes.is_empty() {
        return None;
    }
    Some(AutomationClipboard {
        source_track: track_id,
        anchor_tick,
        lanes,
    })
}

/// 剪切选中轨全部泳道点集：由复制载荷构造删除 ops（每个点一条
/// [`Op::RemoveAutomationPoint`]，携带原值，`Op::invert` 可完整恢复）。
///
/// 与 [`automation_copy_payload`] 配对使用：调用方先取载荷，提交这里返回的
/// ops，再把载荷放进剪贴板。删除逻辑只此一处，粘贴侧的「同 tick 先删」不重复。
#[must_use]
pub fn automation_cut_ops(payload: &AutomationClipboard) -> Vec<Op> {
    let mut ops = Vec::with_capacity(payload.point_count());
    for (target, points) in &payload.lanes {
        for point in points {
            ops.push(Op::RemoveAutomationPoint {
                target: *target,
                point_id: point.id,
                previous_point: *point,
            });
        }
    }
    ops
}

/// 把目标重定向到目标轨（同类目标只换 `track_id`）。
///
/// 同轨返回原目标；`DeviceParam` / `SendGain` 跨轨返回
/// [`AutomationPasteRefusalKind::CrossTrackUnsupported`]。
fn retarget(
    target: AutomationTarget,
    dest_track_id: EntityId,
) -> Result<AutomationTarget, AutomationPasteRefusalKind> {
    if target.track_id() == dest_track_id {
        return Ok(target);
    }
    match target {
        AutomationTarget::TrackVolume { .. } => Ok(AutomationTarget::TrackVolume {
            track_id: dest_track_id,
        }),
        AutomationTarget::TrackPan { .. } => Ok(AutomationTarget::TrackPan {
            track_id: dest_track_id,
        }),
        AutomationTarget::SendGain { .. } => Err(AutomationPasteRefusalKind::CrossTrackUnsupported),
        AutomationTarget::DeviceParam { .. } => {
            Err(AutomationPasteRefusalKind::CrossTrackUnsupported)
        }
        AutomationTarget::Macro { macro_index, .. } => Ok(AutomationTarget::Macro {
            track_id: dest_track_id,
            macro_index,
        }),
        AutomationTarget::MidiCc {
            channel,
            controller,
            ..
        } => Ok(AutomationTarget::MidiCc {
            track_id: dest_track_id,
            channel,
            controller,
        }),
    }
}

/// 由剪贴板载荷构造粘贴 ops（播放头锚定，相对偏移保持，值钳制到目标域）。
///
/// 目标轨不存在或为主总线轨时，全部泳道按 `TargetNotApplicable` 拒绝，ops 为空。
/// 调用方应把 `plan.ops` 包进一次 `commit_ops`（一条 `Op::Batch`，一步撤销）；
/// `plan.ops` 为空但 `refused` 非空时，调用方只提示拒绝原因，不提交。
#[must_use]
pub fn automation_paste_ops(
    project: &YebanProjectV1,
    payload: &AutomationClipboard,
    dest_track_id: EntityId,
    playhead_tick: u64,
) -> AutomationPastePlan {
    let mut plan = AutomationPastePlan::default();
    if !project.tracks.contains_key(&dest_track_id) || dest_track_id == project.master_bus_track_id
    {
        for (target, _) in &payload.lanes {
            plan.refused.push(AutomationPasteRefusal {
                target: *target,
                kind: AutomationPasteRefusalKind::TargetNotApplicable,
            });
        }
        return plan;
    }

    let mut removes = Vec::new();
    let mut sets = Vec::new();
    // 同一 tick 的已有点只删一次（多个复制点可能落在同一目标 tick 上）。
    let mut removed_point_ids: BTreeSet<EntityId> = BTreeSet::new();
    for (source_target, points) in &payload.lanes {
        let target = match retarget(*source_target, dest_track_id) {
            Ok(target) => target,
            Err(kind) => {
                plan.refused.push(AutomationPasteRefusal {
                    target: *source_target,
                    kind,
                });
                continue;
            }
        };
        if target.validate_against(project).is_err() {
            plan.refused.push(AutomationPasteRefusal {
                target: *source_target,
                kind: AutomationPasteRefusalKind::TargetNotApplicable,
            });
            continue;
        }
        // 目标域：目标泳道的有效域优先，否则目标的名义域；`DeviceParam` 无域，不钳制。
        let domain = project
            .automation_lane(&target)
            .and_then(|lane| lane.effective_domain())
            .or_else(|| target.nominal_domain());
        let mut pasted_points = 0;
        let existing_lane = project.automation_lane(&target);
        if let Some(lane) = existing_lane
            && !lane.points.is_empty()
        {
            let mut dest_ticks: Vec<u64> = Vec::with_capacity(points.len());
            for point in points {
                dest_ticks.push(
                    playhead_tick.saturating_add(point.tick.saturating_sub(payload.anchor_tick)),
                );
            }
            if !dest_ticks.is_sorted() {
                dest_ticks.sort_unstable();
            }
            dest_ticks.dedup();
            let mut collisions: Vec<&AutomationPoint> = lane
                .points
                .values()
                .filter(|existing| dest_ticks.binary_search(&existing.tick).is_ok())
                .collect();
            collisions.sort_unstable_by_key(|p| (p.tick, p.id));
            for existing in collisions {
                if removed_point_ids.insert(existing.id) {
                    removes.push(Op::RemoveAutomationPoint {
                        target,
                        point_id: existing.id,
                        previous_point: *existing,
                    });
                }
            }
        }
        for point in points {
            let dest_tick =
                playhead_tick.saturating_add(point.tick.saturating_sub(payload.anchor_tick));
            let value = match domain {
                Some(domain) => point.value.clamp(domain.min(), domain.max()),
                None => point.value,
            };
            let point_id = EntityId::new();
            sets.push(Op::SetAutomationPoint {
                target,
                point_id,
                old_point: None,
                new_point: AutomationPoint {
                    id: point_id,
                    tick: dest_tick,
                    value,
                    curve: point.curve,
                },
            });
            pasted_points += 1;
        }
        if pasted_points > 0 {
            plan.pasted.push((target, pasted_points));
        }
    }
    plan.ops.extend(removes);
    plan.ops.extend(sets);
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::CurveType;
    use crate::project::{
        AutomationLane, AutomationValueDomain, AutomationWriteMode, MacroParameter, RoutingEdge,
        RoutingKind,
    };
    use crate::samples::{demo_id, demo_project};

    /// 取 demo 工程某轨某目标的点集（tick, value, curve），tick 升序。
    fn lane_points(
        project: &YebanProjectV1,
        target: AutomationTarget,
    ) -> Vec<(u64, f32, CurveType)> {
        project
            .automation_lane(&target)
            .map(|lane| {
                lane.points_in_tick_order()
                    .into_iter()
                    .map(|point| (point.tick, point.value, point.curve))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn apply_ops(project: &mut YebanProjectV1, ops: &[Op]) {
        for op in ops {
            op.apply(project)
                .expect("判据 ops 应在当前工程上全部通过前置条件");
        }
    }

    #[test]
    fn copy_payload_collects_all_lanes_of_selected_track() {
        let project = demo_project();
        let drums = demo_id("T1");
        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");
        assert_eq!(payload.source_track, drums);
        assert_eq!(payload.anchor_tick, 0);
        assert_eq!(payload.lanes.len(), 2);
        assert_eq!(payload.point_count(), 6);

        let bass = demo_id("T2");
        let payload = automation_copy_payload(&project, bass).expect("贝斯轨应有自动化");
        assert_eq!(payload.lanes.len(), 1);
        assert_eq!(payload.point_count(), 3);
        assert_eq!(payload.anchor_tick, 0);
    }

    #[test]
    fn track_has_automation_points_matches_copy_payload_predicate() {
        let project = demo_project();
        for id in ["T1", "T2"] {
            let track = demo_id(id);
            assert!(track_has_automation_points(&project, track));
            assert_eq!(
                track_has_automation_points(&project, track),
                automation_copy_payload(&project, track).is_some()
            );
        }
        // 主总线与不存在的轨道恒为 false，与载荷判据一致。
        let master = project.master_bus_track_id;
        assert!(!track_has_automation_points(&project, master));
        assert!(automation_copy_payload(&project, master).is_none());
        let missing = EntityId::new();
        assert!(!track_has_automation_points(&project, missing));
        assert!(automation_copy_payload(&project, missing).is_none());
    }

    #[test]
    fn cut_ops_remove_every_point_and_one_invert_restores_them() {
        let project = demo_project();
        let drums = demo_id("T1");
        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");
        let ops = automation_cut_ops(&payload);
        assert_eq!(ops.len(), payload.point_count(), "每个复制点一条删除 op");
        assert!(
            ops.iter()
                .all(|op| matches!(op, Op::RemoveAutomationPoint { .. }))
        );

        let mut cut = project.clone();
        apply_ops(&mut cut, &ops);
        assert!(
            automation_copy_payload(&cut, drums).is_none(),
            "源轨泳道点应被清空"
        );
        assert_eq!(
            automation_copy_payload(&project, drums).as_ref(),
            Some(&payload),
            "工程副本外的原工程不受影响"
        );

        // 一步撤销：整批逆操作按逆序回放即完整恢复（含点 id / tick / 值 / 曲线）。
        for op in ops.iter().rev() {
            op.invert(&cut)
                .expect("逆操作前置条件应成立")
                .apply(&mut cut)
                .expect("逆操作应生效");
        }
        assert_eq!(
            automation_copy_payload(&cut, drums),
            Some(payload),
            "一步撤销后点集逐项还原"
        );
    }

    #[test]
    fn cut_ops_are_empty_for_tracks_without_points() {
        let project = demo_project();
        for track in [demo_id("T3"), project.master_bus_track_id, EntityId::new()] {
            assert!(
                automation_copy_payload(&project, track).is_none(),
                "无点轨 / 主总线轨 / 不存在轨不得产出剪切载荷"
            );
        }
    }

    #[test]
    fn copy_payload_returns_none_without_points() {
        let project = demo_project();
        // T3 铺底：无自动化泳道。
        assert!(automation_copy_payload(&project, demo_id("T3")).is_none());
        // 主总线轨：永不复制。
        assert!(automation_copy_payload(&project, project.master_bus_track_id).is_none());
        // 不存在的轨道。
        assert!(automation_copy_payload(&project, EntityId::new()).is_none());
    }

    #[test]
    fn paste_same_track_preserves_values_and_curves() {
        let project = demo_project();
        let drums = demo_id("T1");
        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");
        let volume = AutomationTarget::TrackVolume { track_id: drums };
        let before = lane_points(&project, volume);

        let plan = automation_paste_ops(&project, &payload, drums, 9600);
        assert!(plan.refused.is_empty());
        assert_eq!(plan.pasted.len(), 2);

        let mut pasted = project.clone();
        apply_ops(&mut pasted, &plan.ops);
        // 播放头锚定：原点 (0,1920,3840) 落在 (9600,11520,13440)，值与曲线逐点保真。
        assert_eq!(
            lane_points(&pasted, volume),
            vec![
                (0, -3.2, CurveType::Linear),
                (1920, -8.0, CurveType::Logarithmic),
                (3840, -1.0, CurveType::Linear),
                (9600, -3.2, CurveType::Linear),
                (11520, -8.0, CurveType::Logarithmic),
                (13440, -1.0, CurveType::Linear),
            ]
        );
        // 原点集未动。
        assert_eq!(&lane_points(&pasted, volume)[..3], &before[..]);
    }

    #[test]
    fn paste_anchors_first_point_at_playhead_with_relative_offsets() {
        let project = demo_project();
        let bass = demo_id("T2");
        let payload = automation_copy_payload(&project, bass).expect("贝斯轨应有自动化");
        let pan = AutomationTarget::TrackPan { track_id: bass };

        let plan = automation_paste_ops(&project, &payload, bass, 4800);
        let mut pasted = project.clone();
        apply_ops(&mut pasted, &plan.ops);
        // 原点 (0,960,2880) → (4800,5760,7680)，相对偏移保持。
        assert_eq!(
            lane_points(&pasted, pan),
            vec![
                (0, -1.0, CurveType::Linear),
                (960, 0.0, CurveType::SCurve),
                (2880, 1.0, CurveType::Linear),
                (4800, -1.0, CurveType::Linear),
                (5760, 0.0, CurveType::SCurve),
                (7680, 1.0, CurveType::Linear),
            ]
        );
    }

    #[test]
    fn paste_replaces_points_at_destination_ticks() {
        let project = demo_project();
        let drums = demo_id("T1");
        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");
        let volume = AutomationTarget::TrackVolume { track_id: drums };

        // 播放头 0：粘贴落点与原点重合——原点应先被删、再被复制点取代（每 tick 仍恰一个点）。
        let plan = automation_paste_ops(&project, &payload, drums, 0);
        // 下界（R56）：先钉死 ops 非空，否则下面的 `.any()` 在空集合上恒假、失败原因失真。
        assert!(
            !plan.ops.is_empty(),
            "粘贴计划应含操作（否则同 tick 删后贴的断言无从谈起）"
        );
        assert!(
            plan.ops
                .iter()
                .any(|op| matches!(op, Op::RemoveAutomationPoint { .. })),
            "同 tick 已有点应先删后贴"
        );
        let mut pasted = project.clone();
        apply_ops(&mut pasted, &plan.ops);
        assert_eq!(lane_points(&pasted, volume).len(), 3);
        assert_eq!(
            lane_points(&pasted, volume),
            vec![
                (0, -3.2, CurveType::Linear),
                (1920, -8.0, CurveType::Logarithmic),
                (3840, -1.0, CurveType::Linear),
            ]
        );
    }

    #[test]
    fn paste_cross_track_retargets_compatible_targets_and_refuses_device_param() {
        let project = demo_project();
        let drums = demo_id("T1");
        let bass = demo_id("T2");
        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");

        let plan = automation_paste_ops(&project, &payload, bass, 9600);
        // 音量照搬（只换 track_id），设备参数跨轨拒绝。
        assert_eq!(plan.refused.len(), 1);
        assert_eq!(
            plan.refused[0].kind,
            AutomationPasteRefusalKind::CrossTrackUnsupported
        );
        assert!(matches!(
            plan.refused[0].target,
            AutomationTarget::DeviceParam { .. }
        ));
        assert_eq!(plan.pasted.len(), 1);

        let mut pasted = project.clone();
        apply_ops(&mut pasted, &plan.ops);
        let volume_on_bass = AutomationTarget::TrackVolume { track_id: bass };
        assert_eq!(
            lane_points(&pasted, volume_on_bass),
            vec![
                (9600, -3.2, CurveType::Linear),
                (11520, -8.0, CurveType::Logarithmic),
                (13440, -1.0, CurveType::Linear),
            ]
        );
        // 贝斯轨不应出现设备参数泳道。
        assert!(
            pasted
                .automation_lane(&AutomationTarget::DeviceParam {
                    track_id: bass,
                    slot_index: 0,
                    param_index: 0,
                })
                .is_none()
        );
    }

    #[test]
    fn paste_cross_track_refuses_send_gain() {
        let mut project = demo_project();
        let drums = demo_id("T1");
        let bass = demo_id("T2");
        let edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: drums,
                destination_node: bass,
                kind: RoutingKind::SendToAux,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let send_target = AutomationTarget::SendGain {
            track_id: drums,
            edge_id,
        };
        let mut lane = AutomationLane {
            target: send_target,
            points: [(
                demo_id("S1"),
                AutomationPoint {
                    id: demo_id("S1"),
                    tick: 0,
                    value: -6.0,
                    curve: CurveType::Linear,
                },
            )]
            .into_iter()
            .collect(),
            read_enabled: true,
            write_mode: AutomationWriteMode::Touch,
            domain: None,
            bound_device_id: None,
        };
        lane.points.insert(
            demo_id("S2"),
            AutomationPoint {
                id: demo_id("S2"),
                tick: 1920,
                value: -12.0,
                curve: CurveType::Linear,
            },
        );
        project
            .tracks
            .get_mut(&drums)
            .expect("鼓轨存在")
            .automation_lanes
            .insert(send_target, lane);

        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");
        let plan = automation_paste_ops(&project, &payload, bass, 0);
        // 下界（R56）：先钉死 refused 非空，否则下面的 `.any()` 在空集合上恒假、失败原因失真。
        assert!(
            !plan.refused.is_empty(),
            "跨轨粘贴应有拒绝记录（否则发送增益拒绝的断言无从谈起）"
        );
        assert!(
            plan.refused
                .iter()
                .any(|refusal| refusal.target == send_target
                    && refusal.kind == AutomationPasteRefusalKind::CrossTrackUnsupported),
            "发送增益跨轨应明确拒绝"
        );
        // 下界（R56）：先钉死 pasted 非空，否则下面的 `.all()` 在空集合上恒真、真空通过。
        assert!(
            !plan.pasted.is_empty(),
            "跨轨粘贴应粘贴其余泳道（否则被拒泳道不在已粘贴列表的断言真空通过）"
        );
        assert!(
            plan.pasted.iter().all(|(target, _)| *target != send_target),
            "被拒绝的泳道不应出现在已粘贴列表"
        );
    }

    #[test]
    fn paste_cross_track_macro_without_destination_macro_is_refused() {
        let mut project = demo_project();
        let drums = demo_id("T1");
        let bass = demo_id("T2");
        // 源轨有一个宏；目标轨没有。
        project
            .tracks
            .get_mut(&drums)
            .expect("鼓轨存在")
            .macros
            .push(MacroParameter {
                name: "滤波".to_string(),
                value: 0.5,
                mappings: Vec::new(),
            });
        let macro_target = AutomationTarget::Macro {
            track_id: drums,
            macro_index: 0,
        };
        project
            .tracks
            .get_mut(&drums)
            .expect("鼓轨存在")
            .automation_lanes
            .insert(
                macro_target,
                AutomationLane {
                    target: macro_target,
                    points: [(
                        demo_id("M1"),
                        AutomationPoint {
                            id: demo_id("M1"),
                            tick: 0,
                            value: 0.25,
                            curve: CurveType::Linear,
                        },
                    )]
                    .into_iter()
                    .collect(),
                    read_enabled: true,
                    write_mode: AutomationWriteMode::Touch,
                    domain: None,
                    bound_device_id: None,
                },
            );

        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");
        // 同轨：宏目标校验通过，粘贴成功。
        let same_track = automation_paste_ops(&project, &payload, drums, 9600);
        // 下界（R56）：先钉死 pasted 非空，否则下面的 `.any()` 在空集合上恒假、失败原因失真。
        assert!(
            !same_track.pasted.is_empty(),
            "同轨粘贴应粘贴宏泳道（否则同轨宏粘贴成功的断言无从谈起）"
        );
        assert!(
            same_track
                .pasted
                .iter()
                .any(|(target, _)| *target == macro_target),
            "同轨宏粘贴应成功"
        );
        // 跨轨：目标轨无该宏下标，拒绝。
        let cross_track = automation_paste_ops(&project, &payload, bass, 9600);
        // 下界（R56）：先钉死 refused 非空，否则下面的 `.any()` 在空集合上恒假、失败原因失真。
        assert!(
            !cross_track.refused.is_empty(),
            "跨轨粘贴应有拒绝记录（否则宏被拒的断言无从谈起）"
        );
        assert!(
            cross_track
                .refused
                .iter()
                .any(|refusal| refusal.target == macro_target
                    && refusal.kind == AutomationPasteRefusalKind::TargetNotApplicable),
            "目标轨无对应宏时应明确拒绝"
        );
        // 下界（R56）：先钉死 pasted 非空，否则下面的 `.all()` 在空集合上恒真、真空通过。
        assert!(
            !cross_track.pasted.is_empty(),
            "跨轨粘贴应粘贴其余泳道（否则被拒宏泳道不在已粘贴列表的断言真空通过）"
        );
        assert!(
            cross_track
                .pasted
                .iter()
                .all(|(target, _)| *target != macro_target),
            "被拒绝的宏泳道不应粘贴"
        );
    }

    #[test]
    fn paste_clamps_values_to_destination_domain() {
        let mut project = demo_project();
        let bass = demo_id("T2");
        let pan = AutomationTarget::TrackPan { track_id: bass };
        // 目标泳道值域覆盖收窄到 [-0.5, 0.5]。
        project
            .tracks
            .get_mut(&bass)
            .expect("贝斯轨存在")
            .automation_lanes
            .get_mut(&pan)
            .expect("贝斯声相泳道存在")
            .domain = Some(AutomationValueDomain::new(-0.5, 0.5).expect("有效值域"));

        let payload = automation_copy_payload(&project, bass).expect("贝斯轨应有自动化");
        let plan = automation_paste_ops(&project, &payload, bass, 9600);
        let mut pasted = project.clone();
        apply_ops(&mut pasted, &plan.ops);
        let pasted_points = lane_points(&pasted, pan);
        assert_eq!(pasted_points.len(), 6);
        // 原点值 -1.0/1.0 被钳制到 -0.5/0.5；0.0 不变。
        assert_eq!(
            pasted_points[3..],
            vec![
                (9600, -0.5, CurveType::Linear),
                (10560, 0.0, CurveType::SCurve),
                (12480, 0.5, CurveType::Linear),
            ]
        );
    }

    #[test]
    fn paste_is_one_undo_step() {
        let project = demo_project();
        let drums = demo_id("T1");
        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");
        let plan = automation_paste_ops(&project, &payload, drums, 9600);
        assert!(!plan.ops.is_empty());

        let batch = Op::Batch {
            ops: plan.ops.clone(),
            description: "粘贴自动化".to_string(),
        };
        let inverse = batch.invert(&project).expect("粘贴批应可求逆");
        let mut pasted = project.clone();
        batch.apply(&mut pasted).expect("粘贴批应可应用");
        // 粘贴后多出 6 个点（播放头 9600 处）。
        let volume = AutomationTarget::TrackVolume { track_id: drums };
        assert_eq!(lane_points(&pasted, volume).len(), 6);
        inverse.apply(&mut pasted).expect("逆操作应可应用");
        // 逆操作后回到原状。
        assert_eq!(lane_points(&pasted, volume), lane_points(&project, volume));
        let device = AutomationTarget::DeviceParam {
            track_id: drums,
            slot_index: 0,
            param_index: 0,
        };
        assert_eq!(lane_points(&pasted, device), lane_points(&project, device));
    }

    #[test]
    fn paste_to_missing_track_refuses_everything() {
        let project = demo_project();
        let drums = demo_id("T1");
        let payload = automation_copy_payload(&project, drums).expect("鼓轨应有自动化");
        let plan = automation_paste_ops(&project, &payload, EntityId::new(), 0);
        assert!(plan.ops.is_empty());
        assert!(plan.pasted.is_empty());
        assert_eq!(plan.refused.len(), payload.lanes.len());
        assert!(
            plan.refused
                .iter()
                .all(|refusal| refusal.kind == AutomationPasteRefusalKind::TargetNotApplicable)
        );
    }
}
