//! T-FIX-2003527：自动化点**增 / 删 / 拖动改值**与撤销重做的闭环判据。
//!
//! 活尖端 87fa99d 已定位多泳道总览与编辑入口（GUI `automation_lane_click` /
//! `add_point` / `delete` / `drag_release`，TUI `:auto` / `set_automation_value`），
//! 本判据在模型层钉住每次编辑的可逆性：apply 后状态变化、invert 后逐字复原，
//! 非有限值响亮拒绝。不依赖 UI 文案，不碰离线渲染口径。

use yeban_model::samples::default_project;
use yeban_model::{
    AutomationPoint, AutomationTarget, CurveType, EntityId, Op, TrackV3, YebanProjectV1,
};

/// 干净的空白轨（无既有泳道/点），让增删改的逐字断言不受夹具其它点干扰。
fn clean_project() -> (YebanProjectV1, AutomationTarget) {
    let mut project = default_project();
    let track_id = EntityId::new();
    project.tracks.insert(
        track_id,
        TrackV3 {
            id: track_id,
            ..TrackV3::default()
        },
    );
    project.track_order.push(track_id);
    (project, AutomationTarget::TrackVolume { track_id })
}

fn point_at(tick: u64, value: f32) -> AutomationPoint {
    AutomationPoint {
        id: EntityId::new(),
        tick,
        value,
        curve: CurveType::Linear,
    }
}

fn points_sorted(project: &YebanProjectV1, target: AutomationTarget) -> Vec<AutomationPoint> {
    let Some(lane) = project.automation_lane(&target) else {
        return Vec::new();
    };
    let mut points: Vec<_> = lane.points.values().copied().collect();
    points.sort_by_key(|point| point.tick);
    points
}

#[test]
fn add_then_undo_then_redo_restores_the_exact_point() {
    let (mut project, target) = clean_project();
    let before = points_sorted(&project, target);
    let added = point_at(960, -3.5);

    let add = Op::SetAutomationPoint {
        target,
        point_id: added.id,
        old_point: None,
        new_point: added,
    };
    add.apply(&mut project).expect("新增必须能 apply");
    assert_eq!(points_sorted(&project, target), vec![added]);

    let undo = add.invert(&project).expect("新增的逆操作必须可求");
    undo.apply(&mut project).expect("撤销必须能 apply");
    assert_eq!(points_sorted(&project, target), before, "撤销必须逐字复原");

    let redo = undo.invert(&project).expect("撤销的逆操作必须可求");
    redo.apply(&mut project).expect("重做必须能 apply");
    assert_eq!(points_sorted(&project, target), vec![added]);
}

#[test]
fn drag_value_change_undo_and_redo_restore_both_tick_and_value() {
    let (mut project, target) = clean_project();
    let original = point_at(960, -3.5);
    let add = Op::SetAutomationPoint {
        target,
        point_id: original.id,
        old_point: None,
        new_point: original,
    };
    add.apply(&mut project).expect("夹具新增");

    let dragged = AutomationPoint {
        tick: 1920,
        value: -6.0,
        curve: original.curve,
        ..original
    };
    let drag = Op::SetAutomationPoint {
        target,
        point_id: original.id,
        old_point: Some(original),
        new_point: dragged,
    };
    drag.apply(&mut project).expect("拖动改值必须能 apply");
    assert_eq!(points_sorted(&project, target), vec![dragged]);

    let undo = drag.invert(&project).expect("拖动的逆操作必须可求");
    undo.apply(&mut project).expect("撤销必须能 apply");
    assert_eq!(points_sorted(&project, target), vec![original]);

    let redo = undo.invert(&project).expect("撤销的逆操作必须可求");
    redo.apply(&mut project).expect("重做必须能 apply");
    assert_eq!(points_sorted(&project, target), vec![dragged]);
}

#[test]
fn delete_then_undo_restores_the_deleted_point() {
    let (mut project, target) = clean_project();
    let point = point_at(960, -3.5);
    let add = Op::SetAutomationPoint {
        target,
        point_id: point.id,
        old_point: None,
        new_point: point,
    };
    add.apply(&mut project).expect("夹具新增");

    let delete = Op::RemoveAutomationPoint {
        target,
        point_id: point.id,
        previous_point: point,
    };
    delete.apply(&mut project).expect("删除必须能 apply");
    assert!(points_sorted(&project, target).is_empty());

    let undo = delete.invert(&project).expect("删除的逆操作必须可求");
    undo.apply(&mut project).expect("撤销必须能 apply");
    assert_eq!(points_sorted(&project, target), vec![point]);
}

#[test]
fn non_finite_point_value_is_rejected_loudly() {
    let (mut project, target) = clean_project();
    let bad_point = point_at(960, f32::NAN);
    let bad = Op::SetAutomationPoint {
        target,
        point_id: bad_point.id,
        old_point: None,
        new_point: bad_point,
    };
    let error = bad.apply(&mut project).expect_err("非有限值必须响亮拒绝");
    assert!(
        matches!(error, yeban_model::ModelError::NonFiniteValue { .. }),
        "实得 {error:?}"
    );
    assert!(
        project.automation_lane(&target).is_none(),
        "拒绝写入后不得留下泳道"
    );
}
