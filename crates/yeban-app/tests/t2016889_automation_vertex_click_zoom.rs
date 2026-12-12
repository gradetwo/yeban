//! T-FIX-2016889：自动化断点顶点单击被吞 + 坐标缩放硬编码修复（裁决 4151）。
//!
//! - F1：指针落于顶点 8 px 内先进入拖点分支（mode 3），普通/Shift 单击
//!   松手走零位移拖动返回空 op——手册 ch06 与 tooltip 承诺的「单击顶点
//!   原位改值、Shift+单击无条件新增」在顶点上不可用且静默。修复后
//!   位移 ≤4 px 的单击按修饰键分发 click/add/cycle，拖动仍拖点。
//! - F2：click/add/drag/cycle/delete 五个回调硬编码
//!   `DEFAULT_TICKS_PER_PIXEL`（30）做坐标换算，不用当前横向缩放；
//!   缩放 ≠30 tick/px 时落点 tick 与 8 px 命中容差同时偏移。修复后
//!   统一走 `roll_ticks_per_pixel(ui)` 唯一读点。
//!
//! 判据：演示工程贝斯轨声相泳道 A8 点（tick 960、值 0.0、SCurve）上
//! 普通单击（纵向偏 5 px）原位改值、Shift+单击新增一点、缩放
//! 60 tick/px 下单击仍命中同一点；模型层在 15/30/60 tick/px 下
//! ±5 px 落点与 8 px 容差逐项钉住。

use std::cell::RefCell;
use std::rc::Rc;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::automation::project_lanes_at_cursor;
use yeban_app::bridge::{
    DEFAULT_TICKS_PER_PIXEL, ViewState, automation_lane_add_point_ops, automation_lane_click_ops,
    automation_lane_drag_hit, cycle_automation_curve_ops, delete_automation_point_ops,
    demo_project,
};
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::AutomationTarget;
use yeban_model::Op;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

/// 贝斯轨声相泳道全部点（tick、值），按 tick 排序。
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
        points.sort_by_key(|(tick, _)| *tick);
        points
    })
    .expect("读回工程")
}

struct Fixture {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    point_x: f32,
    point_y: f32,
    lane_x: f32,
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
    assert!(!lane.folded, "贝斯轨声相泳道必须未折叠，否则点不可点");
    let element_id = lane.element_id.clone();
    let (vertex_x, vertex_y) = (vertex.x, vertex.y);

    let view = ViewState::from_project(&project).expect("演示工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session =
        UndoSession::open(session_name, "ui-test", project.clone(), 1).expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");
    assert_eq!(
        port.ui().get_roll_scroll_x(),
        0.0,
        "测试起手横向滚动必须为 0"
    );
    let lane_node = port
        .tree()
        .iter()
        .find(|node| node.id == element_id)
        .and_then(|node| node.bounds)
        .expect("声相泳道带必须有几何");
    Fixture {
        point_x: lane_node.x as f32 + vertex_x,
        point_y: lane_node.y as f32 + vertex_y,
        lane_x: lane_node.x as f32,
        port,
        undo,
    }
}

fn click(fixture: &Fixture, x: f32, y: f32, key: Option<slint::platform::Key>) {
    if let Some(key) = key {
        fixture.port.window().key_press(key);
    }
    fixture
        .port
        .window()
        .pointer_down(LogicalPosition::new(x, y), PointerEventButton::Left);
    fixture
        .port
        .window()
        .pointer_up(LogicalPosition::new(x, y), PointerEventButton::Left);
    if let Some(key) = key {
        fixture.port.window().key_release(key);
    }
    fixture.port.window().request_redraw();
}

/// F1：顶点上普通单击（纵向偏 5 px、仍在拖点命中容差内）必须原位改值，
/// tick 不变、点数不变；修复前被零位移拖动吞掉，值纹丝不动。
#[test]
fn plain_click_on_vertex_edits_value_in_place() {
    let fixture = fixture("2016889-plain-click");
    let before = pan_points(&fixture.undo);
    click(&fixture, fixture.point_x, fixture.point_y + 5.0, None);
    let after = pan_points(&fixture.undo);
    assert_eq!(after.len(), before.len(), "单击顶点改值不得增删点");
    let value = after
        .iter()
        .find(|(tick, _)| *tick == 960)
        .expect("960 点仍在")
        .1;
    assert!(
        value.abs() > 0.01,
        "单击顶点（偏 5 px）必须原位改值，实测值仍为 {value}"
    );
}

/// F1：顶点上 Shift+单击必须无条件新增一点，原点保留；
/// 修复前同样被拖点手势吞掉。
#[test]
fn shift_click_on_vertex_adds_point() {
    let fixture = fixture("2016889-shift-click");
    let before = pan_points(&fixture.undo);
    click(
        &fixture,
        fixture.point_x,
        fixture.point_y,
        Some(slint::platform::Key::Shift),
    );
    let after = pan_points(&fixture.undo);
    assert_eq!(
        after.len(),
        before.len() + 1,
        "Shift+单击顶点必须新增一点，修复前点数不变"
    );
    assert!(
        after
            .iter()
            .any(|(tick, value)| *tick == 960 && *value == 0.0),
        "原 A8 点（tick 960、值 0.0）必须保留"
    );
}

/// F2：横向缩放 60 tick/px 时，顶点屏上 x=960/60=16 px 处单击必须仍
/// 命中 tick 960 的点原位改值；修复前宿主按 30 tick/px 换算成
/// tick 480，改的是别处（或新增），960 点值不变。
#[test]
fn vertex_click_at_zoom_60_hits_same_point() {
    let fixture = fixture("2016889-zoom-60");
    fixture.port.ui().set_roll_ticks_per_pixel(60);
    let before = pan_points(&fixture.undo);
    click(
        &fixture,
        fixture.lane_x + 960.0 / 60.0,
        fixture.point_y + 5.0,
        None,
    );
    let after = pan_points(&fixture.undo);
    assert_eq!(after.len(), before.len(), "缩放 60 下单击顶点不得增删点");
    let value = after
        .iter()
        .find(|(tick, _)| *tick == 960)
        .expect("960 点仍在")
        .1;
    assert!(
        value.abs() > 0.01,
        "缩放 60 tick/px 下单击顶点必须命中 960 点改值，实测值仍为 {value}"
    );
}

/// 模型层坐标契约：15/30/60 tick/px 下，顶点 ±5 px 的 click/add/cycle/
/// delete 落点与 8 px 命中容差（drag_hit ±5 px 命中、+9 px 不命中）。
#[test]
fn lane_ops_land_by_ticks_per_pixel_at_15_30_60() {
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
    let (lane_index, height, vertex_y) = (lane.index, lane.band_height, vertex.y);

    for tpp in [15u64, 30, 60] {
        let vertex_x = 960.0 / tpp as f32;
        for offset in [-5.0f32, 0.0, 5.0] {
            let x = vertex_x + offset;
            // click：容差内原位改值（old_point 为 960 点、tick 不变）。
            let ops = automation_lane_click_ops(
                &project,
                lane_index,
                x,
                vertex_y + 5.0,
                0.0,
                tpp,
                height,
                0,
            );
            assert_eq!(ops.len(), 1, "tpp={tpp} offset={offset} 单击必须一条 Op");
            match &ops[0] {
                Op::SetAutomationPoint {
                    old_point: Some(old),
                    new_point,
                    ..
                } => {
                    assert_eq!(old.tick, 960, "tpp={tpp} offset={offset} 必须命中 960 点");
                    assert_eq!(new_point.tick, 960, "原位改值 tick 不变");
                }
                other => panic!("tpp={tpp} offset={offset} 单击应原位改值，实得 {other:?}"),
            }
            // add：无条件新增，落点 tick 按当前缩放换算。
            let ops = automation_lane_add_point_ops(
                &project, lane_index, x, vertex_y, 0.0, tpp, height, 0,
            );
            assert_eq!(ops.len(), 1, "tpp={tpp} offset={offset} 新增必须一条 Op");
            match &ops[0] {
                Op::SetAutomationPoint {
                    old_point: None,
                    new_point,
                    ..
                } => {
                    let expected = ((960.0 / tpp as f32 + offset) * tpp as f32) as u64;
                    assert_eq!(
                        new_point.tick, expected,
                        "tpp={tpp} offset={offset} 新增落点 tick 必须按当前缩放换算"
                    );
                }
                other => panic!("tpp={tpp} offset={offset} 新增应为新点，实得 {other:?}"),
            }
            // cycle / delete：容差内命中 960 点。
            let ops = cycle_automation_curve_ops(&project, lane_index, x, 0.0, tpp);
            assert_eq!(ops.len(), 1, "tpp={tpp} offset={offset} 切曲线必须一条 Op");
            let ops = delete_automation_point_ops(&project, lane_index, x, 0.0, tpp);
            assert_eq!(ops.len(), 1, "tpp={tpp} offset={offset} 删除必须一条 Op");
            // drag_hit：±5 px 双容差内命中。
            assert!(
                automation_lane_drag_hit(&project, lane_index, x, vertex_y, 0.0, tpp, height, 0)
                    .is_some(),
                "tpp={tpp} offset={offset} 拖点命中必须成立"
            );
        }
        // 容差外：+9 px 横向不命中拖点（8 px 容差按当前缩放折 tick）。
        assert!(
            automation_lane_drag_hit(
                &project,
                lane_index,
                vertex_x + 9.0,
                vertex_y,
                0.0,
                tpp,
                height,
                0
            )
            .is_none(),
            "tpp={tpp} 顶点 +9 px 必须超出 8 px 命中容差"
        );
    }
}
