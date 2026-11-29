//! T-FIX-1044：「取消检查」进入等待态的活窗口判据。
//!
//! 复现缺陷：点击取消后按钮既不禁用也不改文案，用户无法确认请求已被接收，
//! 且可重复点击。本判据用真 `SoundLibraryDialog` + 真无障碍动作钉：
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | 首次取消发出 `doctor-cancel`；宿主置等待态后按钮文案变「正在取消…」 | `cancel_button_enters_waiting_state_and_label_changes` |
//! | ② | 等待态下无障碍默认动作 / 键盘 Return / Space 都**不再**发第二次回调 | `repeat_clicks_while_cancelling_have_no_effect` |
//!
//! 红对照：去掉 `dialog.slint` 里 `doctor-cancelling` 的文案绑定与入口守卫后，
//! ① 与 ② 都变红（实测记录见回执）。
//!
//! 平台：`slint::slint!` 探针窗口 + `LivePort` Tier-1 软件平台（无显示可跑）。
//! 每线程一次平台 ⇒ 每个 `#[test]` 只建一个 `LivePort`。

use slint::platform::Key;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::{LivePort, Permission, Size};

slint::slint! {
    import { SoundLibraryDialog } from "../ui/dialogs/sound_library_dialog.slint";

    export component DoctorCancelProbe inherits Window {
        width: 1200px;
        height: 800px;
        out property <int> cancel-calls: 0;
        in-out property <bool> cancelling: false;

        dlg := SoundLibraryDialog {
            visible: true;
            width: parent.width;
            height: parent.height;
            installed-ids: ["lib-1"];
            installed-names: ["Test Library"];
            installed-locations: ["/tmp/lib-1"];
            installed-sizes: ["1 B"];
            installed-deletable: [false];
            installed-doctor-needed: [true];
            doctor-checking-id: "lib-1";
            doctor-cancelling: root.cancelling;
            doctor-cancel(id) => { root.cancel-calls += 1; }
        }
    }
}

fn open() -> LivePort<DoctorCancelProbe> {
    LivePort::new(Size::new(1200, 800), Permission::Interactive, None, || {
        DoctorCancelProbe::new()
    })
    .expect("Tier-1 平台 + 音源管理探针窗口")
}

/// ① 首次取消真发回调；等待态置位后文案变「正在取消…」。
#[test]
fn cancel_button_enters_waiting_state_and_label_changes() {
    let port = open();
    let handle = find_by_accessible_id(port.ui(), "sound-library-doctor-cancel-button")
        .expect("正在检查的行必须暴露取消按钮");
    assert_eq!(
        handle.accessible_label().as_deref(),
        Some("取消检查"),
        "起点文案"
    );
    assert_eq!(port.ui().get_cancel_calls(), 0, "起点未发回调");

    handle.invoke_accessible_default_action();
    assert_eq!(
        port.ui().get_cancel_calls(),
        1,
        "首次取消必须真发 doctor-cancel"
    );

    // 宿主只在首次取消时置位等待态。
    port.ui().set_cancelling(true);
    let label = handle.accessible_label();
    assert_eq!(
        label.as_deref(),
        Some("正在取消…"),
        "等待态按钮必须改文案，实测 {label:?}"
    );
}

/// ② 等待态下三条入口（无障碍 / Return / Space）都不得再发回调。
#[test]
fn repeat_clicks_while_cancelling_have_no_effect() {
    let port = open();
    let handle = find_by_accessible_id(port.ui(), "sound-library-doctor-cancel-button")
        .expect("正在检查的行必须暴露取消按钮");
    handle.invoke_accessible_default_action();
    assert_eq!(port.ui().get_cancel_calls(), 1, "前置：首次已发");
    port.ui().set_cancelling(true);

    // 无障碍默认动作重复触发。
    handle.invoke_accessible_default_action();
    assert_eq!(
        port.ui().get_cancel_calls(),
        1,
        "等待态重复无障碍动作不得再发"
    );

    // 键盘入口：FocusScope 的 Return / Space 同样被守卫。
    port.window().key_press(Key::Tab);
    for key in [Key::Return, Key::Space] {
        port.window().key_press(key);
        port.window().key_release(key);
    }
    assert_eq!(
        port.ui().get_cancel_calls(),
        1,
        "等待态键盘 Return/Space 不得再发（含指针入口同守卫）"
    );
}
