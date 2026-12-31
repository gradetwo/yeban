//! T-FIX-2019636：焦点环只保留一份定义；导出对话框的条件按钮必须进 Tab 链。
//!
//! 背景：`T-FIX-2019624` 已在 `tokens.slint` 立了共享 `FocusRing`（2px 边框、
//! `Tokens.gold-bright`、`radius-md`），但 `startup_chooser.slint` 顶部还留着一份
//! 逐行同形的本地 `StartupFocusRing`；同一单里导出对话框的「取消导出」与
//! 「打开输出目录」两个条件可见按钮也没进 focus 循环。
//!
//! 判据是源码钉形（本机不构建 GUI，形态回归挡在 CI；GUI 键盘复验欠 dou-win）。

use std::fs;
use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn focus_ring_is_defined_once() {
    let tokens = read("ui/tokens.slint");
    assert_eq!(
        tokens
            .matches("export component FocusRing inherits Rectangle")
            .count(),
        1,
        "共享 FocusRing 在 tokens.slint 里只能定义一次"
    );
    let chooser = read("ui/dialogs/startup_chooser.slint");
    assert!(
        !chooser.contains("component StartupFocusRing"),
        "startup_chooser 不得再自带焦点环定义"
    );
    assert!(
        chooser.contains("ImeAwareTextInput, FocusRing }"),
        "startup_chooser 必须从 tokens.slint 导入共享 FocusRing"
    );
    assert_eq!(
        chooser.matches("FocusRing { active:").count(),
        9,
        "九处挂载点行为不变"
    );
    for rel in [
        "ui/dialogs/export_wav_dialog.slint",
        "ui/dialogs/startup_chooser.slint",
        "ui/app.slint",
    ] {
        let source = read(rel);
        assert!(
            !source.contains("component StartupFocusRing")
                && !source.contains("component ExportFocusRing"),
            "{rel} 不得复活本地焦点环变体"
        );
    }
}

#[test]
fn conditional_export_buttons_join_the_tab_chain() {
    let dialog = read("ui/dialogs/export_wav_dialog.slint");
    for (focus, button) in [
        ("export-wav-cancel-focus", "export-wav-cancel-button"),
        (
            "export-wav-open-folder-focus",
            "export-wav-open-folder-button",
        ),
    ] {
        assert_eq!(
            dialog.matches(&format!("{focus} := FocusScope")).count(),
            1,
            "{focus} 必须作为唯一焦点站存在"
        );
        assert!(
            dialog.contains(&format!("FocusRing {{ active: {focus}.has-focus; }}")),
            "{focus} 必须挂共享 FocusRing"
        );
        assert_eq!(
            dialog
                .matches(&format!("accessible-id: \"{button}\""))
                .count(),
            1,
            "{button} 的 accessible-id 口径不变"
        );
    }
    // 槽位：新增起止/章节三个站后，14=取消导出，15=打开输出目录，16=关闭。
    for (expr, note) in [
        ("export-wav-cancel-focus.has-focus ? 14", "取消导出"),
        (
            "export-wav-open-folder-focus.has-focus ? 15",
            "打开输出目录",
        ),
        ("export-wav-close-focus.has-focus ? 16", "关闭"),
    ] {
        assert_eq!(
            dialog.matches(expr).count(),
            1,
            "{note} 在 focused-control 映射里的槽位必须唯一且如约"
        );
    }
    for focus in ["export-wav-cancel-focus", "export-wav-open-folder-focus"] {
        assert!(
            dialog.contains(&format!("{focus}.focus();")),
            "focus-control 必须能把焦点送到 {focus}"
        );
    }
}

#[test]
fn hidden_slots_are_skipped_in_both_directions() {
    let dialog = read("ui/dialogs/export_wav_dialog.slint");
    assert!(
        dialog.contains("if (index == 3) { return root.advanced-open; }"),
        "ADM 目录随高级组收起时必须跳过"
    );
    assert!(
        dialog.contains("if (index == 14) { return root.exporting && !root.cancelling; }"),
        "取消导出只在导出中且尚未进入取消确认时可达（T-FIX-2020689）"
    );
    assert!(
        dialog.contains("if (index == 15) { return root.has-output; }"),
        "打开输出目录只在有产物时可达"
    );
    assert!(
        dialog.contains("Math.mod(root.focus-scan-target + step + 17, 17)"),
        "跳过不可达槽位时要两向取模（step=+1 / -1 同一处实现）"
    );
    assert!(
        dialog.contains("Math.mod(Math.max(root.focused-control, -1) + 1, 17)"),
        "前进从当前槽位 +1 起算并 wrap"
    );
    assert!(
        dialog.contains("(root.focused-control <= 0 ? 17 : root.focused-control) - 1"),
        "后退从当前槽位 -1 起算并 wrap"
    );
    assert_eq!(
        dialog.matches("root.focus-advance(1);").count(),
        16,
        "最多跳过 16 个不可达槽位（17 槽位减自身）"
    );
    assert_eq!(
        dialog.matches("root.focus-advance(-1);").count(),
        16,
        "后退同样 16 步"
    );
    assert!(
        dialog.contains("public function focus-next-control()")
            && dialog.contains("public function focus-previous-control()"),
        "两个方向的循环入口都必须在"
    );
}
