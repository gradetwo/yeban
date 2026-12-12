//! T-FIX-2017080：自动化泳道吸附来源归编排区 + 拖动命中容差未吸附判定
//! （裁决 4352，审计 T-AUDIT-20261212-311 I1/I2）。
//!
//! - I1：编排区自动化泳道的点吸附（单击 / Shift+单击新增 / 拖动落点）
//!   此前误取钢琴卷帘的吸附开关 + 网格（`roll_snap_ticks_from_ui`），
//!   编排区自己的 arr-snap / arr-grid 只管片段拖动。修复后与片段拖动
//!   同源，走 `arr_snap_ticks_from_ui` 单一读点。
//! - I2：`automation_lane_drag_hit` 此前先把抓取位置吸附到网格、再用
//!   吸附后的 tick 判 8 px 命中容差——粗网格下抓在点上也判不中、抓在
//!   空处反而被吸附到点上误判命中。修复后命中容差用未吸附的抓取
//!   位置判定，吸附只作用于拖动落点。
//!
//! 判据：演示工程贝斯轨声相泳道（点 0 / 960 / 2880，30 tick/px）上，
//! 卷帘与编排区吸附开关 / 网格反着设置时，新增 / 单击 / 拖动落点只认
//! 编排区一侧；粗网格下拖点命中仍按抓取像素判 8 px 容差。

use slint::Model as _;
use std::rc::Rc;
use yeban_app::automation::project_lanes_at_cursor;
use yeban_app::bridge::{
    DEFAULT_TICKS_PER_PIXEL, ViewState, automation_lane_drag_ops, demo_project,
};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{AutomationTarget, Op};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 贝斯轨声相泳道全部点 tick，按 tick 排序。
fn pan_ticks(undo: &UndoPort) -> Vec<u64> {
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
        let mut ticks: Vec<u64> = lane.points.values().map(|point| point.tick).collect();
        ticks.sort_unstable();
        ticks
    })
    .expect("读回工程")
}

struct Fixture {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    /// A8 点（tick 960）的内容帧坐标（回调实参口径：x 为泳道横坐标，
    /// y 为 `band_y - 42 + 带内局部 y`）。
    vertex_x: f32,
    vertex_y: f32,
    lane_index: usize,
    band_height: f32,
}

fn fixture(session_name: &str) -> Fixture {
    let project = demo_project();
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
    let (lane_index, band_height, vertex_local_y) = (lane.index, lane.band_height, vertex.y);

    let view = ViewState::from_project(&project).expect("演示工程投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session =
        UndoSession::open(session_name, "ui-test", project.clone(), 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_edit_surfaces(port.ui(), &undo);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let ui = port.ui();
    assert!(ui.get_automation_visible(), "起手自动化泳道必须可见");
    assert_eq!(ui.get_roll_scroll_x(), 0.0, "测试起手横向滚动必须为 0");
    assert_eq!(
        ui.get_roll_ticks_per_pixel(),
        DEFAULT_TICKS_PER_PIXEL as i32,
        "测试起手缩放必须为 30 tick/px"
    );
    let band_y = ui
        .get_automation_lane_band_ys()
        .row_data(lane_index)
        .expect("声相泳道带 y 必须已投影");
    Fixture {
        vertex_x: 960.0 / DEFAULT_TICKS_PER_PIXEL as f32,
        vertex_y: band_y - 42.0 + vertex_local_y,
        lane_index,
        band_height,
        port,
        undo,
    }
}

/// tick 1500 的横坐标（30 tick/px ⇒ 50 px），落在 960 与 2880 两点之间。
const EMPTY_X: f32 = 1500.0 / DEFAULT_TICKS_PER_PIXEL as f32;

/// I1：编排区吸附关、卷帘吸附开（粗网格 1/1 = 3840 tick）时，
/// Shift+单击新增必须自由落点 1500，不得被卷帘网格吸到 0。
#[test]
fn add_point_ignores_roll_snap_when_arr_snap_off() {
    let fixture = fixture("2017080-add-arr-off");
    let ui = fixture.port.ui();
    ui.set_arr_snap_enabled(false);
    ui.set_roll_snap_enabled(true);
    ui.set_roll_grid_note(0);
    ui.invoke_automation_lane_add_point(EMPTY_X, fixture.vertex_y);
    assert_eq!(
        pan_ticks(&fixture.undo),
        vec![0, 960, 1500, 2880],
        "编排区吸附关时新增点必须自由落点，不得认卷帘吸附"
    );
}

/// I1：编排区吸附开（网格 1/4 = 960 tick）、卷帘吸附关时，
/// Shift+单击新增必须吸到编排区网格 1920。
#[test]
fn add_point_uses_arr_grid_when_roll_snap_off() {
    let fixture = fixture("2017080-add-arr-on");
    let ui = fixture.port.ui();
    ui.set_arr_snap_enabled(true);
    ui.set_arr_grid_note(2);
    ui.set_roll_snap_enabled(false);
    ui.invoke_automation_lane_add_point(EMPTY_X, fixture.vertex_y);
    assert_eq!(
        pan_ticks(&fixture.undo),
        vec![0, 960, 1920, 2880],
        "编排区吸附开时新增点必须吸到编排区网格，不得认卷帘开关"
    );
}

/// I1：普通单击空处新增同理只认编排区吸附（开 960 网格、卷帘关）。
#[test]
fn click_empty_uses_arr_grid_when_roll_snap_off() {
    let fixture = fixture("2017080-click-arr-on");
    let ui = fixture.port.ui();
    ui.set_arr_snap_enabled(true);
    ui.set_arr_grid_note(2);
    ui.set_roll_snap_enabled(false);
    ui.invoke_automation_lane_click(EMPTY_X, fixture.vertex_y);
    assert_eq!(
        pan_ticks(&fixture.undo),
        vec![0, 960, 1920, 2880],
        "编排区吸附开时单击新增必须吸到编排区网格，不得认卷帘开关"
    );
}

/// I1+I2：两侧吸附都开且都是粗网格（1/1）时，抓在 A8 点上（±5 px 内）
/// 必须命中、+9 px 必须不命中——命中容差按未吸附抓取位置判，
/// 不得先把 960 吸到 0 再判容差。
#[test]
fn drag_hit_uses_unsnapped_grab_position() {
    let fixture = fixture("2017080-drag-hit");
    let ui = fixture.port.ui();
    ui.set_arr_snap_enabled(true);
    ui.set_arr_grid_note(0);
    ui.set_roll_snap_enabled(true);
    ui.set_roll_grid_note(0);
    assert!(
        ui.invoke_automation_lane_drag_hit(fixture.vertex_x, fixture.vertex_y),
        "粗网格下抓在点上必须命中，吸附不得参与命中判定"
    );
    assert!(
        ui.invoke_automation_lane_drag_hit(fixture.vertex_x + 5.0, fixture.vertex_y),
        "顶点 +5 px 在 8 px 容差内必须命中"
    );
    assert!(
        !ui.invoke_automation_lane_drag_hit(fixture.vertex_x + 9.0, fixture.vertex_y),
        "顶点 +9 px 超出 8 px 容差必须不命中"
    );
}

/// I1：拖动落点只认编排区吸附——编排区开 960 网格、卷帘关时，
/// 把 A8 点拖到 tick 1500 处必须吸到 1920。
#[test]
fn drag_drop_snaps_to_arr_grid_when_roll_snap_off() {
    let fixture = fixture("2017080-drag-drop-arr-on");
    let ui = fixture.port.ui();
    ui.set_arr_snap_enabled(true);
    ui.set_arr_grid_note(2);
    ui.set_roll_snap_enabled(false);
    ui.invoke_automation_lane_drag_release(
        fixture.vertex_x,
        fixture.vertex_y,
        EMPTY_X,
        fixture.vertex_y,
    );
    assert_eq!(
        pan_ticks(&fixture.undo),
        vec![0, 1920, 2880],
        "拖动落点必须吸到编排区网格，不得认卷帘开关"
    );
}

/// I1：编排区吸附关、卷帘开粗网格时，拖动落点自由落 1500。
#[test]
fn drag_drop_free_when_arr_snap_off() {
    let fixture = fixture("2017080-drag-drop-arr-off");
    let ui = fixture.port.ui();
    ui.set_arr_snap_enabled(false);
    ui.set_roll_snap_enabled(true);
    ui.set_roll_grid_note(0);
    ui.invoke_automation_lane_drag_release(
        fixture.vertex_x,
        fixture.vertex_y,
        EMPTY_X,
        fixture.vertex_y,
    );
    assert_eq!(
        pan_ticks(&fixture.undo),
        vec![0, 1500, 2880],
        "编排区吸附关时拖动落点必须自由落点，不得认卷帘吸附"
    );
}

/// I2（模型层）：抓取位置未吸附判定、吸附只作用于落点。
/// - 粗网格 3840 下抓在顶点 +5 px（tick 1110）必须命中，落到
///   tick 4200 处吸到 3840；
/// - 网格 960 下抓在 tick 600（距 960 点 360 tick > 8 px 容差
///   240 tick）必须不命中——不得因吸附后恰为 960 而误抓。
#[test]
fn drag_ops_hit_unsnapped_and_snap_only_drop() {
    let fixture = fixture("2017080-drag-ops-model");
    let project = demo_project();
    let vertex_local_y = fixture.vertex_y
        - (fixture
            .port
            .ui()
            .get_automation_lane_band_ys()
            .row_data(fixture.lane_index)
            .expect("声相泳道带 y 必须已投影")
            - 42.0);

    let ops = automation_lane_drag_ops(
        &project,
        fixture.lane_index,
        (fixture.vertex_x + 5.0, vertex_local_y),
        (4200.0 / DEFAULT_TICKS_PER_PIXEL as f32, vertex_local_y),
        0.0,
        DEFAULT_TICKS_PER_PIXEL,
        fixture.band_height,
        3840,
    );
    assert_eq!(ops.len(), 1, "粗网格下抓在容差内必须产生一条拖动 Op");
    match &ops[0] {
        Op::SetAutomationPoint {
            old_point: Some(old),
            new_point,
            ..
        } => {
            assert_eq!(old.tick, 960, "必须抓到 A8 点");
            assert_eq!(new_point.tick, 3840, "落点必须吸到网格");
        }
        other => panic!("拖动应为 SetAutomationPoint，实得 {other:?}"),
    }

    let ops = automation_lane_drag_ops(
        &project,
        fixture.lane_index,
        (600.0 / DEFAULT_TICKS_PER_PIXEL as f32, vertex_local_y),
        (EMPTY_X, vertex_local_y),
        0.0,
        DEFAULT_TICKS_PER_PIXEL,
        fixture.band_height,
        960,
    );
    assert!(
        ops.is_empty(),
        "抓取位置距点超出 8 px 容差时不得因吸附恰好落点而误抓"
    );
}
