//! T-2016845 回归：**保存的循环区间必须能恢复**，且循环录制的降级必须说出来。
//!
//! - 缺陷一（B-02）：循环区间随工程保存后曾只写不读，重开工程区间消失。这里直接
//!   打同步落点 `host::sync_transport_range_views`，断言区间回到界面、开关保持关闭、
//!   坏区间不恢复且给用户一句告警。
//! - 缺陷二（A-03）：本遍降级成单遍录制时曾只写 stderr。这里调用起录闸门入口
//!   `host::resolve_record_gate`，断言界面弹出了「本遍单遍录制」的提示。

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, CycleSwitch};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 建一台带真控件树的无头界面（Tier-1 平台，测试专用）。
fn build_ui(project: &yeban_model::YebanProjectV1) -> LivePort<MainWindow> {
    let view = ViewState::from_project(project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口")
}

fn transport_with_cycle(start: Option<u64>, end: Option<u64>) -> yeban_model::TransportConfig {
    let mut transport = yeban_model::samples::filled_project().transport;
    transport.cycle_start_tick = start;
    transport.cycle_end_tick = end;
    transport
}

#[test]
fn saved_cycle_range_without_saved_switch_restores_off() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();

    host::sync_transport_range_views(
        ui,
        transport_with_cycle(Some(960), Some(2880)),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(
        ui.get_cycle_start_ticks(),
        960,
        "保存的区间起点必须回到界面"
    );
    assert_eq!(ui.get_cycle_end_ticks(), 2880, "保存的区间终点必须回到界面");
    assert_eq!(ui.get_cycle_range_readout().as_str(), "960 - 2880");
    assert!(
        !ui.get_cycle_enabled(),
        "未保存开关（旧工程）重开保持关闭，不凭区间推断开启"
    );
}

#[test]
fn refresh_keeps_user_cycle_switch() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();
    ui.set_cycle_enabled(true);
    ui.set_is_looping(true);

    host::sync_transport_range_views(
        ui,
        transport_with_cycle(Some(0), Some(1920)),
        CycleSwitch::KeepCurrent,
    );

    assert_eq!(ui.get_cycle_end_ticks(), 1920);
    assert!(ui.get_cycle_enabled(), "同工程刷新不得替用户关掉循环");
}

#[test]
fn invalid_saved_cycle_range_is_not_restored_and_warns() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();

    host::sync_transport_range_views(
        ui,
        transport_with_cycle(Some(2880), Some(960)),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(ui.get_cycle_start_ticks(), 0, "坏区间不得套用");
    assert_eq!(ui.get_cycle_end_ticks(), 0);
    assert_eq!(ui.get_cycle_range_readout().as_str(), "—");
    assert!(!ui.get_cycle_enabled());
    assert!(
        ui.get_toast_message().contains("未恢复"),
        "坏区间必须响亮告警，实得：{}",
        ui.get_toast_message()
    );
    assert!(ui.get_toast_is_error());
}

#[test]
fn capture_after_loop_end_tells_user_single_pass() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();
    ui.set_cycle_start_ticks(0);
    ui.set_cycle_end_ticks(1920);
    ui.set_cycle_enabled(true);
    ui.set_is_looping(true);

    // 起录点正好落在循环尾：多遍 take 打不了点 ⇒ 本遍降级单遍。
    let gate = host::resolve_record_gate(None, Some(&project), Some(ui), 1920, 48_000)
        .expect("闸门计算不该失败");
    assert!(gate.0.take_span_frames.is_none(), "降级后不得按多遍轮换");

    let toast = ui.get_toast_message();
    assert!(
        toast.contains("单遍"),
        "降级必须出现在界面上（不能只写 stderr），实得：{toast}"
    );
    assert!(ui.get_toast_is_error());
}

#[test]
fn unresolvable_loop_span_tells_user_single_pass() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();
    ui.set_cycle_start_ticks(0);
    ui.set_cycle_end_ticks(1);
    ui.set_cycle_enabled(true);
    ui.set_is_looping(true);

    // 1 tick 在 1 Hz 下换算成 0 帧 ⇒ 跨不出一个 take（零长分支）。
    host::resolve_record_gate(None, Some(&project), Some(ui), 0, 1).expect("闸门计算不该失败");

    let toast = ui.get_toast_message();
    assert!(
        toast.contains("单遍"),
        "零长/换算无解也必须说给用户，实得：{toast}"
    );
}
