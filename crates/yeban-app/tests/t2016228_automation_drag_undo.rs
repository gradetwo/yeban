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
//! 5. （T-FIX-2016230 并入，裁决 3341）空撤销栈 Ctrl+Z、Space 播放/暂停、
//!    Ctrl+S 无落点回执；
//! 6. （T-FIX-2016230 并入，裁决 3341）自动化点新增/删除的撤销/重做；
//! 7. （T-FIX-2016230 并入，裁决 3341）超量连续 Ctrl+Z 不越过基线。
//!
//! 合并说明：T-FIX-2016230 的独有例已并入本文件、复用同一 harness；重复
//! helper（pan_points、pan_point、drag、ctrl_z/ctrl_shift_z/ctrl_y、setup
//! 主体）未复制；截图路径已删除——截图 env 未设不得静默跳过，按任务要求
//! 删该路径（截图只作辅助证据，点位判据以 `UndoPort::with_project` 读回为准）。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::Model as _;
use slint::platform::PointerEventButton;
use yeban_app::automation::project_lanes_at_cursor;
use yeban_app::bridge::DEFAULT_TICKS_PER_PIXEL;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::engine_host::EngineHost;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host::{self, SaveStatus};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{SharedProject, UndoPort, UndoSession};
use yeban_engine::transport::TransportState;
use yeban_model::AutomationTarget;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

const PAN_TARGET_KEY: &str = "pan";
const A8_TICK: u64 = 960;
const A9_TICK: u64 = 2880;
const ADD_TICK: u64 = 1920;

struct DecliningPicker;

impl FilePicker for DecliningPicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }
}

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    engine: Rc<RefCell<EngineHost>>,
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
    let session = UndoSession::open("2016228-drag-undo", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    let project = SharedProject::new(project);
    let mut engine = EngineHost::new();
    engine.reload(&project.borrow(), 0).expect("引擎重建");
    engine.stop();
    let engine = Rc::new(RefCell::new(engine));
    let context = Rc::new(RefCell::new(InputContext::new()));

    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    host::wire_transport(
        port.ui(),
        Rc::clone(&engine),
        Some(project.clone()),
        Some(Rc::clone(&undo)),
    );
    host::wire_save(
        port.ui(),
        SaveStatus {
            target: None,
            project: project.clone(),
        },
        None,
        Rc::new(DecliningPicker),
        None,
    );
    host::wire_keys(
        port.ui(),
        context,
        Some(Rc::clone(&undo)),
        Some(Rc::clone(&engine)),
        Some(project.clone()),
    );
    host::apply_transport(port.ui(), engine.borrow().transport());
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");
    Harness { port, undo, engine }
}

fn pan_node(port: &LivePort<MainWindow>) -> (f32, f32, f32) {
    let node = port
        .tree()
        .iter()
        .find(|node| node.id == "track-1-automation-pan-lane")
        .and_then(|node| node.bounds)
        .expect("贝斯声相泳道带必须有几何");
    (node.x as f32, node.y as f32, node.height as f32)
}

/// 产品回调 `automation-lane-add-point` / `automation-lane-delete` 的 y 是
/// **内容帧坐标**：`automation_lane_at_ui_or_project` 用 `band_y - 42px` 减掉
/// 泳道头高。贝斯声相泳道在演示工程里是最高的一条带（52px），按高度选中它。
fn pan_callback_y(port: &LivePort<MainWindow>) -> f32 {
    let tops = port.ui().get_automation_lane_band_ys();
    let heights = port.ui().get_automation_lane_band_heights();
    let count = tops.row_count().min(heights.row_count());
    let idx = (0..count)
        .max_by(|a, b| {
            heights
                .row_data(*a)
                .unwrap_or(0.0)
                .total_cmp(&heights.row_data(*b).unwrap_or(0.0))
        })
        .expect("至少一条泳道带");
    let band_y = tops.row_data(idx).expect("泳道带 top");
    let height = heights.row_data(idx).expect("泳道带 height");
    band_y - 42.0 + height / 2.0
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

fn key(ui: &MainWindow, text: &str, shift: bool, ctrl: bool) -> bool {
    ui.invoke_focus_shortcut_layer();
    // ctrl 参数表示命令键：macOS 落 meta 位，其余落 ctrl 位。
    let macos = cfg!(target_os = "macos");
    ui.invoke_key_action(text.into(), shift, ctrl && !macos, false, ctrl && macos)
}

fn ctrl_z(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action(
        "\u{1a}".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    )
}

fn ctrl_shift_z(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action(
        "\u{1a}".into(),
        true,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    )
}

fn ctrl_y(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action(
        "y".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    )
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
    let Harness { port, undo, .. } = setup();
    assert_eq!(
        pan_points(&undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "起手贝斯声相泳道须为 A7/A8/A9 三点"
    );
    let start = pan_point(&port, &undo, A8_TICK);
    let base_commits = undo.display().commit_count;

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

    assert!(ctrl_shift_z(port.ui()), "Ctrl+Shift+Z 必须被受理");
    port.window().request_redraw();
    let redone = pan_points(&undo)
        .into_iter()
        .find(|(tick, _)| *tick != 0 && *tick != A9_TICK)
        .expect("重做后移动点存在");
    assert_eq!(redone.0, moved.0, "Ctrl+Shift+Z 后 tick 必须回到拖动后值");
    println!("redo: tick={} undone={}", redone.0, undo.display().undone);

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
}

#[test]
fn consecutive_point_drags_undo_twice() {
    let Harness { port, undo, .. } = setup();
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
}

#[test]
fn drag_then_switch_track_undo_still_works() {
    let Harness { port, undo, .. } = setup();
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
}

/// T-FIX-2016230 并入：空撤销栈、Space 播放/暂停、Ctrl+S 无落点回执。
#[test]
fn empty_undo_space_and_ctrl_s_do_not_crash() {
    let Harness {
        port, undo, engine, ..
    } = setup();
    let baseline = pan_points(&undo);
    let base_commits = undo.display().commit_count;

    let handled_empty = ctrl_z(port.ui());
    assert!(handled_empty, "空撤销栈 Ctrl+Z 必须被受理");
    port.window().request_redraw();
    assert_eq!(pan_points(&undo), baseline, "空撤销栈 Ctrl+Z 不得改工程");
    assert_eq!(
        undo.display().commit_count,
        base_commits,
        "空撤销栈 Ctrl+Z 不得新增提交"
    );
    println!("empty-undo: handled={handled_empty} commits={base_commits}");

    assert!(key(port.ui(), " ", false, false), "Space 必须被受理");
    port.window().request_redraw();
    assert_eq!(
        engine.borrow().transport().state,
        TransportState::Playing,
        "Space 后引擎必须进入 Playing，实测 {:?}",
        engine.borrow().transport().state
    );
    assert!(port.ui().get_playing(), "Space 后界面 playing 必须为 true");

    assert!(key(port.ui(), " ", false, false), "第二次 Space 必须被受理");
    port.window().request_redraw();
    assert_eq!(
        engine.borrow().transport().state,
        TransportState::Stopped,
        "第二次 Space 后引擎必须回到 Stopped"
    );
    assert!(
        !port.ui().get_playing(),
        "第二次 Space 后界面 playing 必须为 false"
    );

    assert!(
        key(port.ui(), "s", false, true),
        "Ctrl+S 必须被快捷键层受理"
    );
    assert!(
        port.ui().get_save_status().contains("保存已取消"),
        "无落点工程 Ctrl+S 必须有明确回执，实测：{}",
        port.ui().get_save_status()
    );
    assert!(!port.ui().get_save_succeeded(), "未落盘时不得显示已保存");
    assert!(
        port.ui().get_show_floating_toast(),
        "Ctrl+S 未完成必须弹 toast"
    );
    println!("save: {}", port.ui().get_save_status());
}

/// T-FIX-2020864：撤销/重做历史耗尽后，Ctrl+Z / Ctrl+Shift+Z 不得静默 no-op；
/// 必须给出可见 toast + 状态栏提示，且有历史时行为/提示不变。
#[test]
fn exhausted_undo_redo_shortcuts_report_visible_notice() {
    let Harness { port, undo, .. } = setup();
    let baseline = pan_points(&undo);
    let base_commits = undo.display().commit_count;
    assert!(!undo.display().can_undo);
    assert!(!undo.display().can_redo);

    let assert_notice = |expected: &str| {
        assert!(
            port.ui().get_show_floating_toast(),
            "历史耗尽时快捷键必须弹 toast，期望含：{expected}"
        );
        assert!(
            port.ui().get_toast_message().contains(expected),
            "toast 文案必须含「{expected}」，实测：{}",
            port.ui().get_toast_message()
        );
        assert!(
            port.ui().get_module_status_text().contains(expected),
            "状态栏文案必须含「{expected}」，实测：{}",
            port.ui().get_module_status_text()
        );
    };

    // 场景 1：初始空栈，Ctrl+Z / Ctrl+Shift+Z 都必须可见拒绝、工程不动。
    assert!(ctrl_z(port.ui()), "空栈 Ctrl+Z 必须被快捷键层受理");
    assert_notice("没有可撤销的操作");
    assert_eq!(pan_points(&undo), baseline, "空栈 Ctrl+Z 不得改工程");
    assert_eq!(undo.display().commit_count, base_commits);

    yeban_app::toast::dismiss(port.ui());
    assert!(!port.ui().get_show_floating_toast());
    assert!(
        ctrl_shift_z(port.ui()),
        "空栈 Ctrl+Shift+Z 必须被快捷键层受理"
    );
    assert_notice("没有可重做的操作");
    assert_eq!(pan_points(&undo), baseline, "空栈 Ctrl+Shift+Z 不得改工程");
    assert_eq!(undo.display().commit_count, base_commits);

    // 场景 2：制造历史后撤到底，再按 Ctrl+Z 必须提示不可撤销；有历史撤销不误报。
    yeban_app::toast::dismiss(port.ui());
    let add_point = || {
        let x = ADD_TICK as f32 / DEFAULT_TICKS_PER_PIXEL as f32;
        let y = pan_callback_y(&port);
        port.ui().invoke_automation_lane_add_point(x, y);
    };
    add_point();
    assert_eq!(undo.display().commit_count, base_commits + 1);
    assert!(undo.display().can_undo);
    assert!(ctrl_z(port.ui()), "有历史 Ctrl+Z 必须受理");
    assert_eq!(pan_points(&undo), baseline, "Ctrl+Z 必须回到基线");
    assert!(!undo.display().can_undo);
    assert!(undo.display().can_redo);
    assert!(
        !port.ui().get_show_floating_toast(),
        "有历史撤销成功后不得误报空栈提示"
    );
    assert!(port.ui().get_toast_message().is_empty());
    assert!(
        !port
            .ui()
            .get_module_status_text()
            .contains("没有可撤销的操作")
    );

    assert!(ctrl_z(port.ui()), "撤到底后再按 Ctrl+Z 必须被受理");
    assert_notice("没有可撤销的操作");
    assert_eq!(pan_points(&undo), baseline);
    assert_eq!(undo.display().commit_count, base_commits + 1);

    // 有可重做步骤时 Ctrl+Shift+Z 正常重做，不出现空栈提示。
    yeban_app::toast::dismiss(port.ui());
    assert!(
        ctrl_shift_z(port.ui()),
        "有可重做步骤 Ctrl+Shift+Z 必须受理"
    );
    assert_eq!(pan_points(&undo).len(), 4, "重做必须恢复新增点");
    assert!(undo.display().can_undo);
    assert!(!undo.display().can_redo);
    assert!(!port.ui().get_show_floating_toast());
    assert!(port.ui().get_toast_message().is_empty());

    // 场景 3：撤销后新增提交清空重做分支，Ctrl+Shift+Z 必须提示不可重做。
    assert!(ctrl_z(port.ui()));
    assert!(undo.display().can_redo);
    add_point();
    assert_eq!(undo.display().commit_count, base_commits + 2);
    assert!(!undo.display().can_redo, "撤销后新提交必须清空重做分支");
    yeban_app::toast::dismiss(port.ui());
    assert!(
        ctrl_shift_z(port.ui()),
        "重做分支清空后 Ctrl+Shift+Z 必须被受理"
    );
    assert_notice("没有可重做的操作");
    assert_eq!(pan_points(&undo).len(), 4, "空重做分支快捷键不得改工程");
    assert!(!undo.display().can_redo);
}

/// T-FIX-2016230 并入：自动化点新增/删除的撤销/重做（点身份断言）。
#[test]
fn add_and_delete_automation_point_undo_redo() {
    let Harness { port, undo, .. } = setup();
    assert_eq!(pan_points(&undo).len(), 3, "起手 A7/A8/A9");
    let base_commits = undo.display().commit_count;
    let (x, _, _) = pan_node(&port);
    // 产品回调的 x 是**编曲内容帧 x**（从时间线原点算），不是窗口 x；
    // 窗口 x = 泳道带左缘 + 内容帧 x。这里取 tick=1920 的内容帧 x。
    let empty_tick_x = ADD_TICK as f32 / DEFAULT_TICKS_PER_PIXEL as f32;
    let empty_y = pan_callback_y(&port);
    println!(
        "add: visible={} x={empty_tick_x} y={empty_y}",
        port.ui().get_automation_visible()
    );
    port.ui()
        .invoke_automation_lane_add_point(empty_tick_x, empty_y);
    port.window().request_redraw();
    let _ = port.window().capture().expect("新增点后重绘");
    let after_add = pan_points(&undo);
    assert_eq!(
        after_add.len(),
        4,
        "空泳道点击必须新增一个点：{after_add:?}"
    );
    let added_value = after_add
        .iter()
        .find(|(tick, _)| *tick == ADD_TICK)
        .map(|(_, value)| *value)
        .expect("新增点 tick=1920 必须存在");
    assert!(
        after_add.contains(&(0, -1.0))
            && after_add.contains(&(A8_TICK, 0.0))
            && after_add.contains(&(A9_TICK, 1.0)),
        "新增后原三点必须在位：{after_add:?}"
    );
    assert_eq!(
        undo.display().commit_count,
        base_commits + 1,
        "新增点一条提交"
    );

    assert!(ctrl_z(port.ui()), "新增点后 Ctrl+Z 必须受理");
    assert_eq!(
        pan_points(&undo),
        vec![(0, -1.0), (A8_TICK, 0.0), (A9_TICK, 1.0)],
        "Ctrl+Z 必须删除刚新增的点，原三点精确恢复"
    );
    assert!(ctrl_shift_z(port.ui()), "新增点 Ctrl+Shift+Z 必须受理");
    let redone_add = pan_points(&undo);
    assert_eq!(redone_add.len(), 4, "重做后新增点必须回来");
    assert!(
        redone_add.contains(&(ADD_TICK, added_value)),
        "重做后新增点必须同 tick 同 value 回来：{redone_add:?}"
    );

    let a8 = pan_point(&port, &undo, A8_TICK);
    let delete_x = a8.0 - x;
    let delete_y = pan_callback_y(&port);
    port.ui().invoke_automation_lane_delete(delete_x, delete_y);
    port.window().request_redraw();
    let _ = port.window().capture().expect("删除点后重绘");
    let after_delete = pan_points(&undo);
    assert_eq!(
        after_delete,
        vec![(0, -1.0), (ADD_TICK, added_value), (A9_TICK, 1.0)],
        "Alt+单击必须删除 A8：{after_delete:?}"
    );
    assert_eq!(
        undo.display().commit_count,
        base_commits + 2,
        "删除 A8 一条提交"
    );

    assert!(ctrl_z(port.ui()), "删除后 Ctrl+Z 必须受理");
    assert_eq!(
        pan_points(&undo),
        vec![
            (0, -1.0),
            (A8_TICK, 0.0),
            (ADD_TICK, added_value),
            (A9_TICK, 1.0)
        ],
        "Ctrl+Z 必须恢复 A8"
    );
    assert!(ctrl_y(port.ui()), "Ctrl+Y 必须受理");
    assert_eq!(
        pan_points(&undo),
        vec![(0, -1.0), (ADD_TICK, added_value), (A9_TICK, 1.0)],
        "Ctrl+Y 必须再次删除 A8"
    );
}

/// T-FIX-2016230 并入：超量连续 Ctrl+Z 不得越过基线。
///
/// 拖动+撤销/重做本身已被 `drag_then_undo_redo_keeps_point` 覆盖；本例只取
/// 2016230 用例 3 的独有尾部——一次拖动撤销后连续超量 Ctrl+Z。
#[test]
fn over_undo_after_drag_stays_at_baseline() {
    let Harness { port, undo, .. } = setup();
    let baseline = vec![(0, -1.0), (A8_TICK, 0.0), (A9_TICK, 1.0)];
    assert_eq!(
        pan_points(&undo),
        baseline,
        "起手贝斯声相泳道须为 A7/A8/A9 三点"
    );
    let base_commits = undo.display().commit_count;
    let start = pan_point(&port, &undo, A8_TICK);
    drag(&port, start, (start.0 + 90.0, start.1));
    let moved = pan_points(&undo)
        .into_iter()
        .find(|(tick, _)| *tick != 0 && *tick != A9_TICK)
        .expect("拖动后移动点存在");
    assert_ne!(moved.0, A8_TICK, "拖动必须改变 tick");
    assert_eq!(
        undo.display().commit_count,
        base_commits + 1,
        "拖动一条提交"
    );

    assert!(ctrl_z(port.ui()), "拖动后 Ctrl+Z 必须受理");
    assert_eq!(pan_points(&undo), baseline, "Ctrl+Z 必须恢复 A8 基线");

    for _ in 0..8 {
        let _ = ctrl_z(port.ui());
    }
    port.window().request_redraw();
    assert_eq!(pan_points(&undo), baseline, "连续 Ctrl+Z 不得越过基线");
    assert!(
        undo.display().undone <= undo.display().commit_count,
        "撤销步数不得越界"
    );
    assert!(
        undo.display().commit_count >= base_commits,
        "连续撤销不得减少提交数"
    );
    assert!(!undo.display().can_undo, "越过基线后不得再能撤销");
    println!(
        "over-undo: commits={} undone={} can_undo={}",
        undo.display().commit_count,
        undo.display().undone,
        undo.display().can_undo
    );
}
