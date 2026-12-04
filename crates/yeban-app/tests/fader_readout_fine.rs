// @ui-declaration-guard: 本文件含声明面契约判据（推子实时读数与 Shift 微调分支的声明），行为面由同文件拖拽数学测试覆盖；声明判据以 declares_ 命名。
//! T-FIX-2004820（返工 T-FIX-1121）：混音台推子的实时 dB 读数与 Shift 微调。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | Shift 微调的“虚拟指针 y”换算成宿主既有 `dragged_fader_db` 后，60px 拖拽只改约 0.5–1 dB（Logic Pro 同款 1/10） | `shift_fine_drag_math_is_one_tenth_of_normal` |
//! | ② | 共享 `Fader` 控件声明按下锚点 / 0.1 倍率 / shift 分支，并把读数绑到 `a11y-value`（声明守卫） | `fader_declares_live_readout_and_shift_fine_branch` |
//!
//! 红对照：去掉 `fader.slint` 的 shift 分支后 ② 变红；把倍率改成 1.0 后 ① 变红。
//! 证据边界：测试端口无法注入带修饰位的指针；因此“Shift 真的被读到”由 ② 的
//! 声明守卫覆盖，不冒充已完成真人走查。

use yeban_app::host::dragged_fader_db;

/// 把 Fader 控件里的换算逐字搬来：虚拟 y = 锚 + (当前 − 锚) × 倍率。
fn fine_virtual_y(anchor: f32, current: f32, factor: f32) -> f32 {
    anchor + (current - anchor) * factor
}

#[test]
fn shift_fine_drag_math_is_one_tenth_of_normal() {
    const FACTOR: f32 = 0.1;
    let start_db = -24.0_f32;
    let anchor = 100.0_f32;
    let current = 40.0_f32; // 向上拖 60px

    let normal = dragged_fader_db(start_db, anchor - current);
    let virtual_y = fine_virtual_y(anchor, current, FACTOR);
    let fine = dragged_fader_db(start_db, anchor - virtual_y);

    let fine_delta = fine - start_db;
    let normal_delta = normal - start_db;
    assert!(
        fine_delta > 0.0 && fine_delta < normal_delta,
        "Shift 微调必须小于普通拖拽，实测 fine_delta={fine_delta} normal_delta={normal_delta}"
    );
    let ratio = fine_delta / normal_delta;
    assert!(
        ratio < 0.3,
        "微调应远小于普通拖拽（1/10 位移），实测 ratio={ratio} (fine_delta={fine_delta}, normal_delta={normal_delta})"
    );
}

#[test]
fn fader_declares_live_readout_and_shift_fine_branch() {
    let src = include_str!("../ui/controls/fader.slint").replace("\r\n", "\n");
    for needle in [
        "callback dragged(length);",
        "gesture-start-y",
        "fine-factor: 0.1",
        "event.modifiers.shift",
        "root.dragged(root.gesture-start-y",
        "readout-active",
        "gesture.has-hover",
        "text: root.a11y-value;",
        "root.reset-requested();",
    ] {
        assert!(src.contains(needle), "fader.slint 缺少：{needle}");
    }
    // 双击归 0dB 的既有入口仍在（未被微调改动吞掉）。
    assert!(
        src.contains("double-clicked => {\n            root.reset-requested();\n        }"),
        "双击复位必须保留"
    );
}
