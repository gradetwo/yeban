//! T-FIX-2020645 / ISS-MYA6T6PO-55A3E4：点击设备卡标题/参数标签/卡内非旋钮区域，
//! 键盘方向键必须作用于该设备的旋钮，而不是继续停留在上一设备。
//!
//! 复现：同轨两台同名设备、同名参数 cutoff（dev0=1200 / dev1=2400）。
//! 1) 点 dev0 旋钮并 ↑ ⇒ dev0 前进；
//! 2) 单击 dev1 卡标题后 ↑ ⇒ 修复前仍提交 dev0（红），修复后提交 dev1（绿）；
//! 3) 反向：单击 dev0 参数标签后 ↑ ⇒ 修复前提交 dev1（红），修复后提交 dev0（绿）；
//! 4) 单击 dev1 第二参数标签后 ↑ ⇒ 必须提交 dev1 的第二参数旋钮；
//! 5) 单击卡内非旋钮空白处后 ↑ ⇒ 必须把焦点带到该设备主参数旋钮。
//!
//! 运行：`cargo test -p yeban-app --features ui-test-port --test t20261231_device_card_focus_transfer`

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
type ParamCalls = Rc<RefCell<Vec<(String, String, f32)>>>;

fn param_view(
    device_id: &str,
    name: &str,
    label: &str,
    value: f32,
    (second_name, second_label, second_value): (&str, &str, f32),
) -> DeviceParamView {
    DeviceParamView {
        device_id: SharedString::from(device_id),
        name: SharedString::from(name),
        label: SharedString::from(label),
        value,
        minimum: 20.0,
        maximum: 20000.0,
        unit: SharedString::from("Hz"),
        value_text: SharedString::from(format!("{value}Hz")),
        second_name: SharedString::from(second_name),
        second_label: SharedString::from(second_label),
        second_value,
        second_minimum: 0.0,
        second_maximum: 1.0,
        second_unit: SharedString::from(""),
        second_value_text: SharedString::from(format!("{second_value}")),
    }
}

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
        SharedString::from("Yeban PolySynth"),
        SharedString::from("Yeban PolySynth"),
    ])));
    ui.set_device_ids(ModelRc::new(VecModel::from(vec![
        SharedString::from("dev0"),
        SharedString::from("dev1"),
    ])));
    ui.set_device_params(ModelRc::new(VecModel::from(vec![
        param_view(
            "dev0",
            "cutoff",
            "cutoff",
            1200.0,
            ("resonance", "resonance", 0.2),
        ),
        param_view(
            "dev1",
            "cutoff",
            "cutoff",
            2400.0,
            ("resonance", "resonance", 0.5),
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
    port.refresh_tree(None).expect("抓设备机架控件树");
    port
}

fn bounds(port: &LivePort<MainWindow>, id: &str) -> Rect {
    port.tree()
        .find_by_id(id)
        .and_then(|node| node.bounds)
        .unwrap_or_else(|| panic!("{id} 必须在控件树里"))
}

fn click_knob(port: &mut LivePort<MainWindow>, id: &str) {
    let b = bounds(port, id);
    port.dispatch_pointer_down(
        id,
        f64::from(b.width) / 2.0,
        f64::from(b.height) / 2.0,
        PointerButton::Left,
    )
    .expect("按下旋钮");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("松开旋钮");
}

fn click_card_local(port: &mut LivePort<MainWindow>, card_id: &str, x: f64, y: f64) {
    port.dispatch_pointer_down(card_id, x, y, PointerButton::Left)
        .expect("按下设备卡区域");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("松开设备卡区域");
}

fn click_knob_label(port: &mut LivePort<MainWindow>, card_id: &str, knob_id: &str) {
    let card = bounds(port, card_id);
    let knob = bounds(port, knob_id);
    let offset_x = f64::from(knob.x - card.x) + f64::from(knob.width) + 18.0;
    let offset_y = f64::from(knob.y - card.y) + f64::from(knob.height) / 2.0;
    click_card_local(port, card_id, offset_x, offset_y);
}

fn press_up(port: &mut LivePort<MainWindow>, calls: &ParamCalls) -> Vec<(String, String, f32)> {
    calls.borrow_mut().clear();
    port.dispatch_key_press(KeyCode::ArrowUp)
        .expect("注入 UpArrow");
    calls.borrow().clone()
}

#[test]
fn device_card_title_and_param_label_transfer_keyboard_focus_both_ways() {
    let calls: ParamCalls = Rc::new(RefCell::new(Vec::new()));
    let mut port = build_port(Rc::clone(&calls));

    // 前提：点 dev0 主旋钮并 ↑ ⇒ 改 dev0 cutoff。
    click_knob(&mut port, "device-0-param-knob");
    let got = press_up(&mut port, &calls);
    assert_eq!(got.len(), 1, "点旋钮后 ↑ 必须提交一次，实际：{got:?}");
    assert_eq!((got[0].0.as_str(), got[0].1.as_str()), ("dev0", "cutoff"));

    // 红对照：点 dev1 卡标题后 ↑，修复前仍改 dev0，修复后改 dev1。
    // 同时对比聚焦前后 dev1 旋钮周边像素，确保焦点反馈肉眼可见。
    let dev1_knob = bounds(&port, "device-1-param-knob");
    let before_shot = port.window().capture().expect("聚焦 dev1 前截图");
    click_card_local(&mut port, "device-1-card", 100.0, 18.0);
    let after_shot = port.window().capture().expect("聚焦 dev1 后截图");
    let mut changed_pixels = 0usize;
    let x_from = (dev1_knob.x - 4).max(0) as u32;
    let x_to = (dev1_knob.x + dev1_knob.width as i32 + 4).max(0) as u32;
    let y_from = (dev1_knob.y - 4).max(0) as u32;
    let y_to = (dev1_knob.y + dev1_knob.height as i32 + 4).max(0) as u32;
    for y in y_from..=y_to {
        for x in x_from..=x_to {
            if before_shot.pixel(x, y) != after_shot.pixel(x, y) {
                changed_pixels += 1;
            }
        }
    }
    assert!(
        changed_pixels > 40,
        "点设备卡标题后旋钮必须出现可见焦点反馈（焦点环），实际变化像素仅 {changed_pixels}"
    );
    let got = press_up(&mut port, &calls);
    assert_eq!(
        got.len(),
        1,
        "点 dev1 卡标题后 ↑ 必须提交一次，实际：{got:?}"
    );
    assert_eq!(
        (got[0].0.as_str(), got[0].1.as_str()),
        ("dev1", "cutoff"),
        "点 dev1 卡标题后方向键必须改 dev1 而不是上一设备"
    );

    // 反向：点 dev0 参数标签后 ↑，修复前仍改 dev1，修复后改 dev0。
    click_knob_label(&mut port, "device-0-card", "device-0-param-knob");
    let got = press_up(&mut port, &calls);
    assert_eq!(
        got.len(),
        1,
        "点 dev0 参数标签后 ↑ 必须提交一次，实际：{got:?}"
    );
    assert_eq!(
        (got[0].0.as_str(), got[0].1.as_str()),
        ("dev0", "cutoff"),
        "点 dev0 参数标签后方向键必须改 dev0 而不是上一设备"
    );

    // 点第二参数标签必须命中第二参数旋钮。
    click_knob_label(&mut port, "device-1-card", "device-1-param-2-knob");
    let got = press_up(&mut port, &calls);
    assert_eq!(
        got.len(),
        1,
        "点 dev1 第二参数标签后 ↑ 必须提交一次，实际：{got:?}"
    );
    assert_eq!(
        (got[0].0.as_str(), got[0].1.as_str()),
        ("dev1", "resonance"),
        "第二参数标签必须把方向键带到该设备的第二参数旋钮"
    );

    // 卡内非旋钮空白区域也必须把方向键目标切到该卡，而不是上一设备。
    let card_y = f64::from(bounds(&port, "device-0-card").height);
    click_card_local(&mut port, "device-0-card", 24.0, card_y - 40.0);
    let got = press_up(&mut port, &calls);
    assert_eq!(
        got.len(),
        1,
        "点 dev0 卡内空白后 ↑ 必须提交一次，实际：{got:?}"
    );
    assert_eq!(
        (got[0].0.as_str(), got[0].1.as_str()),
        ("dev0", "cutoff"),
        "点 dev0 卡内非旋钮区域后方向键必须改 dev0"
    );
}
