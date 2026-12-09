//! T-FIX-2016079 前提复现：设备旁通开关（单台 + 全部旁通）在活窗口里是否可发现、
//! 可点击、点击后模型与投影是否变化。
//!
//! 源 issue ISS-MXFTRG2K-EDE29B（pangzi-dou 上报；证据 T-FIX-2015864）：
//! 点击设备卡「已启用」无状态变化；机架右侧「全部旁通」点击后卡片与状态均无变化
//!（timing-bypass.json -1，截图仍全部「已启用」）。
//!
//! 无头 Tier-1 软件光栅化 + 真实 MainWindow；本环境无 GUI 显示，判据均在
//! 控件树 / 模型 / UI 属性上。
//!
//! 运行：
//! `cargo test -p yeban-app --features ui-test-port --test bypass_switch_repro`

use std::rc::Rc;

use slint::Model;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::port::{Permission, PointerButton, UiTestPort};
use yeban_ui_test_port::{LivePort, Size};

/// 搭一个带一条已挂载设备（lead 轨 Yeban PolySynth，未旁通）的活窗口，
/// 并接好设备机架写入面（单台旁通 + 全部旁通回调）。
fn build_port() -> (LivePort<MainWindow>, Rc<yeban_app::undo::UndoPort>) {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(1920, 1080);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session = yeban_app::undo::UndoSession::open("bypass-probe", "ui-test", project, 1)
        .expect("测试工程必须能开会话");
    let undo = Rc::new(yeban_app::undo::UndoPort::new(session));
    let _ = host::wire_device_rack(port.ui(), &undo);
    let ui = port.ui();
    ui.set_show_lower_dock(true);
    ui.set_lower_dock_height(520.0);
    ui.invoke_apply_dock_tab("devices".into());
    (port, undo)
}

/// 显示轨首台设备的旁通位（模型侧读数）。
fn first_device_bypassed(undo: &yeban_app::undo::UndoPort) -> bool {
    undo.with_project(|project| {
        let track =
            yeban_app::bridge::device_rack_track(project).expect("filled_project 必须有展示轨");
        track
            .devices
            .first()
            .expect("展示轨必须有一台设备")
            .bypassed
    })
    .expect("端口必须有活跃工程")
}

/// 显示轨全部设备的旁通位（模型侧读数）。
fn all_devices_bypassed(undo: &yeban_app::undo::UndoPort) -> Vec<bool> {
    undo.with_project(|project| {
        let track =
            yeban_app::bridge::device_rack_track(project).expect("filled_project 必须有展示轨");
        track.devices.iter().map(|device| device.bypassed).collect()
    })
    .expect("端口必须有活跃工程")
}

/// 把一次提交后的模型重投影回窗口（主循环心跳里做的事：EditMark 变了才刷新）。
fn reproject(port: &LivePort<MainWindow>, undo: &yeban_app::undo::UndoPort) {
    let ui = port.ui();
    let project = undo.try_project().expect("端口必须有活跃工程快照");
    let mut view = ViewState::from_project(&project).expect("重投影必须能构造 ViewState");
    let _ = host::refresh_view_after_project_change(ui, &project, &mut view);
    host::apply_view(ui, &view, 1920.0, 0.0);
}

/// 点一个元素的几何中心：先重抓控件树（dispatch 需要树里有该节点与几何），
/// 再按 bounds 中心下发按下/抬起。偏移以元素左上角为原点
///（render.rs `dispatch_pointer_down_impl`：position = bounds.x + x_offset）。
fn click_center(port: &mut LivePort<MainWindow>, element_id: &str) {
    let tree = port.refresh_tree(None).expect("重抓控件树");
    let node = tree
        .find_by_id(element_id)
        .unwrap_or_else(|| panic!("{element_id} 必须在活控件树里"));
    let bounds = node.bounds.expect("被点元素必须有几何");
    let (cx, cy) = (
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
    );
    port.dispatch_pointer_down(element_id, cx, cy, PointerButton::Left)
        .unwrap_or_else(|e| panic!("{element_id} 必须能按下：{e}"));
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("元素必须能抬起");
}
/// (1) 可发现性：单台旁通开关与全部旁通按钮必须在默认视图的活控件树里，
/// 且有非空几何（真实可点中的位置）。单台开关还必须是一个带文字的按钮
/// （命中区宽 ≥ 40px），而不是 14px 无字圆点 —— 否则人眼只看得到
/// 「已启用/已旁通」纯文本（点它无反应），开关本身不可发现。
#[test]
fn bypass_switch_and_bypass_all_are_in_the_live_tree() {
    let (mut port, _undo) = build_port();
    let tree = port.refresh_tree(None).expect("重抓控件树");
    let switch = tree
        .find_by_id("device-0-bypass-switch")
        .expect("单台旁通开关 device-0-bypass-switch 必须在活控件树里");
    let bounds = switch
        .bounds
        .expect("单台旁通开关必须有几何，否则鼠标点不到它");
    assert!(
        bounds.width >= 40,
        "单台旁通开关必须是带文字的按钮（命中区宽 {}px < 40px，仍是无字圆点）",
        bounds.width
    );
    assert!(!switch.label.is_empty(), "单台旁通开关必须有可访问名");
    let all = tree
        .find_by_id("device-bypass-all-button")
        .expect("全部旁通按钮 device-bypass-all-button 必须在活控件树里");
    assert!(
        all.bounds.is_some(),
        "全部旁通按钮必须有几何，否则鼠标点不到它"
    );
}

/// (2) 单台旁通：点击 device-0-bypass-switch 后，模型里该设备必须变旁通，
/// 重投影后窗口的 device-bypassed[0] 与「已旁通」标签必须同步。
#[test]
fn clicking_device_bypass_switch_toggles_that_device() {
    let (mut port, undo) = build_port();
    assert!(
        !first_device_bypassed(&undo),
        "前置：filled_project 首台设备初始未旁通"
    );
    click_center(&mut port, "device-0-bypass-switch");
    assert!(
        first_device_bypassed(&undo),
        "点击旁通开关后，模型里首台设备必须变旁通"
    );
    reproject(&port, &undo);
    let ui = port.ui();
    let bypassed: Vec<bool> = ui.get_device_bypassed().iter().collect();
    assert!(
        !bypassed.is_empty() && bypassed[0],
        "重投影后窗口 device-bypassed[0] 必须为真"
    );
}

/// (3) 全部旁通：点击 device-bypass-all-button 后，展示轨全部设备必须变旁通，
/// 重投影后窗口的 device-bypassed 必须全真。
#[test]
fn clicking_bypass_all_bypasses_every_device_on_the_track() {
    let (mut port, undo) = build_port();
    assert!(
        all_devices_bypassed(&undo).iter().all(|b| !b),
        "前置：filled_project 展示轨设备初始均未旁通"
    );
    click_center(&mut port, "device-bypass-all-button");
    assert!(
        all_devices_bypassed(&undo).iter().all(|b| *b),
        "点击全部旁通后，模型里展示轨设备必须全部变旁通"
    );
    reproject(&port, &undo);
    let ui = port.ui();
    let bypassed: Vec<bool> = ui.get_device_bypassed().iter().collect();
    assert!(
        !bypassed.is_empty() && bypassed.iter().all(|b| *b),
        "重投影后窗口 device-bypassed 必须全真"
    );
}
