//! 钢琴卷帘快捷键：卷帘上下文里 Q 开量化、H 开人性化；卷帘外 H 仍是热点开关。
//!
//! 这些键走界面层 `key-handler`（`ui/app.slint`），不是 `input.rs` 的全局动作；
//! 因此判据在活窗口上派发真实 `KeyPressed`，并保留卷帘页签上下文。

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
            "<piano-roll-shortcuts>",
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

fn open_dock_tab(live: &mut live::LiveUi, tab: &str) {
    let ui = live.ui();
    ui.set_show_lower_dock(true);
    ui.invoke_apply_dock_tab(tab.into());
}

#[test]
fn q_and_h_open_quantize_and_humanize_inside_the_roll() {
    let mut live = assemble();
    open_dock_tab(&mut live, "pianoroll");
    assert!(
        live.ui().get_show_lower_dock(),
        "卷帘上下文前提：下部控制台必须显示"
    );
    assert_eq!(
        live.ui()
            .global::<yeban_app::ui::Theme<'_>>()
            .get_active_dock_tab(),
        "pianoroll",
        "卷帘上下文前提：当前页签必须是 pianoroll"
    );

    live.dispatch_key_press(KeyCode::Character('q'))
        .expect("Q 必须能被界面层接收");
    assert!(
        live.ui().get_humanize_open(),
        "卷帘上下文按 Q 必须打开量化对话框"
    );
    assert_eq!(
        live.ui().get_humanize_focus_section(),
        1,
        "Q 打开的是量化页（focus-section=1）"
    );
    live.ui().invoke_close_humanize();
    assert!(!live.ui().get_humanize_open(), "关闭后对话框必须收起");

    live.dispatch_key_press(KeyCode::Character('h'))
        .expect("H 必须能被界面层接收");
    assert!(
        live.ui().get_humanize_open(),
        "卷帘上下文按 H 必须打开人性化对话框"
    );
    assert_eq!(
        live.ui().get_humanize_focus_section(),
        0,
        "H 打开的是人性化页（focus-section=0）"
    );
    assert!(
        !live.ui().get_show_hotspots(),
        "卷帘内按 H 不得同时翻转架构热区透视"
    );
}

#[test]
fn h_outside_the_roll_still_toggles_hotspots() {
    let mut live = assemble();
    open_dock_tab(&mut live, "mixer");
    assert!(!live.ui().get_show_hotspots(), "初始热点提示是关的");

    live.dispatch_key_press(KeyCode::Character('h'))
        .expect("H 必须能被界面层接收");
    assert!(
        live.ui().get_show_hotspots(),
        "卷帘外按 H 必须仍然打开热点提示"
    );
    assert!(
        !live.ui().get_humanize_open(),
        "卷帘外按 H 不得误开人性化对话框"
    );

    live.dispatch_key_press(KeyCode::Character('h'))
        .expect("H 必须能被界面层接收");
    assert!(!live.ui().get_show_hotspots(), "再按 H 必须收起热点提示");

    live.dispatch_key_press(KeyCode::Character('q'))
        .expect("Q 必须能被界面层接收");
    assert!(
        !live.ui().get_humanize_open(),
        "卷帘外按 Q 不得误开量化对话框"
    );
}
