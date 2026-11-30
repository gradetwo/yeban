//! T-FIX-1437：自动化泳道既有点拖动的纯函数判据（不建 Slint UI）。
//!
//! 量的是结构性事实：命中既有点才返回目标与原始点；拖动只产出一条
//! `SetAutomationPoint`，`old_point` 逐字等于拖前点、新 tick/value 来自落点、
//! id 与曲线不变（⇒ 撤销逐字复原）；未命中任何点时不提交。

use yeban_app::automation::AutomationAxis;
use yeban_app::bridge::{
    ViewState, automation_lane_drag_hit, automation_lane_drag_ops, demo_project, px_to_tick,
    tick_to_px,
};
use yeban_model::Op;

/// 取夹具里第一条含点的自动化泳道，返回测试所需几何。
fn lane_with_point() -> (
    yeban_model::YebanProjectV1,
    usize,
    yeban_model::AutomationPoint,
    f32,
    f32,
    u64,
    f32,
) {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("夹具必须能投影");
    for (lane_idx, lane_view) in view.automation_lanes.iter().enumerate() {
        let target = lane_view.target;
        let Some(track) = project.tracks.get(&target.track_id()) else {
            continue;
        };
        let Some(lane) = track.automation_lanes.get(&target) else {
            continue;
        };
        if let Some(point) = lane.points.values().next().copied() {
            return (
                project,
                lane_idx,
                point,
                lane_view.domain_min,
                lane_view.domain_max,
                view.ticks_per_pixel,
                lane_view.band_height,
            );
        }
    }
    panic!("夹具前提：demo_project 必须有一条含点的自动化泳道");
}

#[test]
fn dragging_an_existing_automation_point_commits_exactly_one_reversible_op() {
    let (project, lane_idx, point, min, max, tpp, height) = lane_with_point();
    let axis = AutomationAxis::new(min, max, height);
    let grab_x = tick_to_px(point.tick, tpp).expect("tick → px") as f32;
    let grab_y = axis.y_offset(point.value);
    let scroll_x = 0.0_f32;
    assert!(
        automation_lane_drag_hit(&project, lane_idx, grab_x, grab_y, scroll_x, tpp, height)
            .is_some(),
        "按在既有点上必须命中"
    );

    // 落点：横轴 +20 px、纵轴 +12 px（仍在带内，保证 value 真的变化）。
    let drop_x = grab_x + 20.0;
    let drop_y = (grab_y + 12.0).min(height - 1.0);
    let ops = automation_lane_drag_ops(
        &project,
        lane_idx,
        (grab_x, grab_y),
        (drop_x, drop_y),
        scroll_x,
        tpp,
        height,
    );
    assert_eq!(ops.len(), 1, "一次拖动只提交一条 op");
    let Op::SetAutomationPoint {
        point_id,
        old_point,
        new_point,
        ..
    } = &ops[0]
    else {
        panic!("拖动必须走 SetAutomationPoint: {:?}", ops[0]);
    };
    assert_eq!(*point_id, point.id, "身份不变");
    assert_eq!(
        *old_point,
        Some(point),
        "old_point 必须是拖前点（撤销可逐字复原）"
    );
    assert_eq!(new_point.id, point.id, "新点沿用同一身份");
    assert_eq!(new_point.curve, point.curve, "只改 tick/value，不改曲线");
    let expected_tick = px_to_tick(drop_x as u32, tpp).expect("px → tick");
    assert_eq!(new_point.tick, expected_tick, "tick 必须取落点");
    assert!(
        (new_point.value - axis.value_at_y(drop_y)).abs() < 1e-6,
        "value 必须取落点"
    );
    assert_ne!(new_point.tick, point.tick, "横向拖动必须真的改 tick");
}

#[test]
fn dragging_empty_space_hits_nothing_and_commits_nothing() {
    let (project, lane_idx, _point, min, max, tpp, height) = lane_with_point();
    let scroll_x = 0.0_f32;
    // 远离所有点：x 放在带的最右端、y 放在带底（值最小端）。
    let far_x = 4096.0_f32;
    let far_y = height - 1.0;
    assert!(
        automation_lane_drag_hit(&project, lane_idx, far_x, far_y, scroll_x, tpp, height).is_none(),
        "空白区不得命中既有点（否则会抢走片段拖动/框选）"
    );
    let ops = automation_lane_drag_ops(
        &project,
        lane_idx,
        (far_x, far_y),
        (far_x + 10.0, far_y - 10.0),
        scroll_x,
        tpp,
        height,
    );
    assert!(ops.is_empty(), "未命中 ⇒ 不提交（⛔ 不静默造点）");
    let _ = (min, max);
}
