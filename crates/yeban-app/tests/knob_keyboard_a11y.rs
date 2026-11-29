//! T-FIX-743：共享旋钮的可读控件（slider role / value / label）必须也能**改值** ——
//! 键盘（Tab 取焦 + 方向键 / PageUp/PageDown / Home/End）与无障碍 `SetValue`
//! 都走与指针拖动同一个 `Knob::set-value` 出口，落到同一个 `changed` 参数。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | 无障碍 `SetValue` 改值 + 触发 `changed`，越界钳制 | `a11y_set_value_changes_the_same_parameter` |
//! | ② | 键盘方向键 ±step、PageUp/PageDown ±10×step、Home/End 到边界 | `keyboard_adjusts_the_same_parameter` |
//! | ③ | 禁用态键盘 / 无障碍均不改值 | `disabled_knob_ignores_keyboard_and_a11y` |
//!
//! 红对照：去掉 `knob.slint` 的 `key-pressed` 通道后，② 必须红（实测记录在
//! 回执）；`accessible-action-set-value` 保留证明 ① 不是靠键盘路径蒙混过关。
//!
//! 平台：`slint::slint!` 造一只只含 `Knob` 的探针窗口，`LivePort` 装 Tier-1
//! 软件平台（无显示也可跑），按键走真实 `Tier1Window::key_press`。每线程只装
//! 一次平台 ⇒ 每个 `#[test]` 只建一个 `LivePort`。

use slint::platform::Key;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::{LivePort, Permission, Size};

slint::slint! {
    import { Knob } from "../ui/controls/knob.slint";

    export component KnobProbe inherits Window {
        width: 200px;
        height: 200px;
        out property <int> changed-count: 0;

        knob := Knob {
            x: 20px;
            y: 20px;
            width: 96px;
            height: 96px;
            minimum: 0.0;
            maximum: 1.0;
            value: 0.5;
            a11y-id: "probe-knob";
            a11y-label: "Probe Knob";
            a11y-value: "0.5";
            changed(v) => {
                root.changed-count += 1;
            }
        }

        // 双绑把旋钮当前值暴露给 Rust 侧断言（与 `changed` 回调分列两处读数）。
        in-out property <float> knob-value <=> knob.value;
        in property <bool> knob-enabled <=> knob.enabled;
    }
}

fn open(enabled: bool) -> LivePort<KnobProbe> {
    LivePort::new(Size::new(200, 200), Permission::Interactive, None, || {
        let ui = KnobProbe::new()?;
        ui.set_knob_enabled(enabled);
        Ok(ui)
    })
    .expect("Tier-1 平台 + 旋钮探针窗口")
}

const STEP: f32 = 0.01; // (max - min) / 100

/// ① 无障碍 SetValue 改值，且越界钳制；每次有效改值都发一次 `changed`。
#[test]
fn a11y_set_value_changes_the_same_parameter() {
    let port = open(true);
    let handle = find_by_accessible_id(port.ui(), "probe-knob").expect("旋钮必须可寻址");
    assert_eq!(port.ui().get_knob_value(), 0.5, "起点");
    assert_eq!(port.ui().get_changed_count(), 0, "起点未触发 changed");

    handle.set_accessible_value("0.75");
    assert!(
        (port.ui().get_knob_value() - 0.75).abs() < 1e-6,
        "SetValue 必须改到 0.75，实测 {}",
        port.ui().get_knob_value()
    );
    assert_eq!(
        port.ui().get_changed_count(),
        1,
        "SetValue 必须与指针同走 changed"
    );

    handle.set_accessible_value("5");
    assert_eq!(port.ui().get_knob_value(), 1.0, "越上界钳制到 maximum");
    handle.set_accessible_value("-2");
    assert_eq!(port.ui().get_knob_value(), 0.0, "越下界钳制到 minimum");
    assert_eq!(port.ui().get_changed_count(), 3, "三次有效改值三次回调");
}

/// ② 键盘：Tab 取焦后方向键 ±step、PageUp/PageDown ±10×step、Home/End 到边界。
#[test]
fn keyboard_adjusts_the_same_parameter() {
    let mut port = open(true);
    let ui = port.ui();
    assert!(!ui.get_knob_value().is_nan(), "窗口活着");
    port.window().key_press(Key::Tab); // 焦点进旋钮的 FocusScope

    let press = |port: &mut LivePort<KnobProbe>, key: Key| {
        port.window().key_press(key);
        port.window().key_release(key);
    };

    press(&mut port, Key::UpArrow);
    let up = port.ui().get_knob_value();
    assert!(
        (up - (0.5 + STEP)).abs() < 1e-6,
        "UpArrow 应 +1 步，实测 {up}"
    );
    assert_eq!(port.ui().get_changed_count(), 1, "键盘同样走 changed");

    press(&mut port, Key::DownArrow);
    assert!(
        (port.ui().get_knob_value() - 0.5).abs() < 1e-6,
        "DownArrow 应 -1 步回到起点"
    );

    press(&mut port, Key::PageUp);
    assert!(
        (port.ui().get_knob_value() - (0.5 + 10.0 * STEP)).abs() < 1e-6,
        "PageUp 应 +10 步"
    );
    press(&mut port, Key::PageDown);
    assert!(
        (port.ui().get_knob_value() - 0.5).abs() < 1e-6,
        "PageDown 应 -10 步"
    );

    press(&mut port, Key::Home);
    assert_eq!(port.ui().get_knob_value(), 0.0, "Home 到 minimum");
    press(&mut port, Key::End);
    assert_eq!(port.ui().get_knob_value(), 1.0, "End 到 maximum");
    assert_eq!(port.ui().get_changed_count(), 6, "六次按键六次回调");
}

/// ③ 禁用态：两条通道都不改值、不计回调（与旧「禁用面关闭」契约一致）。
#[test]
fn disabled_knob_ignores_keyboard_and_a11y() {
    let port = open(false);
    let handle = find_by_accessible_id(port.ui(), "probe-knob").expect("旋钮必须可寻址");
    port.window().key_press(Key::Tab);
    port.window().key_press(Key::UpArrow);
    assert_eq!(port.ui().get_knob_value(), 0.5, "禁用态键盘不得改值");

    handle.set_accessible_value("0.9");
    assert_eq!(port.ui().get_knob_value(), 0.5, "禁用态无障碍不得改值");
    assert_eq!(port.ui().get_changed_count(), 0, "禁用态不触发 changed");
}
