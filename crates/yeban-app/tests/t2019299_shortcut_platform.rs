// declaration-guard: 静态核对 ui/**/*.slint 与词表里修饰键占位接线，不冒充行为判据
//! T-FIX-2019299 F1：界面快捷键修饰键的**平台折叠只有一个机制**。
//!
//! 判据钉三件事：
//! 1. `ui/**/*.slint` 里不再有硬编码 `Cmd/Ctrl`（一律 `{0}` 占位）；
//! 2. 每个占位行同时带上 `ShortcutText.modifier` 位置实参，不留半截；
//! 3. 8 份词表的 msgid/msgstr 同步折成占位，且 `tokens.slint` 的全局由宿主按
//!    `cli::shortcut_modifier()` 注入 —— 折叠口径只有这一处。
//!
//! `cli.rs` 里保留 `Cmd/Ctrl+` 是**规范写法数据**（策略表/速查在打印时折叠），
//! 不是硬编码显示串，故不在本判据的禁列里。
//!
//! Slint 1.18 的 `@tr` 只支持位置占位 `{0}`，不支持命名占位，故这里按 `{0}` 断言。

use std::fs;
use std::path::{Path, PathBuf};

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, ext, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
}

#[test]
fn ui_labels_never_hardcode_the_modifier() {
    let mut files = Vec::new();
    walk(&manifest().join("ui"), "slint", &mut files);
    assert!(
        files.len() > 20,
        "ui 目录扫到的 slint 文件太少：{}",
        files.len()
    );
    let mut offenders = Vec::new();
    for path in &files {
        let src = fs::read_to_string(path).unwrap_or_default();
        if src.contains("Cmd/Ctrl") {
            offenders.push(path.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "界面标签不得硬编码 Cmd/Ctrl，应走 ShortcutText.modifier：{offenders:?}"
    );
}

#[test]
fn every_placeholder_gets_the_shared_modifier() {
    let mut files = Vec::new();
    walk(&manifest().join("ui"), "slint", &mut files);
    let mut placeholders = 0usize;
    let mut args = 0usize;
    let mut unpaired = Vec::new();
    for path in &files {
        let src = fs::read_to_string(path).unwrap_or_default();
        for line in src.lines() {
            // 译文文案：`@tr("… {0} …")`（非 `{0}%` 百分比占位）必须同时传修饰键位置实参。
            let tr_placeholder =
                line.contains("@tr(\"") && line.contains("{0}") && !line.contains("{0}%");
            let has_arg = line.contains("ShortcutText.modifier");
            placeholders += usize::from(tr_placeholder);
            args += usize::from(has_arg);
            if tr_placeholder && !has_arg {
                unpaired.push(format!("{}: {}", path.display(), line.trim()));
            }
        }
    }
    assert!(
        placeholders > 40,
        "带占位的界面文案太少（{placeholders}），判据可能已失效"
    );
    assert!(
        unpaired.is_empty(),
        "带 {{0}} 占位的文案必须传 ShortcutText.modifier，缺实参的行如下 {unpaired:?}"
    );
    assert!(
        args > placeholders,
        "命令面板的快捷键数据串也应走同一个修饰键（{args} 处取用 / {placeholders} 处占位）"
    );
}

#[test]
fn no_second_platform_switch_in_the_ui() {
    let mut files = Vec::new();
    walk(&manifest().join("ui"), "slint", &mut files);
    let mut offenders = Vec::new();
    for path in &files {
        let src = fs::read_to_string(path).unwrap_or_default();
        for line in src.lines() {
            if line.contains("is-macos") || line.contains("\"Cmd+") || line.contains("\"Ctrl+") {
                offenders.push(format!("{}: {}", path.display(), line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "界面里平台判断只允许 ShortcutText.modifier 一处：{offenders:?}"
    );
}

#[test]
fn translations_speak_the_same_placeholder() {
    let mut files = Vec::new();
    walk(&manifest().join("translations"), "po", &mut files);
    assert_eq!(files.len(), 8, "词表应为 8 份：{}", files.len());
    let mut offenders = Vec::new();
    let mut thin = Vec::new();
    for path in &files {
        let src = fs::read_to_string(path).unwrap_or_default();
        for (idx, line) in src.lines().enumerate() {
            if line.contains("Cmd/Ctrl") {
                offenders.push(format!("{}:{}: {line}", path.display(), idx + 1));
            }
        }
        let placeholders = src.lines().filter(|l| l.contains("{0}")).count();
        if placeholders < 70 {
            thin.push(format!("{} 只有 {placeholders} 行带占位", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "词表 msgid/msgstr 必须与界面占位同形：{offenders:?}"
    );
    assert!(thin.is_empty(), "词表占位行数明显偏少：{thin:?}");
}

#[test]
fn the_modifier_has_exactly_one_source() {
    let tokens = fs::read_to_string(manifest().join("ui/tokens.slint")).unwrap_or_default();
    assert!(
        tokens.contains("export global ShortcutText"),
        "修饰键全局应定义在 tokens.slint（所有界面文件都已导入它）"
    );
    let exports = fs::read_to_string(manifest().join("ui/app.slint")).unwrap_or_default();
    assert!(
        exports.contains("ShortcutText,"),
        "app.slint 必须把 ShortcutText 再导出，否则 slint::include_modules! 不生成 Rust 类型"
    );
    let host = fs::read_to_string(manifest().join("src/host/roll_editing.rs")).unwrap_or_default();
    assert!(
        host.contains("set_modifier(crate::cli::shortcut_modifier()")
            && host.contains("ShortcutText<'_>"),
        "宿主必须在 apply_platform_labels 里按 cli::shortcut_modifier() 注入，不得另写一份平台判断"
    );
    assert_eq!(
        host.matches("ShortcutText<'_>").count(),
        1,
        "注入点只允许一处"
    );
}
