//! T-2020129 回归：手改工程里的打点区间载入/同步校验（与坏循环区间同口径）。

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

fn transport_with_punch(start: Option<u64>, end: Option<u64>) -> yeban_model::TransportConfig {
    let mut transport = yeban_model::samples::filled_project().transport;
    transport.punch_in_tick = start;
    transport.punch_out_tick = end;
    transport
}

#[test]
fn valid_punch_range_is_projected() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();

    host::sync_transport_range_views(
        ui,
        transport_with_punch(Some(960), Some(2880)),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(ui.get_punch_in_ticks(), 960);
    assert_eq!(ui.get_punch_out_ticks(), 2880);
}

#[test]
fn in_only_punch_partial_state_is_projected_without_warning() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();

    host::sync_transport_range_views(
        ui,
        transport_with_punch(Some(960), None),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(ui.get_punch_in_ticks(), 960);
    assert_eq!(ui.get_punch_out_ticks(), -1);
    assert!(
        !ui.get_toast_is_error(),
        "只设 IN 是合法半态，不得弹错误告警"
    );
}

#[test]
fn invalid_punch_range_is_not_projected_and_warns() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();

    host::sync_transport_range_views(
        ui,
        transport_with_punch(Some(2880), Some(960)),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(ui.get_punch_in_ticks(), -1, "坏区间不得投影到界面");
    assert_eq!(ui.get_punch_out_ticks(), -1);
    assert!(
        ui.get_toast_message().contains("未恢复"),
        "坏打点必须响亮告警，实得：{}",
        ui.get_toast_message()
    );
    assert!(ui.get_toast_is_error());
}

#[test]
fn out_only_punch_is_not_projected_and_warns() {
    let project = yeban_model::samples::filled_project();
    let port = build_ui(&project);
    let ui = port.ui();

    host::sync_transport_range_views(
        ui,
        transport_with_punch(None, Some(960)),
        CycleSwitch::RestoreSaved,
    );

    assert_eq!(ui.get_punch_in_ticks(), -1);
    assert_eq!(ui.get_punch_out_ticks(), -1, "缺 IN 的 OUT 手改值不得投影");
    assert!(
        ui.get_toast_message().contains("未恢复"),
        "缺 IN 的 OUT 必须响亮告警，实得：{}",
        ui.get_toast_message()
    );
    assert!(ui.get_toast_is_error());
}
#[test]
fn invalid_punch_range_refuses_record_start_loudly() {
    let mut project = yeban_model::samples::filled_project();
    project.transport.punch_in_tick = Some(2880);
    project.transport.punch_out_tick = Some(960);
    let port = build_ui(&project);
    let ui = port.ui();

    let err = host::resolve_record_gate(None, Some(&project), Some(ui), 0, 48_000)
        .expect_err("IN 不早于 OUT 必须拒绝起录，不能录出零帧");
    assert!(
        err.contains("无效") && err.contains("拒绝起录"),
        "错误文案须点名区间无效与拒绝起录，实得：{err}"
    );
}
