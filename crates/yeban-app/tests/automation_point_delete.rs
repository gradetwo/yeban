//! 单个自动化点删除入口 (T-FIX-1436 / ISS-MX0GK0ON-A65904)。
//!
//! 缺陷：UI 只有 `automation-lane-click`（增/改点）与 `automation-lane-cycle-curve`
//! （切曲线），`automation-lane-delete` 命中 0 —— 建出来的点无法从界面删掉。
//! 模型侧 `Op::RemoveAutomationPoint` 存在且可撤销，缺的是入口。本文件钉住：
//!
//! | 判据 | 测试 |
//! | :--- | :--- |
//! | ① 命中既有点 ⇒ 恰好一条 `RemoveAutomationPoint`，载荷逐字等于原点 | `delete_op_targets_the_nearest_existing_point` |
//! | ② apply 后点数 −1、其余点逐字不变；inverse 后逐字复原 | `apply_removes_exactly_one_point_and_undo_restores_it` |
//! | ③ 红对照：空泳道 / 容差外 ⇒ 空 `Vec`（宿主据此响亮拒绝，绝不静默误删） | `empty_lane_and_out_of_tolerance_never_produce_deletes` |
//! | ④ UI 三件套（arrangement 手势 / app 转发 / host 接线）在位 | `ui_entry_and_host_wiring_present` |
//! | ⑤ Alt 优先于 Ctrl，删点手势不与切曲线手势冲突 | `alt_delete_wins_over_ctrl_cycle` |
//! | ⑥ WIN-151：Alt 按在**点中心**也不得转交既有点拖动，松手必须走删除 | `alt_click_on_point_center_bypasses_point_drag` |
//!
//! 纯函数判据调用真实 `bridge` / `yeban_model`（本机可编译、零 Slint 依赖）；
//! 装配判据按 `AGENTS.md` §5 以源码文本核对（GUI 实测交 CI），与 `curve_cycle_guard.rs`
//! 同款，避免本节点编译 Slint 重依赖。

use yeban_app::bridge::{ViewState, delete_automation_point_ops, demo_project};
use yeban_model::{AutomationPoint, Op};

/// 取投影里第一条含点且可读的泳道，返回 (view 下标, 点引用)。
fn first_lane_with_points() -> (usize, AutomationPoint) {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    for (idx, lane) in view.automation_lanes.iter().enumerate() {
        let track_id = lane.target.track_id();
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        if let Some(model_lane) = track.automation_lanes.get(&lane.target)
            && let Some(pt) = model_lane.points.values().find(|p| p.tick > 0)
        {
            // 用一个不在边界（tick 0）的点，避免 scroll/px 反算的边界歧义。
            return (idx, *pt);
        }
    }
    panic!("演示工程必须至少有一条含非零 tick 点的泳道");
}

#[test]
fn delete_op_targets_the_nearest_existing_point() {
    let project = demo_project();
    let (lane_idx, point) = first_lane_with_points();
    let view = ViewState::from_project(&project).expect("投影");
    let tpp = view.ticks_per_pixel.max(1);
    let click_x_px = point.tick as f32 / tpp as f32;

    let ops = delete_automation_point_ops(&project, lane_idx, click_x_px, 0.0, tpp);
    assert_eq!(ops.len(), 1, "一次手势只能产出一条删除 op，实得 {ops:?}");
    match &ops[0] {
        Op::RemoveAutomationPoint {
            target,
            point_id,
            previous_point,
        } => {
            assert_eq!(*point_id, point.id, "必须删中命中的那个点");
            assert_eq!(*previous_point, point, "撤销载荷必须逐字等于删除前的点");
            let lane_view = &view.automation_lanes[lane_idx];
            assert_eq!(target, &lane_view.target, "目标泳道必须一致");
        }
        other => panic!("必须是 RemoveAutomationPoint，实得 {other:?}"),
    }
}

#[test]
fn apply_removes_exactly_one_point_and_undo_restores_it() {
    let mut project = demo_project();
    let (lane_idx, point) = first_lane_with_points();
    let view = ViewState::from_project(&project).expect("投影");
    let tpp = view.ticks_per_pixel.max(1);
    let click_x_px = point.tick as f32 / tpp as f32;
    let target = view.automation_lanes[lane_idx].target;

    let before: Vec<AutomationPoint> = {
        let lane = project
            .tracks
            .get(&target.track_id())
            .unwrap()
            .automation_lanes
            .get(&target)
            .unwrap();
        let mut pts: Vec<_> = lane.points.values().copied().collect();
        pts.sort_by_key(|p| p.tick);
        pts
    };
    let count_before = before.len();
    assert!(count_before >= 2, "夹具泳道至少两个点才能验「其余不变」");

    let ops = delete_automation_point_ops(&project, lane_idx, click_x_px, 0.0, tpp);
    assert_eq!(ops.len(), 1);

    ops[0].apply(&mut project).expect("删除必须能 apply");
    let after: Vec<AutomationPoint> = {
        let lane = project
            .tracks
            .get(&target.track_id())
            .unwrap()
            .automation_lanes
            .get(&target)
            .unwrap();
        let mut pts: Vec<_> = lane.points.values().copied().collect();
        pts.sort_by_key(|p| p.tick);
        pts
    };
    assert_eq!(after.len(), count_before - 1, "点数必须恰好减 1");
    let expected: Vec<AutomationPoint> = before
        .iter()
        .copied()
        .filter(|p| p.id != point.id)
        .collect();
    assert_eq!(after, expected, "其余点必须逐字不变");

    ops[0]
        .apply_inverse(&mut project)
        .expect("撤销必须能 apply_inverse");
    let restored: Vec<AutomationPoint> = {
        let lane = project
            .tracks
            .get(&target.track_id())
            .unwrap()
            .automation_lanes
            .get(&target)
            .unwrap();
        let mut pts: Vec<_> = lane.points.values().copied().collect();
        pts.sort_by_key(|p| p.tick);
        pts
    };
    assert_eq!(restored, before, "撤销后必须逐字复原");
}

#[test]
fn empty_lane_and_out_of_tolerance_never_produce_deletes() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("投影");
    let tpp = view.ticks_per_pixel.max(1);

    // 容差外：取一个远超 8px 容差的 x（1_000_000 px）。
    let (lane_idx, _) = first_lane_with_points();
    let ops = delete_automation_point_ops(&project, lane_idx, 1_000_000.0, 0.0, tpp);
    assert!(ops.is_empty(), "容差外绝不能误删，实得 {ops:?}");

    // 越界泳道下标：同样空。
    let ops = delete_automation_point_ops(&project, 9999, 0.0, 0.0, tpp);
    assert!(ops.is_empty(), "越界泳道必须空，实得 {ops:?}");

    // 真正没有泳道的工程：默认工程投影为空，任何删除都是空。
    let empty = yeban_model::YebanProjectV1::default();
    let ops = delete_automation_point_ops(&empty, 0, 0.0, 0.0, tpp);
    assert!(ops.is_empty(), "空工程必须不产出删除，实得 {ops:?}");
}

// ---------- 装配判据（源码文本级，抗重依赖；GUI 实测交 CI） ----------

/// WIN-151 回归：旧手势机在 `down` 时先问 `automation-lane-drag-hit`，
/// 而它按 8px 双容差命中既有点 ⇒ Alt+单击点中心被当成拖动，松手只改值不删点。
/// 修复把 Alt 判定提到最前（gesture-mode = 4），并在 move/up 各接一支。
#[test]
fn alt_click_on_point_center_bypasses_point_drag() {
    let lane_start = ARR
        .find("lane-touch := TouchArea")
        .expect("编曲视图缺少 automation lane-touch");
    let lane = &ARR[lane_start..];
    let down_start = lane
        .find("if event.kind == PointerEventKind.down && event.button == PointerEventButton.left")
        .expect("泳道 pointer-event 缺少 down 分支");
    let down_end = lane[down_start..]
        .find("} else if event.kind == PointerEventKind.move")
        .map(|offset| down_start + offset)
        .expect("泳道 pointer-event 缺少 move 分支");
    let down = &lane[down_start..down_end];
    let alt = down
        .find("if event.modifiers.alt")
        .expect("WIN-151：down 必须先判 Alt，否则点中心会被拖动抢走");
    let drag = down
        .find("root.automation-lane-drag-hit(")
        .expect("既有点拖动分支应仍在（非 Alt 手势继续可拖）");
    assert!(
        alt < drag,
        "Alt 判定必须在 automation-lane-drag-hit 之前：Alt+单击点中心应删点，不是拖点"
    );
    assert!(
        down.contains("self.gesture-mode = 4"),
        "Alt 按下必须钉成 mode 4（只读删点手势）"
    );

    let up_start = lane
        .find("} else if event.kind == PointerEventKind.up")
        .expect("泳道 pointer-event 缺少 up 分支");
    let up_end = lane[up_start..]
        .find("} else if event.kind == PointerEventKind.cancel")
        .map(|offset| up_start + offset)
        .expect("泳道 pointer-event 缺少 cancel 分支");
    let up = &lane[up_start..up_end];
    let mode4 = up
        .find("if self.gesture-mode == 4")
        .expect("WIN-151：up 必须先处理 Alt 删点手势");
    let delete = up
        .find("root.automation-lane-delete(")
        .expect("mode 4 松手必须调用删除回调");
    assert!(mode4 < delete, "mode 4 分支内必须先判手势再删除");
}

const BRIDGE: &str = include_str!("../src/bridge.rs");
const ARR: &str = include_str!("../ui/arrangement.slint");
const APP: &str = include_str!("../ui/app.slint");
const HOST: &str = include_str!("../src/host.rs");
const LIVE: &str = include_str!("../src/live_surface.rs");

#[test]
fn ui_entry_and_host_wiring_present() {
    assert!(
        BRIDGE.contains("pub fn delete_automation_point_ops("),
        "bridge 缺少删除 op 生成器"
    );
    assert!(
        BRIDGE.contains("Op::RemoveAutomationPoint {"),
        "删除生成器必须产出 RemoveAutomationPoint"
    );
    assert!(
        ARR.contains("callback automation-lane-delete(length, length);"),
        "编曲视图缺少删除回调声明"
    );
    assert!(
        APP.contains("callback automation-lane-delete(length, length);")
            && APP.contains("automation-lane-delete(x, y) =>"),
        "app.slint 未声明或未转发删除回调"
    );
    assert!(
        HOST.contains("pub fn wire_automation_lane_delete(")
            && HOST.contains("wire_automation_lane_delete(ui, port);"),
        "宿主未接线删除回调"
    );
    assert!(HOST.contains("delete automation point"), "删除提交说明缺失");
    assert!(
        LIVE.contains("wire_automation_lane_delete(&window, undo);"),
        "无头判据装配面未接线删除回调（与生产面分叉）"
    );
}

#[test]
fn alt_delete_wins_over_ctrl_cycle() {
    // 在泳道单击分派块内，删点回调必须先于切曲线回调 —— Alt 优先级高于 Ctrl。
    let arr = ARR;
    let del = arr
        .find("root.automation-lane-delete(")
        .expect("Alt 单击未接入删除回调");
    let cycle = arr
        .find("root.automation-lane-cycle-curve(")
        .expect("Ctrl 单击未接入切曲线回调");
    assert!(del < cycle, "Alt 删点分支必须先于 Ctrl 切曲线判定");
    assert!(
        arr.contains("if event.modifiers.alt"),
        "缺少 Alt 修饰键判定"
    );
}

/// T-FIX-2005483（T-WIN-VAL-20261204-151）：Alt+点击点中心必须删点。
///
/// 红对照：修复前的 down 分支**无条件**进既有点拖动（mode 3），up 分支在
/// mode 3 只走 `automation-lane-drag-release`（原地松手是空 op），Alt 删点分支
/// 根本到不了 —— 这正是"点中心点不删"的根因。命中容差（8px ≈ 点半径）对
/// **中心点击**恒为真，所以只调容差救不了；必须在按下阶段把 Alt 让给删点。
#[test]
fn alt_click_on_point_center_is_not_stolen_by_point_drag() {
    let start = ARR
        .find("if event.kind == PointerEventKind.down && event.button == PointerEventButton.left {")
        .expect("泳道按下分支");
    let end = ARR
        .find("} else if event.kind == PointerEventKind.move && self.gesture-pressed {")
        .expect("泳道移动分支");
    let down = &ARR[start..end];
    assert!(
        down.contains("!event.modifiers.alt && root.automation-lane-drag-hit("),
        "Alt 按下不得进既有点拖动模式（mode 3 会在松手时抢走删点分支）: {down:?}"
    );

    // 中心点击仍须在删除函数的 tick 容差内（8px，覆盖点半径）。
    let project = demo_project();
    let (lane_idx, point) = first_lane_with_points();
    let view = ViewState::from_project(&project).expect("投影");
    let tpp = view.ticks_per_pixel.max(1);
    let center_x = point.tick as f32 / tpp as f32;
    let ops = delete_automation_point_ops(&project, lane_idx, center_x, 0.0, tpp);
    assert_eq!(
        ops.len(),
        1,
        "点中心必须命中删点（容差覆盖点半径），实得 {ops:?}"
    );
}
