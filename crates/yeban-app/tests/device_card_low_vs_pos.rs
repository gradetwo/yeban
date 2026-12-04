//! 任务单 `T-FIX-2005327`：设备卡参数按**设备类型 + 设备身份**绑定，重开/重投影
//! 从工程回填读数。
//!
//! 取代 `T-FIX-2004156` 的旧判据：旧卡片的 `POS / 4800Hz / LOW 2.4dB` 是整卡共用的
//! 静态格，点 EQ 卡的第二格实际转发 `device-param-changed("wavetable", "cutoff")`
//! （实机把 PolySynth `cutoff` 从 1200 写到 85）；重开工程也不回填。
//!
//! 三组判据：
//! 1. `.slint` 落点（红对照）：静态 `wt-*` / `eq-low-*` 与按设备名硬编码的回调全部
//!    消失；两枚旋钮都回传 `device_id`，第二枚走 `second_name`。
//! 2. 投影按类型：同一展示轨上的 PolySynth / EQ / Reverb 三张卡各自读到自己设备的
//!    第一 / 第二参数（`cutoff`、`eq_low_gain`、`reverb_size`），标签/值/单位不串。
//! 3. 活窗口身份 + 重开：拖 EQ 卡第二旋钮只改 `eq_low_freq`，同轨 PolySynth 的
//!    `cutoff` 不动；随后把工程读数改成 `cutoff=800` / `eq_low_gain=-12` 再
//!    `host::apply_view`，两张卡的 a11y 读数按新工程回填。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{BuiltinEffect, ViewState, builtin_effect_device};
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::EntityId;
use yeban_model::project::YebanProjectV1;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::port::{Permission, PointerButton};
use yeban_ui_test_port::render::{LivePort, report_line};
use yeban_ui_test_port::{Size, UiTestPort};

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_760_000_000_000;
const DRAG_PX: f64 = 12.0;

const LOWER_DOCK: &str = include_str!("../ui/lower_dock.slint");
const APP_SLINT: &str = include_str!("../ui/app.slint");

/// 展示轨：PolySynth（`cutoff` / `resonance`）+ EQ + Reverb。
///
/// `filled_project` 的 Lead 轨本来就有 PolySynth（`cutoff=1200` / `resonance=0.35`），
/// 这里再追加两台内置效果器；EQ 低架增益改成 −6 dB（实机报的“工程已识别 −6 dB”）。
fn project_with_three_cards() -> (YebanProjectV1, EntityId, EntityId, EntityId, EntityId) {
    let mut project = filled_project();
    let master = project.master_bus_track_id;
    let track_id = project
        .tracks
        .values()
        .find(|track| {
            track.id != master
                && track
                    .devices
                    .iter()
                    .any(|device| device.params.iter().any(|p| p.name == "cutoff"))
        })
        .map(|track| track.id)
        .expect("filled_project 必须有带 cutoff 的 PolySynth 轨");
    let synth_id = project.tracks.get(&track_id).expect("刚找到的轨").devices[0].id;

    let mut eq = builtin_effect_device(BuiltinEffect::Eq).expect("契约里必须有 EQ");
    let eq_id = eq.id;
    for param in &mut eq.params {
        if param.name == "eq_low_gain" {
            param.value = -6.0;
        }
        if param.name == "eq_low_freq" {
            param.value = 200.0;
        }
    }
    let reverb = builtin_effect_device(BuiltinEffect::Reverb).expect("契约里必须有 Reverb");
    let reverb_id = reverb.id;

    let track = project.tracks.get_mut(&track_id).expect("刚找到的轨");
    track.devices.push(eq);
    track.devices.push(reverb);
    project
        .tracks
        .get_mut(&master)
        .expect("主总线必须在")
        .devices
        .clear();
    project.validate().expect("三卡工程必须合法");
    (project, track_id, synth_id, eq_id, reverb_id)
}

fn model_param(
    project: &YebanProjectV1,
    track_id: EntityId,
    device_id: EntityId,
    name: &str,
) -> Option<f32> {
    project
        .tracks
        .get(&track_id)
        .and_then(|track| track.devices.iter().find(|device| device.id == device_id))
        .and_then(|device| {
            device
                .params
                .iter()
                .find(|param| param.name == name)
                .map(|param| param.value)
        })
}

/// 判据 1（红对照）：旧静态快控排与按设备名硬编码的转发必须消失。
#[test]
fn static_low_cutoff_cells_and_name_hardcoding_are_gone() {
    for forbidden in [
        "set-wt-pos",
        "set-wt-cutoff",
        "set-eq-low-gain",
        "wt-pos-val",
        "wt-cutoff-hz",
        "eq-low-gain-db",
        "dev_p1_touch",
        "dev_p2_touch",
        "device-param-changed(\"wavetable\"",
        "device-param-changed(\"eq\", \"eq_low_gain\"",
    ] {
        assert!(
            !LOWER_DOCK.contains(forbidden),
            "lower_dock.slint 仍含旧的静态/按名硬编码落点：{forbidden:?}"
        );
    }

    assert!(
        LOWER_DOCK.contains("root.device-params[idx].device_id"),
        "两枚参数旋钮都必须回传设备身份 device_id（当前源码没有）"
    );
    assert!(
        LOWER_DOCK.contains("root.device-params[idx].second_name"),
        "第二旋钮必须按第二可写参数名提交（当前源码没有）"
    );
    assert_eq!(
        LOWER_DOCK.matches("root.device-param-commit(").count(),
        2,
        "设备卡必须恰好两个参数旋钮提交点（第一 / 第二）；多出的按名旁路会让设备串台"
    );
    assert!(
        !APP_SLINT.contains("device-param-changed(\"wavetable\""),
        "app.slint 仍把设备卡参数硬编码到 wavetable 设备"
    );
}

/// 判据 2：同一轨三张卡按设备参数投影，标签/值/单位各归各的类型。
#[test]
fn cards_project_their_own_device_params_by_type() {
    let (project, _track_id, synth_id, eq_id, reverb_id) = project_with_three_cards();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    assert_eq!(view.devices.len(), 3, "展示轨必须有三张卡");

    let params = view.device_params();
    assert_eq!(params.len(), 3);

    // PolySynth：模型里的原拼写是 `cutoff`（引擎认，效果契约只认 `cutoff_hz`）。
    assert_eq!(params[0].device_id, synth_id.to_canonical_string());
    assert_eq!(params[0].name, "cutoff");
    assert_eq!(params[0].label, "低通截止频率");
    assert_eq!(params[0].value_text, "1200 Hz");
    assert_eq!(params[0].second_name, "resonance");
    assert_eq!(params[0].second_label, "谐振量");
    assert_eq!(params[0].second_value_text, "0.35");

    // EQ：第一 = 低架增益（−6 dB），第二 = 低架转折频率（不是 PolySynth cutoff）。
    assert_eq!(params[1].device_id, eq_id.to_canonical_string());
    assert_eq!(params[1].name, "eq_low_gain");
    assert_eq!(params[1].label, "低架增益");
    assert_eq!(params[1].value_text, "-6 dB");
    assert_eq!(params[1].second_name, "eq_low_freq");
    assert_eq!(params[1].second_label, "低架转折频率");
    assert_eq!(params[1].second_value_text, "200 Hz");
    assert!(
        !params[1].label.contains("截止"),
        "EQ 卡不许再显示 PolySynth 的截止标签"
    );

    // Reverb：第一 / 第二都是混响契约参数，⛔ 不再是 LOW / 4800Hz。
    assert_eq!(params[2].device_id, reverb_id.to_canonical_string());
    assert_eq!(params[2].name, "reverb_size");
    assert_eq!(params[2].label, "衰减长度");
    assert_eq!(params[2].value_text, "0.45");
    assert_eq!(params[2].second_name, "reverb_kind");
    assert_eq!(params[2].second_label, "空间类型");
    for label in [&params[2].label, &params[2].second_label] {
        assert!(
            !label.contains("低架") && !label.contains("低通截止"),
            "Reverb 卡混入了别的设备类型标签：{label:?}"
        );
    }
    report_line("[#2005327 ②] PolySynth / EQ / Reverb 三卡参数按类型各自投影");
}

fn live_with_three_cards() -> (
    LivePort<yeban_app::ui::MainWindow>,
    Rc<UndoPort>,
    EntityId,
    EntityId,
    EntityId,
    EntityId,
) {
    let (project, track_id, synth_id, eq_id, reverb_id) = project_with_three_cards();
    let mut view = ViewState::from_project(&project).expect("工程必须能投影");
    view.selected_track = Some(track_id.to_canonical_string());
    let scene = DemoScene::from_view(&view);
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<判据 T-FIX-2005327>".to_owned(),
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let mut live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("Tier-1 平台 + 主窗口");
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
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
    (live, port, track_id, synth_id, eq_id, reverb_id)
}

fn knob_value(port: &mut LivePort<yeban_app::ui::MainWindow>, id: &str) -> (String, String) {
    let tree = port.refresh_tree(None).expect("控件树");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("活窗口里必须有 {id}"));
    (node.value.clone().unwrap_or_default(), node.label.clone())
}

/// 判据 3：设备身份精确提交 + 重开后从工程回填。
#[test]
fn live_eq_second_knob_is_identity_bound_and_reopen_reads_the_project() {
    let (mut live, port, track_id, synth_id, eq_id, reverb_id) = live_with_three_cards();

    // 卡片先按初始工程显示：PolySynth cutoff 1200，EQ 低架 −6 dB，Reverb 0.45。
    let (synth_value, synth_label) = knob_value(&mut live, "device-0-param-knob");
    assert_eq!(synth_value, "1200", "PolySynth 卡首旋钮必须是 cutoff 1200");
    assert!(
        synth_label.contains("低通截止频率"),
        "PolySynth 卡首旋钮标签错：{synth_label:?}"
    );
    let (eq_value, eq_label) = knob_value(&mut live, "device-1-param-knob");
    assert_eq!(eq_value, "-6", "EQ 卡首旋钮必须是低架增益 −6 dB");
    assert!(
        eq_label.contains("低架增益"),
        "EQ 卡首旋钮标签错：{eq_label:?}"
    );
    let (reverb_value, reverb_label) = knob_value(&mut live, "device-2-param-knob");
    assert_eq!(reverb_value, "0.45", "Reverb 卡首旋钮必须是 reverb_size");
    assert!(
        reverb_label.contains("衰减长度"),
        "Reverb 卡首旋钮标签错：{reverb_label:?}"
    );

    // 拖 EQ 卡第二旋钮（eq_low_freq）：只改 EQ 的这一个参数，同轨 PolySynth 不动。
    let before_freq = model_param(
        &port.try_project().expect("工程可读"),
        track_id,
        eq_id,
        "eq_low_freq",
    )
    .expect("EQ 必须有 eq_low_freq");
    let (cx, cy, w2, h2) = {
        let tree = live.refresh_tree(None).expect("控件树");
        let knob = tree
            .find_by_id("device-1-param-2-knob")
            .expect("EQ 第二旋钮必须在树里");
        let bounds = knob.bounds.expect("旋钮必须有几何");
        (
            bounds.x as f64 + bounds.width as f64 / 2.0,
            bounds.y as f64 + bounds.height as f64 / 2.0,
            bounds.width as f64 / 2.0,
            bounds.height as f64 / 2.0,
        )
    };
    live.dispatch_pointer_down("device-1-param-2-knob", w2, h2, PointerButton::Left)
        .expect("按下 EQ 第二旋钮");
    live.dispatch_pointer_move(cx, cy - DRAG_PX)
        .expect("上移 12px");
    live.dispatch_pointer_up(PointerButton::Left).expect("释放");

    let project_after = port.try_project().expect("工程可读");
    let after_freq =
        model_param(&project_after, track_id, eq_id, "eq_low_freq").expect("EQ 必须有 eq_low_freq");
    assert!(
        after_freq > before_freq + 10.0,
        "EQ 第二旋钮拖动没有落盘：eq_low_freq {before_freq} → {after_freq}"
    );
    assert_eq!(
        model_param(&project_after, track_id, synth_id, "cutoff"),
        Some(1200.0),
        "拖 EQ 卡第二旋钮不许改同轨 PolySynth 的 cutoff"
    );
    assert_eq!(
        model_param(&project_after, track_id, eq_id, "eq_low_gain"),
        Some(-6.0),
        "拖 EQ 第二旋钮不许改同一台 EQ 的低架增益"
    );
    assert_eq!(
        model_param(&project_after, track_id, reverb_id, "reverb_size"),
        Some(0.45),
        "拖 EQ 卡旋钮不许碰 Reverb"
    );

    // 重开/重投影：另一份权威工程把 synth cutoff / EQ 增益改成新值，apply_view 后
    // 两张卡的 a11y 读数必须回填（旧卡片的静态 2.4dB / 4800Hz 在这里会露馅）。
    let mut reopened_project = project_after.clone();
    for track in reopened_project.tracks.values_mut() {
        for device in &mut track.devices {
            if device.id == synth_id {
                for param in &mut device.params {
                    if param.name == "cutoff" {
                        param.value = 800.0;
                    }
                }
            }
            if device.id == eq_id {
                for param in &mut device.params {
                    if param.name == "eq_low_gain" {
                        param.value = -12.0;
                    }
                }
            }
        }
    }
    let reopened = ViewState::from_project(&reopened_project).expect("重开工程必须能投影");
    host::apply_view(live.ui(), &reopened, WINDOW.width as f32, 0.0);
    live.refresh_tree(None).expect("重投影后的控件树");

    let (synth_after, _) = knob_value(&mut live, "device-0-param-knob");
    assert_eq!(synth_after, "800", "重开后 PolySynth cutoff 必须回填 800");
    let (eq_after, _) = knob_value(&mut live, "device-1-param-knob");
    assert_eq!(eq_after, "-12", "重开后 EQ 低架增益必须回填 −12 dB");

    report_line(&format!(
        "[#2005327 ③] EQ 第二旋钮 eq_low_freq {before_freq} → {after_freq}；重开回填 cutoff 800 / EQ −12"
    ));
}
