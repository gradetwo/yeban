//! T-FIX-2016228：自动化点拖动后的撤销/重做与边界复测。
//!
//! 本测试用 Tier-1 LivePort 在 Windows 上创建真实软件窗口，向泳道注入
//! pointer down/move/up；走的回调与 `run_gui` 相同（`wire_edit_surfaces`
//! 内含 `wire_automation_lane_drag`），不经过 UI-MCP 测试壳。
//!
//! 覆盖：
//! 1. 单点拖动 → Ctrl+Z 回原 tick/value，Ctrl+Shift+Z 重做；
//! 2. 多点连续拖动 → 两次 Ctrl+Z 逐步回退；
//! 3. 拖动后点击另一条轨道 → Ctrl+Z 仍撤销原点；
//! 4. Ctrl+Y 重做路径。

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::automation::project_lanes_at_cursor;
use yeban_app::bridge::DEFAULT_TICKS_PER_PIXEL;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::AutomationTarget;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort, encode_rgb8};

const PAN_TARGET_KEY: &str = "pan";
const A8_TICK: u64 = 960;
const A9_TICK: u64 = 2880;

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
    let session =
        UndoSession::open("2016228-drag-undo", "ui-test", project, 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");
    Harness { port, undo }
}

fn capture(port: &LivePort<MainWindow>, name: &str) {
    let Ok(dir) = std::env::var("T2016228_SHOT_DIR") else {
        return;
    };
    let image = port.window().capture().expect("截图");
    let bytes = encode_rgb8(&image);
    let path = Path::new(&dir).join(name);
    std::fs::write(&path, bytes).expect("写截图");
    println!("shot: {}", path.display());
}

fn pan_point(port: &LivePort<MainWindow>, undo: &UndoPort, tick: u64) -> (f32, f32) {
    let project = undo.project();
    let lanes =
        project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|lane| lane.track_index == 1 && lane.target_key == PAN_TARGET_KEY)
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

fn drag(port: &LivePort<MainWindow>, from: (f32, f32), to: (f32, f32)) {
    port.window().request_redraw();
    port.window().pointer_down(
        LogicalPosition::new(from.0, from.1),
        PointerEventButton::Left,
    );
    let dx = to.0 - from.0;
    let steps = ((dx.abs() / 30.0).ceil() as usize).max(1);
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        port.window().pointer_move(LogicalPosition::new(
            from.0 + (to.0 - from.0) * t,
            from.1 + (to.1 - from.1) * t,
        ));
    }
    port.window()
        .pointer_up(LogicalPosition::new(to.0, to.1), PointerEventButton::Left);
    port.window().request_redraw();
    let _ = port.window().capture().expect("拖动后重绘");
}

fn ctrl_z(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action("\u{1a}".into(), false, true, false, false)
}

fn ctrl_shift_z(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action("\u{1a}".into(), true, true, false, false)
}

fn ctrl_y(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action("y".into(), false, true, false, false)
}

fn click_track_header(port: &LivePort<MainWindow>, id: &str) {
    let node = port
        .tree()
        .iter()
        .find(|node| node.id == id)
        .and_then(|node| node.bounds)
        .unwrap_or_else(|| panic!("轨道头 {id} 必须有几何"));
    let point = (node.x as f32 + 20.0, node.y as f32 + 12.0);
    port.window().pointer_down(
        LogicalPosition::new(point.0, point.1),
        PointerEventButton::Left,
    );
    port.window().pointer_up(
        LogicalPosition::new(point.0, point.1),
        PointerEventButton::Left,
    );
    port.window().request_redraw();
}

#[test]
fn drag_then_undo_redo_keeps_point() {
    let Harness { port, undo } = setup();
    assert_eq!(
        pan_points(&undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "起手贝斯声相泳道须为 A7/A8/A9 三点"
    );
    let start = pan_point(&port, &undo, A8_TICK);
    let base_commits = undo.display().commit_count;
    capture(&port, "01-before-drag.png");

    drag(&port, start, (start.0 + 90.0, start.1));
    let moved = pan_points(&undo)
        .into_iter()
        .find(|(tick, _)| *tick != 0 && *tick != A9_TICK)
        .expect("拖动后移动点存在");
    assert_ne!(moved.0, A8_TICK, "拖动必须改变 tick");
    assert!((moved.1 - 0.0).abs() < 0.001, "水平拖动必须保持 value");
    let commits_after_drag = undo.display().commit_count;
    println!(
        "drag: tick={} value={} commit={commits_after_drag}",
        moved.0, moved.1
    );
    assert_eq!(
        commits_after_drag,
        base_commits + 1,
        "一次拖动必须只新增一条撤销提交"
    );
    capture(&port, "02-after-drag.png");

    assert!(ctrl_z(port.ui()), "Ctrl+Z 必须被快捷键入口受理");
    port.window().request_redraw();
    assert_eq!(
        pan_points(&undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "Ctrl+Z 后 A8 必须回到 tick=960/value=0.0"
    );
    println!(
        "undo: commits={} undone={}",
        undo.display().commit_count,
        undo.display().undone
    );
    capture(&port, "03-after-ctrl-z.png");

    assert!(ctrl_shift_z(port.ui()), "Ctrl+Shift+Z 必须被受理");
    port.window().request_redraw();
    let redone = pan_points(&undo)
        .into_iter()
        .find(|(tick, _)| *tick != 0 && *tick != A9_TICK)
        .expect("重做后移动点存在");
    assert_eq!(redone.0, moved.0, "Ctrl+Shift+Z 后 tick 必须回到拖动后值");
    println!("redo: tick={} undone={}", redone.0, undo.display().undone);
    capture(&port, "04-after-ctrl-shift-z.png");

    assert!(ctrl_z(port.ui()), "第二次 Ctrl+Z 必须被受理");
    assert_eq!(
        pan_points(&undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "第二次 Ctrl+Z 后必须回原三点"
    );
    assert!(ctrl_y(port.ui()), "Ctrl+Y 必须被受理");
    port.window().request_redraw();
    let redone_y = pan_points(&undo)
        .into_iter()
        .find(|(tick, _)| *tick != 0 && *tick != A9_TICK)
        .expect("Ctrl+Y 重做后移动点存在");
    assert_eq!(redone_y.0, moved.0, "Ctrl+Y 后 tick 必须回到拖动后值");
    println!(
        "redo-y: tick={} undone={}",
        redone_y.0,
        undo.display().undone
    );
    capture(&port, "05-after-ctrl-y.png");
}

#[test]
fn consecutive_point_drags_undo_twice() {
    let Harness { port, undo } = setup();
    let base_commits = undo.display().commit_count;
    let start_a8 = pan_point(&port, &undo, A8_TICK);
    drag(&port, start_a8, (start_a8.0 + 90.0, start_a8.1));
    let first = pan_points(&undo);
    let moved_a8 = first
        .iter()
        .find(|(tick, _)| *tick != 0 && *tick != A9_TICK)
        .expect("A8 移动点");
    assert_ne!(moved_a8.0, A8_TICK, "A8 必须移动");
    assert_eq!(
        undo.display().commit_count,
        base_commits + 1,
        "第一次拖动只新增一条提交"
    );
    println!(
        "multi: after_a8={moved_a8:?} commits={}",
        undo.display().commit_count
    );

    let start_a9 = pan_point(&port, &undo, A9_TICK);
    drag(&port, start_a9, (start_a9.0 - 30.0, start_a9.1));
    let second = pan_points(&undo);
    assert_eq!(
        undo.display().commit_count,
        base_commits + 2,
        "连续两点拖动必须新增两条提交"
    );
    let moved_a9 = second
        .iter()
        .find(|(tick, _)| *tick != 0 && *tick != moved_a8.0)
        .expect("A9 移动点存在");
    assert_ne!(moved_a9.0, A9_TICK, "A9 必须移动");
    println!(
        "multi: after_a9={second:?} commits={}",
        undo.display().commit_count
    );
    capture(&port, "06-after-two-drags.png");

    assert!(ctrl_z(port.ui()), "第一次撤销");
    let one_back = pan_points(&undo);
    assert!(
        one_back.contains(moved_a8) && one_back.contains(&(A9_TICK, 1.0)),
        "第一次 Ctrl+Z 必须只回退 A9，保留 A8 移动：{one_back:?}"
    );
    assert!(ctrl_z(port.ui()), "第二次撤销");
    assert_eq!(
        pan_points(&undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "第二次 Ctrl+Z 必须恢复 A8/A9"
    );
    println!(
        "multi: commits={} undone={}",
        undo.display().commit_count,
        undo.display().undone
    );
    capture(&port, "07-after-two-undos.png");
}

#[test]
fn drag_then_switch_track_undo_still_works() {
    let Harness { port, undo } = setup();
    let base_commits = undo.display().commit_count;
    let initial_selected = port.ui().get_selected_track_id().to_string();
    let start = pan_point(&port, &undo, A8_TICK);
    drag(&port, start, (start.0 + 90.0, start.1));
    assert_eq!(
        undo.display().commit_count,
        base_commits + 1,
        "拖动必须新增一条提交"
    );
    click_track_header(&port, "track-2-header");
    let selected_after = port.ui().get_selected_track_id().to_string();
    assert_ne!(
        selected_after, initial_selected,
        "点击另一轨道必须切换选中轨"
    );
    println!("switch: selected={initial_selected} -> {selected_after}");
    assert!(ctrl_z(port.ui()), "切轨后 Ctrl+Z 必须受理");
    port.window().request_redraw();
    assert_eq!(
        pan_points(&undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "切轨后 Ctrl+Z 必须撤销原点拖动"
    );
    assert_eq!(
        port.ui().get_selected_track_id().to_string(),
        selected_after,
        "撤销不得改变当前选中轨"
    );
    capture(&port, "08-after-switch-track-undo.png");
}
