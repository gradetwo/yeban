//! **片段剪贴板：复制 / 粘贴 / 剪切**（ADR-0076 B3）。
//!
//! 修前：`app.slint` 三词（复制/粘贴/剪切）各 0 处，`host.rs` 无 `edit-copy/paste/cut` 臂
//! —— 想把片段搬到另一条轨只能重画或重拖。
//!
//! 修法：进程内 `CLIP_CLIPBOARD`（`ClipPoolEntry` + 来源 `ClipPlacement`）；
//! - 复制：存选中片段（`clipboard_copy_selected`）
//! - 粘贴：到当前选中轨的播放头位置，新片段身份 + 每个音符新身份，
//!   一次 `commit_ops`（`AddClip` + `AddClipPlacement`）⇒ **一步撤销**
//! - 剪切：复制 + `RemoveClipPlacement`，**一次**撤销同时回滚两者
//! - 快捷键 `Cmd/Ctrl+C/V/X`（文本焦点由第 2 步整体放行，不劫持系统剪贴板）
//! - 菜单「编辑」三项目 → 同一组函数（键盘与菜单不分叉）
//!
//! ⚠ 纯 `include_str!` 判据（本机编不了 Slint）；行为由 CI 的 yeban-app 腿真跑。

const HOST: &str = include_str!("../src/host.rs");
const INPUT: &str = include_str!("../src/input.rs");
const APP: &str = include_str!("../ui/app.slint");

#[test]
fn clipboard_core_functions_exist() {
    for f in [
        "pub fn clipboard_copy_selected(",
        "pub fn clipboard_paste(",
        "pub fn clipboard_cut(",
    ] {
        assert!(HOST.contains(f), "缺少 {f}");
    }
    assert!(
        HOST.contains("thread_local!") && HOST.contains("CLIP_CLIPBOARD"),
        "必须有进程内剪贴板状态"
    );
    // 粘贴必须是「新片段身份 + 每个音符新身份」+ 一次 commit（一步撤销）
    assert!(
        HOST.contains("copy.id = yeban_model::EntityId::new();"),
        "粘贴必须给每个音符新身份（复用会撞 MODEL-AST 唯一性）"
    );
}

#[test]
fn clipboard_keys_and_menu_are_wired() {
    for (key, action) in [
        ("'c'", "CopyClipboard"),
        ("'v'", "PasteClipboard"),
        ("'x'", "CutClipboard"),
    ] {
        assert!(
            INPUT.contains(&format!(
                "(Key::Character({key}), false, false) => Resolution::Action(Action::{action})"
            )),
            "Cmd/Ctrl+{key} 必须绑定 Action::{action}"
        );
        assert!(
            HOST.contains(&format!("Action::{action} =>")),
            "apply_action 必须有 Action::{action} 臂"
        );
    }
    for cmd in ["edit-copy", "edit-paste", "edit-cut"] {
        assert!(
            HOST.contains(&format!("\"{cmd}\" =>")),
            "命令臂必须有 {cmd}"
        );
    }
    for label in [
        "复制片段 (Cmd/Ctrl+C)",
        "粘贴片段 (Cmd/Ctrl+V)",
        "剪切片段 (Cmd/Ctrl+X)",
    ] {
        assert!(APP.contains(label), "编辑菜单缺少「{label}」");
    }
}

#[test]
fn edit_menu_switches_note_and_clip_context() {
    // T-FIX-972：有音符选区时三条菜单必须给出音符级文案；无选区时保留片段级文案。
    for label in [
        "复制音符 (Cmd/Ctrl+C)",
        "粘贴音符 (Cmd/Ctrl+V)",
        "剪切音符 (Cmd/Ctrl+X)",
    ] {
        assert!(APP.contains(label), "编辑菜单缺少音符级「{label}」");
    }
    assert!(
        APP.contains("root.selected-note-count > 0"),
        "复制/剪切文案必须按音符选区切换"
    );
    assert!(
        APP.contains("root.clipboard-has-notes") && APP.contains("root.clipboard-has-clip"),
        "粘贴文案/可用态必须读取宿主同步的剪贴板种类"
    );
    assert!(
        APP.contains("enabled: root.clipboard-has-clip || root.clipboard-has-notes"),
        "粘贴项在没有剪贴板内容时必须禁用"
    );
}

#[test]
fn menu_and_keys_share_context_dispatch() {
    // T-FIX-972：菜单臂不能再直接调片段级函数，必须和 Ctrl+C/V/X 走同一派发。
    for helper in [
        "clipboard_copy_from_context(",
        "clipboard_paste_from_context(",
        "clipboard_cut_from_context(",
    ] {
        assert!(
            HOST.contains(&format!("pub fn {helper}")),
            "缺少派发函数 {helper}"
        );
    }
    for (cmd, helper) in [
        ("edit-copy", "clipboard_copy_from_context("),
        ("edit-paste", "clipboard_paste_from_context("),
        ("edit-cut", "clipboard_cut_from_context("),
    ] {
        let pos = HOST
            .find(&format!("\"{cmd}\" => {{"))
            .unwrap_or_else(|| panic!("菜单命令臂缺少 {cmd}"));
        // 按字符切窗口：源码含多字节中文，按字节切会落在字符中间而 panic。
        let arm: String = HOST[pos..].chars().take(500).collect();
        assert!(arm.contains(helper), "菜单命令 {cmd} 未走 {helper}");
    }
}
