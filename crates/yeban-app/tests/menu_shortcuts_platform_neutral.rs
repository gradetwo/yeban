//! 菜单 / 课程快捷键文案的跨平台口径判据（Issue `ISS-MX3D09KO-D138B5`）。
//!
//! 背景：菜单曾写死 `Ctrl+S` 等非 macOS 写法和 `⇧⌘B` 这种 macOS 专有写法。
//! 菜单是 `@tr(...)` 静态字符串，Slint 侧没有平台分支；仓内既定的跨平台
//! 规范写法是 `Cmd/Ctrl+`（`input.rs` / 帮助速查表 / 手册 §快捷键 同源）。
//!
//! 本判据只读源码文本：菜单里不允许再出现「只对某个平台成立」的快捷键，
//! 课程正文也必须使用同一规范写法。平台折叠（`Cmd+` / `Ctrl+`）留给
//! `--print-shortcuts` 与帮助速查表的渲染层，菜单不另造一套平台映射。

const APP: &str = include_str!("../ui/app.slint");
const LESSONS: &str = include_str!("../src/lessons.rs");

/// 菜单必须出现这些规范写法，且一个都不能少。
#[test]
fn menu_uses_cross_platform_shortcut_spelling() {
    for expected in [
        "保存工程 (Cmd/Ctrl+S)",
        "另存为 (Cmd/Ctrl+Shift+S)",
        "撤销上一步 (Cmd/Ctrl+Z)",
        "重做 (Cmd/Ctrl+Shift+Z)",
        "复制音符 (Cmd/Ctrl+C)",
        "复制片段 (Cmd/Ctrl+C)",
        "粘贴音符 (Cmd/Ctrl+V)",
        "粘贴片段 (Cmd/Ctrl+V)",
        "剪切音符 (Cmd/Ctrl+X)",
        "剪切片段 (Cmd/Ctrl+X)",
        "+ 新建 MIDI 合成器轨 (Cmd/Ctrl+Shift+N)",
        "节拍器开关 (Cmd/Ctrl+Alt+N)",
        "预备拍：关 (Cmd/Ctrl+Alt+D)",
        "预备拍：1 小节 (Cmd/Ctrl+Alt+D)",
        "预备拍：2 小节 (Cmd/Ctrl+Alt+D)",
        "打开浏览器 · 音色/采样/预设/效果 (Cmd/Ctrl+Shift+B)",
    ] {
        assert!(
            APP.contains(expected),
            "菜单缺少跨平台规范写法 `{expected}`（旧实现会写死单平台键位）"
        );
    }
}

/// 旧写法必须全部消失：非 macOS 菜单不能再出现 `Ctrl+`，macOS 也不能
/// 把 `⇧⌘B` 这种 Mac 专有符号塞进所有平台。
#[test]
fn menu_has_no_platform_specific_shortcut_literals() {
    for forbidden in [
        "(Ctrl+S)",
        "(Ctrl+Shift+S)",
        "(Ctrl+Z)",
        "(Ctrl+Shift+Z)",
        "(Ctrl+C)",
        "(Ctrl+V)",
        "(Ctrl+X)",
        "(Ctrl+N)",
        "(Ctrl+Shift+N)",
        "(Cmd+Shift+N)",
        "(Cmd+N)",
        "(Ctrl+Alt+N)",
        "(Ctrl+Alt+D)",
        "(⇧⌘B)",
    ] {
        assert!(
            !APP.contains(forbidden),
            "菜单仍写死单平台快捷键 `{forbidden}`；应改为 Cmd/Ctrl+ 规范写法"
        );
    }
}

/// 课程正文里的 `Ctrl+N` 同样不能写死平台。
#[test]
fn lessons_use_cross_platform_shortcut_spelling() {
    assert!(
        LESSONS.contains("（Cmd/Ctrl+Shift+N）"),
        "课程正文必须使用 `Cmd/Ctrl+Shift+N` 规范写法"
    );
    assert!(
        !LESSONS.contains("（Ctrl+Shift+N）") && !LESSONS.contains("（Ctrl+N）"),
        "课程正文不得写死单平台快捷键（macOS 上应为 Cmd）"
    );
}
