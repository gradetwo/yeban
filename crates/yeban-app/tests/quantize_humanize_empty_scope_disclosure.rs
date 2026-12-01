//! 量化 / 人性化空选区必须**明示**整片段作用域（T-FIX-2003631 / ISS-MX44BTQJ-DE9A35）。
//!
//! ## 背景
//!
//! 文档曾称两者「只作用于当前选区」，而 `selected_note_ids_for_ops` 在空选区时返回 `None`
//! ⇒ 整片段口径。本票开工复核发现：对话框侧**早已**有明示（`humanize_dialog.slint:202`
//! 的 `scope-count == 0 ⇒ "将作用于整片段"` 分支，T-FIX-206 落地），所以不重复改行为，
//! 只把这条明示与它的接线钉成判据，并补齐文档的空选区例外说明。
//!
//! ## 为什么用「源码不变量」判据
//!
//! 作用域文案是**纯 `.slint` 绑定**（`UiText.text` 的 `scope-count` 三元表达式），
//! 没有宿主侧状态可断言；本仓已有同类守卫（`transport_play_glyph.rs` /
//! `modal_focus_entry.rs`）以读源码结构为证据。本文件钉三件事：
//!
//! | 判据 | 证的事 | 弄红它的改动 |
//! | :-- | :-- | :-- |
//! | ① | 对话框声明 `scope-count` 且默认 0 | 删属性 / 改缺省 ⇒ 红 |
//! | ② | 文案三元在 0 选区时取 `@tr("将作用于整片段")` | 删分支 / 改成静默文案 ⇒ 红 |
//! | ③ | 宿主两个打开回调都把卷帘选区数写进 `scope-count` | 只接一个入口 / 写死 0 ⇒ 红 |
//! | ④ | 空选区 ⇒ `None`（整片段口径）仍在 | 改成空选区拒绝 / 改作用域 ⇒ 红 |
//!
//! ## 边界
//!
//! 本守卫只钉「明示文案 + 接线」；整片段展开的行为判据住在
//! `tests/quantize_humanize_selection.rs::quantize_empty_selection_falls_back_to_whole_clip`。
//! 不编译重依赖（`AGENTS.md` §5）：本文件只读源码文本，不启动 Slint 窗口。

use std::path::Path;

fn repo_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读 {} 失败：{e}", path.display()))
}

#[test]
fn dialog_declares_scope_count_defaulting_to_whole_clip() {
    let slint = repo_file("ui/dialogs/humanize_dialog.slint");
    assert_eq!(
        slint
            .matches("in-out property <int> scope-count: 0;")
            .count(),
        1,
        "对话框必须恰好声明一条默认 0 的 scope-count（0 = 整片段）"
    );
}

#[test]
fn dialog_discloses_whole_clip_when_scope_is_zero() {
    let slint = repo_file("ui/dialogs/humanize_dialog.slint");
    let binding = "text: root.scope-count > 0 ? @tr(\"将作用于选区 {} 颗音符\", root.scope-count) : @tr(\"将作用于整片段\");";
    assert_eq!(
        slint.matches(binding).count(),
        1,
        "作用域文案必须是 scope-count 三元：有选区报颗数，0 选区明示整片段"
    );
    assert_eq!(
        slint.matches("@tr(\"将作用于整片段\")").count(),
        1,
        "「将作用于整片段」明示文案必须仍在，且只出现一次"
    );
}

#[test]
fn both_open_callbacks_write_selected_note_count_into_scope() {
    let host = repo_file("src/host.rs");
    assert_eq!(
        host.matches("ui.set_humanize_scope_count(ui.get_selected_note_count());")
            .count(),
        2,
        "人性化与量化两个打开回调都必须把卷帘选区数写进 scope-count"
    );
}

#[test]
fn empty_selection_still_means_whole_clip() {
    let host = repo_file("src/host.rs");
    assert!(
        host.contains("if ids.is_empty() { None } else { Some(ids) }"),
        "selected_note_ids_for_ops 必须保持空选区 ⇒ None（整片段口径），不得改成静默拒绝"
    );
}
