//! T-FIX-2016743（裁决 3931 F-01）：停止态武装 Touch 轨的 UIA 声相写入。
//!
//! 缺陷：`commit_mixer_pan` 只在播放中才为武装泳道写 touch 点位；停止时 UIA
//! `SetValue` 只提交静态值，而 `track_pan_values`（UIA 读回源）恒取自动化求值，
//! 读回仍为旧自动化值，名称却已是新值，造成 name/value 分叉。
//! 修复后：武装 Touch 泳道在停止态也按 touch 写入生成自动化点位，读回即设置值。
//!
//! 覆盖（Tier-1 LivePort 真实主窗口，走与 `run_gui` 相同的 `wire_edit_surfaces`）：
//! 1. 停止态 + 武装 Touch：`SetValue(60)` 后泳道 tick 0 点位变为 0.6、静态声相
//!    变为 0.6、自动化求值变为 0.6，UI 模型 `track_pan_values` / `track_pans`
//!    读回一致（0.6 / "R60"）；
//! 2. 一次 Ctrl+Z 撤销静态值与点位（同一提交）；
//! 3. 停止态 + 未武装（Off）：`SetValue(60)` 只改静态值，泳道点位原封不动。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::engine_host::EngineHost;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host::{self, SaveStatus};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_engine::transport::TransportState;
use yeban_model::{AutomationTarget, AutomationWriteMode};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

struct DecliningPicker;

impl FilePicker for DecliningPicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }
}

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    engine: Rc<RefCell<EngineHost>>,
}

fn pan_points(undo: &UndoPort) -> Vec<(u64, f32)> {
    undo.with_project(|project| {
        let track = project
            .tracks
            .values()
            .find(|track| track.name == "贝斯")
            .expect("演示工程有贝斯轨");
        let target = AutomationTarget::TrackPan { track_id: track.id };
        let lane = track
            .automation_lanes
            .get(&target)
            .expect("贝斯轨声相泳道存在");
        let mut points: Vec<(u64, f32)> = lane
            .points
            .values()
            .map(|point| (point.tick, point.value))
            .collect();
        points.sort_by_key(|point| point.0);
        points
    })
    .expect("读回工程")
}

fn bass_static_pan(undo: &UndoPort) -> f32 {
    undo.with_project(|project| {
        project
            .tracks
            .values()
            .find(|track| track.name == "贝斯")
            .expect("演示工程有贝斯轨")
            .pan
    })
    .expect("读回工程")
}

fn setup(write_mode: AutomationWriteMode) -> Harness {
    let mut project = demo_project();
    {
        let track = project
            .tracks
            .values_mut()
            .find(|track| track.name == "贝斯")
            .expect("演示工程有贝斯轨");
        let target = AutomationTarget::TrackPan { track_id: track.id };
        let lane = track
            .automation_lanes
            .get_mut(&target)
            .expect("贝斯轨声相泳道存在");
        lane.write_mode = write_mode;
        assert!(lane.read_enabled, "贝斯声相泳道读开关须启用");
    }
    let view = ViewState::from_project(&project).expect("演示工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session = UndoSession::open("2016743-uia-pan-touch", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    let project = Rc::new(RefCell::new(project));
    let mut engine = EngineHost::new();
    engine.reload(&project.borrow(), 0).expect("引擎重建");
    engine.stop();
    let engine = Rc::new(RefCell::new(engine));
    let context = Rc::new(RefCell::new(InputContext::new()));

    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    host::wire_transport(
        port.ui(),
        Rc::clone(&engine),
        Some(Rc::clone(&project)),
        Some(Rc::clone(&undo)),
    );
    host::wire_save(
        port.ui(),
        SaveStatus {
            target: None,
            project: Rc::clone(&project),
        },
        None,
        Rc::new(DecliningPicker),
        None,
    );
    host::wire_keys(
        port.ui(),
        context,
        Some(Rc::clone(&undo)),
        Some(Rc::clone(&engine)),
        Some(Rc::clone(&project)),
    );
    host::apply_transport(port.ui(), engine.borrow().transport());
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");
    Harness { port, undo, engine }
}

fn ctrl_z(ui: &MainWindow) -> bool {
    ui.invoke_focus_shortcut_layer();
    ui.invoke_key_action(
        "\u{1a}".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    )
}

/// 混音台里贝斯轨的序号（演示工程轨序：鼓、贝斯、铺底、主音、弦乐、打击）。
fn bass_mixer_index(harness: &Harness) -> i32 {
    let ids = harness.port.ui().get_track_ids();
    let bass_id = harness
        .undo
        .with_project(|project| {
            project
                .tracks
                .values()
                .find(|track| track.name == "贝斯")
                .expect("演示工程有贝斯轨")
                .id
                .to_canonical_string()
        })
        .expect("读回工程");
    (0..ids.row_count())
        .find(|index| {
            ids.row_data(*index)
                .is_some_and(|id| id.as_str() == bass_id.as_str())
        })
        .expect("混音台须含贝斯轨") as i32
}

#[test]
fn stopped_armed_touch_uia_pan_write_records_touch_point() {
    let harness = setup(AutomationWriteMode::Touch);
    let ui = harness.port.ui();
    assert!(!ui.get_playing(), "测试须在停止态进行");
    assert_eq!(
        harness.engine.borrow().transport().state,
        TransportState::Stopped,
        "引擎走带须为停止态"
    );
    assert_eq!(ui.get_playhead_ticks(), 0, "游标须在 tick 0");
    assert_eq!(
        pan_points(&harness.undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "起手贝斯声相泳道须为 A7/A8/A9 三点"
    );
    let old_pan = bass_static_pan(&harness.undo);
    assert_ne!(
        old_pan.to_bits(),
        0.6f32.to_bits(),
        "起手静态声相不得已是 0.6"
    );

    let index = bass_mixer_index(&harness);
    ui.invoke_mixer_pan_a11y_set_value(index, 60.0);
    harness.port.window().request_redraw();
    let _ = harness.port.window().capture().expect("写入后重绘");

    assert_eq!(
        pan_points(&harness.undo),
        vec![(0, 0.6), (960, 0.0), (2880, 1.0)],
        "停止态武装 Touch 写入须在游标 tick 0 生成 touch 点位"
    );
    assert_eq!(bass_static_pan(&harness.undo), 0.6, "静态声相须为设置值");
    let evaluated = harness
        .undo
        .with_project(|project| {
            let track = project
                .tracks
                .values()
                .find(|track| track.name == "贝斯")
                .expect("演示工程有贝斯轨");
            project
                .automation_value_at(&AutomationTarget::TrackPan { track_id: track.id }, 0)
                .expect("自动化求值")
        })
        .expect("读回工程");
    assert_eq!(evaluated, Some(0.6), "自动化求值（UIA 读回源）须为设置值");
    let values = ui.get_track_pan_values();
    assert_eq!(
        values
            .row_data(index as usize)
            .expect("声相值模型须有贝斯行"),
        0.6,
        "UIA RangeValue 读回须为设置值"
    );
    let pans = ui.get_track_pans();
    assert_eq!(
        pans.row_data(index as usize)
            .expect("声相文本模型须有贝斯行")
            .as_str(),
        "R60",
        "accessible-name 须与读回值一致"
    );

    assert!(ctrl_z(ui), "Ctrl+Z 须被受理");
    assert_eq!(
        pan_points(&harness.undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "一次撤销须还原点位"
    );
    assert_eq!(
        bass_static_pan(&harness.undo),
        old_pan,
        "一次撤销须还原静态声相"
    );
}

#[test]
fn stopped_unarmed_uia_pan_write_leaves_lane_alone() {
    let harness = setup(AutomationWriteMode::Off);
    let ui = harness.port.ui();
    assert!(!ui.get_playing(), "测试须在停止态进行");
    assert_eq!(
        harness.engine.borrow().transport().state,
        TransportState::Stopped,
        "引擎走带须为停止态"
    );
    let index = bass_mixer_index(&harness);
    ui.invoke_mixer_pan_a11y_set_value(index, 60.0);
    harness.port.window().request_redraw();
    let _ = harness.port.window().capture().expect("写入后重绘");

    assert_eq!(
        pan_points(&harness.undo),
        vec![(0, -1.0), (960, 0.0), (2880, 1.0)],
        "未武装轨写入不得改动泳道点位"
    );
    assert_eq!(
        bass_static_pan(&harness.undo),
        0.6,
        "未武装轨静态声相仍须为设置值"
    );
}
