//! T-FIX-2016084：设备卡片旋钮的方向键 / 拖动必须提交参数。
//!
//! - 前提复现：`Knob` 的方向键（`key-pressed`）只调 `set-value`，而 `set-value`
//!   只发 `changed`；设备卡片（`lower_dock.slint`）只接 `committed`、不接
//!   `changed` ⇒ 方向键调 EQ 增益 / 频率（以及 Reverb / Compressor 旋钮）
//!   静默丢弃，参数值纹丝不动；拖动在松手时发 `committed`，本应通路。
//! - 修复判据：方向键与拖动都必须走到 `device-param-changed(device, param, value)`。
//!   拖动腿（拖 EQ 增益旋钮向上 40px）是修复前就该绿的守卫腿；方向键腿
//!   （点按 EQ 频率旋钮聚焦后按 UpArrow）修复前红、修复后绿；Reverb 腿是
//!   同组件对照组（修复前同样红）。
//! - 校验口径：`accessible-action-set-value` 的同款补提交没有端口级入口
//!   （控制面没有“调无障碍动作”的方法），只以 `check` / `clippy` 与代码
//!   复核覆盖，不进本文件。
//!
//! 运行（大内存节点；本机 6 GiB 门禁下 `cargo test` 编译 app 测试目标会 OOM）：
//! `cargo test -p yeban-app --features ui-test-port --test t2016084_eq_knob_keys`

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ModelRc, SharedString, VecModel};
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::{DeviceParamView, MainWindow};
use yeban_ui_test_port::port::KeyCode;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Rect, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1600, 1000);

/// 一次 `device-param-changed` 回调的记录：`(device_id, param, value)`。
type ParamCalls = Rc<RefCell<Vec<(String, String, f32)>>>;

/// 造一张设备卡片视图（与 `bridge::device_rack_projection` 的口径一致：
/// 第一 / 第二个可写参数、契约值域、默认值）。
fn param_view(
    device_id: &str,
    (name, label, value, minimum, maximum): (&str, &str, f32, f32, f32),
    (second_name, second_label, second_value, second_minimum, second_maximum): (
        &str,
        &str,
        f32,
        f32,
        f32,
    ),
) -> DeviceParamView {
    DeviceParamView {
        device_id: SharedString::from(device_id),
        name: SharedString::from(name),
        label: SharedString::from(label),
        value,
        minimum,
        maximum,
        unit: SharedString::from(""),
        value_text: SharedString::from(format!("{value}")),
        second_name: SharedString::from(second_name),
        second_label: SharedString::from(second_label),
        second_value,
        second_minimum,
        second_maximum,
        second_unit: SharedString::from(""),
        second_value_text: SharedString::from(format!("{second_value}")),
    }
}

/// 活窗口 + 三张设备卡（EQ / Reverb / Compressor）+ 记录回调。
fn build_port(calls: ParamCalls) -> LivePort<MainWindow> {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();
    ui.set_show_lower_dock(true);
    ui.set_lower_dock_height(520.0);
    ui.invoke_apply_dock_tab("devices".into());
    ui.set_device_names(ModelRc::new(VecModel::from(vec![
        SharedString::from("EQ"),
        SharedString::from("Reverb"),
        SharedString::from("Compressor"),
    ])));
    ui.set_device_ids(ModelRc::new(VecModel::from(vec![
        SharedString::from("eq-device-1"),
        SharedString::from("reverb-device-1"),
        SharedString::from("comp-device-1"),
    ])));
    ui.set_device_params(ModelRc::new(VecModel::from(vec![
        param_view(
            "eq-device-1",
            ("eq_low_gain", "低架增益", 0.0, -18.0, 18.0),
            ("eq_low_freq", "转折频率", 200.0, 20.0, 1000.0),
        ),
        param_view(
            "reverb-device-1",
            ("reverb_size", "混响大小", 0.45, 0.0, 1.0),
            ("reverb_kind", "空间类型", 0.0, 0.0, 3.0),
        ),
        param_view(
            "comp-device-1",
            ("threshold_db", "压缩阈值", -12.0, -120.0, 24.0),
            ("ratio", "压缩比", 4.0, 1.0, 1000.0),
        ),
    ])));
    ui.on_device_param_changed({
        let calls = Rc::clone(&calls);
        move |device, param, value| {
            calls
                .borrow_mut()
                .push((device.to_string(), param.to_string(), value));
        }
    });
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热设备机架绘制");
    port.refresh_tree(None).expect("重抓控件树");
    port
}

fn knob_bounds(port: &LivePort<MainWindow>, element_id: &str) -> Rect {
    port.tree()
        .find_by_id(element_id)
        .and_then(|node| node.bounds)
        .unwrap_or_else(|| panic!("{element_id} 必须在控件树里"))
}

fn knob_center(bounds: Rect) -> (f64, f64) {
    (
        f64::from(bounds.x) + f64::from(bounds.width) / 2.0,
        f64::from(bounds.y) + f64::from(bounds.height) / 2.0,
    )
}

/// 守卫腿：拖动 EQ 增益旋钮必须提交一次新值（修复前就该绿）。
#[test]
fn drag_eq_gain_knob_commits_new_value() {
    let calls: ParamCalls = Rc::new(RefCell::new(Vec::new()));
    let mut port = build_port(Rc::clone(&calls));
    let bounds = knob_bounds(&port, "device-0-param-knob");
    let (cx, cy) = knob_center(bounds);
    port.dispatch_pointer_down(
        "device-0-param-knob",
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .expect("按下增益旋钮");
    for step in 1..=4 {
        port.dispatch_pointer_move(cx, cy - 40.0 * f64::from(step) / 4.0)
            .expect("拖动增益旋钮");
    }
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("松开增益旋钮");
    let calls = calls.borrow();
    assert_eq!(
        calls.len(),
        1,
        "拖动增益旋钮必须恰好提交一次，实际：{calls:?}"
    );
    assert_eq!(calls[0].0, "eq-device-1", "提交必须报 EQ 设备身份");
    assert_eq!(calls[0].1, "eq_low_gain", "提交必须报低架增益参数名");
    assert!(
        calls[0].2 > 5.0,
        "向上拖 40px 应把增益从 0 dB 抬到约 +12 dB，实际：{}",
        calls[0].2
    );
}

/// 修复腿：点按 EQ 频率旋钮聚焦后按 UpArrow，必须提交步进后的频率。
/// 修复前：`key-pressed` 只发 `changed`，卡片不接 `changed` ⇒ 零提交，本断言失败。
#[test]
fn arrow_key_on_eq_freq_knob_commits_new_value() {
    let calls: ParamCalls = Rc::new(RefCell::new(Vec::new()));
    let mut port = build_port(Rc::clone(&calls));
    let bounds = knob_bounds(&port, "device-0-param-2-knob");
    port.dispatch_pointer_down(
        "device-0-param-2-knob",
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .expect("点按频率旋钮聚焦");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("松开频率旋钮");
    assert!(
        calls.borrow().is_empty(),
        "单纯点按聚焦不得提交，实际：{:?}",
        calls.borrow()
    );
    port.dispatch_key_press(KeyCode::ArrowUp)
        .expect("注入 UpArrow");
    let calls = calls.borrow();
    assert_eq!(calls.len(), 1, "UpArrow 必须恰好提交一次，实际：{calls:?}");
    assert_eq!(calls[0].0, "eq-device-1", "提交必须报 EQ 设备身份");
    assert_eq!(calls[0].1, "eq_low_freq", "提交必须报转折频率参数名");
    assert!(
        (calls[0].2 - 209.8).abs() < 0.5,
        "UpArrow 应把频率从 200 Hz 步进到 209.8 Hz（步长 (1000-20)/100），实际：{}",
        calls[0].2
    );
}

/// 对照腿：同组件的 Reverb 旋钮方向键也必须提交（修复前同样红）。
#[test]
fn arrow_key_on_reverb_size_knob_commits_new_value() {
    let calls: ParamCalls = Rc::new(RefCell::new(Vec::new()));
    let mut port = build_port(Rc::clone(&calls));
    let bounds = knob_bounds(&port, "device-1-param-knob");
    port.dispatch_pointer_down(
        "device-1-param-knob",
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .expect("点按混响旋钮聚焦");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("松开混响旋钮");
    port.dispatch_key_press(KeyCode::ArrowUp)
        .expect("注入 UpArrow");
    let calls = calls.borrow();
    assert_eq!(calls.len(), 1, "UpArrow 必须恰好提交一次，实际：{calls:?}");
    assert_eq!(calls[0].0, "reverb-device-1", "提交必须报 Reverb 设备身份");
    assert_eq!(calls[0].1, "reverb_size", "提交必须报混响大小参数名");
    assert!(
        (calls[0].2 - 0.46).abs() < 0.005,
        "UpArrow 应把混响大小从 0.45 步进到 0.46（步长 (1-0)/100），实际：{}",
        calls[0].2
    );
}
