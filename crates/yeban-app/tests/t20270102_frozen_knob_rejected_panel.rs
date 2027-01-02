//! T-FIX-2021371 回归：冻结轨拖动 Reverb 湿声旋钮被拒后，
//! 「全部参数」面板不得残留 preview 假读数。
//!
//! 修复前 preview 把拖动值写进设备架模型，commit 被模型拒绝时只报
//! toast、不重投影，面板把 0.25 显示为被拒的 0.48 且保存后仍不一致。
//! 修复后被拒路径按权威工程重投影，面板恢复真实值。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{
    BuiltinEffect, DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState, builtin_effect_device,
    demo_project,
};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

fn panel_wet(ui: &yeban_app::ui::MainWindow) -> Option<(f32, String)> {
    let extra = ui.get_device_extra_params();
    for idx in 0..extra.row_count() {
        let inner = extra.row_data(idx)?;
        for j in 0..inner.row_count() {
            let row = inner.row_data(j)?;
            if row.name.as_str() == "reverb_wet" {
                return Some((row.value, row.value_text.to_string()));
            }
        }
    }
    let params = ui.get_device_params();
    for idx in 0..params.row_count() {
        let row = params.row_data(idx)?;
        if row.name.as_str() == "reverb_wet" {
            return Some((row.value, row.value_text.to_string()));
        }
        if row.second_name.as_str() == "reverb_wet" {
            return Some((row.second_value, row.second_value_text.to_string()));
        }
    }
    None
}

#[test]
fn frozen_knob_rejection_restores_panel_reading() {
    let mut project = demo_project();
    let track = project
        .tracks
        .values_mut()
        .find(|track| track.name == "鼓")
        .expect("演示工程必须有鼓轨");
    track.devices.clear();
    let mut reverb = builtin_effect_device(BuiltinEffect::Reverb).expect("Reverb 必须可插入");
    for param in &mut reverb.params {
        if param.name == "reverb_wet" {
            param.value = 0.25;
        }
    }
    track.devices.push(reverb);
    track.frozen = Some(true);
    let track_id = track.id;
    let device_id = track.devices[0].id.to_canonical_string();
    let track_id_text = track_id.to_canonical_string();
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        Some(&track_id_text),
        &HashSet::new(),
    )
    .expect("工程投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("主窗口");
    {
        let ui = port.ui();
        host::apply_view(ui, &view, 1600.0, 0.0);
        ui.set_selected_track_id(track_id_text.as_str().into());
    }
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t20270102_frozen_knob", "test", project.clone(), 1).expect("undo"),
    ));
    let engine = Rc::new(RefCell::new(yeban_app::engine_host::EngineHost::new()));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::wire_device_rack(port.ui(), &undo);

    let ui = port.ui();
    let (before, _) = panel_wet(ui).expect("面板必须有 reverb_wet 行");
    assert!(
        (before - 0.25).abs() < f32::EPSILON,
        "拖动前读数 0.25，实际 {before}"
    );

    // 拖动 preview 把 0.48 写进面板模型，松手 commit 被冻结守卫拒绝。
    ui.invoke_device_param_preview(device_id.as_str().into(), "reverb_wet".into(), 0.48);
    let (previewed, _) = panel_wet(ui).expect("preview 后行仍在");
    assert!(
        (previewed - 0.48).abs() < 0.001,
        "preview 应回读拖动值，实际 {previewed}"
    );
    ui.invoke_device_param_changed(device_id.as_str().into(), "reverb_wet".into(), 0.48);

    let model_wet = undo
        .with_project(|project| {
            project
                .tracks
                .get(&track_id)?
                .devices
                .first()?
                .params
                .iter()
                .find(|param| param.name == "reverb_wet")
                .map(|param| param.value)
        })
        .flatten()
        .expect("模型参数仍在");
    assert!(
        (model_wet - 0.25).abs() < f32::EPSILON,
        "冻结轨模型值不得变化，实际 {model_wet}"
    );
    let (after, after_text) = panel_wet(ui).expect("被拒后行仍在");
    assert!(
        (after - 0.25).abs() < f32::EPSILON,
        "被拒后面板必须恢复权威值 0.25，不得残留假读数，实际 {after}（{after_text}）"
    );
    assert!(
        !after_text.contains("0.48"),
        "被拒后面板文本不得残留 0.48，实际 {after_text}"
    );
}
