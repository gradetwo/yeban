//! T-FIX-2019584 (2019545 F2/F7/F9): new-user default view declutter.
//!
//! Pins the phased defaults landed in this task: the left rail opens on
//! the browser tab (not the SFZ load report), the status-bar chord readout
//! is translated, the shortcut tip stays short, developer toggles live in
//! the diagnostics menu, and inactive dock tabs give hover feedback.
//! Saved layouts are untouched: settings parsing still overrides the
//! default when a tab was persisted.

use std::fs;
use std::path::PathBuf;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    fs::read_to_string(manifest().join(rel)).unwrap_or_else(|_| panic!("{rel} must be readable"))
}

#[test]
fn left_rail_defaults_to_browser_tab() {
    assert!(
        read("src/settings.rs").contains("left_panel_tab: \"browser\".to_owned()"),
        "WindowLayout default must open the browser tab for new users"
    );
    assert!(
        read("ui/app.slint").contains("left-panel-tab: \"browser\""),
        "MainWindow left-panel-tab default must match the settings default"
    );
    assert!(
        read("ui/left_panel.slint").contains("active-tab: \"browser\""),
        "left panel component default must match"
    );
}

#[test]
fn status_bar_chord_and_shortcut_tip_are_decluttered() {
    let status = read("ui/status_bar.slint");
    assert!(
        status.contains("chord: @tr(\"无\")"),
        "chord readout must not render the untranslated (none)"
    );
    assert!(
        status.contains("空格 播放/暂停 · 1–5 工具 · 快捷键速查见帮助菜单"),
        "shortcut tip must stay the short form; the full list lives in Help"
    );
}

#[test]
fn developer_toggles_live_in_diagnostics_menu() {
    let app = read("ui/app.slint");
    let diagnostics = app.find("title: @tr(\"诊断\")").expect("diagnostics menu");
    let debug = app.find("@tr(\"调试输出\")").expect("debug output item");
    let proxy = app.find("@tr(\"GitHub 代理加速\")").expect("proxy item");
    let settings = app.find("title: @tr(\"设置\")").expect("settings menu");
    assert!(
        diagnostics < debug && debug < settings && diagnostics < proxy && proxy < settings,
        "developer toggles must sit in the diagnostics menu, not settings"
    );
}

#[test]
fn inactive_dock_tabs_give_hover_feedback() {
    let dock = read("ui/lower_dock.slint");
    assert_eq!(
        dock.matches("has-hover ? Tokens.bg-raised : transparent")
            .count(),
        5,
        "all five dock tabs must highlight on hover, not only when active"
    );
}
