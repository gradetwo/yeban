//! T-FIX-2020705 回归：循环开关随工程落盘并在重开时恢复。
//!
//! 此前只有区间落盘、开关不落盘：开启态保存重开变 enabled=false/无带不回绕，
//! Loop 导出却仍用隐藏区间。这里断言保存的开关态如实恢复、关态不被区间
//! 推断成开、坏区间仍强制关，且旧 JSON（无字段）缺省关、关态不序列化。

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, CycleSwitch};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn build_ui(project: &yeban_model::YebanProjectV1) -> LivePort<MainWindow> {
    let view = ViewState::from_project(project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口")
}

fn transport_with_cycle(
    start: Option<u64>,
    end: Option<u64>,
    enabled: bool,
) -> yeban_model::TransportConfig {
    let mut transport = yeban_model::samples::filled_project().transport;
    transport.cycle_start_tick = start;
    transport.cycle_end_tick = end;
    transport.cycle_enabled = enabled;
    transport
}

#[test]
fn saved_enabled_cycle_reopens_enabled_with_visible_range() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();

    host::sync_transport_range_views(
        ui,
        transport_with_cycle(Some(3780), Some(7770), true),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(ui.get_cycle_start_ticks(), 3780);
    assert_eq!(ui.get_cycle_end_ticks(), 7770);
    assert!(
        ui.get_cycle_enabled(),
        "开启态保存重开必须仍开启，不得变隐藏区间"
    );
    assert!(ui.get_is_looping(), "走带回绕开关须与保存态一致");
}

#[test]
fn saved_disabled_cycle_reopens_disabled_despite_range() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();
    ui.set_cycle_enabled(true);
    ui.set_is_looping(true);

    host::sync_transport_range_views(
        ui,
        transport_with_cycle(Some(3780), Some(7770), false),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(ui.get_cycle_start_ticks(), 3780, "区间仍恢复可见");
    assert!(
        !ui.get_cycle_enabled(),
        "关闭态保存重开保持关闭，不凭区间推断开启（ISS-MXX2M0RK）"
    );
    assert!(!ui.get_is_looping());
}

#[test]
fn invalid_saved_range_forces_switch_off_even_if_saved_enabled() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();

    host::sync_transport_range_views(
        ui,
        transport_with_cycle(Some(7770), Some(3780), true),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(ui.get_cycle_start_ticks(), 0, "坏区间不得套用");
    assert!(!ui.get_cycle_enabled(), "坏区间时开关强制关");
    assert!(!ui.get_is_looping());
}

#[test]
fn cycle_enabled_serde_defaults_off_and_omits_false() {
    // 旧工程 JSON 没有 cycle_enabled 字段 ⇒ 缺省关。
    let old_json = r#"{
        "metronome_enabled": false,
        "count_in_bars": 0,
        "launch_quantization": "Bar",
        "cycle_start_tick": 3780,
        "cycle_end_tick": 7770
    }"#;
    let old: yeban_model::TransportConfig =
        serde_json::from_str(old_json).expect("旧 transport JSON 必须可读");
    assert!(!old.cycle_enabled, "旧工程缺省关");

    // 关态不序列化（旧工程逐字节不变），开态显式落盘并可回读。
    let off = serde_json::to_string(&old).expect("序列化");
    assert!(!off.contains("cycle_enabled"), "关态不写字段：{off}");
    let mut on = old;
    on.cycle_enabled = true;
    let on_json = serde_json::to_string(&on).expect("序列化");
    assert!(on_json.contains("\"cycle_enabled\":true"), "{on_json}");
    let back: yeban_model::TransportConfig = serde_json::from_str(&on_json).expect("回读");
    assert!(back.cycle_enabled);
    assert_eq!(back.cycle_start_tick, Some(3780));
}
