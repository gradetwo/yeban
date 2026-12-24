//! T-FIX-2015935：自动化泳道 Ctrl+单击点住既有点必须切换曲线，
//! 而不是被拖点手势吞掉；Ctrl+拖动仍拖点、曲线不变。
//!
//! - 前提复现（ISS-MXFJPX99-04603F）：`lane-touch` 的 pointer down 在
//!   `automation-lane-drag-hit` 命中时无条件进拖点手势（mode 3），
//!   up 只走 `automation-lane-drag-release`；无位移时释放是空操作，
//!   Ctrl+单击于是完全无响应——`automation-lane-cycle-curve` 分支
//!   只有未命中既有点时才可达（故意点偏 8px 才能切曲线，与提示相反）。
//! - 修复判据：演示工程贝斯轨声相泳道 A8 点（tick 960，SCurve）上
//!   Ctrl+单击 → Linear，再点一次 → Exponential；随后 Ctrl+拖动
//!   +90px → tick 变化、曲线保持 Exponential（拖点语义未破坏）。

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
use yeban_model::music::CurveType;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

/// 演示工程贝斯轨声相泳道 A8 点的曲线（tick 960）。
fn pan_point_curve(undo: &UndoPort, tick: u64) -> CurveType {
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
        lane.points
            .values()
            .find(|point| point.tick == tick)
            .expect("声相泳道 960 点存在")
            .curve
    })
    .expect("读回工程")
}

/// 演示工程贝斯轨声相泳道 A8 点的 tick（拖动后按 id 查）。
fn pan_point_tick(undo: &UndoPort, point_id: yeban_model::ids::EntityId) -> u64 {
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
        lane.points.get(&point_id).expect("声相泳道 A8 点仍在").tick
    })
    .expect("读回工程")
}

#[test]
fn ctrl_click_on_automation_point_cycles_curve() {
    let project = demo_project();
    // 贝斯轨声相泳道（track_index 1，target_key "pan"）：A8 点 tick 960、
    // 值 0.0、曲线 SCurve；其 x=32px 在贝斯轨音频片段（64–96px）之外，
    // 指针事件走泳道手势区（lane-touch），不走片段覆盖区。
    let lanes =
        project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|lane| lane.track_index == 1 && lane.target_key == "pan")
        .expect("贝斯轨声相泳道存在");
    let vertex = lane
        .points
        .iter()
        .find(|vertex| vertex.tick == 960)
        .expect("声相泳道 A8 点顶点存在");
    let point_id = project
        .tracks
        .values()
        .find(|track| track.name == "贝斯")
        .and_then(|track| {
            track
                .automation_lanes
                .get(&AutomationTarget::TrackPan { track_id: track.id })
        })
        .and_then(|lane| {
            lane.points
                .values()
                .find(|point| point.tick == 960)
                .map(|point| point.id)
        })
        .expect("声相泳道 A8 点存在");
    assert!(!lane.folded, "贝斯轨声相泳道必须未折叠，否则点不可点");

    let view = ViewState::from_project(&project).expect("演示工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session = UndoSession::open("2015935-ctrl-click", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");

    // A8 点的屏上位置：泳道带节点框 + 顶点（时间轴相对 x、带内相对 y）。
    // 横向滚动必须为 0，否则顶点 x 与节点框的换算要补 scroll。
    let ui = port.ui();
    assert_eq!(ui.get_roll_scroll_x(), 0.0, "测试起手横向滚动必须为 0");
    let lane_node = port
        .tree()
        .iter()
        .find(|node| node.id == lane.element_id)
        .and_then(|node| node.bounds)
        .expect("声相泳道带必须有几何");
    let point_x = lane_node.x as f32 + vertex.x;
    let point_y = lane_node.y as f32 + vertex.y;
    eprintln!(
        "lane={} bounds=({},{},{},{}) vertex=({},{}) point=({},{})",
        lane.element_id,
        lane_node.x,
        lane_node.y,
        lane_node.width,
        lane_node.height,
        vertex.x,
        vertex.y,
        point_x,
        point_y
    );

    // 先用同一命中判定自检：该屏上位置按泳道手势区的坐标换算必须命中 A8 点。
    let hit = automation_lane_drag_hit(
        &project,
        lane.index,
        vertex.x,
        vertex.y,
        0.0,
        DEFAULT_TICKS_PER_PIXEL,
        lane.band_height,
    );
    assert!(
        hit.is_some(),
        "自检：A8 点屏上位置必须命中既有点，否则测试坐标算错了"
    );

    assert_eq!(
        pan_point_curve(&undo, 960),
        CurveType::SCurve,
        "起手 A8 点曲线须为 SCurve"
    );

    // 第一次 Ctrl+单击：SCurve → Linear。
    port.window().key_press(slint::platform::Key::Control);
    port.window().pointer_down(
        LogicalPosition::new(point_x, point_y),
        PointerEventButton::Left,
    );
    port.window().pointer_up(
        LogicalPosition::new(point_x, point_y),
        PointerEventButton::Left,
    );
    port.window().key_release(slint::platform::Key::Control);
    port.window().request_redraw();
    assert_eq!(
        pan_point_curve(&undo, 960),
        CurveType::Linear,
        "点住 A8 点 Ctrl+单击一次必须切到 Linear"
    );

    // 第二次 Ctrl+单击：Linear → Exponential（证明是循环切换，不是单次翻转）。
    port.window().key_press(slint::platform::Key::Control);
    port.window().pointer_down(
        LogicalPosition::new(point_x, point_y),
        PointerEventButton::Left,
    );
    port.window().pointer_up(
        LogicalPosition::new(point_x, point_y),
        PointerEventButton::Left,
    );
    port.window().key_release(slint::platform::Key::Control);
    port.window().request_redraw();
    assert_eq!(
        pan_point_curve(&undo, 960),
        CurveType::Exponential,
        "点住 A8 点 Ctrl+单击两次必须切到 Exponential"
    );

    // Ctrl+拖动 +90px：仍是拖点——tick 变化、曲线保持 Exponential。
    port.window().key_press(slint::platform::Key::Control);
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
    port.window().key_release(slint::platform::Key::Control);
    port.window().request_redraw();
    let moved_tick = pan_point_tick(&undo, point_id);
    assert_ne!(
        moved_tick, 960,
        "Ctrl+拖动 A8 点必须改 tick（拖点语义），实测仍为 960"
    );
    assert_eq!(
        pan_point_curve(&undo, moved_tick),
        CurveType::Exponential,
        "Ctrl+拖动后曲线必须保持 Exponential"
    );
    let _ = port.window().capture().expect("结束后窗口");
}

/// 模型层对照：`cycle_automation_curve_ops` 本身在既有点上循环曲线
///（Linear → Exponential → Logarithmic → SCurve → Linear），
/// 证明待修的只是手势分发，不是曲线切换逻辑。
#[test]
fn cycle_curve_ops_cycles_curve_types() {
    use yeban_app::bridge::cycle_automation_curve_ops;
    let project = demo_project();
    let lanes =
        project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|lane| lane.track_index == 1 && lane.target_key == "pan")
        .expect("贝斯轨声相泳道存在");
    let mut project = project;
    // A8 点起手 SCurve：连切四次应依次 Linear → Exponential → Logarithmic → SCurve。
    let mut expected = CurveType::SCurve;
    for _ in 0..4 {
        let ops = cycle_automation_curve_ops(
            &project,
            lane.index,
            960.0 / DEFAULT_TICKS_PER_PIXEL as f32,
            0.0,
            DEFAULT_TICKS_PER_PIXEL,
        );
        assert_eq!(ops.len(), 1, "点上切曲线必须恰好产生一条 Op");
        for op in &ops {
            op.apply(&mut project).expect("应用切曲线 Op");
        }
        expected = match expected {
            CurveType::Linear => CurveType::Exponential,
            CurveType::Exponential => CurveType::Logarithmic,
            CurveType::Logarithmic => CurveType::SCurve,
            CurveType::SCurve => CurveType::Linear,
            // 与生产 cycle_automation_curve_ops 一致：阶梯类曲线切回 Linear。
            CurveType::Hold | CurveType::Step => CurveType::Linear,
        };
        let curve = project
            .tracks
            .values()
            .find(|track| track.name == "贝斯")
            .and_then(|track| {
                track
                    .automation_lanes
                    .get(&AutomationTarget::TrackPan { track_id: track.id })
            })
            .and_then(|lane| lane.points.values().find(|point| point.tick == 960))
            .expect("声相泳道 A8 点存在")
            .curve;
        assert_eq!(curve, expected, "每切一次曲线必须按顺序推进一档");
    }
}
