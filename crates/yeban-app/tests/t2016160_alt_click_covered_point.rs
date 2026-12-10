//! T-FIX-2016160：片段覆盖区内的 Alt+单击既有点必须删除该点，
//! 而不是被拖点手势吞掉。
//!
//! - 前提复现（ISS-MXG6MU91-302D65）：演示工程鼓轨音量泳道 A2 点
//!   （tick 1920）落在鼓轨片段覆盖区内（片段 0..3840 tick = 0..128px），
//!   指针事件走片段拖动面（clip-touch）的 `covered-point-drag` 路径；
//!   该路径的 `up` 分支只处理了 Ctrl/Cmd（切曲线），没有 Alt 分支，
//!   于是 Alt+单击只走 `automation-lane-drag-release`——无位移时是空
//!   操作（或把点值微调到点击 y），点删不掉。未覆盖区的 Alt+单击走
//!   泳道手势区 mode 4，本来就能删；空白覆盖区的 Alt+单击走
//!   `automation-lane-delete`，本来也能删——只有「点住既有点」这一
//!   格是漏的。
//! - 修复判据：Alt+单击 A2 → A2 消失，其余点不动；Alt+横拖 A2
//!   +90px → 点移动（tick 变化）、曲线保持 Logarithmic（拖点语义
//!   未破坏，Alt+拖动不是删除）。

use std::cell::RefCell;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::automation::project_lanes_at_cursor;
use yeban_app::bridge::{
    DEFAULT_TICKS_PER_PIXEL, ViewState, automation_lane_drag_hit, demo_project,
};
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::AutomationTarget;
use yeban_model::ids::EntityId;
use yeban_model::music::CurveType;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

/// 演示工程鼓轨音量泳道的点（按 tick 排序）：`(tick, value, curve)`。
fn volume_points(undo: &UndoPort) -> Vec<(u64, f32, CurveType)> {
    undo.with_project(|project| {
        let track = project
            .tracks
            .values()
            .find(|track| track.name == "鼓")
            .expect("演示工程有鼓轨");
        let target = AutomationTarget::TrackVolume { track_id: track.id };
        let lane = track
            .automation_lanes
            .get(&target)
            .expect("鼓轨音量泳道存在");
        let mut points: Vec<(u64, f32, CurveType)> = lane
            .points
            .values()
            .map(|point| (point.tick, point.value, point.curve))
            .collect();
        points.sort_by_key(|point| point.0);
        points
    })
    .expect("读回工程")
}

/// 演示工程鼓轨音量泳道指定 id 的点的 tick。
fn volume_point_tick(undo: &UndoPort, point_id: EntityId) -> u64 {
    undo.with_project(|project| {
        let track = project
            .tracks
            .values()
            .find(|track| track.name == "鼓")
            .expect("演示工程有鼓轨");
        let target = AutomationTarget::TrackVolume { track_id: track.id };
        let lane = track
            .automation_lanes
            .get(&target)
            .expect("鼓轨音量泳道存在");
        lane.points.get(&point_id).expect("音量泳道 A2 点仍在").tick
    })
    .expect("读回工程")
}

/// 起一个带演示工程的主窗口，返回 `(port, undo, A2 点屏上位置)`。
/// A2（tick 1920，x=64px）落在鼓轨片段（0..128px）覆盖区内。
fn open_demo_with_a2() -> (
    LivePort<yeban_app::ui::MainWindow>,
    Rc<UndoPort>,
    (f32, f32),
) {
    let project = demo_project();
    let lanes =
        project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|lane| lane.track_index == 0 && lane.target_key == "volume")
        .expect("鼓轨音量泳道存在");
    let vertex = lane
        .points
        .iter()
        .find(|vertex| vertex.tick == 1920)
        .expect("音量泳道 A2 点顶点存在");
    assert!(!lane.folded, "鼓轨音量泳道必须未折叠，否则点不可点");

    // 覆盖前提自检：A2 的 x 必须落在鼓轨片段矩形内，否则这次点击走的
    // 就不是片段覆盖区路径，判据测不到要修的那条分支。
    let view = ViewState::from_project(&project).expect("演示工程投影");
    let covered = view.clips.iter().any(|clip| {
        clip.track_index == 0 && vertex.x >= clip.x && vertex.x <= clip.x + clip.width.max(12.0)
    });
    assert!(
        covered,
        "自检：A2 点必须落在片段覆盖区内，否则测试坐标算错了"
    );

    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session = UndoSession::open("2016160-alt-click", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");

    let ui = port.ui();
    assert_eq!(ui.get_roll_scroll_x(), 0.0, "测试起手横向滚动必须为 0");
    let lane_node = port
        .tree()
        .iter()
        .find(|node| node.id == lane.element_id)
        .and_then(|node| node.bounds)
        .expect("音量泳道带必须有几何");
    let point_x = lane_node.x as f32 + vertex.x;
    let point_y = lane_node.y as f32 + vertex.y;

    // 先用同一命中判定自检：该屏上位置按泳道手势区的坐标换算必须命中 A2 点。
    let hit = automation_lane_drag_hit(
        &project,
        lane.index,
        vertex.x,
        vertex.y,
        0.0,
        DEFAULT_TICKS_PER_PIXEL,
        lane.band_height,
        0,
    );
    assert!(
        hit.is_some(),
        "自检：A2 点屏上位置必须命中既有点，否则测试坐标算错了"
    );
    (port, undo, (point_x, point_y))
}

#[test]
fn alt_click_on_covered_automation_point_deletes_it() {
    let (port, undo, (point_x, point_y)) = open_demo_with_a2();
    assert_eq!(
        volume_points(&undo),
        vec![
            (0, -3.2, CurveType::Linear),
            (1920, -8.0, CurveType::Logarithmic),
            (3840, -1.0, CurveType::Linear),
        ],
        "起手鼓轨音量泳道须为 A1/A2/A3 三点"
    );

    // Alt+单击 A2：必须删除 A2，其余点不动。
    port.window().key_press(slint::platform::Key::Alt);
    port.window().pointer_down(
        LogicalPosition::new(point_x, point_y),
        PointerEventButton::Left,
    );
    port.window().pointer_up(
        LogicalPosition::new(point_x, point_y),
        PointerEventButton::Left,
    );
    port.window().key_release(slint::platform::Key::Alt);
    port.window().request_redraw();
    assert_eq!(
        volume_points(&undo),
        vec![
            (0, -3.2, CurveType::Linear),
            (3840, -1.0, CurveType::Linear),
        ],
        "覆盖区内 Alt+单击 A2 必须删掉 A2，只剩 A1/A3"
    );
    let _ = port.window().capture().expect("结束后窗口");
}

#[test]
fn alt_drag_on_covered_automation_point_moves_it() {
    let (port, undo, (point_x, point_y)) = open_demo_with_a2();
    let point_id = undo
        .with_project(|project| {
            let track = project
                .tracks
                .values()
                .find(|track| track.name == "鼓")
                .expect("演示工程有鼓轨");
            let target = AutomationTarget::TrackVolume { track_id: track.id };
            track
                .automation_lanes
                .get(&target)
                .expect("鼓轨音量泳道存在")
                .points
                .values()
                .find(|point| point.tick == 1920)
                .map(|point| point.id)
        })
        .expect("读回工程")
        .expect("音量泳道 A2 点存在");

    // Alt+横拖 A2 +90px：仍是拖点——tick 变化、值与曲线不变（Alt+拖动
    // 不是删除；只有未拖动的 Alt+单击才删点）。
    port.window().key_press(slint::platform::Key::Alt);
    port.window().pointer_down(
        LogicalPosition::new(point_x, point_y),
        PointerEventButton::Left,
    );
    port.window()
        .pointer_move(LogicalPosition::new(point_x + 90.0, point_y));
    port.window().pointer_up(
        LogicalPosition::new(point_x + 90.0, point_y),
        PointerEventButton::Left,
    );
    port.window().key_release(slint::platform::Key::Alt);
    port.window().request_redraw();
    let moved_tick = volume_point_tick(&undo, point_id);
    assert_ne!(
        moved_tick, 1920,
        "Alt+拖动 A2 点必须改 tick（拖点语义），实测仍为 1920"
    );
    let (_, moved_value, moved_curve) = volume_points(&undo)
        .into_iter()
        .find(|point| point.0 == moved_tick)
        .expect("拖动后的 A2 点存在");
    assert!(
        (moved_value - (-8.0)).abs() < 0.01,
        "Alt+拖动后 A2 点的值必须保持 -8.0，实测 {moved_value}"
    );
    assert_eq!(
        moved_curve,
        CurveType::Logarithmic,
        "Alt+拖动后 A2 点的曲线必须保持 Logarithmic"
    );
    let _ = port.window().capture().expect("结束后窗口");
}
