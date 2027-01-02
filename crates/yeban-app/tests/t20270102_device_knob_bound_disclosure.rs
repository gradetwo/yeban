//! T-FIX-2020949 (ISS-MYBAGLA7-33BFA6)：GUI 设备旋钮极端拖动越界被钳制时
//! 必须有可见且无障碍可读的“已达下限/上限”披露，并保持实时预览；
//! Delay 下界实际 0.001 s 必须显示 0.001 s（不得显示 0/0.0 s 误导为零）；
//! 快速往返回原点不标脏、一次完整拖动恰好一步撤销。
//!
//! 运行：`cargo test -p yeban-app --features ui-test-port --test t20270102_device_knob_bound_disclosure -- --nocapture`

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{
    BuiltinEffect, DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState, builtin_effect_device,
};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

type Port = LivePort<MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    track_id: yeban_model::EntityId,
    delay_device_id: String,
    reverb_device_id: String,
    base_commits: usize,
    base_fingerprint: Option<String>,
}

fn boot() -> Harness {
    let mut project = yeban_model::samples::filled_project();
    let lead = project
        .tracks
        .values_mut()
        .find(|track| track.name == "Lead")
        .expect("filled_project 必须有 Lead 轨");
    let delay = builtin_effect_device(BuiltinEffect::Delay).expect("Delay 必须可构造");
    let reverb = builtin_effect_device(BuiltinEffect::Reverb).expect("Reverb 必须可构造");
    let delay_device_id = delay.id.to_canonical_string();
    let reverb_device_id = reverb.id.to_canonical_string();
    lead.devices = vec![delay, reverb];
    let track_id = lead.id;
    let track_id_text = track_id.to_canonical_string();
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        Some(&track_id_text),
        &HashSet::new(),
    )
    .expect("设备机架投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("主窗口");
    {
        let ui = port.ui();
        host::apply_view(ui, &view, 1600.0, 0.0);
        ui.set_selected_track_id(track_id_text.as_str().into());
        ui.set_window_h(1000.0);
        ui.set_show_lower_dock(true);
        ui.set_lower_dock_height(360.0);
        ui.invoke_apply_dock_tab("devices".into());
    }
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t20270102_device_knob_bound", "test", project.clone(), 1)
            .expect("undo 会话"),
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
    let base_commits = undo.display().commit_count;
    let base_fingerprint = undo.fingerprint();
    let mut harness = Harness {
        port,
        undo,
        track_id,
        delay_device_id,
        reverb_device_id,
        base_commits,
        base_fingerprint,
    };
    harness.redraw_and_refresh();
    // 启动断言：两颗主旋钮都真实进入活控件树，且设备卡投影到当前设备。
    let (_, delay_text) = row_value(harness.port.ui(), "delay_time_s");
    assert_eq!(delay_text, "0.3 s", "Delay 默认读数应为 0.3 s");
    let (_, reverb_text) = row_value(harness.port.ui(), "reverb_size");
    assert_eq!(reverb_text, "0.45", "Reverb 默认读数应为 0.45");
    assert!(
        knob_center(&mut harness.port, "device-0-param-knob").is_some(),
        "device-0-param-knob 必须有几何"
    );
    assert!(
        knob_center(&mut harness.port, "device-1-param-knob").is_some(),
        "device-1-param-knob 必须有几何"
    );
    harness
}

impl Harness {
    fn redraw_and_refresh(&mut self) {
        self.port.window().request_redraw();
        let _ = self.port.window().capture().expect("重绘");
        let _ = self.port.refresh_tree(None).expect("抓控件树");
    }

    fn project_value(&self, name: &str) -> f32 {
        let device_id = if name == "delay_time_s" {
            &self.delay_device_id
        } else {
            &self.reverb_device_id
        };
        self.undo
            .with_project(|project| {
                project.tracks.get(&self.track_id).and_then(|track| {
                    track
                        .devices
                        .iter()
                        .find(|device| device.id.to_canonical_string() == device_id.as_str())
                        .and_then(|device| {
                            device
                                .params
                                .iter()
                                .find(|param| param.name == name)
                                .map(|param| param.value)
                        })
                })
            })
            .flatten()
            .unwrap_or_else(|| panic!("权威工程缺参数 {name}"))
    }

    fn tree_value(&mut self, id: &str) -> String {
        self.redraw_and_refresh();
        self.port
            .tree()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("{id} 必须在控件树"))
            .value
            .clone()
            .unwrap_or_else(|| panic!("{id} 必须有 accessible-value"))
    }

    fn begin_drag(&mut self, id: &str) -> (f64, f64) {
        let (cx, cy) = knob_center(&mut self.port, id).expect("旋钮几何");
        let tree = self.port.refresh_tree(None).expect("抓控件树");
        let node = tree.find_by_id(id).expect("旋钮节点");
        let b = node.bounds.expect("旋钮 bounds");
        self.port
            .dispatch_pointer_down(
                id,
                f64::from(b.width) / 2.0,
                f64::from(b.height) / 2.0,
                PointerButton::Left,
            )
            .expect("旋钮按下");
        (cx, cy)
    }

    fn drag_by(&mut self, cx: f64, cy: f64, dx: f64, dy: f64) {
        self.port
            .dispatch_pointer_move(cx + dx, cy + dy)
            .expect("旋钮拖动");
    }

    fn release(&mut self) {
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .expect("旋钮抬起");
    }
}

fn knob_center(port: &mut Port, id: &str) -> Option<(f64, f64)> {
    let tree = port.refresh_tree(None).ok()?;
    let node = tree.find_by_id(id)?;
    let b = node.bounds?;
    if b.width == 0 || b.height == 0 {
        return None;
    }
    Some((
        b.x as f64 + f64::from(b.width) / 2.0,
        b.y as f64 + f64::from(b.height) / 2.0,
    ))
}

fn row_value(ui: &MainWindow, name: &str) -> (f32, String) {
    let params = ui.get_device_params();
    for idx in 0..params.row_count() {
        let Some(row) = params.row_data(idx) else {
            continue;
        };
        if row.name.as_str() == name {
            return (row.value, row.value_text.to_string());
        }
        if row.second_name.as_str() == name {
            return (row.second_value, row.second_value_text.to_string());
        }
    }
    panic!("设备卡参数 {name} 不存在");
}

fn assert_bound_marker(value: &str, marker_zh: &str, marker_en: &str, expected_readout: &str) {
    assert!(
        value.contains(marker_zh) || value.contains(marker_en),
        "accessible-value 必须披露撞界「{marker_zh}」：{value}"
    );
    assert!(
        value.contains(expected_readout),
        "accessible-value 必须保留真实读数 {expected_readout}：{value}"
    );
}

#[test]
fn delay_lower_bound_drag_discloses_real_min_and_one_step_undo() {
    let mut h = boot();
    let before = h.project_value("delay_time_s");
    let base_undone = h.undo.display().undone;
    let (cx, cy) = h.begin_drag("device-0-param-knob");
    h.drag_by(cx, cy, 0.0, 140.0);

    // 拖动中（未松手）：即时预览真实下界 0.001 s 并披露已达下限，权威工程未变。
    let (preview_value, preview_text) = row_value(h.port.ui(), "delay_time_s");
    assert!(
        (preview_value - 0.001).abs() < 1e-5,
        "极端下拖应钳制到 Delay 真实下界 0.001，实际 {preview_value}"
    );
    assert_eq!(preview_text, "0.001 s", "不得显示 0 s/0.0 s 误导为零");
    let tv = h.tree_value("device-0-param-knob");
    assert_bound_marker(&tv, "已达下限", "At minimum", "0.001 s");
    assert!(
        (h.project_value("delay_time_s") - before).abs() < f32::EPSILON,
        "拖动预览期不得写脏权威工程"
    );
    assert_eq!(
        h.undo.display().commit_count,
        h.base_commits,
        "拖动预览期不得产生提交"
    );

    // 松手后：一次提交落在真实下界，标记保留可见。
    h.release();
    assert!(
        (h.project_value("delay_time_s") - 0.001).abs() < 1e-5,
        "松手提交值必须等于 0.001 s"
    );
    assert_eq!(h.undo.display().commit_count, h.base_commits + 1);
    let tv_after = h.tree_value("device-0-param-knob");
    assert_bound_marker(&tv_after, "已达下限", "At minimum", "0.001 s");

    // 一次拖动恰好一步撤销，恢复原值。
    h.undo.perform(UiAction::Undo);
    assert!(
        (h.project_value("delay_time_s") - before).abs() < f32::EPSILON,
        "一步撤销必须回到拖动前原值 {before}"
    );
    assert_eq!(h.undo.display().undone, base_undone + 1);
}

#[test]
fn delay_upper_bound_drag_discloses_2s_and_undo_restores() {
    let mut h = boot();
    let before = h.project_value("delay_time_s");
    let (cx, cy) = h.begin_drag("device-0-param-knob");
    h.drag_by(cx, cy, 0.0, -140.0);
    let (preview_value, preview_text) = row_value(h.port.ui(), "delay_time_s");
    assert!(
        (preview_value - 2.0).abs() < 1e-5,
        "极端上拖应钳制到 Delay 上界 2.0，实际 {preview_value}"
    );
    assert_eq!(preview_text, "2 s");
    let tv = h.tree_value("device-0-param-knob");
    assert_bound_marker(&tv, "已达上限", "At maximum", "2 s");
    h.release();
    assert!((h.project_value("delay_time_s") - 2.0).abs() < 1e-5);
    let tv_after = h.tree_value("device-0-param-knob");
    assert_bound_marker(&tv_after, "已达上限", "At maximum", "2 s");
    h.undo.perform(UiAction::Undo);
    assert!(
        (h.project_value("delay_time_s") - before).abs() < f32::EPSILON,
        "一步撤销恢复 Delay 原值"
    );
}

#[test]
fn reverb_size_drag_discloses_both_ends() {
    let mut h = boot();
    // 下界 0。
    let (cx, cy) = h.begin_drag("device-1-param-knob");
    h.drag_by(cx, cy, 0.0, 140.0);
    let (low_value, low_text) = row_value(h.port.ui(), "reverb_size");
    assert!(
        (low_value - 0.0).abs() < 1e-6,
        "Reverb size 下界应为 0，实际 {low_value}"
    );
    assert_eq!(low_text, "0");
    let low_tree = h.tree_value("device-1-param-knob");
    assert_bound_marker(&low_tree, "已达下限", "At minimum", "0");
    h.release();
    assert!((h.project_value("reverb_size") - 0.0).abs() < 1e-6);
    let low_after = h.tree_value("device-1-param-knob");
    assert_bound_marker(&low_after, "已达下限", "At minimum", "0");

    // 上界 1（从 0 继续极端上拖）。
    let (cx, cy) = h.begin_drag("device-1-param-knob");
    h.drag_by(cx, cy, 0.0, -140.0);
    let (high_value, high_text) = row_value(h.port.ui(), "reverb_size");
    assert!(
        (high_value - 1.0).abs() < 1e-6,
        "Reverb size 上界应为 1，实际 {high_value}"
    );
    assert_eq!(high_text, "1");
    let high_tree = h.tree_value("device-1-param-knob");
    assert_bound_marker(&high_tree, "已达上限", "At maximum", "1");
    h.release();
    assert!((h.project_value("reverb_size") - 1.0).abs() < 1e-6);
    let high_after = h.tree_value("device-1-param-knob");
    assert_bound_marker(&high_after, "已达上限", "At maximum", "1");
}

#[test]
fn quick_return_to_origin_is_not_dirty_and_one_drag_is_one_undo() {
    let mut h = boot();
    let before = h.project_value("reverb_size");
    let base_undone = h.undo.display().undone;
    let (cx, cy) = h.begin_drag("device-1-param-knob");

    // 拖动中即时预览（未松手就回读新值，不是旧值到松手瞬跳）。
    h.drag_by(cx, cy, 36.0, 0.0);
    let (mid_value, mid_text) = row_value(h.port.ui(), "reverb_size");
    assert!(
        (mid_value - (before + 0.3)).abs() < 0.02,
        "拖动 36px 应实时预览约 {:.2}，实际 {mid_value}",
        before + 0.3
    );
    assert_eq!(mid_text, format!("{mid_value:.2}"), "预览读数应同步更新");
    let mid_tree = h.tree_value("device-1-param-knob");
    assert!(
        mid_tree.contains(&mid_text)
            && !mid_tree.contains("已达下限")
            && !mid_tree.contains("已达上限"),
        "界内预览不应标记撞界：{mid_tree}"
    );
    assert!((h.project_value("reverb_size") - before).abs() < f32::EPSILON);
    assert_eq!(h.undo.display().commit_count, h.base_commits);

    // 拖回原点松手：无值变化 ⇒ 不标脏、不建提交。
    h.drag_by(cx, cy, 0.0, 0.0);
    let (back_value, back_text) = row_value(h.port.ui(), "reverb_size");
    assert!(
        (back_value - before).abs() < 1e-5,
        "回原点预览应回到 {before}，实际 {back_value}"
    );
    assert_eq!(back_text, "0.45");
    h.release();
    assert!((h.project_value("reverb_size") - before).abs() < f32::EPSILON);
    assert_eq!(
        h.undo.display().commit_count,
        h.base_commits,
        "快速往返回原点不得提交"
    );
    assert_eq!(
        h.undo.fingerprint(),
        h.base_fingerprint,
        "快速往返回原点不得标脏"
    );
    let back_tree = h.tree_value("device-1-param-knob");
    assert!(
        !back_tree.contains("已达下限") && !back_tree.contains("已达上限"),
        "回原点后不得残留撞界标记：{back_tree}"
    );

    // 一次完整拖动（不返回）⇒ 恰好一步撤销。
    let (cx, cy) = h.begin_drag("device-1-param-knob");
    h.drag_by(cx, cy, 40.0, 0.0);
    let (preview_value, _) = row_value(h.port.ui(), "reverb_size");
    assert!(
        preview_value > before + 0.2,
        "新拖动应实时预览：{preview_value}"
    );
    h.release();
    let committed = h.project_value("reverb_size");
    assert!(
        (committed - preview_value).abs() < 1e-4,
        "松手值应与预览一致，无瞬跳"
    );
    assert_eq!(h.undo.display().commit_count, h.base_commits + 1);
    h.undo.perform(UiAction::Undo);
    assert!((h.project_value("reverb_size") - before).abs() < f32::EPSILON);
    assert_eq!(h.undo.display().undone, base_undone + 1);
}
