//! T-FIX-2016085 回归：1600px 窗口下第 4 台效果器卡片被右缘截断，机架无横向滚动。
//!
//! 复现场景（ISS-MXFTR8W0-6E3CC6）：Lead 轨依次挂 PolySynth、Reverb、EQ、Compressor，
//! 在 1600px 窗口的「设备机架」页，第 4 张 Compressor 卡右缘落在窗口外，
//! 机架拖拽与 Shift+滚轮都不能横向滚动，卡片右侧旋钮/开关不可达。
//! 修复：卡片条带改由 Flickable 承载（拖动横向滚动），本判据向左拖动条带，
//! 断言第 4 卡及其旋钮、「全部旁通」按钮整体落进窗口。
//! 修复前同一拖动不产生任何滚动，第 4 卡右缘恒在窗口外，判据红。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::str::FromStr as _;
use std::time::Duration;

use slint::platform::PointerEventButton;
use slint::{LogicalPosition, ModelRc, SharedString, VecModel};
use yeban_app::bridge::{DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState};
use yeban_app::host::{self, ProductionLoop};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::{DeviceParamView, MainWindow};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_model::project::{DeviceDefinition, DeviceKind, ParameterValue};
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size, UiTestPort};

const WINDOW_W: i32 = 1600;
/// 向左拖动的总距离：拖动位移经条带自身移动反馈后约减半落到 content-x，
/// 取 700px 使条带实际左移约 350px，把第 4 卡与「全部旁通」按钮一并滚进
/// 机架视口（内容宽 1100px；视口随布局变宽后超宽约 344px，拖满即触底）。
const DRAG_PX: f32 = 700.0;

fn effect_device(id: &str, name: &str, param_name: &str, value: f32) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::from_str(id).expect("测试设备 id 必须是合法 ULID"),
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![ParameterValue {
            name: param_name.to_owned(),
            value,
            unit: None,
            param_id: None,
        }],
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

fn node_bounds(port: &LivePort<MainWindow>, id: &str) -> (i32, i32, u32, u32) {
    node_bounds_opt(port, id).unwrap_or_else(|| panic!("控件树里必须有 {id} 且有几何"))
}

/// 完全落在窗口外的节点会被控件树裁剪（macOS 实测），滚动落稳前可能暂时不在树里。
fn node_bounds_opt(port: &LivePort<MainWindow>, id: &str) -> Option<(i32, i32, u32, u32)> {
    let node = port.tree().iter().find(|node| node.id == id)?;
    let bounds = node.bounds?;
    Some((bounds.x, bounds.y, bounds.width, bounds.height))
}

fn param_view(device_id: &str, name: &str, value: f32) -> DeviceParamView {
    DeviceParamView {
        device_id: SharedString::from(device_id),
        name: SharedString::from(name),
        label: SharedString::from(name),
        value,
        minimum: -60.0,
        maximum: 60.0,
        unit: SharedString::from(""),
        value_text: SharedString::from(format!("{value}")),
        second_name: SharedString::from(""),
        second_label: SharedString::from(""),
        second_value: 0.0,
        second_minimum: 0.0,
        second_maximum: 1.0,
        second_unit: SharedString::from(""),
        second_value_text: SharedString::from(""),
    }
}

#[test]
fn fourth_device_card_reachable_by_horizontal_drag() {
    let mut project = yeban_model::samples::filled_project();
    let lead = project
        .tracks
        .values_mut()
        .find(|track| track.name == "Lead")
        .expect("filled_project 必须有 Lead 轨");
    lead.devices.push(effect_device(
        "01J8ZQ00000000000000000D01",
        "Reverb",
        "reverb_wet",
        0.35,
    ));
    lead.devices.push(effect_device(
        "01J8ZQ00000000000000000D02",
        "EQ",
        "eq_low_gain",
        0.0,
    ));
    lead.devices.push(effect_device(
        "01J8ZQ00000000000000000D03",
        "Compressor",
        "threshold_db",
        -18.0,
    ));
    assert_eq!(lead.devices.len(), 4, "Lead 轨必须恰好挂 4 台设备");
    let lead_id = lead.id.to_canonical_string();
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        Some(&lead_id),
        &HashSet::new(),
    )
    .expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(520.0);
    port.ui().invoke_apply_dock_tab("devices".into());
    port.ui().set_device_names(ModelRc::new(VecModel::from(vec![
        SharedString::from("PolySynth"),
        SharedString::from("Reverb"),
        SharedString::from("EQ"),
        SharedString::from("Compressor"),
    ])));
    port.ui().set_device_ids(ModelRc::new(VecModel::from(vec![
        SharedString::from("dev-0"),
        SharedString::from("dev-1"),
        SharedString::from("dev-2"),
        SharedString::from("dev-3"),
    ])));
    port.ui()
        .set_device_params(ModelRc::new(VecModel::from(vec![
            param_view("dev-0", "cutoff", 0.5),
            param_view("dev-1", "reverb_wet", 0.35),
            param_view("dev-2", "eq_low_gain", 0.0),
            param_view("dev-3", "threshold_db", -18.0),
        ])));
    let _production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环启动"),
    ));
    let session = UndoSession::open("rack-device-scroll", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热机架绘制");
    let _ = port.refresh_tree(None).expect("抓机架控件树");

    // 复现前提：拖动前第 4 卡右缘在窗口外（修复前后都应成立，否则场景不对）。
    // T-FIX-2020269 虚拟化后，完全落在 Flickable 视口外的卡片会被控件树裁剪，
    // 拖动前可能不在树里；此时按第 3 卡实测几何 + 卡距（240px 卡宽 + 8px 间距）
    // 推导第 4 卡位置，并断言条带内容确实溢出机架视口、需要滚动才可达。
    let (rack_x, _rack_y, rack_w, _rack_h) = node_bounds(&port, "device-rack-scroll");
    let (card2_x, _card2_y, card2_w, _card2_h) = node_bounds(&port, "device-2-card");
    let card3_x = card2_x + card2_w as i32 + 8;
    assert!(
        card3_x + card2_w as i32 > rack_x + rack_w as i32,
        "复现前提：卡片条带必须溢出机架视口，实测第 4 卡右缘 {} 机架右缘 {}",
        card3_x + card2_w as i32,
        rack_x + rack_w as i32
    );
    if let Some((present_x, _y, present_w, _h)) = node_bounds_opt(&port, "device-3-card") {
        assert_eq!(
            (present_x, present_w),
            (card3_x, card2_w),
            "第 4 卡在树里时几何必须与卡距推导一致"
        );
    }
    let card3_right_before = card3_x + card2_w as i32;
    assert!(
        card3_right_before > WINDOW_W,
        "复现前提：第 4 卡右缘必须先在窗口外，实测左缘 {card3_x} 右缘 {card3_right_before}"
    );

    // 从第 2 卡标题区（无交互控件的空白处）向左拖动条带：分步移动，
    // 末尾小步慢速收尾，避免松开时 Flickable 减速动画把几何甩过头。
    let (card1_x, card1_y, _card1_w, _card1_h) = node_bounds(&port, "device-1-card");
    let start = (card1_x as f32 + 120.0, card1_y as f32 + 12.0);
    port.window().pointer_down(
        LogicalPosition::new(start.0, start.1),
        PointerEventButton::Left,
    );
    let steps = 10;
    for step in 1..=steps {
        let x = start.0 - DRAG_PX * step as f32 / steps as f32;
        port.window().pointer_move(LogicalPosition::new(x, start.1));
        std::thread::sleep(Duration::from_millis(10));
    }
    for tail in [2.0, 1.0] {
        port.window()
            .pointer_move(LogicalPosition::new(start.0 - DRAG_PX - tail, start.1));
        std::thread::sleep(Duration::from_millis(50));
    }
    port.window().pointer_up(
        LogicalPosition::new(start.0 - DRAG_PX, start.1),
        PointerEventButton::Left,
    );

    // 等减速动画落稳再读几何（最多 5 次 × 200ms）。
    let mut card3_after = (0, 0, 0, 0);
    let mut knob_after = (0, 0, 0, 0);
    let mut bypass_after = (0, 0, 0, 0);
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(200));
        port.window().request_redraw();
        let _ = port.window().capture().expect("拖动后机架绘制");
        let _ = port.refresh_tree(None).expect("拖动后重抓机架控件树");
        card3_after = node_bounds(&port, "device-3-card");
        knob_after = node_bounds(&port, "device-3-param-knob");
        if let Some(bounds) = node_bounds_opt(&port, "device-bypass-all-button") {
            bypass_after = bounds;
        }
        let right = card3_after.0 + card3_after.2 as i32;
        if card3_after.0 >= 0 && right <= WINDOW_W && bypass_after.2 > 0 {
            break;
        }
    }
    let _ = write_artifact(
        "6085-rack-after-drag",
        &port.window().capture().expect("拖动后截图"),
    );
    println!(
        "card3 before=({card3_x}..{card3_right_before}) after=({}..{}) knob_after=({}..{}) bypass_after=({}..{})",
        card3_after.0,
        card3_after.0 + card3_after.2 as i32,
        knob_after.0,
        knob_after.0 + knob_after.2 as i32,
        bypass_after.0,
        bypass_after.0 + bypass_after.2 as i32,
    );

    // 拖动后第 4 卡必须整体落进窗口（左缘不小于 0，右缘不大于窗口宽）。
    assert!(
        card3_after.0 < card3_x,
        "向左拖动必须让第 4 卡左移，实测 {card3_x} -> {}",
        card3_after.0
    );
    assert!(
        card3_after.0 >= 0 && card3_after.0 + card3_after.2 as i32 <= WINDOW_W,
        "拖动后第 4 卡必须整体在窗口内，实测左缘 {} 右缘 {}",
        card3_after.0,
        card3_after.0 + card3_after.2 as i32
    );
    assert!(
        knob_after.0 >= 0 && knob_after.0 + knob_after.2 as i32 <= WINDOW_W,
        "拖动后第 4 卡旋钮必须整体在窗口内，实测左缘 {} 右缘 {}",
        knob_after.0,
        knob_after.0 + knob_after.2 as i32
    );
    assert!(
        bypass_after.2 > 0 && bypass_after.0 >= 0 && bypass_after.0 < WINDOW_W,
        "拖动后「全部旁通」按钮必须在控件树里且可达，实测左缘 {} 宽 {}",
        bypass_after.0,
        bypass_after.2
    );
}
