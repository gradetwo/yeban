//! 输入监听入口（T-FIX-2006051，源 T-FIX-2005542 Windows 实机重跑 FAIL）。
//!
//! 修前：引擎 `InputMonitorControls` 自 T-FIX-2005372 已就绪，但 GUI 无任何入口，
//! `set_input_monitor_enabled/armed/gain` 与 `input_monitor_status()` 在产品
//! 代码里零调用 —— 开关恒关、武装恒 false，用户无法开启输入监听。
//!
//! 本判据钉四点：
//! 1. `host::input_monitor_status_text` 的行为表（纯函数，四态中文）；
//! 2. 走带栏按钮存在且只调 `toggle-input-monitor` 回调（不另写 toggle 逻辑）；
//! 3. app.slint 把回调与属性原样转到 MainWindow，菜单项走同一个命令分派点；
//! 4. 宿主接线：命令分派 → `on_toggle_input_monitor` 翻转引擎开关；
//!    `write_track_arms` 聚合武装；100 ms live 轮询补一道状态镜面；
//!    语义注册表与走带重叠清单同步登记新按钮 id。
//!
//! 行为判据在 CI 跑（`yeban-app` 依赖 Slint/cpal，属 AGENTS.md §5 的
//! 重依赖；app test 目标的本地代码生成在本机 6GB 上 OOM，见回执 §6）。

const HOST: &str = include_str!("../src/host.rs");
const TRANSPORT_BAR: &str = include_str!("../ui/transport_bar.slint");
const APP: &str = include_str!("../ui/app.slint");
const ELEMENTS: &str = include_str!("../src/elements.rs");
const PANE_NO_OVERLAP: &str = include_str!("pane_no_overlap.rs");

use yeban_app::host::input_monitor_status_text;
use yeban_engine::input_monitor::InputMonitorStatus;

#[test]
fn status_text_covers_all_four_engine_states() {
    assert_eq!(
        input_monitor_status_text(InputMonitorStatus::Disabled),
        "未开启"
    );
    assert_eq!(
        input_monitor_status_text(InputMonitorStatus::Idle),
        "待武装"
    );
    assert_eq!(
        input_monitor_status_text(InputMonitorStatus::Active),
        "监听中"
    );
    assert_eq!(
        input_monitor_status_text(InputMonitorStatus::DeviceLost),
        "设备丢失"
    );
}

/// 取源码中从 `signature` 开始、到下一个顶层 `fn ` 之前的一段。
fn fn_body<'a>(src: &'a str, signature: &str) -> &'a str {
    let start = src.find(signature).expect("fn must exist");
    let rest = &src[start..];
    let end = rest[1..].find("\nfn ").map_or(rest.len(), |i| i + 1);
    &rest[..end]
}

#[test]
fn transport_bar_declares_the_monitor_button_and_nothing_else_toggles_it() {
    assert!(
        TRANSPORT_BAR.contains("callback toggle-input-monitor();"),
        "走带栏必须声明 toggle-input-monitor 回调"
    );
    assert!(
        TRANSPORT_BAR.contains("in-out property <bool> input-monitor-enabled: false;"),
        "走带栏必须声明 input-monitor-enabled 镜面属性"
    );
    assert!(
        TRANSPORT_BAR.contains("in property <string> input-monitor-status: \"\";"),
        "走带栏必须声明 input-monitor-status 文本属性"
    );
    assert!(
        TRANSPORT_BAR.contains("accessible-id: \"transport-input-monitor-button\";"),
        "监听按钮必须有稳定的 accessible-id"
    );
    let button = TRANSPORT_BAR
        .split("transport-input-monitor-button")
        .nth(1)
        .expect("button block must exist");
    assert!(
        button.contains("root.toggle-input-monitor();"),
        "监听按钮只能调 toggle-input-monitor 回调，⛔ 不另写 toggle 逻辑"
    );
    assert!(
        !button.contains("set_input_monitor_enabled"),
        "Slint 层⛔ 不直接碰引擎开关，只调回调"
    );
}

#[test]
fn main_window_forwards_the_callback_properties_and_menu_to_one_dispatch_point() {
    assert!(
        APP.contains("callback toggle-input-monitor();"),
        "MainWindow 必须声明 toggle-input-monitor 回调"
    );
    assert!(
        APP.contains("input-monitor-enabled: root.input-monitor-enabled;"),
        "TransportHeaderBar 必须转发 input-monitor-enabled"
    );
    assert!(
        APP.contains("input-monitor-status: root.input-monitor-status;"),
        "TransportHeaderBar 必须转发 input-monitor-status"
    );
    assert!(
        APP.contains(
            "toggle-input-monitor => { root.command-execute(\"transport-input-monitor\"); }"
        ),
        "走带栏按钮必须经 command-execute(\"transport-input-monitor\") 分派"
    );
    assert!(
        APP.contains("activated => { root.command-execute(\"transport-input-monitor\"); }"),
        "走带菜单项必须走同一个 transport-input-monitor 分派点"
    );
}

#[test]
fn host_dispatches_the_command_to_the_monitor_toggle() {
    assert!(
        HOST.contains("\"transport-input-monitor\" => ui.invoke_toggle_input_monitor(),"),
        "命令分派必须把 transport-input-monitor 交给 toggle-input-monitor 回调"
    );
    let body = fn_body(HOST, "fn wire_transport_with_wiring");
    assert!(
        body.contains("ui.on_toggle_input_monitor"),
        "走带装配必须接 on_toggle_input_monitor"
    );
    // ⭐ T-FIX-2013907：走带栏入口⛔ 不再是第二写者（只翻引擎 + 镜面、不开 probe）。
    // 它与顶部常驻条共用 host::toggle_input_monitor 这一个写者。
    assert!(
        body.contains("toggle_input_monitor(&ui, Some(&monitor_engine))"),
        "走带栏开关必须委托给唯一写者 toggle_input_monitor"
    );
    assert!(
        !body.contains("set_input_monitor_enabled(next)"),
        "走带栏回调⛔ 不直接翻引擎（那是第二写者）"
    );
    assert!(
        !body.contains("sync_input_monitor_view(&ui, &monitor_engine)"),
        "走带栏回调⛔ 不单独回填镜面（避免与运行态互写）"
    );
}

#[test]
fn arm_changes_sync_the_monitor_armed_flag() {
    let body = fn_body(HOST, "fn write_track_arms");
    assert!(
        body.contains("set_input_monitor_armed"),
        "write_track_arms 必须把武装聚合写进引擎 set_input_monitor_armed"
    );
    assert!(
        body.contains("sync_input_monitor_view(ui, engine)"),
        "武装变化后必须同步监听状态镜面"
    );
    assert!(
        HOST.contains("fn any_armed_audio_track"),
        "武装聚合必须按模型算\"有已武装音频轨\"（非音频轨不计入）"
    );
}

#[test]
fn live_polling_mirrors_monitor_status_for_async_changes() {
    let body = fn_body(HOST, "fn refresh_record_live_status");
    assert!(
        body.contains("sync_input_monitor_view(&ui, engine)"),
        "100 ms live 轮询必须补一道监听状态镜面（接住撤销/MCP/TUI 改武装与设备丢失）"
    );
}

#[test]
fn registry_and_overlap_lists_cover_the_new_button() {
    assert!(
        ELEMENTS.contains("\"transport-input-monitor-button\""),
        "语义注册表必须登记 transport-input-monitor-button"
    );
    assert_eq!(
        PANE_NO_OVERLAP
            .matches("\"transport-input-monitor-button\"")
            .count(),
        2,
        "走带重叠清单 TRANSPORT_WIDE 与 TRANSPORT_NARROW 必须各登记一次新按钮 id"
    );
}
