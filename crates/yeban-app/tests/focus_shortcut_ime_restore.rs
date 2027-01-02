// @ui-declaration-guard: Slint 声明守卫：界面层焦点/IME/模态按键陷阱以源码声明形式钉住，不走控件树行为运行时。
// declaration-guard: 同一文件的 Slint 源码声明守卫（焦点/IME/模态按键陷阱）
//! 回归判据：F2 重命名/面板输入提交后回到快捷键层必须清掉 IME 文本焦点，
//! 否则宿主 Focus 停留 TextInput，Ctrl+S / Ctrl+Z 等全局命令被 ConsumedByIme 吞掉。

use std::path::Path;

#[test]
fn declares_focus_shortcut_layer_clears_ime_text_focus() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint");
    let src =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let flat: String = src.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains(
            "public function focus-shortcut-layer() { key-handler.focus(); if (ImeState.text-focused) { ImeState.text-focused = false; ImeState.composing = false; ImeState.focus-changed(false); } }"
        ),
        "focus-shortcut-layer 必须清掉 ImeState.text-focused 并通知宿主 focus-changed(false)"
    );
}

#[test]
fn declares_track_rename_commit_returns_focus_to_shortcut_layer() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/arrangement.slint");
    let src = std::fs::read_to_string(&path).expect("arrangement.slint");
    let flat: String = src.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("function commit-track-rename()")
            && flat.contains("root.rename-track-index = -1; root.request-focus-shortcut-layer();"),
        "提交轨道重命名后必须把焦点还给快捷键层"
    );
}

#[test]
fn declares_empty_track_rename_reaches_host_rejection_path() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/arrangement.slint");
    let src = std::fs::read_to_string(&path).expect("arrangement.slint");
    let flat: String = src.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        !flat.contains("root.rename-draft != \"\"")
            && flat.contains("root.track-rename(index, root.rename-draft);"),
        "空串 Enter 不得在 Slint 层被静默跳过，必须交给宿主 track-rename 拒绝披露"
    );
}

#[test]
fn declares_modal_dialogs_trap_keyboard_focus_and_escape_closes() {
    for relative in [
        "ui/dialogs/help_shortcuts.slint",
        "ui/dialogs/preset_library.slint",
        "ui/dialogs/plugin_panel.slint",
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let flat: String = src.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains("focus-trap := FocusScope {")
                && flat.contains("init => { self.focus(); }")
                && flat.contains(
                    "if (event.text == \"\\u{1b}\") { root.close(); accept; } else { reject; }"
                ),
            "{relative} 必须用 FocusScope 接管模态键盘焦点并在 Esc 时 close"
        );
    }
}
