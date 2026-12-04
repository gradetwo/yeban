//! ISS-MX4RG3VB-BAC78E：混音菜单的声像 / EQ / 发送三条**直达**命令必须真的落到编辑面。
//!
//! 红对照（修复前）：混音菜单只有 4 项（`tab-mixer` / `tab-devices` / `master-reset-fader`
//! / `toggle-control-room`），`command-execute` 里没有 `mixer-pan-center` /
//! `mixer-insert-eq` / `mixer-new-send` 三个臂 ⇒ 本次三条断言都会找不到对应改动。
//!
//! 判据口径：每条命令都走**生产接线**（`wire_mixer_edit` / `wire_device_rack` /
//! `wire_send_strip`），然后在活工程上读真实结果（⛔ 不读界面上的假数字）。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::RoutingKind;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

#[test]
fn mixer_menu_direct_commands_reach_real_editing_surfaces() {
    let mut project = filled_project();
    let display = project
        .tracks
        .values()
        .find(|track| track.kind != yeban_model::TrackKind::Master)
        .expect("演示工程至少一条非总线轨")
        .clone();
    // 声像：先摆一个非零值，命令必须把它归中。
    for track in project.tracks.values_mut() {
        if track.id == display.id {
            track.pan = -0.6;
        }
    }
    // 起点必须干净，否则三条命令"跑了但没变"也能过（假绿）：把演示工程里
    // 这条轨已有的发送边摘掉（保留辅助返回轨本身，让"发送"命令只补边）。
    project
        .routing_graph
        .edges
        .retain(|_, edge| !(edge.kind == RoutingKind::SendToAux && edge.source_node == display.id));
    assert_eq!(project.tracks[&display.id].pan, -0.6, "起点声相必须非零");
    assert!(
        !project.tracks[&display.id]
            .devices
            .iter()
            .any(|device| device.name.to_lowercase().contains("eq")),
        "起点设备链不许已经有 EQ"
    );
    assert!(
        !project
            .routing_graph
            .edges
            .values()
            .any(|edge| { edge.kind == RoutingKind::SendToAux && edge.source_node == display.id }),
        "起点不许已经有发送边"
    );
    let view = ViewState::from_project(&project).expect("投影必须能建");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 1)
    })
    .expect("Tier-1 平台");

    // 混音条按**下标**寻址（`track_id_at`），所以活控件树里必须先有一份轨道表
    // —— 生产装配由 `apply_view` 填，这里照同一条写。
    host::apply_view(port.ui(), &view, 1440.0, 0.0);

    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<mixer-menu-direct>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("撤销会话必须能打开"),
    ));
    host::wire_mixer_edit(port.ui(), &undo);
    let _rack = host::wire_device_rack(port.ui(), &undo);
    host::wire_send_strip(port.ui(), &undo);
    // 菜单走的是生产命令分派表（`on_command_execute` 注册在 `wire_aether_actions`）。
    // ⛔ 不在这里抄一份 `match cmd`，否则判据测的是判据自己。
    let production = yeban_app::host::ProductionLoop::without_engine();
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        view_cell,
        Rc::new(yeban_app::file_picker::NoPicker),
    );

    // ① 声像直达：选中轨的声相归中（与混音条双击归中同一条 `on_mixer_pan_reset`）
    port.ui().invoke_command_execute("mixer-pan-center".into());
    let after_pan = undo.try_project().expect("活工程");
    let moved = after_pan
        .tracks
        .values()
        .find(|track| track.id == display.id)
        .expect("展示轨还在");
    assert_eq!(
        moved.pan, 0.0,
        "「声像：当前轨归中」必须把声相写成 0（读的是模型，不读界面）"
    );

    // ② EQ 直达：当前轨的设备链里真的多一台 EQ（与「插入参量均衡 EQ」同一条）
    port.ui().invoke_command_execute("mixer-insert-eq".into());
    let after_eq = undo.try_project().expect("活工程");
    let eq_track = after_eq
        .tracks
        .values()
        .find(|track| track.id == display.id)
        .expect("展示轨还在");
    assert!(
        eq_track
            .devices
            .iter()
            .any(|device| device.name.to_lowercase().contains("eq")),
        "「给当前轨插入 参量均衡 EQ」必须在设备链里落一台 EQ（实际：{:?}）",
        eq_track
            .devices
            .iter()
            .map(|d| d.name.clone())
            .collect::<Vec<_>>()
    );

    // ③ 发送直达：当前轨到辅助返回真的多一条 SendToAux 边（与发送条「新建发送」同一条）
    port.ui().invoke_command_execute("mixer-new-send".into());
    let after_send = undo.try_project().expect("活工程");
    assert!(
        after_send
            .routing_graph
            .edges
            .values()
            .any(|edge| { edge.kind == RoutingKind::SendToAux && edge.source_node == display.id }),
        "「为当前轨新建发送」必须在路由图上落一条 SendToAux 边"
    );
}
