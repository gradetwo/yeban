//! T-FIX-2016504 回归：裁决3577 F-1，设备链第 4 台卡与「全部旁通」
//! 在 1600x1000 下被右缘裁切，且条带无任何可见滚动入口。
//!
//! 复现场景：Lead 轨依次挂 PolySynth、Reverb、EQ、Compressor，
//! 在 1600px 窗口的下坞「设备」页，第 4 张卡左缘约在 x=1508，
//! 仅约 92px 可见；「全部旁通」按钮整体在窗口外。
//! 条带虽由 Flickable 承载拖拽滚动，但无滚动条、无省略提示，
//! 拖拽手势不可发现，真机黑盒测试判定不可达。
//! 修复：条带下方加可见横向滚动条（◀ ▶ 按一台卡距 248px 滚动，
//! 滑块位置绑定 content-x，可拖拽、可点击轨道翻页）。
//! 本判据点击 ▶ 到头，断言第 4 卡、其旋钮、「全部旁通」整体落进窗口；
//! 1176x710 档同理（3 击到头）。
//! 拖拽路径（T-FIX-2016085）不受影响，见 rack_device_scroll.rs。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::str::FromStr as _;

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
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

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

fn find_bounds(port: &LivePort<MainWindow>, id: &str) -> Option<(i32, i32, u32, u32)> {
    let node = port.tree().iter().find(|node| node.id == id)?;
    let bounds = node.bounds?;
    Some((bounds.x, bounds.y, bounds.width, bounds.height))
}

fn node_bounds(port: &LivePort<MainWindow>, id: &str) -> (i32, i32, u32, u32) {
    find_bounds(port, id).unwrap_or_else(|| panic!("控件树里必须有 {id}"))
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

fn setup_port(window_w: i32, window_h: i32, dock_height: f32) -> LivePort<MainWindow> {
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
    let mut port = LivePort::new(
        Size::new(window_w as u32, window_h as u32),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 平台 + 主窗口");
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(dock_height);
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
    let session = UndoSession::open("rack-scrollbar-2016504", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热机架绘制");
    let _ = port.refresh_tree(None).expect("抓机架控件树");
    port
}

fn click_at(port: &mut LivePort<MainWindow>, x: f32, y: f32) {
    port.window()
        .pointer_down(LogicalPosition::new(x, y), PointerEventButton::Left);
    std::thread::sleep(std::time::Duration::from_millis(50));
    port.window()
        .pointer_up(LogicalPosition::new(x, y), PointerEventButton::Left);
    std::thread::sleep(std::time::Duration::from_millis(100));
    port.window().request_redraw();
    let _ = port.window().capture().expect("点击后机架绘制");
    let _ = port.refresh_tree(None).expect("点击后重抓机架控件树");
}

fn assert_reachable(port: &LivePort<MainWindow>, window_w: i32) {
    let (card3_x, _y, card3_w, _h) = node_bounds(port, "device-3-card");
    let card3_right = card3_x + card3_w as i32;
    assert!(
        card3_x >= 0 && card3_right <= window_w,
        "第 4 卡必须整体在窗口内，实测左缘 {card3_x} 右缘 {card3_right} 窗口 {window_w}"
    );
    let (knob_x, _y, knob_w, _h) = node_bounds(port, "device-3-param-knob");
    assert!(
        knob_x >= 0 && knob_x + knob_w as i32 <= window_w,
        "第 4 卡旋钮必须整体在窗口内，实测左缘 {knob_x} 右缘 {}",
        knob_x + knob_w as i32
    );
    let (bypass_x, _y, bypass_w, _h) = node_bounds(port, "device-bypass-all-button");
    assert!(
        bypass_x >= 0 && bypass_x + bypass_w as i32 <= window_w,
        "「全部旁通」按钮必须整体在窗口内，实测左缘 {bypass_x} 右缘 {}",
        bypass_x + bypass_w as i32
    );
    println!(
        "reachable: card3=({card3_x}..{card3_right}) knob=({knob_x}..{}) bypass=({bypass_x}..{})",
        knob_x + knob_w as i32,
        bypass_x + bypass_w as i32
    );
}

#[test]
fn chevron_scroll_brings_fourth_card_and_bypass_all_into_view_1600() {
    let window_w = 1600;
    let mut port = setup_port(window_w, 1000, 520.0);

    // 复现前提：点击前第 4 卡右缘在窗口外，滚动条 ▶ 可见且在窗口内。
    let (card3_x, _y, card3_w, _h) = node_bounds(&port, "device-3-card");
    assert!(
        card3_x + card3_w as i32 > window_w,
        "复现前提：第 4 卡右缘必须先在窗口外，实测左缘 {card3_x} 右缘 {}",
        card3_x + card3_w as i32
    );
    let (next_x, _next_y, next_w, _next_h) = node_bounds(&port, "device-rack-scroll-next");
    assert!(
        next_x >= 0 && next_x + next_w as i32 <= window_w,
        "滚动条 ▶ 按钮必须在窗口内，实测左缘 {next_x} 右缘 {}",
        next_x + next_w as i32
    );
    let (bar_x, _y, bar_w, _h) = node_bounds(&port, "device-rack-scrollbar");
    assert!(
        bar_x >= 0 && bar_x + bar_w as i32 <= window_w,
        "滚动条必须在窗口内，实测左缘 {bar_x} 右缘 {}",
        bar_x + bar_w as i32
    );
    println!(
        "before: card3=({card3_x}..{}) next=({next_x}..{}) bar=({bar_x}..{})",
        card3_x + card3_w as i32,
        next_x + next_w as i32,
        bar_x + bar_w as i32
    );

    // 1600 档溢出 280px，每击 248px，2 击到头。
    for _ in 0..2 {
        let (x, y, w, h) = node_bounds(&port, "device-rack-scroll-next");
        click_at(
            &mut port,
            x as f32 + w as f32 / 2.0,
            y as f32 + h as f32 / 2.0,
        );
    }
    assert_reachable(&port, window_w);
}

#[test]
fn chevron_scroll_brings_fourth_card_and_bypass_all_into_view_1176() {
    let window_w = 1176;
    let mut port = setup_port(window_w, 710, 320.0);

    // 复现前提：点击前第 4 卡整体在窗口外（控件树中无此节点——Slint 控件树
    // 剪掉完全离屏节点），滚动条 ▶ 可见且在窗口内。
    assert!(
        find_bounds(&port, "device-3-card").is_none(),
        "复现前提：1176 档第 4 卡必须先整体在窗口外（控件树无此节点）"
    );
    let (next_x, _next_y, next_w, _next_h) = node_bounds(&port, "device-rack-scroll-next");
    assert!(
        next_x >= 0 && next_x + next_w as i32 <= window_w,
        "滚动条 ▶ 按钮必须在窗口内，实测左缘 {next_x} 右缘 {}",
        next_x + next_w as i32
    );
    let (bar_x, _y, bar_w, _h) = node_bounds(&port, "device-rack-scrollbar");
    assert!(
        bar_x >= 0 && bar_x + bar_w as i32 <= window_w,
        "滚动条必须在窗口内，实测左缘 {bar_x} 右缘 {}",
        bar_x + bar_w as i32
    );
    println!(
        "before: card3=(absent from tree) next=({next_x}..{}) bar=({bar_x}..{})",
        next_x + next_w as i32,
        bar_x + bar_w as i32
    );

    // 1176 档溢出 704px，每击 248px，3 击到头。
    for _ in 0..3 {
        let (x, y, w, h) = node_bounds(&port, "device-rack-scroll-next");
        click_at(
            &mut port,
            x as f32 + w as f32 / 2.0,
            y as f32 + h as f32 / 2.0,
        );
    }
    assert_reachable(&port, window_w);
}
