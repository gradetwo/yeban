//! T-FIX-2003577：GUI/TUI 快捷键对齐第一批的**整合键级判据**。
//!
//! 任务点名第一批 = 走带、保存、撤销、重做、缩放。开工核前提发现：前四组与
//! 水平/垂直缩放在活尖端 `6394c21` 已由 T-FIX-800/801/805/1470/1491/1492
//! 接通且各有判据（见 tui_v1 / tui_key_criteria / tui_key_alignment）。本套
//! 不重复它们，只钉两件本单真正落地的事：
//!
//! 1. GUI 的 `Z`/`Shift+Z`（选区撑满/全曲总览）此前落到"响亮未接"，本单把
//!    它们接成 TUI 形态适配（bar_cols 两端），此处逐键实测到落点；
//! 2. GUI/TUI 键位对照表的"已接"承诺与冲突键位（K1–K8）裁决仍在源码与
//!    README 里，防止文档与实现漂移。
//!
//! 语言前提：TUI 日志为源码中文硬编码（无 gettext/LANG 开关）；本套只断言
//! 语义片段，不钉完整句，降低文案微调的脆弱性。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_app::cli::shortcut_rows;
use yeban_app::input::Action;
use yeban_tui::app::App;

fn plain(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)
}

fn app() -> App {
    App::with_demo().expect("demo app")
}

/// GUI `Z` = 选区撑满视口：TUI 无选区概念，形态适配为把每屏列宽拉到放大端（8）。
#[test]
fn z_key_zooms_to_fine_end_as_form_adaptation() {
    let mut app = app();
    assert_eq!(app.bar_cols, 4, "演示工程默认列宽 4");
    app.handle_key(plain('Z'));
    assert_eq!(
        app.bar_cols, 8,
        "Z 应把列宽拉到放大端 8（选区撑满的形态适配）"
    );
    assert!(
        app.log.iter().any(|l| l.contains("选区撑满")),
        "必须响亮说明这是形态适配：{:?}",
        app.log.last()
    );
    // 带 Vi 计数前缀时仍落同一动作，不静默吞键。
    app.bar_cols = 4;
    app.handle_key(plain('1'));
    app.handle_key(plain('Z'));
    assert_eq!(app.bar_cols, 8, "1Z 仍应落到选区撑满");
}

/// GUI `Shift+Z` = 全曲总览：形态适配为把每屏列宽拉到缩小端（2）。
#[test]
fn shift_z_key_zooms_to_wide_end_as_form_adaptation() {
    let mut app = app();
    app.handle_key(KeyEvent::new(KeyCode::Char('Z'), KeyModifiers::SHIFT));
    assert_eq!(
        app.bar_cols, 2,
        "Shift+Z 应把列宽拉到缩小端 2（全曲总览的形态适配）"
    );
    assert!(
        app.log.iter().any(|l| l.contains("全曲总览")),
        "必须响亮说明这是形态适配：{:?}",
        app.log.last()
    );
}

/// 缩放两档仍可在 2..=8 内逐档微调，且新落点不破坏既有 `+`/`-`。
#[test]
fn zoom_fit_actions_keep_bar_cols_within_bounds() {
    let mut app = app();
    app.handle_key(KeyEvent::new(KeyCode::Char('Z'), KeyModifiers::SHIFT));
    for _ in 0..10 {
        app.handle_key(plain('-'));
    }
    assert_eq!(app.bar_cols, 2, "缩小不得越下界 2");
    app.handle_key(plain('Z'));
    for _ in 0..10 {
        app.handle_key(plain('+'));
    }
    assert_eq!(app.bar_cols, 8, "放大不得越上界 8");
}

/// GUI 侧 `Z`/`Shift+Z` 必须在 SHORTCUTS 里标为已实现，TUI 才"以 GUI 为起点对齐"。
#[test]
fn gui_shortcut_table_marks_zoom_fit_actions_implemented() {
    let rows = shortcut_rows();
    for action in [Action::ZoomToSelection, Action::ZoomToFit] {
        let row = rows
            .iter()
            .find(|row| row.action == action)
            .unwrap_or_else(|| panic!("SHORTCUTS 缺 {action:?}"));
        assert!(
            row.implemented,
            "GUI {action:?} 在 SHORTCUTS 里必须标已实现"
        );
    }
}

/// 键位对照表承诺：第一批五组键在 README 里逐条列明，且状态为已接/形态适配，
/// ⛔ 不允许文档把这批键写成"无键/未接"。
#[test]
fn readme_alignment_table_covers_all_batch1_groups() {
    let readme = include_str!("../README.md");
    for (key, expectation) in [
        ("| 播放/暂停 | `Space`", "已接"),
        ("| 保存工程 | `Ctrl+S`", "已接"),
        ("| 撤销 / 重做 | `Ctrl+Z`", "已接"),
        ("| 时间轴缩放 | `Ctrl+=`", "已接"),
        ("| 选区撑满 / 全曲总览 | `Z`", "已接"),
    ] {
        let line = readme
            .lines()
            .find(|line| line.starts_with(key))
            .unwrap_or_else(|| panic!("README 键位表缺：{key}"));
        assert!(line.contains(expectation), "README 行状态不对：{line}");
    }
}

/// 冲突键位裁决（keymap.rs 的 K1–K8）必须随实现留存：本单不扩大范围抢这些键。
#[test]
fn conflict_key_rulings_remain_documented() {
    let keymap = include_str!("../src/keymap.rs");
    for ruling in ["K1", "K2", "K3", "K4", "K5", "K6", "K7", "K8"] {
        assert!(
            keymap.contains(ruling),
            "keymap.rs 必须保留冲突裁决 {ruling}"
        );
    }
    // 本单新接的 Z/Shift+Z 不能与 Vi 导航冲突：裸 z 不在 Vi 动作白名单里
    // （由上面 z_key/shift_z 判据实测落点保证），这里只钉文档同步。
    assert!(
        keymap.contains("选区撑满 / 全曲总览"),
        "keymap.rs 摘要表必须同步 Z/Shift+Z 的落点"
    );
}
