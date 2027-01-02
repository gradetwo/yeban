//! T-FIX-2020922：设备机架卡片底部「展开设备全部参数」按钮在真实 150% 缩放帧
//! （1860×999 物理 ⇒ 1240×666 逻辑，对应 Windows 150% 实机客户端）下被横向滚动视口
//! 裁到仅剩顶部 2px，正常中心点击无反应。本判据覆盖「设备机架」与「设备堆叠」两页签：
//! 按钮必须完整落在 device-rack-scroll 视口内、不得与横向滚动条重叠，且按中心真实
//! 指针击中后必须打开 device-param-editor 覆盖层。
//!
//! 运行：`cargo test -p yeban-app --features ui-test-port --test t20270102_device_rack_params_button_visible`

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use yeban_app::bridge::{
    BuiltinEffect, DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState, builtin_effect_device,
};
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

type Port = LivePort<MainWindow>;

// Windows 150% 实机客户端等价帧：物理 1860×999 / 1.5 = 逻辑 1240×666。
const WINDOW_W: u32 = 1860;
const WINDOW_H: u32 = 999;
const SCALE_FACTOR: f32 = 1.5;
const LOGICAL_H: f32 = 666.0;

fn boot() -> Port {
    let mut project = yeban_model::samples::filled_project();
    let lead = project
        .tracks
        .values_mut()
        .find(|track| track.name == "Lead")
        .expect("filled_project 必须有 Lead 轨");
    lead.devices = vec![
        builtin_effect_device(BuiltinEffect::Delay).expect("Delay 必须可构造"),
        builtin_effect_device(BuiltinEffect::Reverb).expect("Reverb 必须可构造"),
        builtin_effect_device(BuiltinEffect::Eq).expect("EQ 必须可构造"),
    ];
    let lead_id = lead.id.to_canonical_string();
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        Some(&lead_id),
        &HashSet::new(),
    )
    .expect("设备机架投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new_with_scale(
        Size::new(WINDOW_W, WINDOW_H),
        SCALE_FACTOR,
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 平台 + 主窗口 (150%)");
    {
        let ui = port.ui();
        host::apply_view(ui, &view, (WINDOW_W as f32) / SCALE_FACTOR, 0.0);
        ui.set_selected_track_id(lead_id.as_str().into());
        // LivePort 不会走窗口高度信号，这里显式注入与 150% 实机客户端一致的低逻辑高，
        // 复现 app.slint 的 dock-height = min(320, window-h - 420) = 246px。
        ui.set_window_h(LOGICAL_H);
        ui.set_show_lower_dock(true);
        ui.set_lower_dock_height(320.0);
        ui.invoke_apply_dock_tab("devices".into());
    }
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t20270102_device_rack_params_button", "test", project, 1)
            .expect("undo session"),
    ));
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_device_rack(port.ui(), &undo);
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热设备机架绘制");
    let _ = port.refresh_tree(None).expect("初始抓控件树");
    port
}

fn bounds(port: &Port, id: &str) -> Option<(i32, i32, u32, u32)> {
    let node = port.tree().iter().find(|node| node.id == id)?;
    let b = node.bounds?;
    Some((b.x, b.y, b.width, b.height))
}

fn click_center(port: &mut Port, id: &str) {
    let tree = port.refresh_tree(None).expect("重抓控件树");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("{id} 必须在活控件树里"));
    let b = node.bounds.expect("被点元素必须有几何");
    port.dispatch_pointer_down(
        id,
        f64::from(b.width) / 2.0,
        f64::from(b.height) / 2.0,
        PointerButton::Left,
    )
    .unwrap_or_else(|e| panic!("{id} 必须能按下：{e}"));
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("元素必须能抬起");
    port.window().request_redraw();
    let _ = port.window().capture().expect("点击后重绘");
    let _ = port.refresh_tree(None).expect("点击后重抓控件树");
}

fn assert_button_fully_visible_and_clickable(tab: &str) {
    let mut port = boot();
    if tab != "devices" {
        port.ui().invoke_apply_dock_tab(tab.into());
        port.window().request_redraw();
        let _ = port.window().capture().expect("切页签绘制");
        let _ = port.refresh_tree(None).expect("切页签抓控件树");
    };

    let (vp_x, vp_y, vp_w, vp_h) =
        bounds(&port, "device-rack-scroll").expect("device-rack-scroll 必须有几何");
    let (bx, by, bw, bh) =
        bounds(&port, "device-0-params-button").expect("device-0-params-button 必须有几何");
    let visible_top = by.max(vp_y);
    let visible_bottom = (by + bh as i32).min(vp_y + vp_h as i32);
    let visible_h = (visible_bottom - visible_top).max(0);
    let bar = bounds(&port, "device-rack-scrollbar");
    println!(
        "[{tab}] viewport=({vp_x},{vp_y},{vp_w},{vp_h}) button=({bx},{by},{bw},{bh}) visible_h={visible_h} scrollbar={bar:?}"
    );

    assert_eq!(
        visible_h, bh as i32,
        "[{tab}] 「展开设备全部参数」按钮必须完整落在 device-rack-scroll 视口内（150% 缩放场景），实测按钮=({bx},{by},{bw},{bh}) 视口=({vp_x},{vp_y},{vp_w},{vp_h}) 可见高={visible_h}"
    );
    assert!(
        by >= vp_y && by + bh as i32 <= vp_y + vp_h as i32,
        "[{tab}] 按钮上下边必须都在视口内"
    );
    if let Some((_, bar_y, _, _)) = bar {
        assert!(
            by + bh as i32 <= bar_y,
            "[{tab}] 按钮底边 {} 不得与横向滚动条顶边 {bar_y} 重叠",
            by + bh as i32
        );
    }

    // 正常几何中心点击必须命中按钮并打开全部参数覆盖层（而不是打开轨道音色菜单）。
    click_center(&mut port, "device-0-params-button");
    assert!(
        !port.ui().get_dock_instrument_menu_open(),
        "[{tab}] 点「展开设备全部参数」不得误开轨道音色面板"
    );
    let tree = port.refresh_tree(None).expect("编辑器控件树");
    assert!(
        tree.find_by_id("device-param-editor").is_some(),
        "[{tab}] 按钮中心点击后必须打开 device-param-editor 覆盖层"
    );

    // 收尾：关闭参数覆盖层，避免残留 z 层影响后续页签（也为 next tab 清场）。
    click_center(&mut port, "device-param-editor-close");
    let tree = port.refresh_tree(None).expect("关闭后控件树");
    assert!(
        tree.find_by_id("device-param-editor").is_none(),
        "[{tab}] 点击关闭后 device-param-editor 必须消失"
    );
}

#[test]
fn device_rack_params_button_visible_and_clickable_150pct_devices_tab() {
    assert_button_fully_visible_and_clickable("devices");
}

#[test]
fn device_rack_params_button_visible_and_clickable_150pct_stacked_tab() {
    assert_button_fully_visible_and_clickable("stacked");
}
