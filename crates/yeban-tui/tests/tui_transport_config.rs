//! T-FIX-1492：TUI 补齐循环 / 节拍器 / 预备拍三个 GUI 已有走带开关。
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ① | `:loop` on/off/toggle 改 TUI 开关镜像且 `:info` 第五行可读；非法参数响亮拒绝 |
//! | ② | `:metronome` 走 `Op::SetTransportConfig` 改工程文档、可撤销，另外两格逐字带上 |
//! | ③ | `:count-in` 支持显式 0/1/2 与 0→1→2→0 拨动，同样进工程文档 |
//! | ④ | GUI 三个快捷键（C / Cmd+Alt+N / Cmd+Alt+D）经共享 `InputContext` 到同一落点 |
//! | ⑤ | 源码守卫：命令动词与 dispatch 臂都在，⛔ 不落"未实现"兜底 |
//!
//! 语言前提：日志/`:info` 文案为中文，判据只在本机 zh-CN 默认词表下断言
//! （不依赖进程 locale；TUI 文案不经 `.po`，是源码字面）。
//! 不做项：不改引擎计时/节拍器发声算法，本判据不碰音频线程。

#![allow(unused)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_model::ids::PPQ;
use yeban_tui::app::App;

const APP: &str = include_str!("../src/app.rs");

fn info_text(app: &mut App) -> String {
    let before = app.log.len();
    app.execute_command("info");
    app.log[before..].join("\n")
}

fn last_log(app: &App) -> String {
    app.log.last().cloned().unwrap_or_default()
}

#[test]
fn loop_command_toggles_and_info_reports_it() {
    let mut app = App::with_demo().expect("演示工程");
    assert!(!app.project_info().loop_enabled, "开局循环应为关");

    app.execute_command("loop on");
    assert!(app.project_info().loop_enabled, "`:loop on` 必须开循环");
    assert!(
        info_text(&mut app).contains("循环 开"),
        "`:info` 必须显示循环当前值"
    );

    app.execute_command("loop"); // toggle
    assert!(!app.project_info().loop_enabled, "无参 `:loop` 必须拨动");
    app.execute_command("loop toggle");
    assert!(app.project_info().loop_enabled, "`:loop toggle` 必须拨动");
    app.execute_command("loop off");
    assert!(!app.project_info().loop_enabled, "`:loop off` 必须关");
    assert!(
        info_text(&mut app).contains("循环 关"),
        "`:info` 必须显示关"
    );

    let before = app.log.len();
    app.execute_command("loop maybe");
    assert!(
        app.log[before..].join("\n").contains("用法：:loop"),
        "非法参数必须响亮给用法"
    );
    assert!(!app.project_info().loop_enabled, "非法参数不许改状态");
}

#[test]
fn metronome_command_commits_transport_config_and_is_undoable() {
    let mut app = App::with_demo().expect("演示工程");
    let before = app.project.transport;
    assert!(!before.metronome_enabled, "演示工程节拍器默认关");

    app.execute_command("metronome on");
    assert!(
        app.project.transport.metronome_enabled,
        "节拍器必须写进工程文档"
    );
    assert_eq!(
        app.project.transport.count_in_bars, before.count_in_bars,
        "Op::SetTransportConfig 是整体替换：未点名的两格必须逐字带上"
    );
    assert!(
        info_text(&mut app).contains("节拍器 开"),
        "`:info` 必须显示节拍器当前值"
    );

    app.undo(1);
    assert!(
        !app.project.transport.metronome_enabled,
        "节拍器开关必须可撤销（同一 UndoPort）"
    );

    app.execute_command("metronome");
    assert!(app.project.transport.metronome_enabled, "无参必须拨动到开");
    app.execute_command("metronome off");
    assert!(
        !app.project.transport.metronome_enabled,
        "`:metronome off` 必须关"
    );
}

#[test]
fn count_in_command_cycles_and_accepts_explicit_values() {
    let mut app = App::with_demo().expect("演示工程");
    assert_eq!(
        app.project.transport.count_in_bars, 0,
        "演示工程预备拍默认 0"
    );

    app.execute_command("count-in");
    assert_eq!(app.project.transport.count_in_bars, 1, "0→1");
    app.execute_command("count-in toggle");
    assert_eq!(app.project.transport.count_in_bars, 2, "1→2");
    app.execute_command("count-in");
    assert_eq!(app.project.transport.count_in_bars, 0, "2→0");
    assert!(
        info_text(&mut app).contains("预备拍 0 小节"),
        "`:info` 必须显示档位"
    );

    app.execute_command("count-in 2");
    assert_eq!(
        app.project.transport.count_in_bars, 2,
        "`:count-in 2` 显式取值"
    );
    let before = app.log.len();
    app.execute_command("count-in 3");
    assert!(
        app.log[before..].join("\n").contains("用法：:count-in"),
        "越界取值必须响亮拒绝"
    );
    assert_eq!(app.project.transport.count_in_bars, 2, "拒绝不许改状态");
    assert_eq!(PPQ, 960, "时钟常量未被改动（判据前提）");
}

#[test]
fn gui_transport_keys_reach_the_same_three_actions() {
    let mut app = App::with_demo().expect("演示工程");
    // C → ToggleCycle（GUI cli.rs 的裸键解析）。
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert!(app.project_info().loop_enabled, "C 必须开循环");
    // Cmd/Ctrl+Alt+N → ToggleMetronome。
    app.handle_key(KeyEvent::new(
        KeyCode::Char('n'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ));
    assert!(
        app.project.transport.metronome_enabled,
        "Ctrl+Alt+N 必须开节拍器"
    );
    // Cmd/Ctrl+Alt+D → ToggleCountIn（0→1）。
    app.handle_key(KeyEvent::new(
        KeyCode::Char('d'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ));
    assert_eq!(
        app.project.transport.count_in_bars, 1,
        "Ctrl+Alt+D 必须把预备拍拨到 1"
    );
    assert!(
        !last_log(&app).contains("TUI 无") && !last_log(&app).contains("未实现"),
        "三个动作都不许落到泛化未接兜底：{}",
        last_log(&app)
    );
}

#[test]
fn source_wiring_has_no_stub_fallback_for_the_three_actions() {
    for verb in ["\"loop\" =>", "\"metronome\" =>", "\"count-in\" =>"] {
        assert!(APP.contains(verb), "命令动词 `{verb}` 必须在命令表里");
    }
    for action in [
        "Action::ToggleCycle =>",
        "Action::ToggleMetronome =>",
        "Action::ToggleCountIn =>",
    ] {
        assert!(APP.contains(action), "dispatch 臂 `{action}` 必须存在");
    }
    for method in ["fn set_loop(", "fn set_metronome(", "fn set_count_in("] {
        assert!(
            APP.contains(method),
            "落点 `{method}` 必须存在且被命令与 dispatch 共用"
        );
    }
}
