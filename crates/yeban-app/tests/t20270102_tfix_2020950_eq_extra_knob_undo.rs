//! T-FIX-2020950 / ISS-MYBAJYMJ-C2092D 回归：EQ 下排 extra（中频增益/频率/Q）
//! 旋钮 10px 小拖动后 Ctrl+Z 必须立即撤销，不得静默失效或要求点击空白处。
//!
//! 走 LivePort 真实指针/键盘事件与 Slint 焦点链（同一窗口串行覆盖，Slint
//! Tier-1 平台每线程只能安装一次）：
//! - extra 旋钮 10px 拖动落值、读数、历史栈、脏标志、保存落盘值；
//! - 立即 Ctrl+Z（不点击空白处）恢复原值/读数/历史/保存态，Ctrl+Y 重做；
//! - 上排主/第二旋钮 10px 拖动、extra 20px 拖动对照不回退；
//! - 点击 extra 旋钮后方向键提交，焦点路由不断，Ctrl+Z 仍可撤销。

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use slint::LogicalPosition;
use slint::platform::{Key, PointerEventButton};
use yeban_app::bridge::{
    BuiltinEffect, DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState, builtin_effect_device,
};
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::open::{ProjectOpenOptions, open_project_archive_file};
use yeban_app::save::save_archive_file;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::container::ProjectArchive;
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_model::{EntityId, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<yeban_app::ui::MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    track_id: EntityId,
    save_path: PathBuf,
}

fn temp_save_path() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("yeban-2020950-{nanos}.yeban"))
}

fn project_param(project: &YebanProjectV1, track_id: EntityId, param: &str) -> f32 {
    project
        .tracks
        .get(&track_id)
        .and_then(|track| track.devices.first())
        .and_then(|device| device.params.iter().find(|p| p.name == param))
        .map(|p| p.value)
        .unwrap_or_else(|| panic!("设备参数 {param} 必须存在"))
}

fn boot() -> Harness {
    let mut project = filled_project();
    let track_id = project
        .display_track_ids()
        .into_iter()
        .next()
        .expect("demo project must have display track");
    let track = project.tracks.get_mut(&track_id).expect("display track");
    track.devices.clear();
    let device = builtin_effect_device(BuiltinEffect::Eq).expect("EQ 必须可构造");
    track.devices.push(device);
    let track_id_text = track_id.to_canonical_string();
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        Some(&track_id_text),
        &HashSet::new(),
    )
    .expect("project view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("main window");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(520.0);
    port.ui().invoke_apply_dock_tab("devices".into());
    port.ui()
        .set_selected_track_id(track_id_text.as_str().into());
    let save_path = temp_save_path();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("probe", "ui-test", project.clone(), 1).expect("undo session"),
    ));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    host::wire_clip_scope(port.ui(), Rc::clone(&live_view), Some(Rc::clone(&undo)));
    host::wire_undo(port.ui(), &undo);
    host::wire_quit_guard(port.ui(), &undo);
    host::wire_edit_surfaces(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(
        port.ui(),
        Rc::clone(&context),
        Some(Rc::clone(&undo)),
        None,
        None,
    );
    host::wire_input(port.ui(), Rc::clone(&context));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::apply_opened_project_save_status(port.ui(), Some(&save_path));
    port.ui().invoke_focus_shortcut_layer();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");
    let _ = port.window().capture().expect("warm capture");
    Harness {
        port,
        undo,
        track_id,
        save_path,
    }
}

fn knob_center(h: &mut Harness, id: &str) -> LogicalPosition {
    let tree = h.port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("knob {id} missing"));
    let b = node.bounds.expect("knob bounds");
    assert!(b.width > 0 && b.height > 0, "knob {id} zero size");
    LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    )
}

fn drag_knob(h: &mut Harness, id: &str, dx: f32, dy: f32) {
    let start = knob_center(h, id);
    h.port
        .window()
        .pointer_down(start, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after down");
    for step in 1..=5 {
        let t = step as f32 / 5.0;
        h.port
            .window()
            .pointer_move(LogicalPosition::new(start.x + dx * t, start.y + dy * t));
        h.port.window().request_redraw();
    }
    h.port.window().pointer_up(
        LogicalPosition::new(start.x + dx, start.y + dy),
        PointerEventButton::Left,
    );
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after up");
    yeban_app::ui_scheduler::pump();
}

fn ctrl_z(port: &Port) {
    port.window().key_press(Key::Control);
    port.window().type_char('z');
    port.window().key_release(Key::Control);
    port.window().request_redraw();
    yeban_app::ui_scheduler::pump();
}

fn ctrl_y(port: &Port) {
    port.window().key_press(Key::Control);
    port.window().type_char('y');
    port.window().key_release(Key::Control);
    port.window().request_redraw();
    yeban_app::ui_scheduler::pump();
}

fn extra_row(h: &Harness, param: &str) -> (usize, f32, String) {
    let extra = h.port.ui().get_device_extra_params();
    use slint::Model as _;
    let inner = extra.row_data(0).expect("device 0 extra row");
    for j in 0..inner.row_count() {
        let row = inner.row_data(j).expect("extra param row");
        if row.name.as_str() == param {
            return (j, row.value, row.value_text.to_string());
        }
    }
    panic!("extra param {param} missing in rack");
}

fn param_now(h: &Harness, param: &str) -> f32 {
    h.undo
        .with_project(|project| project_param(project, h.track_id, param))
        .expect("project")
}

fn save_snapshot(h: &Harness) {
    let project = h.undo.project();
    let archive = ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    save_archive_file(&archive, &h.save_path).expect("save archive");
}

fn saved_param(h: &Harness, param: &str) -> f32 {
    let reopened = open_project_archive_file(&h.save_path, &ProjectOpenOptions::default())
        .expect("reopen archive")
        .project;
    project_param(&reopened, h.track_id, param)
}

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() <= 1e-4,
        "{what}: expected {expected}, got {actual}"
    );
}

fn extra_knob_id(h: &Harness, param: &str) -> String {
    let (j, _, _) = extra_row(h, param);
    format!("device-0-extra-param-{j}-knob")
}

fn assert_clean(h: &Harness, what: &str) {
    let status = h.port.ui().get_save_status().to_string();
    assert!(
        (status.contains("已保存") || status.contains("已打开")) && !status.contains("未保存改动"),
        "{what}: clean status expected, got {status:?}"
    );
    assert!(
        h.port.ui().get_save_succeeded(),
        "{what}: save cell should be green"
    );
}

fn assert_dirty(h: &Harness, what: &str) {
    let status = h.port.ui().get_save_status().to_string();
    assert!(
        status.contains("有未保存改动"),
        "{what}: dirty status expected, got {status:?}"
    );
    assert!(
        !h.port.ui().get_save_succeeded(),
        "{what}: save cell must not be green"
    );
}

/// 验一个旋钮的一次拖动 + 立即撤销/重做 + 保存落盘一致性。
fn verify_knob_drag_undo(h: &mut Harness, label: &str, knob_id: &str, param: &str, px: f32) {
    let before = param_now(h, param);
    let is_extra = knob_id.contains("extra-param");
    let before_text = if is_extra {
        extra_row(h, param).2
    } else {
        String::new()
    };
    assert_eq!(
        h.port.ui().get_undo_depth(),
        0,
        "{label}: starts clean stack"
    );
    assert_clean(h, &format!("{label} initial"));

    drag_knob(h, knob_id, 0.0, -px);
    let after = param_now(h, param);
    let (after_rack, after_text) = if is_extra {
        let (_, rack, text) = extra_row(h, param);
        (rack, text)
    } else {
        (0.0, String::new())
    };
    let min_delta = if px >= 20.0 { 2.0 } else { 0.5 };
    assert!(
        (after - before).abs() > min_delta,
        "{label}: {px}px drag must change project value, before={before} after={after}"
    );
    if is_extra {
        assert_close(
            after_rack,
            after,
            &format!("{label} rack readback after drag"),
        );
        assert_ne!(after_text, before_text, "{label}: readout text must change");
    }
    assert_eq!(
        h.port.ui().get_undo_depth(),
        1,
        "{label}: one history entry expected"
    );
    assert_dirty(h, &format!("{label} after drag"));
    save_snapshot(h);
    assert_close(
        saved_param(h, param),
        after,
        &format!("{label} disk snapshot after drag"),
    );

    // 不点击空白处，立即 Ctrl+Z。
    ctrl_z(&h.port);
    let undone = param_now(h, param);
    assert_close(undone, before, &format!("{label} immediate Ctrl+Z"));
    if is_extra {
        let (_, undone_rack, undone_text) = extra_row(h, param);
        assert_close(
            undone_rack,
            before,
            &format!("{label} rack readback after undo"),
        );
        assert_eq!(
            undone_text, before_text,
            "{label}: readout text must restore"
        );
    }
    assert_eq!(
        h.port.ui().get_undo_depth(),
        0,
        "{label}: undo depth after Ctrl+Z"
    );
    assert_clean(h, &format!("{label} after Ctrl+Z"));

    // Ctrl+Y 重做 + 保存落盘一致；再撤销不改写已保存文件。
    ctrl_y(&h.port);
    let redone = param_now(h, param);
    assert_close(redone, after, &format!("{label} Ctrl+Y redo"));
    assert_eq!(h.port.ui().get_undo_depth(), 1, "{label}: redo depth");
    assert_dirty(h, &format!("{label} after redo"));
    if is_extra {
        let (_, redone_rack, redone_text) = extra_row(h, param);
        assert_close(
            redone_rack,
            after,
            &format!("{label} rack readback after redo"),
        );
        assert_eq!(redone_text, after_text, "{label}: readout text after redo");
    }
    save_snapshot(h);
    assert_close(
        saved_param(h, param),
        after,
        &format!("{label} disk snapshot after redo"),
    );
    ctrl_z(&h.port);
    assert_close(param_now(h, param), before, &format!("{label} second undo"));
    assert_close(
        saved_param(h, param),
        after,
        &format!("{label} disk stays saved redo value"),
    );
}

#[test]
fn eq_extra_knob_small_drag_immediate_ctrl_z_and_controls() {
    let mut h = boot();

    // 1) 下排三枚 extra 旋钮（中频增益/中频频率/中频 Q）10px 小拖动。
    for param in ["eq_mid_gain", "eq_mid_freq", "eq_mid_q"] {
        let knob_id = extra_knob_id(&h, param);
        verify_knob_drag_undo(
            &mut h,
            &format!("extra 10px {param}"),
            &knob_id,
            param,
            10.0,
        );
    }

    // 2) 上排主/第二旋钮 10px 与 20px 拖动对照不回退。
    for (label, knob_id, param) in [
        ("upper primary", "device-0-param-knob", "eq_low_gain"),
        ("upper second", "device-0-param-2-knob", "eq_low_freq"),
    ] {
        for px in [10.0_f32, 20.0_f32] {
            verify_knob_drag_undo(&mut h, &format!("{label} {px}px"), knob_id, param, px);
        }
    }

    // 3) extra 20px 拖动对照不回退。
    let gain_knob = extra_knob_id(&h, "eq_mid_gain");
    verify_knob_drag_undo(
        &mut h,
        "extra 20px eq_mid_gain",
        &gain_knob,
        "eq_mid_gain",
        20.0,
    );

    // 4) 点击 extra 旋钮聚焦后方向键提交：焦点不得因模型重建丢失，Ctrl+Z 立即生效。
    let before = param_now(&h, "eq_mid_gain");
    let c = knob_center(&mut h, &gain_knob);
    h.port.window().pointer_down(c, PointerEventButton::Left);
    h.port.window().pointer_up(c, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("after click");
    yeban_app::ui_scheduler::pump();
    assert!(
        !h.port.ui().get_shortcut_layer_focused(),
        "click focuses knob scope"
    );

    h.port.window().type_char('\u{F700}'); // UpArrow
    h.port.window().request_redraw();
    yeban_app::ui_scheduler::pump();
    let after = param_now(&h, "eq_mid_gain");
    assert!(
        after > before,
        "focused extra knob arrow must commit: {before} -> {after}"
    );
    assert_eq!(h.port.ui().get_undo_depth(), 1);

    ctrl_z(&h.port);
    assert_close(
        param_now(&h, "eq_mid_gain"),
        before,
        "Ctrl+Z after knob-focused commit",
    );
    assert_eq!(h.port.ui().get_undo_depth(), 0);
    assert_clean(&h, "after focused extra knob undo");

    // 撤销后的重投影同样不得摧毁旋钮焦点：再次方向键仍提交并可撤销。
    h.port.window().type_char('\u{F700}');
    h.port.window().request_redraw();
    yeban_app::ui_scheduler::pump();
    assert!(
        param_now(&h, "eq_mid_gain") > before,
        "focus must survive undo reprojection"
    );
    ctrl_z(&h.port);
    assert_close(param_now(&h, "eq_mid_gain"), before, "second Ctrl+Z");

    let _ = std::fs::remove_file(&h.save_path);
}
