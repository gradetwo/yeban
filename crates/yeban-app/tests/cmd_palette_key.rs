//! T-FIX-1164 / T-FIX-2002032 B 层：`Cmd/Ctrl+K` 在真实装配的窗口上打开命令面板。
//!
//! 补的是哪一格
//! ------------
//! `transport_bar.slint` 的工具栏按钮印了 `Ctrl+K`，`host` 里 `on_open_cmd_palette`
//! 回调也早就接好（写 `show-cmd-palette`，由 `CommandPaletteModal` 消费）——
//! 唯独键盘解析表没有 `OpenCommandPalette`，所以按键"没反应"（ISS-MWUYCB68-2CA3E1 第 1 项）。
//!
//! 两层
//! ----
//! | 层 | 位置 | 证的事 |
//! | :-- | :--- | :----- |
//! | A 纯解析 | `src/input.rs` 的 `ctrl_k_opens_the_command_palette_and_does_not_disturb_its_neighbours` | 键被认成这个动作；未点名修饰放行 |
//! | B 活窗口（本文件） | 装生产同一个 `host::wire_keys` 的真窗口 + `show-cmd-palette` 读数 | 认出来之后真有人接：面板确实打开 |
//!
//! 判据
//! ----
//! ① 起点面板关着；
//! ② 未点名变体（裸 `k` / `Shift+K` / `Alt+K`）⇒ 不消费、面板保持关闭；
//! ③ `Cmd/Ctrl+K` ⇒ 消费、`show-cmd-palette` 置位；
//! ④ 源码层：宿主臂调用的是**唯一**那一条界面回调，不另造第二份面板状态。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::{ChordKey, KeyChord, KeyChordModifiers, Permission};

const HOST: &str = include_str!("../src/host.rs");
const INPUT: &str = include_str!("../src/input.rs");
const APP: &str = include_str!("../ui/app.slint");

fn build() -> live::LiveUi {
    let project = yeban_model::samples::filled_project();
    // `on_open_cmd_palette` 注册在 `wire_aether_actions` 里，而 live surface 只在
    // `undo: Some(...)` 时才接那一条（与生产 main.rs 同款）⇒ 必须给端口，
    // 否则回调没注册、invoke 是空操作，键被消费却没开面板。
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<cmd-palette-key>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("打开撤销会话"),
    ));
    build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(port),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面")
}

fn chord(key: char, mods: KeyChordModifiers) -> KeyChord {
    KeyChord::new(ChordKey::Character(key), mods)
}

#[test]
fn cmd_ctrl_k_opens_the_command_palette_and_neighbours_stay_put() {
    let mut live = build();
    let ui = live.ui().clone_strong();
    assert!(!ui.get_show_cmd_palette(), "① 起点：命令面板必须关着");

    // ② 未点名变体一律不消费，面板保持关闭。
    for mods in [
        KeyChordModifiers::default(),
        KeyChordModifiers {
            shift: true,
            ..KeyChordModifiers::default()
        },
        KeyChordModifiers {
            alt: true,
            ..KeyChordModifiers::default()
        },
    ] {
        let consumed = live
            .dispatch_key_chord(&chord('k', mods))
            .expect("注入 k 变体");
        assert!(!consumed, "② 未点名的 k 变体必须不消费: {mods:?}");
        assert!(
            !ui.get_show_cmd_palette(),
            "② 未点名的 k 变体不得打开面板: {mods:?}"
        );
    }

    // ③ Cmd/Ctrl+K ⇒ 消费 + 面板打开。
    let consumed = live
        .dispatch_key_chord(&chord(
            'k',
            KeyChordModifiers {
                ctrl: true,
                ..KeyChordModifiers::default()
            },
        ))
        .expect("注入 Cmd/Ctrl+K");
    assert!(consumed, "③ Cmd/Ctrl+K 必须消费");
    assert!(ui.get_show_cmd_palette(), "③ Cmd/Ctrl+K 必须打开命令面板");
}

/// ④ 源码层：解析表、宿主臂、界面回调三处接线齐全；且宿主臂调用的是
/// `invoke_open_cmd_palette()`（回调唯一实现在 `wire_view_callbacks`），
/// ⛔ 不直接 set 第二份状态。
#[test]
fn source_wiring_has_one_palette_entry_point() {
    for needle in [
        "OpenCommandPalette,",
        "(Key::Character('k'), false, false) => {\n                    Resolution::Action(Action::OpenCommandPalette)\n                }",
    ] {
        assert!(INPUT.contains(needle), "input.rs 缺少 {needle:?}");
    }
    assert!(
        HOST.contains("Action::OpenCommandPalette => {\n            ui.invoke_open_cmd_palette();"),
        "host.rs 缺少调用界面回调的 OpenCommandPalette 臂"
    );
    assert!(
        HOST.contains("ui.on_open_cmd_palette(") && APP.contains("show-cmd-palette = true"),
        "面板状态的唯一实现（on_open_cmd_palette → show-cmd-palette）必须仍在"
    );
}
