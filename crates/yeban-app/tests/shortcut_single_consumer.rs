//! T-FIX-2003218 / ISS-MX3HCMNY-1AFC34：界面层不得与宿主解析器重复消费同一键。
//!
//! 宿主 `trigger-shortcut` 的返回值（`shortcut_handled`）是唯一消费判据；界面层
//! 的 i / h / F3 / F4 / F7-F9 / Escape 只能作为宿主没有消费时的兜底，并且必须
//! 先过修饰位门。`Escape` 一次只收一层，不能在同一次按键里连关多个面板。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use std::rc::Rc;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::{KeyCode, Permission};

const NOW_MS: u64 = 1_760_000_000_000;

fn assemble() -> live::LiveUi {
    let project = yeban_model::samples::filled_project();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<shortcut-single-consumer>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("撤销会话必须能打开"),
    ));
    build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(undo),
            ..LiveWiringOptions::default()
        },
    )
    .expect("活窗口必须能装配")
}

/// 界面层的每个 UI-only 分支都必须在 `!shortcut_handled` 之后；带 Ctrl/Meta/Alt
/// 的组合必须有显式放行（reject）路径，不能被末尾裸 `accept` 吞掉。
#[test]
fn ui_branches_are_behind_the_host_consumption_gate() {
    let app = include_str!("../ui/app.slint");
    let guard = app
        .find("if (!shortcut_handled) {")
        .expect("界面层必须先看宿主的 shortcut_handled");
    let body = &app[guard..];

    for needle in [
        r#"if (event.text == "i" || event.text == "I") {"#,
        r#"if (event.text == "h" || event.text == "H") {"#,
        "if (event.text == Key.F3) {",
        "if (event.text == Key.F7) {",
        "if (event.text == Key.F8) {",
        "if (event.text == Key.F9) {",
        "if (event.text == Key.F4) {",
        "if (event.text == Key.Escape) {",
    ] {
        let at = body
            .find(needle)
            .unwrap_or_else(|| panic!("界面分支必须位于 !shortcut_handled 之后：{needle}"));
        assert!(at > 0, "命中的必须是守卫之后的正文：{needle}");
    }

    let modifier_gate = body
        .find("if (!event.modifiers.control && !event.modifiers.meta && !event.modifiers.alt) {")
        .expect("UI-only 裸键必须先过修饰位门");
    let f3 = body.find("if (event.text == Key.F3) {").expect("F3 臂");
    assert!(
        modifier_gate < f3,
        "F3 必须在无 Ctrl/Meta/Alt 的守卫内（Cmd/Ctrl+F3 不得切页签）"
    );

    let reject_block = body
        .find("return reject;")
        .expect("带修饰的 UI-only 键必须显式放行");
    let cmd_h = body[..reject_block]
        .rfind(r#"|| event.text == "h" || event.text == "H""#)
        .expect("放行名单必须点名 h");
    assert!(
        body[cmd_h..reject_block].contains("event.modifiers.control")
            || app[..guard].contains("event.modifiers.control"),
        "Cmd+H 的放行路径必须由修饰位门支撑"
    );
}

/// 时光机（宿主消费）与热区（界面兜底）同开时，第一次 Esc 只关时光机；
/// 第二次 Esc 宿主没有可收的层，界面才收热区。旧写法一次 Esc 会把两层一起关。
#[test]
fn one_escape_closes_only_one_layer() {
    let mut live = assemble();
    live.ui().invoke_toggle_undo_tree();
    assert!(live.ui().get_undo_tree_open(), "前提：时光机必须打开");
    live.ui().invoke_command_execute("toggle-hotspots".into());
    assert!(live.ui().get_show_hotspots(), "前提：热区必须打开");

    live.dispatch_key_press(KeyCode::Escape)
        .expect("Esc 必须能被界面层接收");
    assert!(
        !live.ui().get_undo_tree_open(),
        "第一次 Esc 由宿主 Action::Cancel 关闭时光机"
    );
    assert!(
        live.ui().get_show_hotspots(),
        "同一次 Esc 不得再关热区：宿主已消费时界面层必须收手"
    );

    live.dispatch_key_press(KeyCode::Escape)
        .expect("第二次 Esc 必须能被界面层接收");
    assert!(
        !live.ui().get_show_hotspots(),
        "第二次 Esc 宿主没有可收的层，界面层才收热区"
    );
}
