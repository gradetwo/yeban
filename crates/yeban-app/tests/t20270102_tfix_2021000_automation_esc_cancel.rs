//! T-FIX-2021000：自动化点拖动中途按 Esc 必须取消当前手势。
//!
//! 真实 LivePort 指针 down/move + 真实 Slint 键盘 Esc 派发：
//! - Esc 后点留在原位、无提交、不置脏，并显示“已取消”披露；
//! - Esc 后继续移动并松手不得再提交（也不得退化成单击改值/新增/删除）；
//! - 取消后再次正常拖动仍能提交（状态已复位）；
//! - 非拖动状态 Esc 不误报“已取消”，也不改动工程。

use std::cell::RefCell;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::automation::project_lanes_at_cursor;
use yeban_app::bridge::{DEFAULT_TICKS_PER_PIXEL, ViewState, demo_project};
use yeban_app::dirty_guard;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::AutomationTarget;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{KeyCode, Permission, Size, UiTestPort};

const A8_TICK: u64 = 960;

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
}

fn pan_points(undo: &UndoPort) -> Vec<(u64, f32)> {
    undo.with_project(|project| {
        let track = project
            .tracks
            .values()
            .find(|track| track.name == "贝斯")
            .expect("演示工程有贝斯轨");
        let target = AutomationTarget::TrackPan { track_id: track.id };
        let lane = track
            .automation_lanes
            .get(&target)
            .expect("贝斯轨声相泳道存在");
        let mut points: Vec<(u64, f32)> = lane
            .points
            .values()
            .map(|point| (point.tick, point.value))
            .collect();
        points.sort_by_key(|point| point.0);
        points
    })
    .expect("读回工程")
}

fn setup() -> Harness {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    port.ui().set_show_lower_dock(false);
    let session = UndoSession::open("20270102-esc-cancel", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    let saved = Rc::new(dirty_guard::SavedHead::new());
    saved.mark_saved(undo.display().head);
    dirty_guard::install(saved);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    host::wire_trigger_shortcut(port.ui());
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");
    Harness { port, undo }
}

fn pan_point(port: &LivePort<MainWindow>, undo: &UndoPort, tick: u64) -> (f32, f32) {
    let project = undo.project();
    let lanes =
        project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|lane| lane.track_index == 1 && lane.target_key == "pan")
        .expect("贝斯轨声相泳道存在");
    let vertex = lane
        .points
        .iter()
        .find(|vertex| vertex.tick == tick)
        .unwrap_or_else(|| panic!("声相泳道 tick={tick} 点不存在"));
    let node = port
        .tree()
        .iter()
        .find(|node| node.id == lane.element_id)
        .and_then(|node| node.bounds)
        .expect("声相泳道带必须有几何");
    (node.x as f32 + vertex.x, node.y as f32 + vertex.y)
}

fn drag_pointer(port: &LivePort<MainWindow>, from: (f32, f32), to: (f32, f32), release: bool) {
    port.window().request_redraw();
    port.window().pointer_down(
        LogicalPosition::new(from.0, from.1),
        PointerEventButton::Left,
    );
    port.window().pointer_move(LogicalPosition::new(to.0, to.1));
    if release {
        port.window()
            .pointer_up(LogicalPosition::new(to.0, to.1), PointerEventButton::Left);
    }
    port.window().request_redraw();
    let _ = port.window().capture().expect("重绘");
}

#[test]
fn esc_during_automation_point_drag_cancels_and_release_does_not_commit() {
    let mut h = setup();
    let base_points = pan_points(&h.undo);
    assert_eq!(base_points, vec![(0, -1.0), (960, 0.0), (2880, 1.0)]);
    let base_commits = h.undo.display().commit_count;
    let start = pan_point(&h.port, &h.undo, A8_TICK);
    let drag_end = (start.0 + 90.0, start.1 - 20.0);
    drag_pointer(&h.port, start, drag_end, false);
    assert!(
        h.port.ui().get_automation_point_drag_active(),
        "按下并拖动后应处于自动点拖动手势"
    );
    assert_eq!(
        pan_points(&h.undo),
        base_points,
        "拖动中只应有手势，不得提前改工程"
    );

    let inspector_before = h.port.ui().get_show_left_inspector();
    h.port
        .dispatch_key_press(KeyCode::Escape)
        .expect("注入 Esc 到真实 Slint 键盘路径");
    let toast = h.port.ui().get_toast_message().to_string();
    println!(
        "esc: active={} commits={} toast={toast:?} inspector {inspector_before} -> {}",
        h.port.ui().get_automation_point_drag_active(),
        h.undo.display().commit_count,
        h.port.ui().get_show_left_inspector()
    );
    assert!(
        !h.port.ui().get_automation_point_drag_active(),
        "Esc 必须结束自动点拖动手势"
    );
    assert!(
        toast.contains("已取消"),
        "Esc 取消自动点拖动必须有“已取消”可见披露，实际 {toast:?}"
    );
    assert_eq_but_report(&pan_points(&h.undo), &base_points, "Esc 后点必须留在原位");
    assert_eq!(
        h.undo.display().commit_count,
        base_commits,
        "Esc 后不得产生撤销提交"
    );
    let head = h.undo.display().head;
    assert!(
        !dirty_guard::current_is_dirty(head),
        "Esc 取消不得把工程置脏"
    );

    // Esc 之后继续拖、再松手：不得提交、不得单击改值、不得覆盖“已取消”披露。
    let after_cancel = (drag_end.0 + 60.0, drag_end.1 + 30.0);
    h.port
        .window()
        .pointer_move(LogicalPosition::new(after_cancel.0, after_cancel.1));
    h.port.window().pointer_up(
        LogicalPosition::new(after_cancel.0, after_cancel.1),
        PointerEventButton::Left,
    );
    h.port.window().request_redraw();
    let _ = h.port.window().capture().expect("松手后重绘");
    assert_eq_but_report(
        &pan_points(&h.undo),
        &base_points,
        "Esc 后松手不得把拖动落点写进工程",
    );
    assert_eq!(
        h.undo.display().commit_count,
        base_commits,
        "Esc 后松手不得补交提交"
    );
    assert!(
        !dirty_guard::current_is_dirty(h.undo.display().head),
        "Esc 后松手仍不得置脏"
    );
    let toast_after = h.port.ui().get_toast_message().to_string();
    assert!(
        toast_after.contains("已取消"),
        "松手后“已取消”披露不应被提交回执覆盖，实际 {toast_after:?}"
    );

    // 取消后重新正常拖动：状态复位、无 Esc 时提交路径不回归。
    let start_again = pan_point(&h.port, &h.undo, A8_TICK);
    drag_pointer(
        &h.port,
        start_again,
        (start_again.0 + 90.0, start_again.1),
        true,
    );
    let moved_points = pan_points(&h.undo);
    println!(
        "next drag: commits={} points={moved_points:?}",
        h.undo.display().commit_count
    );
    assert_ne!(moved_points, base_points, "正常拖动必须改变自动化点");
    assert_eq!(
        h.undo.display().commit_count,
        base_commits + 1,
        "正常拖动仍恰好一次提交"
    );
    assert!(
        dirty_guard::current_is_dirty(h.undo.display().head),
        "正常拖动提交后必须置脏"
    );
}

#[test]
fn escape_without_automation_drag_keeps_existing_behavior() {
    let mut h = setup();
    let base_points = pan_points(&h.undo);
    let base_commits = h.undo.display().commit_count;
    h.port.ui().set_toast_message("".into());
    h.port
        .dispatch_key_press(KeyCode::Escape)
        .expect("注入 Esc");
    let toast = h.port.ui().get_toast_message().to_string();
    assert!(
        !toast.contains("已取消自动化点拖动"),
        "非拖动状态 Esc 不得误报自动点取消，实际 {toast:?}"
    );
    assert_eq!(pan_points(&h.undo), base_points);
    assert_eq!(h.undo.display().commit_count, base_commits);
    assert!(!h.port.ui().get_automation_point_drag_active());
}

fn assert_eq_but_report(actual: &[(u64, f32)], expected: &[(u64, f32)], label: &str) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "{label}: {actual:?} vs {expected:?}"
    );
    for ((at, av), (et, ev)) in actual.iter().zip(expected.iter()) {
        assert_eq!(at, et, "{label}: tick {actual:?} vs {expected:?}");
        assert!(
            (av - ev).abs() < 1e-4,
            "{label}: value {av} vs {ev} ({actual:?} vs {expected:?})"
        );
    }
}
