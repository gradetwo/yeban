//! T-FIX-2013907（WIN-20261206-002 观察 A/B）：走带栏 Listening 开关必须与顶部常驻条
//! **同一个状态源、同一条 probe 打开路径**；两条入口交替点不得出现开/关抖动。
//!
//! 修前（构建 75e9f025）：走带栏回调只翻引擎 + `sync_input_monitor_view` 镜面，从不碰
//! `INPUT_MONITOR_RUNTIME`（probe 的 owner）。观察 A：能亮灯、引擎也翻，但 probe 从未
//! 打开（干净态电平恒 "—"、有顶部残留时显示 stale "-∞ dBFS"）。观察 B：先用顶部开关
//! 再点走带栏开关时，运行态与引擎各按自己的旧值回写同一批 UI 属性，开关来回抖。
//!
//! 本判据只断言**真实状态**（运行态读口 + probe 打开计数 + 界面属性三者一致），
//! ⛔ 不做源码字符串断言（源码形状由 `input_monitor_entry.rs` 的静态判据负责）。

use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::engine_host::EngineHost;
use yeban_app::host::{
    input_monitor_probe_open_count, input_monitor_runtime_enabled, wire_input_monitor,
};
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;

fn window_and_port(name: &str) -> (MainWindow, Rc<UndoPort>) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(name, "yeban-app", project.clone(), NOW_MS).expect("打开会话"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            engine_quanta: 0,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    (live.ui().clone_strong(), port)
}

/// 观察 A：走带栏入口必须翻**同一份**运行态并真的走 probe 打开路径。
#[test]
fn transport_entry_flips_the_runtime_and_opens_the_probe() {
    let (ui, port) = window_and_port("input-monitor-single-writer-transport");
    let engine = Rc::new(std::cell::RefCell::new(EngineHost::new()));
    wire_input_monitor(&ui, &port, Some(Rc::clone(&engine)));

    assert_eq!(
        input_monitor_runtime_enabled(),
        Some(false),
        "接线后运行态必须是关的"
    );
    let opens_before = input_monitor_probe_open_count();

    // 走带栏入口：按钮 / 菜单项 / MCP 命令最终都落到同一个 toggle-input-monitor。
    ui.invoke_toggle_input_monitor();

    assert!(ui.get_input_monitor_enabled(), "走带栏开监听后开关必须亮");
    assert_eq!(
        input_monitor_runtime_enabled(),
        Some(true),
        "走带栏入口必须翻同一份运行态（probe 的 owner），⛔ 不是只亮灯"
    );
    assert_eq!(
        input_monitor_probe_open_count(),
        opens_before + 1,
        "走带栏入口必须真的走 probe 打开路径（观察 A 的根因）"
    );
    // 修前这里是引擎镜面的 "待武装"（enabled 从引擎抄来但 probe 没开）。
    assert_ne!(
        ui.get_input_monitor_status().as_str(),
        "待武装",
        "状态必须来自运行态视图，⛔ 不是引擎镜面的旧文本"
    );

    // 再点一次：关监听、拆 probe、界面回 "—"，且不再重开 probe。
    ui.invoke_toggle_input_monitor();
    assert!(!ui.get_input_monitor_enabled(), "再点必须关掉");
    assert_eq!(input_monitor_runtime_enabled(), Some(false));
    assert_eq!(
        input_monitor_probe_open_count(),
        opens_before + 1,
        "关监听⛔ 不重开 probe"
    );
    assert_eq!(ui.get_input_monitor_level_text().as_str(), "—");
}

/// 观察 B：两条入口交替点，界面开关与运行态**每一步都相等**（无第二个写者）。
#[test]
fn alternating_entries_never_diverge_or_jitter() {
    let (ui, port) = window_and_port("input-monitor-single-writer-alternate");
    let engine = Rc::new(std::cell::RefCell::new(EngineHost::new()));
    wire_input_monitor(&ui, &port, Some(Rc::clone(&engine)));

    let mut expected = false;
    for step in 0..6 {
        if step % 2 == 0 {
            // 顶部常驻条入口。
            ui.invoke_input_monitor_toggle();
        } else {
            // 走带栏入口。
            ui.invoke_toggle_input_monitor();
        }
        expected = !expected;
        assert_eq!(
            ui.get_input_monitor_enabled(),
            expected,
            "第 {step} 步：开关必须恰好翻一次（⛔ 不能被另一写者回写成旧值）"
        );
        assert_eq!(
            input_monitor_runtime_enabled(),
            Some(expected),
            "第 {step} 步：运行态必须与界面同步"
        );
        assert_eq!(
            ui.get_input_monitor_enabled(),
            input_monitor_runtime_enabled().expect("运行态已接线"),
            "第 {step} 步：界面与运行态不得分叉"
        );
    }
}
