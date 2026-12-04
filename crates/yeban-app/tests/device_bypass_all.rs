//! T-FIX-2005323：设备链「全部旁通」入口与 EQ 默认值 setter 的交付判据。
//!
//! ① 一次点击 = **一条** `Op::Batch`：所有生效设备变旁通；一次撤销全部复原
//!    （若误做成逐台提交，第一次 undo 只会回来最后一台）。
//! ② 空链 / 已全旁通 → 可见拒绝（toast 打开、工程 Δ0、无撤销节点）。
//! ③ `MainWindow` 暴露 64 / 4800 / 2.4 三个默认值及其 setter，写入后可读回。

use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::project::{DeviceDefinition, DeviceKind, YebanProjectV1};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::port::UiTestPort as _;
use yeban_ui_test_port::render::LivePort;

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_760_000_000_000;

fn device(name: &str) -> DeviceDefinition {
    DeviceDefinition {
        id: yeban_model::EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: Vec::new(),
        latency_samples: 0,
        plugin: None,
    }
}

/// `filled_project` 的展示轨（Lead）上挂两台生效设备。
fn project_with_two_devices() -> (YebanProjectV1, yeban_model::EntityId) {
    let mut project = yeban_model::samples::filled_project();
    let track_id = project
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::project::TrackKind::Midi)
        .map(|track| track.id)
        .expect("夹具必须有 MIDI 展示轨");
    let track = project.tracks.get_mut(&track_id).expect("展示轨");
    track.devices = vec![device("EQ"), device("Comp")];
    (project, track_id)
}

fn live(project: &YebanProjectV1) -> (LivePort<yeban_app::ui::MainWindow>, Rc<UndoPort>) {
    let view = ViewState::from_project(project).expect("投影");
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<T-FIX-2005323>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ));
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("Tier-1 平台 + Tab 3 生产窗口");
    let _probe = host::wire_device_rack(live.ui(), &port);
    (live, port)
}

fn bypassed(project: &YebanProjectV1, track_id: yeban_model::EntityId) -> Vec<bool> {
    project
        .tracks
        .get(&track_id)
        .expect("展示轨")
        .devices
        .iter()
        .map(|device| device.bypassed)
        .collect()
}

#[test]
fn bypass_all_is_one_undoable_batch_and_eq_defaults_have_setters() {
    let (project, track_id) = project_with_two_devices();
    let (live, port) = live(&project);
    let ui = live.ui();
    ui.set_selected_track_id(track_id.to_string().into());

    // 入口在活下坞里，且是按钮。
    assert!(
        live.tree().find_by_id("device-bypass-all-button").is_some(),
        "Tab 3 活下坞必须暴露 device-bypass-all-button"
    );

    ui.invoke_device_bypass_all();
    assert_eq!(
        bypassed(&port.try_project().expect("活跃工程"), track_id),
        vec![true, true]
    );

    // 一次撤销必须全部复原 —— 逐台提交在这里只会回来一台。
    port.perform(UiAction::Undo);
    assert_eq!(
        bypassed(&port.try_project().expect("活跃工程"), track_id),
        vec![false, false],
        "一条 Batch 必须由一个撤销节点整体求逆"
    );

    // EQ 默认值 64 / 4800 / 2.4：MainWindow 的 in-out 属性生成 setter。
    assert_eq!(ui.get_wt_pos_val(), 64);
    assert_eq!(ui.get_wt_cutoff_hz(), 4800);
    assert!((ui.get_eq_low_gain_db() - 2.4).abs() < f32::EPSILON);
    ui.set_wt_pos_val(85);
    ui.set_wt_cutoff_hz(8200);
    ui.set_eq_low_gain_db(-6.0);
    assert_eq!(ui.get_wt_pos_val(), 85);
    assert_eq!(ui.get_wt_cutoff_hz(), 8200);
    assert!((ui.get_eq_low_gain_db() + 6.0).abs() < f32::EPSILON);
}

#[test]
fn bypass_all_on_an_empty_chain_is_visibly_rejected_without_a_commit() {
    let mut project = yeban_model::samples::filled_project();
    for track in project.tracks.values_mut() {
        track.devices.clear();
    }
    let (live, port) = live(&project);
    let ui = live.ui();
    let before = port.try_project().expect("活跃工程").clone();

    ui.invoke_device_bypass_all();
    assert_eq!(
        before,
        port.try_project().expect("活跃工程"),
        "拒绝必须是 Δ0"
    );
    assert!(
        ui.get_show_floating_toast(),
        "拒绝必须走到可见提示，⛔ 不静默"
    );
    assert!(ui.get_toast_is_error(), "拒绝提示必须是错误色");
    assert_eq!(ui.get_undo_depth(), 0, "拒绝不得留下撤销节点");
}

#[test]
fn bypass_all_a_second_time_is_rejected_without_a_new_undo_node() {
    let (project, track_id) = project_with_two_devices();
    let (live, port) = live(&project);
    let ui = live.ui();
    ui.set_selected_track_id(track_id.to_string().into());

    ui.invoke_device_bypass_all();
    let after_first = port.try_project().expect("活跃工程").clone();
    let depth_after_first = ui.get_undo_depth();
    assert_eq!(bypassed(&after_first, track_id), vec![true, true]);
    assert_eq!(depth_after_first, 1, "第一次必须只留一个撤销节点");

    ui.invoke_device_bypass_all();
    assert_eq!(
        after_first,
        port.try_project().expect("活跃工程"),
        "已全旁通再点必须是 Δ0"
    );
    assert!(ui.get_show_floating_toast(), "必须可见拒绝");
    assert!(ui.get_toast_is_error(), "拒绝提示必须是错误色");
    assert_eq!(
        ui.get_undo_depth(),
        depth_after_first,
        "拒绝不得新增撤销节点"
    );
}
