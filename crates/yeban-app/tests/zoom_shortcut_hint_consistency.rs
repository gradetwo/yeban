//! T-FIX-983：缩放快捷键三处（Help / 胶囊 / 状态栏）**同一份字符串来源**的一致性判据。
//!
//! 唯一事实源住在零 Slint 依赖的 `cli.rs`：`ZOOM_IN_KEYS` / `ZOOM_OUT_KEYS` /
//! `ZOOM_FIT_KEYS`。裸 `=` / `-` 与 `Cmd/Ctrl+` 组合都在 `input.rs` 里解析为
//! `ZoomIn` / `ZoomOut`，故两档必须同时写出；`Shift+Z` = `ZoomToFit`。
//!
//! 红对照：把 `status_bar.slint` 的 tip 中的 `ZOOM_IN_KEYS` 换成旧的只写
//! `Cmd/Ctrl+=` 形态 ⇒ 判据 ③ 红（实测见回执）。

use yeban_app::cli::{ZOOM_FIT_KEYS, ZOOM_IN_KEYS, ZOOM_OUT_KEYS, shortcut_rows};
use yeban_app::input::{Action, InputContext, LogicalKey, Modifiers};

const ARRANGEMENT: &str = include_str!("../ui/arrangement.slint");
const STATUS_BAR: &str = include_str!("../ui/status_bar.slint");
const ELEMENTS: &str = include_str!("../src/elements.rs");

#[test]
fn help_rows_use_the_shared_zoom_key_spellings() {
    let rows = shortcut_rows();
    for (action, keys) in [
        (Action::ZoomIn, ZOOM_IN_KEYS),
        (Action::ZoomOut, ZOOM_OUT_KEYS),
        (Action::ZoomToFit, ZOOM_FIT_KEYS),
    ] {
        let row = rows
            .iter()
            .find(|r| r.action == action)
            .unwrap_or_else(|| panic!("Help 快捷键表缺少 {action:?}"));
        assert!(
            row.label.contains(keys),
            "Help「{}」未逐字包含共享键位写法 {keys:?}",
            row.label
        );
    }
}

#[test]
fn capsule_labels_use_the_shared_zoom_key_spellings_and_match_registry() {
    for (zh, keys) in [("横向放大", ZOOM_IN_KEYS), ("横向缩小", ZOOM_OUT_KEYS)] {
        let needle = format!("@tr(\"{zh}（{keys} 或 Shift+Alt+滚轮）\")");
        assert!(
            ARRANGEMENT.contains(&needle),
            "胶囊标签未逐字复用共享键位写法：{needle}"
        );
        assert!(
            ELEMENTS.contains(&format!("\"{zh}（{keys} 或 Shift+Alt+滚轮）\"")),
            "语义注册表里的胶囊标签与 .slint 不一致：{zh}"
        );
    }
}

#[test]
fn status_bar_tip_shows_zoom_and_fit_with_the_shared_spellings() {
    let tip = STATUS_BAR
        .split("in property <string> tip: @tr(\"")
        .nth(1)
        .and_then(|s| s.split("\")").next())
        .expect("状态栏必须有 tip 字面量");
    log_line(&format!("tip = {tip}"));
    assert!(tip.contains("缩放"), "状态栏 tip 缺 Zoom 提示");
    assert!(tip.contains("Fit"), "状态栏 tip 缺 Fit 提示");
    for keys in [ZOOM_IN_KEYS, ZOOM_OUT_KEYS, ZOOM_FIT_KEYS] {
        assert!(
            tip.contains(keys),
            "状态栏 tip 未逐字包含共享键位写法 {keys:?}：{tip}"
        );
    }
}

/// 行为锚：共享写法里承诺的裸键与 `Cmd/Ctrl+` 组合都真的解析成对应动作。
#[test]
fn the_shared_spellings_match_the_actual_key_resolution() {
    let canvas = InputContext::new();
    for (key, modifier, expected) in [
        (
            LogicalKey::Character('='),
            Modifiers::none(),
            Action::ZoomIn,
        ),
        (
            LogicalKey::Character('='),
            Modifiers::meta(),
            Action::ZoomIn,
        ),
        (
            LogicalKey::Character('-'),
            Modifiers::none(),
            Action::ZoomOut,
        ),
        (
            LogicalKey::Character('-'),
            Modifiers::meta(),
            Action::ZoomOut,
        ),
        (
            LogicalKey::Character('z'),
            Modifiers::shift(),
            Action::ZoomToFit,
        ),
    ] {
        assert_eq!(
            canvas.resolve_logical(key, modifier),
            yeban_app::input::Resolution::Action(expected),
            "键位写法与解析不一致：{key:?} {modifier:?}"
        );
    }
}

fn log_line(line: &str) {
    eprintln!("[t983] {line}");
}
