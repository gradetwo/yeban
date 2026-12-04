//! 任务单 `T-FIX-2005349`：EQ 插入 / 删除后重插时，下坞 LOW 快读、参数面板与设备摘要
//! 必须显示**同一个**当前 `eq_low_gain` 值。
//!
//! 修前：LOW 快读是 `lower_dock.slint` 的本地属性（默认 2.4、点击切 -6），宿主
//! `apply_view` 从不更新它；摘要/面板走投影的 `device.params`（插入默认 0.0）。
//! 因而插入后出现「0 dB vs 2.4dB」、重插后出现「0 dB vs -6dB」。
//!
//! 本判据走 Tier-1 活窗口 + 生产 `wire_device_rack`，不读源码字符串：
//! 1. 插入 EQ：快读 == 面板 == 摘要（0 dB）；
//! 2. 模拟旧快读残留 -6，删除再插入：三者仍一致，摘要不得出现旧的 -6。

use std::cell::RefCell;
use std::rc::Rc;

use slint::Model;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;

fn summary_of(ui: &MainWindow) -> String {
    ui.get_device_recognised()
        .row_data(0)
        .expect("插入 EQ 后必须有一行设备摘要")
        .to_string()
}

/// 断言三条读数同值，且摘要就是该值的「低架增益」文案。
fn assert_readouts_agree(ui: &MainWindow, expected: f32, stage: &str) {
    let quick = ui.get_eq_low_gain_db();
    let panel = ui.get_device_eq_gain_db();
    let param = ui
        .get_device_params()
        .row_data(0)
        .expect("插入 EQ 后必须有一行参数投影")
        .value;
    let summary = summary_of(ui);
    assert!(
        (quick - expected).abs() < 1e-3,
        "{stage}：LOW 快读应为 {expected} dB，实测 {quick}"
    );
    assert!(
        (panel - expected).abs() < 1e-3,
        "{stage}：参数面板应为 {expected} dB，实测 {panel}"
    );
    assert!(
        (param - expected).abs() < 1e-3,
        "{stage}：设备参数投影应为 {expected} dB，实测 {param}"
    );
    assert!(
        summary.contains("低架增益") && summary.contains(&format!("低架增益 {}", expected as i32)),
        "{stage}：摘要必须显示同一读数「低架增益 {expected}」，实测摘要：{summary}"
    );
    assert!(
        !summary.contains("低架增益 -6"),
        "{stage}：摘要不得残留旧的 -6 读数，实测摘要：{summary}"
    );
}

#[test]
fn eq_low_readout_is_same_after_insert_and_reinsert() {
    let mut project = filled_project();
    let master = project.master_bus_track_id;
    let track_id = project
        .tracks
        .values()
        .find(|track| track.id != master)
        .expect("filled_project 必须有非主总线轨")
        .id;
    project
        .tracks
        .get_mut(&track_id)
        .expect("刚找到的展示轨")
        .devices
        .clear();
    project.validate().expect("清空设备后工程必须合法");

    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<判据 T-FIX-2005349>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));

    // console-tab 2 ⇒ 下坞设备区真的渲染（tab 0 是 pianoroll，设备区不出现）。
    let mut live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("Tier-1 平台 + 主窗口");
    host::wire_device_rack(live.ui(), &port);
    host::wire_edit_surfaces(live.ui(), &port);
    host::wire_aether_actions(
        live.ui(),
        Rc::clone(&port),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    live.refresh_tree(None).expect("控件树");
    let ui = live.ui();
    ui.set_selected_track_id(track_id.to_string().into());

    // ① 插入：快读／面板／摘要必须一起落到投影默认 0.0。
    ui.invoke_device_insert_eq();
    assert_readouts_agree(ui, 0.0, "插入 EQ");

    // ② 模拟旧快读点过 LOW 后的本地残留 -6（旧实现删除/重插都不会重置它）。
    ui.set_eq_low_gain_db(-6.0);

    // ③ 删除后重插：三者仍必须同值，且摘要不得残留 -6。
    let device_id = ui
        .get_device_ids()
        .row_data(0)
        .expect("刚插入的设备")
        .to_string();
    ui.invoke_device_remove(device_id.into());
    ui.invoke_device_insert_eq();
    assert_readouts_agree(ui, 0.0, "删除后重插");
}
