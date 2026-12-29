//! T-FIX-2020292：Noise Gate 设备卡 10 参数可达、模式切换落点与 Ducker 接通 DSP。
//! 真实 LivePort 窗口 + 真实设备机架回调；修复前效果器页脚「切换」误开音色面板且后 4 参数不可达。

use std::cell::RefCell;
use std::collections::HashSet;
use std::f32::consts::PI;
use std::rc::Rc;

use yeban_app::bridge::{
    BuiltinEffect, DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState, builtin_effect_device,
    demo_project,
};
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_dsp::gate::{GateMode, NoiseGate};
use yeban_model::EntityId;
use yeban_model::samples::demo_project_assets;
use yeban_render::inserts::InsertChain;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

type Port = LivePort<yeban_app::ui::MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    track_id: EntityId,
    device_id: EntityId,
}

fn boot(size: (u32, u32)) -> Harness {
    let mut project = demo_project();
    let track = project
        .tracks
        .values_mut()
        .find(|track| track.name == "鼓")
        .expect("演示工程必须有鼓轨");
    track.devices.clear();
    track
        .devices
        .push(builtin_effect_device(BuiltinEffect::NoiseGate).expect("Noise Gate 必须可插入"));
    let track_id = track.id;
    let device_id = track.devices[0].id;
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
    let mut port = LivePort::new(
        Size::new(size.0, size.1),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("主窗口");
    {
        let ui = port.ui();
        host::apply_view(ui, &view, size.0 as f32, 0.0);
        ui.set_selected_track_id(track_id_text.as_str().into());
    }
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t20261229_gate_gui", "test", project.clone(), 1).expect("undo"),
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
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(320.0);
    port.ui().invoke_apply_dock_tab("devices".into());
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("初始设备机架控件树");
    Harness {
        port,
        undo,
        track_id,
        device_id,
    }
}

fn click_center(port: &mut Port, element_id: &str) {
    let tree = port.refresh_tree(None).expect("重抓控件树");
    let node = tree
        .find_by_id(element_id)
        .unwrap_or_else(|| panic!("{element_id} 必须在活控件树里"));
    let bounds = node.bounds.expect("被点元素必须有几何");
    let (cx, cy) = (
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
    );
    port.dispatch_pointer_down(element_id, cx, cy, PointerButton::Left)
        .unwrap_or_else(|e| panic!("{element_id} 必须能按下：{e}"));
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("元素必须能抬起");
}

fn gate_param(harness: &Harness, name: &str) -> Option<f32> {
    harness.undo.with_project(|project| {
        project
            .tracks
            .get(&harness.track_id)?
            .devices
            .iter()
            .find(|device| device.id == harness.device_id)?
            .params
            .iter()
            .find(|param| param.name == name)
            .map(|param| param.value)
    })?
}

fn gate_device(harness: &Harness) -> yeban_model::DeviceDefinition {
    harness
        .undo
        .with_project(|project| {
            project
                .tracks
                .get(&harness.track_id)?
                .devices
                .iter()
                .find(|device| device.id == harness.device_id)
                .cloned()
        })
        .flatten()
        .expect("gate 设备必须仍在工程里")
}

fn editor_param_controls() -> Vec<String> {
    let mut ids = Vec::new();
    for index in [0usize, 1, 2, 3, 4, 5, 7, 8, 9] {
        ids.push(format!("device-0-editor-param-{index}-knob"));
    }
    for mode in 0..3 {
        ids.push(format!("device-0-gate-mode-{mode}"));
    }
    ids
}

fn bounds_tuple(rect: yeban_ui_test_port::Rect) -> (i32, i32, u32, u32) {
    (rect.x, rect.y, rect.width, rect.height)
}

fn inside(editor: (i32, i32, u32, u32), control: yeban_ui_test_port::Rect) -> bool {
    let (cx, cy, cw, ch) = bounds_tuple(control);
    let (ex, ey, ew, eh) = editor;
    let ex2 = i64::from(ex) + i64::from(ew);
    let ey2 = i64::from(ey) + i64::from(eh);
    let cx2 = i64::from(cx) + i64::from(cw);
    let cy2 = i64::from(cy) + i64::from(ch);
    cx >= ex && cy >= ey && cx2 <= ex2 && cy2 <= ey2
}

fn dsp_rms(params: yeban_dsp::gate::NoiseGateParams) -> f32 {
    let mut gate = NoiseGate::new(params, 48_000.0);
    let mut samples: Vec<f32> = (0..4800)
        .map(|i| 0.5 * (2.0 * PI * 440.0 * i as f32 / 48_000.0).sin())
        .collect();
    let _ = gate.process_mono(&mut samples);
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
}

#[test]
fn noise_gate_card_exposes_all_ten_params_and_ducker_reaches_dsp() {
    let mut harness = boot((1600, 1000));
    let tree = harness.port.refresh_tree(None).expect("控件树");
    assert!(
        tree.find_by_id("device-0-params-button").is_some(),
        "效果器页脚按钮必须是「全部参数」而不是音色「切换」"
    );
    assert!(
        tree.find_by_id("device-0-switch-button").is_none(),
        "Noise Gate 卡片不得再暴露会误开音色面板的切换按钮"
    );
    click_center(&mut harness.port, "device-0-params-button");
    let menu_open = harness.port.ui().get_dock_instrument_menu_open();
    let tree = harness.port.refresh_tree(None).expect("编辑器控件树");
    assert!(!menu_open, "点全部参数不得打开轨道音色面板");
    assert!(
        tree.find_by_id("timbre-menu").is_none(),
        "timbre-menu 不得出现"
    );
    let editor_rect = tree
        .find_by_id("device-param-editor")
        .and_then(|node| node.bounds)
        .expect("device-param-editor 必须打开且有几何");
    let editor = bounds_tuple(editor_rect);
    let mut controls = Vec::new();
    for id in editor_param_controls() {
        let node = tree
            .find_by_id(&id)
            .unwrap_or_else(|| panic!("缺参数控件 {id}（10 个参数必须全部可达）"));
        let bounds = node.bounds.unwrap_or_else(|| panic!("{id} 必须有几何"));
        assert!(
            inside(editor, bounds),
            "{id} 超出编辑面: {bounds:?} editor={editor:?}"
        );
        controls.push((id, bounds));
    }
    assert_eq!(
        controls.len(),
        12,
        "9 个旋钮 + 3 个模式按钮覆盖全部 10 个参数（模式参数用三段按钮）"
    );

    // 模式切换：只提交 gate_mode=2 -> Ducker，不打开音色菜单。
    click_center(&mut harness.port, "device-0-gate-mode-2");
    assert!(
        !harness.port.ui().get_dock_instrument_menu_open(),
        "模式切换不得打开音色面板"
    );
    let mode = gate_param(&harness, "gate_mode").expect("gate_mode 必须存在");
    assert!(
        (mode - 2.0).abs() < f32::EPSILON,
        "Ducker 模式必须写入工程，实际 {mode}"
    );
    let extra = harness.port.ui().get_device_extra_params();
    let row = slint::Model::row_data(&extra, 0).expect("extra row");
    let mode_view = (0..slint::Model::row_count(&row))
        .filter_map(|i| slint::Model::row_data(&row, i))
        .find(|ep| ep.name == "gate_mode")
        .expect("gate_mode 视图项");
    assert!(
        (mode_view.value - 2.0).abs() < f32::EPSILON,
        "UI 回读 gate_mode 必须为 2.0，实际 {}",
        mode_view.value
    );

    // 真实旋钮拖动：在编辑面拖高侧链高通截止，回读工程并校验 DSP 参数投影。
    let hpf_bounds = controls
        .iter()
        .find(|(id, _)| id == "device-0-editor-param-7-knob")
        .map(|(_, bounds)| *bounds)
        .expect("hpf knob");
    let tree = harness.port.refresh_tree(None).expect("拖前控件树");
    let hpf_node = tree
        .find_by_id("device-0-editor-param-7-knob")
        .expect("hpf knob node");
    let hpf_bounds = hpf_node.bounds.unwrap_or(hpf_bounds);
    let (cx, cy) = (
        f64::from(hpf_bounds.x) + f64::from(hpf_bounds.width) / 2.0,
        f64::from(hpf_bounds.y) + f64::from(hpf_bounds.height) / 2.0,
    );
    harness
        .port
        .dispatch_pointer_down(
            "device-0-editor-param-7-knob",
            f64::from(hpf_bounds.width) / 2.0,
            f64::from(hpf_bounds.height) / 2.0,
            PointerButton::Left,
        )
        .expect("按下 hpf 旋钮");
    for step in 1..=4 {
        harness
            .port
            .dispatch_pointer_move(cx, cy - 24.0 * f64::from(step) / 4.0)
            .expect("拖动 hpf 旋钮");
    }
    harness
        .port
        .dispatch_pointer_up(PointerButton::Left)
        .expect("松开 hpf 旋钮");
    let hpf = gate_param(&harness, "gate_hpf_hz").expect("gate_hpf_hz");
    assert!(
        hpf > 20.0,
        "拖动后 gate_hpf_hz 必须离开旁通值并写入工程，实际 {hpf}"
    );

    let device = gate_device(&harness);
    let chain = InsertChain::from_devices(&[device], 48_000, 120.0);
    let projected = chain
        .gate()
        .first()
        .copied()
        .expect("渲染链必须投影出 NoiseGate");
    assert_eq!(
        projected.mode,
        GateMode::Ducker,
        "工程模式必须投影为 DSP 的 Ducker"
    );
    assert!(
        (projected.hpf_hz - hpf).abs() < 0.01,
        "DSP 侧链高通必须与工程回读一致：project={hpf}, dsp={}",
        projected.hpf_hz
    );

    // 真 DSP 渲染对照：同一信号，Ducker 必须把 0.5 幅度正弦压低到 Gate 通过态之下。
    let mut gate_mode = projected;
    gate_mode.mode = GateMode::Gate;
    let rms_ducker = dsp_rms(projected);
    let rms_gate = dsp_rms(gate_mode);
    assert!(
        rms_ducker < rms_gate * 0.2,
        "Ducker 必须真实改变 DSP 输出：ducker_rms={rms_ducker}, gate_rms={rms_gate}"
    );

    let png = harness.port.capture_png().expect("修复后截图");
    std::fs::write(
        std::env::temp_dir().join(format!(
            "yeban_t20261229_gate_after_{}.png",
            std::process::id()
        )),
        png,
    )
    .expect("write png");
    let _ = demo_project_assets();
}

#[test]
fn editor_fits_without_clipping_at_minimum_window_150_percent() {
    let mut harness = boot((1200, 700));
    click_center(&mut harness.port, "device-0-params-button");
    let tree = harness
        .port
        .refresh_tree(None)
        .expect("min 窗口编辑器控件树");
    let editor = bounds_tuple(
        tree.find_by_id("device-param-editor")
            .and_then(|node| node.bounds)
            .expect("editor bounds"),
    );
    for id in editor_param_controls() {
        let node = tree
            .find_by_id(&id)
            .unwrap_or_else(|| panic!("1200x700/150% 下缺参数控件 {id}"));
        let bounds = node.bounds.unwrap_or_else(|| panic!("{id} 无几何"));
        assert!(
            inside(editor, bounds),
            "1200x700 下 {id} 超出编辑面被裁切: bounds={bounds:?} editor={editor:?}"
        );
    }
}
