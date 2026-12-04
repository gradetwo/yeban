//! T-FIX-2005113：活下坞设备卡片 —— 旁路 / 移除控件经无障碍树可发现、可操作，
//! 参数旋钮的无障碍值是模型数值（不是参数名），拖动提交真实落盘。
//!
//! 背景（T-WIN-VAL-20261202-23/51/64）：Windows 实机报旁路与移除控件不可操作、
//! 参数面板只读占位、Reverb 卡片参数错配、插入报 MissingAsset 无说明。
//! 基线 f1a025ba 上的静态核查（见 PREMISE.md）：鼠标链路与宿主接线都在，
//! 缺的是活下坞（`ui/lower_dock.slint`）里两控件的无障碍节点（注册表只登记了
//! 死代码 `console/device_rack.slint` 路径），以及旋钮 `a11y-value`/`a11y-label`
//! 错配（值栏拼的是参数名 `reverb_size`，不是数值）。
//!
//! 判据（窗口 1440×900，活下坞，Reverb 一台）：
//! | # | 断言 | 基线 f1a025ba |
//! | ① | `device-0-bypass-switch` 在无障碍树中 | 红：无此节点 |
//! | ② | `device-0-remove-button` 在无障碍树中 | 红：无此节点 |
//! | ③ | Reverb 旋钮 `accessible-value` 是模型数值 0.45，`accessible-label` 是人话标签 | 红：值是 `"reverb_size"` |
//! | ④ | 拖动旋钮上移 12px ⇒ 模型 `reverb_size` 0.45 → 0.55（提交链路真实落盘） | 绿（守卫） |
//! | ⑤ | 点旁路圆点 ⇒ 模型 `bypassed` 翻转为 true | 红：节点不存在 |
//! | ⑥ | 点移除 × ⇒ 模型里该设备消失 | 红：节点不存在 |
//!
//! ⛔ 不证听感 / 像素；插入 MissingAsset 的触发链不在插入路径（见 REPORT.md §③），
//! 本文件只钉住活下坞卡片的无障碍与提交——插入失败响亮报告的机制由
//! `device_rack_insert_stability` 覆盖。

#![allow(unused)]

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{BuiltinEffect, ViewState, builtin_effect_device};
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::EntityId;
use yeban_model::project::YebanProjectV1;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::port::{Permission, PointerButton};
use yeban_ui_test_port::render::{LivePort, report_line};
use yeban_ui_test_port::{Size, UiTestPort};

/// 窗口尺寸（与其余 Tier-1 判据同款）。
const WINDOW: Size = Size::new(1440, 900);

/// 会话打开时刻（与其余界面判据同一个值，⛔ 不引入时钟依赖）。
const NOW_MS: u64 = 1_760_000_000_000;

/// 契约 `reverb_size` 缺省值（`effect_params.rs`：min 0.0 / max 1.0 / default 0.45）。
const REVERB_SIZE_DEFAULT: f32 = 0.45;

/// 旋钮拖动 12px = 满量程的 1/10（`knob.slint`：120px = 满量程）。
const DRAG_PX: f64 = 12.0;

/// 一台 Reverb 的工程：展示轨只挂它，主轨清空（避免无关卡片干扰下标）。
/// 返回（工程，展示轨 id，设备 id）——身份从夹具里取，⛔ 不手编。
fn project_with_reverb() -> (YebanProjectV1, EntityId, EntityId) {
    let mut project = filled_project();
    let master = project.master_bus_track_id;
    let device = builtin_effect_device(BuiltinEffect::Reverb).expect("契约里必须有 Reverb");
    let device_id = device.id;
    let track = project
        .tracks
        .values_mut()
        .find(|track| track.id != master)
        .expect("filled_project 必须有非主总线轨");
    let track_id = track.id;
    track.devices = vec![device];
    project
        .tracks
        .get_mut(&master)
        .expect("filled_project 必须有主总线")
        .devices = Vec::new();
    (project, track_id, device_id)
}

/// 活窗口 + 生产接线（旁路/移除走 `wire_device_rack`，参数提交走 `wire_edit_surfaces`）。
fn live_with_reverb() -> (LivePort<MainWindow>, Rc<UndoPort>, EntityId, EntityId) {
    let (project, track_id, device_id) = project_with_reverb();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<判据 T-FIX-2005113>".to_owned(),
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    // console-tab 2 ⇒ 下坞 active-tab = "devices"（`app.slint:361` 的同步）；
    // tab 0 是 "pianoroll"，设备区根本不渲染（红对照第一轮的教训）。
    let mut live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("Tier-1 平台 + 主窗口");
    // `device-param-changed`（旋钮提交的宿主落点）由 `wire_aether_actions` 接线，
    // 需要一个真实引擎句柄（`device_card_low_vs_pos.rs` 同款装配）。
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    host::wire_device_rack(live.ui(), &port);
    host::wire_edit_surfaces(live.ui(), &port);
    host::wire_aether_actions(
        live.ui(),
        Rc::clone(&port),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    live.refresh_tree(None).expect("控件树");
    (live, port, track_id, device_id)
}

/// 权威工程里读回指定参数（⛔ 不读界面读数）。
fn model_param(
    port: &UndoPort,
    track_id: EntityId,
    device_id: EntityId,
    name: &str,
) -> Option<f32> {
    port.with_project(|project| {
        project
            .tracks
            .get(&track_id)
            .and_then(|track| track.devices.iter().find(|device| device.id == device_id))
            .and_then(|device| {
                device
                    .params
                    .iter()
                    .find(|param| param.name == name)
                    .map(|param| param.value)
            })
    })
    .flatten()
}

/// 权威工程里读回旁路态（缺席 ⇒ false，不编造）。
fn model_is_bypassed(port: &UndoPort, track_id: EntityId, device_id: EntityId) -> bool {
    port.with_project(|project| {
        project
            .tracks
            .get(&track_id)
            .and_then(|track| track.devices.iter().find(|device| device.id == device_id))
            .map(|device| device.bypassed)
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

/// 权威工程里该设备是否还在。
fn model_device_present(port: &UndoPort, track_id: EntityId, device_id: EntityId) -> bool {
    port.with_project(|project| {
        project
            .tracks
            .get(&track_id)
            .map(|track| track.devices.iter().any(|device| device.id == device_id))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

/// 卡片已渲染的先决条件：同卡的上移按钮与参数旋钮必须在树里——否则是窗口没搭起来，
/// 不是旁路/移除缺失。每个判据先过这一关，红的原因才钉得死。
fn assert_card_rendered(live: &mut LivePort<MainWindow>) {
    let tree = live.refresh_tree(None).expect("控件树");
    assert!(
        tree.find_by_id("device-0-move-up").is_some(),
        "卡片没有渲染：同卡的上移按钮都不在树里（下坞/设备区没打开？）"
    );
    assert!(
        tree.find_by_id("device-0-param-knob").is_some(),
        "卡片没有渲染：参数旋钮都不在树里（下坞/设备区没打开？）"
    );
}

/// 判据 ①：活下坞里旁路开关在无障碍树中。
#[test]
fn live_dock_bypass_switch_is_in_the_a11y_tree() {
    let (mut live, _port, _track_id, _device_id) = live_with_reverb();
    assert_card_rendered(&mut live);
    let tree = live.refresh_tree(None).expect("控件树");
    assert!(
        tree.find_by_id("device-0-bypass-switch").is_some(),
        "活下坞卡片的旁路开关不在无障碍树里：UIA 找不到它，Windows 实机无法操作"
    );
    report_line("[#2005113 ①] device-0-bypass-switch 在场");
}

/// 判据 ②：活下坞里移除按钮在无障碍树中。
#[test]
fn live_dock_remove_button_is_in_the_a11y_tree() {
    let (mut live, _port, _track_id, _device_id) = live_with_reverb();
    assert_card_rendered(&mut live);
    let tree = live.refresh_tree(None).expect("控件树");
    assert!(
        tree.find_by_id("device-0-remove-button").is_some(),
        "活下坞卡片的移除按钮不在无障碍树里：UIA 找不到它，Windows 实机无法操作"
    );
    report_line("[#2005113 ②] device-0-remove-button 在场");
}

/// 判据 ③：Reverb 旋钮的无障碍值是模型数值，标签是人话标签（不是原始参数名）。
#[test]
fn live_dock_reverb_knob_value_is_the_model_number() {
    let (mut live, port, track_id, device_id) = live_with_reverb();
    assert_card_rendered(&mut live);
    let tree = live.refresh_tree(None).expect("控件树");
    let knob = tree
        .find_by_id("device-0-param-knob")
        .expect("参数旋钮必须在树里（先决条件已过）");
    let value = knob
        .value
        .clone()
        .unwrap_or_else(|| "<无 accessible-value>".to_owned());
    let parsed: f32 = value.parse().unwrap_or_else(|_| {
        panic!(
            "旋钮 accessible-value 不是数值：读到 {value:?}，模型值是 {REVERB_SIZE_DEFAULT}——参数名被当成了值"
        )
    });
    assert!(
        (parsed - REVERB_SIZE_DEFAULT).abs() < 0.01,
        "旋钮 accessible-value {parsed} ≠ 模型值 {REVERB_SIZE_DEFAULT}"
    );
    assert!(
        knob.label.contains("衰减长度"),
        "旋钮 accessible-label 必须是人话标签（衰减长度），读到 {:?}",
        knob.label
    );
    assert!(
        !knob.label.contains("reverb_size"),
        "旋钮 accessible-label 不许拼原始参数名，读到 {:?}",
        knob.label
    );
    let model =
        model_param(&port, track_id, device_id, "reverb_size").expect("Reverb 必须在模型里");
    assert!(
        (model - REVERB_SIZE_DEFAULT).abs() < 0.001,
        "模型 reverb_size {model} ≠ 缺省值 {REVERB_SIZE_DEFAULT}"
    );
    report_line(&format!(
        "[#2005113 ③] 旋钮值 {parsed} = 模型值 {model}，标签 {:?}",
        knob.label
    ));
}

/// 判据 ④：拖动旋钮上移 12px ⇒ 提交真实落盘（模型值 +0.1）。
#[test]
fn live_dock_reverb_knob_drag_commits_to_the_model() {
    let (mut live, port, track_id, device_id) = live_with_reverb();
    assert_card_rendered(&mut live);
    let before =
        model_param(&port, track_id, device_id, "reverb_size").expect("Reverb 必须在模型里");
    assert!(
        (before - REVERB_SIZE_DEFAULT).abs() < 0.001,
        "拖动前模型值 {before} ≠ 缺省值 {REVERB_SIZE_DEFAULT}"
    );
    let (cx, cy, w2, h2) = {
        let tree = live.refresh_tree(None).expect("控件树");
        let knob = tree
            .find_by_id("device-0-param-knob")
            .expect("参数旋钮必须在树里（先决条件已过）");
        let bounds = knob.bounds.expect("旋钮必须有几何");
        (
            bounds.x as f64 + bounds.width as f64 / 2.0,
            bounds.y as f64 + bounds.height as f64 / 2.0,
            bounds.width as f64 / 2.0,
            bounds.height as f64 / 2.0,
        )
    };
    live.dispatch_pointer_down("device-0-param-knob", w2, h2, PointerButton::Left)
        .expect("按下旋钮");
    live.dispatch_pointer_move(cx, cy - DRAG_PX)
        .expect("上移 12px");
    live.dispatch_pointer_up(PointerButton::Left).expect("释放");
    let after =
        model_param(&port, track_id, device_id, "reverb_size").expect("Reverb 必须在模型里");
    // 120px = 满量程 0..1，12px ⇒ +0.1。
    assert!(
        (after - (before + 0.1)).abs() < 0.02,
        "拖动后模型值 {after} ≠ 期望 {}（拖动前 {before} + 0.1）：提交没落盘",
        before + 0.1
    );
    report_line(&format!(
        "[#2005113 ④] 拖动 12px：模型 reverb_size {before} → {after}"
    ));
}

/// 判据 ⑤：点旁路圆点 ⇒ 模型旁路态翻转。
#[test]
fn live_dock_bypass_click_toggles_the_model() {
    let (mut live, port, track_id, device_id) = live_with_reverb();
    assert_card_rendered(&mut live);
    assert!(
        !model_is_bypassed(&port, track_id, device_id),
        "点之前模型必须是未旁路"
    );
    let (w, h) = {
        let tree = live.refresh_tree(None).expect("控件树");
        let node = tree
            .find_by_id("device-0-bypass-switch")
            .expect("判据 ① 先过：旁路开关必须在树里");
        let bounds = node.bounds.expect("旁路开关必须有几何");
        (bounds.width as f64 / 2.0, bounds.height as f64 / 2.0)
    };
    live.dispatch_pointer_down("device-0-bypass-switch", w, h, PointerButton::Left)
        .expect("按下旁路开关");
    live.dispatch_pointer_up(PointerButton::Left).expect("释放");
    assert!(
        model_is_bypassed(&port, track_id, device_id),
        "点了旁路圆点，模型 bypassed 仍是 false：点击没落到宿主"
    );
    report_line("[#2005113 ⑤] 点旁路圆点 ⇒ 模型 bypassed = true");
}

/// 判据 ⑥：点移除 × ⇒ 模型里该设备消失。
#[test]
fn live_dock_remove_click_removes_the_model_device() {
    let (mut live, port, track_id, device_id) = live_with_reverb();
    assert_card_rendered(&mut live);
    assert!(
        model_device_present(&port, track_id, device_id),
        "点之前模型里必须有这台设备"
    );
    let (w, h) = {
        let tree = live.refresh_tree(None).expect("控件树");
        let node = tree
            .find_by_id("device-0-remove-button")
            .expect("判据 ② 先过：移除按钮必须在树里");
        let bounds = node.bounds.expect("移除按钮必须有几何");
        (bounds.width as f64 / 2.0, bounds.height as f64 / 2.0)
    };
    live.dispatch_pointer_down("device-0-remove-button", w, h, PointerButton::Left)
        .expect("按下移除按钮");
    live.dispatch_pointer_up(PointerButton::Left).expect("释放");
    assert!(
        !model_device_present(&port, track_id, device_id),
        "点了移除 ×，模型里设备还在：点击没落到宿主"
    );
    report_line("[#2005113 ⑥] 点移除 × ⇒ 模型里设备消失");
}
