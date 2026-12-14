//! T-FIX-2016161 前提复现：自动化泳道既有点拖动后 Ctrl+Z 是否回到拖前值。
//!
//! 两条判据：
//! 1. `drag_then_ctrl_z_restores_point`：按 `arrangement.slint` 里 `automation-lane-drag-hit`
//!    / `-release` 的实参公式（`self.mouse-x`、`band_ys[i] - 42px + self.mouse-y`）
//!    调 UI 回调完成一次手势，断言提交数 +1、点值改变；随后 Ctrl+Z 断言值回到拖前。
//! 2. `drag_then_undo_port_directly_restores_point`：绕开键盘，直接 `UndoPort::perform(UiAction::Undo)`，
//!    用来分辨"撤销本身坏了"还是"Ctrl+Z 没送到"。

use slint::Model as _;
use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::automation::{AutomationAxis, nth_lane_domain};
use yeban_app::bridge::{DEFAULT_TICKS_PER_PIXEL, ViewState};
use yeban_app::host::{self, ProductionLoop};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::{AutomationPoint, Op, OpOrigin, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    _production: Rc<RefCell<ProductionLoop>>,
}

fn setup() -> Harness {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    port.ui().set_show_lower_dock(false);
    let production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环启动"),
    ));
    let session =
        UndoSession::open("t2016161", "ui-test", project.clone(), 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_automation_lane_drag(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热绘制");
    Harness {
        port,
        undo,
        _production: production,
    }
}

fn point_value(project: &YebanProjectV1, lane_index: usize, point_index: usize) -> Option<f32> {
    let (target, _, _) = nth_lane_domain(project, lane_index)?;
    let lane = project
        .tracks
        .get(&target.track_id())?
        .automation_lanes
        .get(&target)?;
    lane.points.values().nth(point_index).map(|p| p.value)
}

fn ctrl_z(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action(
        "\u{1a}".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    )
}

/// 点的抓取坐标：slint 侧 `automation-lane-drag-hit(self.mouse-x, band_ys[i] - 42px + self.mouse-y)`。
fn point_xy(h: &Harness, lane_index: usize, point_index: usize) -> (AutomationPoint, f32, f32) {
    let ui = h.port.ui();
    let project = h.undo.project();
    let (target, min, max) = nth_lane_domain(&project, lane_index).expect("泳道域");
    let lane = project
        .tracks
        .get(&target.track_id())
        .and_then(|t| t.automation_lanes.get(&target))
        .expect("泳道在工程里");
    let point = lane
        .points
        .values()
        .nth(point_index)
        .copied()
        .expect("点在泳道里");
    let band_y = ui
        .get_automation_lane_band_ys()
        .row_data(lane_index)
        .expect("band_ys 行存在");
    let band_h = ui
        .get_automation_lane_band_heights()
        .row_data(lane_index)
        .expect("band_heights 行存在");
    let axis = AutomationAxis::new(min, max, band_h);
    let abs_y = band_y - 42.0 + axis.y_offset(point.value);
    let x = (point.tick / DEFAULT_TICKS_PER_PIXEL) as f32;
    (point, x, abs_y)
}

/// 手势：抓 lane_index 的第 point_index 个点，纵向下移 `dy` 像素。
fn drag_point(h: &Harness, lane_index: usize, point_index: usize, dy: f32) -> f32 {
    let ui = h.port.ui();
    let (point, x, abs_y) = point_xy(h, lane_index, point_index);
    println!(
        "drag: lane={lane_index} point={} tick={} value={} abs_y={abs_y} x={x}",
        point.id, point.tick, point.value
    );
    println!("drag: hit={}", ui.invoke_automation_lane_drag_hit(x, abs_y));
    let commits_before = h.undo.display().commit_count;
    ui.invoke_automation_lane_drag_release(x, abs_y, x, abs_y + dy);
    let commits_after = h.undo.display().commit_count;
    println!("drag: commits {commits_before} -> {commits_after}");
    assert_eq!(
        commits_after,
        commits_before + 1,
        "一次拖动必须恰好一条提交"
    );
    point.value
}

#[test]
fn drag_then_ctrl_z_restores_point() {
    let h = setup();
    let before = drag_point(&h, 0, 0, 20.0);
    let after = point_value(&h.undo.project(), 0, 0).expect("点还在");
    println!("ctrl-z: value_before_drag={before} value_after_drag={after}");
    let handled = ctrl_z(h.port.ui());
    let restored = point_value(&h.undo.project(), 0, 0).expect("点还在");
    println!("ctrl-z: handled={handled} value_after_ctrl_z={restored}");
    assert!(
        (restored - before).abs() < 1e-3,
        "Ctrl+Z 必须回到拖前值 {before}，实际 {restored}"
    );
    // 重做必须把拖动结果再放回去（Ctrl+Shift+Z 与菜单同一条 Action::Redo）。
    assert!(h.port.ui().invoke_key_action(
        "\u{1a}".into(),
        true,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos")
    ));
    let redone = point_value(&h.undo.project(), 0, 0).expect("点还在");
    println!("ctrl-shift-z: value_after_redo={redone}");
    assert!(
        (redone - after).abs() < 1e-3,
        "Ctrl+Shift+Z 必须重放拖动结果 {after}，实际 {redone}"
    );
}

#[test]
fn drag_then_undo_port_directly_restores_point() {
    let h = setup();
    let before = drag_point(&h, 0, 0, 20.0);
    let after = point_value(&h.undo.project(), 0, 0).expect("点还在");
    println!("direct: value_before_drag={before} value_after_drag={after}");
    h.undo.perform(UiAction::Undo);
    let restored = point_value(&h.undo.project(), 0, 0).expect("点还在");
    println!("direct: value_after_undo={restored}");
    assert!(
        (restored - before).abs() < 1e-3,
        "UndoPort 撤销必须回到拖前值 {before}，实际 {restored}"
    );
}

/// 按下时抓到的点在释放时**已不在原处**（被别的写者挪走）时，必须响亮报错且不产生提交。
#[test]
fn stale_point_at_release_is_reported_loudly() {
    let h = setup();
    let ui = h.port.ui();
    let lane_index = 0;
    let (point, x, abs_y) = point_xy(&h, lane_index, 0);
    assert!(
        ui.invoke_automation_lane_drag_hit(x, abs_y),
        "按下必须抓到这个点"
    );
    // 另一个写者先把同一个点挪走：释放时抓取位置已经没有点。
    let (target, _, _) = nth_lane_domain(&h.undo.project(), lane_index).expect("泳道域");
    let mut moved = point;
    moved.value = point.value + 40.0;
    h.undo
        .commit_ops_with_origin(
            host::now_ms(),
            OpOrigin::UserUi,
            "test move point away",
            vec![Op::SetAutomationPoint {
                target,
                point_id: point.id,
                old_point: Some(point),
                new_point: moved,
            }],
        )
        .expect("挪点提交成功");
    let commits_before = h.undo.display().commit_count;
    let toasts_before = ui.get_toast_message().to_string();
    ui.invoke_automation_lane_drag_release(x, abs_y, x, abs_y + 20.0);
    let commits_after = h.undo.display().commit_count;
    let toast = ui.get_toast_message().to_string();
    println!(
        "stale: commits {commits_before} -> {commits_after} toast={toast} error={} before={toasts_before}",
        ui.get_toast_is_error()
    );
    assert_eq!(commits_after, commits_before, "抓不到点时不得产生提交");
    assert!(ui.get_toast_is_error(), "必须报错而不是静默");
    assert!(toast.contains("已经不在了"), "提示要说清原因，实际 {toast}");
}
