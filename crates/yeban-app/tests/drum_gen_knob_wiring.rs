//! T-FIX-1142：鼓机大旋钮 / 设备卡参数旋钮的活窗口判据。
//!
//! 鼓机：强度旋钮必须真的在活窗口里（role=slider、≥56px），指针从旋钮中心向上拖
//! 60px（80 + 50 = 130 ⇒ 钳到 100），松手只生成一次，文本格同步为 "100"。
//! 文本 → 旋钮：直接走 `edited` 回调注入 "75"，旋钮值必须变 75；旋钮 changed
//! 只改文本、不生成半成品。
//!
//! 设备卡：活下坞里，带可写参数的设备必须出现 `device-{slot}-param-knob` 的
//! `role=slider` 节点；纯文本摘要行明确是只读 Text。

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, Model};
use yeban_app::bridge::{BuiltinEffect, ViewState, builtin_effect_device};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1600, 920);
const NOW_MS: u64 = 1_700_000_000_000;

struct Fixture {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_console_tab(0)
    }

    /// `console_tab` 决定下坞默认页签（0=钢琴卷帘 / 1=混音台 / 2=设备）。
    /// 设备卡只在下坞的「设备」页在场 ⇒ 设备旋钮判据必须用 2 建窗。
    fn with_console_tab(console_tab: i32) -> Self {
        Self::with_project(filled_project(), console_tab)
    }

    fn with_project(project: yeban_model::YebanProjectV1, console_tab: i32) -> Self {
        let undo = Rc::new(UndoPort::new(
            UndoSession::open("<drum-knob>", "yeban-app", project.clone(), NOW_MS)
                .expect("撤销会话必须能打开"),
        ));
        let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
        let scene = DemoScene::from_view(&view);
        let view = Rc::new(RefCell::new(view));
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window_with_console_tab(&view.borrow(), &scene, console_tab)
        })
        .expect("Tier-1 平台 + 生产窗口构造入口");
        host::wire_drum_gen_dialog(port.ui(), Some(Rc::clone(&undo)));
        port.ui().invoke_open_drum_gen();
        assert!(port.ui().get_drum_gen_open(), "打开回调必须真的开窗");
        Self { port, undo }
    }
}

fn clip_count(undo: &UndoPort) -> usize {
    undo.project().clip_pool.len()
}

#[test]
fn intensity_knob_is_a_live_slider_and_one_drag_generates_once() {
    let fixture = Fixture::new();
    let ui = fixture.port.ui().clone_strong();
    let before = clip_count(&fixture.undo);

    let mut port = fixture.port;
    port.refresh_tree(None).expect("抓活窗口几何");
    let node = port
        .tree()
        .find_by_id("drum-gen-intensity-knob")
        .expect("活窗口里必须有强度大旋钮");
    assert_eq!(node.role.to_string(), "slider", "旋钮必须是 role=slider");
    let bounds = node.bounds.expect("旋钮必须有几何");
    assert!(
        bounds.width >= 56 && bounds.height >= 56,
        "大旋钮不得小于 56×56，实为 {}×{}",
        bounds.width,
        bounds.height
    );

    port.dispatch_pointer_down(
        "drum-gen-intensity-knob",
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .expect("旋钮按下");
    port.dispatch_pointer_move(
        f64::from(bounds.x) + f64::from(bounds.width) / 2.0,
        f64::from(bounds.y) + f64::from(bounds.height) / 2.0 - 60.0,
    )
    .expect("旋钮上拖 60px");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("旋钮松手");

    assert_eq!(ui.get_drum_gen_intensity(), "100", "文本格必须与旋钮同步");
    assert!(
        ui.get_drum_gen_intensity_value() >= 99.0,
        "旋钮值必须真的到顶"
    );
    assert_eq!(
        clip_count(&fixture.undo),
        before + 1,
        "松手必须恰好生成一条片段（changed 阶段不得生成半成品）"
    );
    assert!(
        ui.get_drum_gen_open(),
        "旋钮提交走 preview-once，弹窗应留着"
    );
}

#[test]
fn text_edit_syncs_knob_without_generating_and_knob_change_only_updates_text() {
    let fixture = Fixture::new();
    let ui = fixture.port.ui().clone_strong();
    let before = clip_count(&fixture.undo);

    ui.invoke_drum_gen_intensity_text_edited("75".into());
    assert!((ui.get_drum_gen_intensity_value() - 75.0).abs() < 0.01);
    assert_eq!(clip_count(&fixture.undo), before, "text-edited 不得生成");

    ui.invoke_drum_gen_complexity_knob_changed(35.0);
    assert_eq!(ui.get_drum_gen_complexity(), "35");
    assert_eq!(clip_count(&fixture.undo), before, "changed 不得生成");
}

#[test]
fn knob_click_only_focuses_then_arrows_preview_and_enter_commits_once() {
    let fixture = Fixture::new();
    let ui = fixture.port.ui().clone_strong();
    let before = clip_count(&fixture.undo);

    let mut port = fixture.port;
    port.refresh_tree(None).expect("抓活窗口几何");
    let bounds = port
        .tree()
        .find_by_id("drum-gen-intensity-knob")
        .expect("活窗口里必须有强度大旋钮")
        .bounds
        .expect("旋钮必须有几何");
    port.dispatch_pointer_down(
        "drum-gen-intensity-knob",
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .expect("旋钮按下（只为拿焦点）");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("旋钮松开");
    assert_eq!(
        clip_count(&fixture.undo),
        before,
        "单纯点击只拿焦点，不得当成一次提交"
    );

    let text_before = ui.get_drum_gen_intensity();
    port.window().key_press(slint::platform::Key::UpArrow);
    port.window().key_press(slint::platform::Key::UpArrow);
    assert_eq!(
        clip_count(&fixture.undo),
        before,
        "方向键只走预览读数，不得生成半成品"
    );
    assert_ne!(
        ui.get_drum_gen_intensity(),
        text_before,
        "方向键必须与文本框双向同步"
    );

    port.window().key_press(slint::platform::Key::Return);
    assert_eq!(
        clip_count(&fixture.undo),
        before + 1,
        "Enter 提交必须恰好生成一条片段"
    );
}

#[test]
fn writable_device_param_has_a_live_knob_and_read_only_rows_stay_text() {
    let fixture = Fixture::with_console_tab(2);
    let project = fixture.undo.project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let Some(row) = view.devices.iter().find(|row| row.first_writable.is_some()) else {
        eprintln!("filled_project 没有带可写参数的设备，跳过设备卡旋钮断言");
        return;
    };
    let id = format!("device-{}-param-knob", row.slot_index);
    let mut port = fixture.port;
    port.refresh_tree(None).expect("抓活窗口几何");
    let node = port
        .tree()
        .find_by_id(&id)
        .unwrap_or_else(|| panic!("活窗口里必须有 {id}"));
    assert_eq!(node.role.to_string(), "slider", "{id} 必须是可调旋钮");
    let read_only = port
        .tree()
        .find_by_id(&format!("device-{}-recognised", row.slot_index))
        .expect("已识别参数摘要行必须仍在");
    assert_eq!(
        read_only.role.to_string(),
        "text",
        "摘要行是只读文本，不是可调控件"
    );
    let pos = port.tree().find_by_id("device-0-pos-knob");
    assert!(
        pos.is_none(),
        "T-FIX-2005327：设备卡不再有全卡共用的 POS 假读数；第二旋钮应由真实参数投影生成"
    );
    if row.second_writable.is_some() {
        let second_id = format!("device-{}-param-2-knob", row.slot_index);
        let second = port
            .tree()
            .find_by_id(&second_id)
            .unwrap_or_else(|| panic!("第二可写参数必须画 {second_id}"));
        assert_eq!(
            second.role.to_string(),
            "slider",
            "{second_id} 必须是可调旋钮"
        );
    }
}

/// T-FIX-2005337：鼓 loop v2 的 8 个角色选择与复杂度/强度大旋钮必须
/// 同时存在于同一帧，不能为了塞旋钮把角色格挤掉或反过来。
#[test]
fn drum_knobs_coexist_with_all_eight_loop_roles() {
    let fixture = Fixture::new();
    let ui = fixture.port.ui().clone_strong();
    let role_count = yeban_theory::DrumLoopRole::ALL.len();
    assert_eq!(
        ui.get_drum_gen_loop_names().row_count(),
        role_count,
        "鼓 loop v2 必须投影全部 {role_count} 个角色"
    );

    let mut port = fixture.port;
    port.refresh_tree(None).expect("抓活窗口几何");
    for index in 0..role_count {
        let id = format!("drum-gen-loop-{index}");
        let node = port
            .tree()
            .find_by_id(&id)
            .unwrap_or_else(|| panic!("活窗口里必须有 loop 角色 {id}"));
        assert_eq!(node.role.to_string(), "button", "{id} 必须是可选角色");
        assert!(
            node.bounds.is_some_and(|bounds| bounds.width > 0),
            "{id} 必须有可点几何"
        );
    }

    for id in ["drum-gen-complexity-knob", "drum-gen-intensity-knob"] {
        let node = port
            .tree()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("活窗口里必须有 {id}"));
        assert_eq!(node.role.to_string(), "slider", "{id} 必须是旋钮");
        let bounds = node.bounds.expect("旋钮必须有几何");
        assert!(
            bounds.width >= 56 && bounds.height >= 56,
            "{id} 不得小于 56×56，实为 {}×{}",
            bounds.width,
            bounds.height
        );
    }
}

/// T-FIX-2005337：设备参数旋钮不能把机架上下移、延迟读数挤出同一张卡。
/// 同一行必须同时有 `device-{slot}-param-knob`、上移/下移按钮，且
/// `device-params[slot]` 与 `device-latencies[slot]` 都来自真实投影。
#[test]
fn device_param_knob_coexists_with_move_controls_and_latency_readout() {
    let mut project = filled_project();
    let track_id = project
        .tracks
        .values()
        .find(|track| track.id != project.master_bus_track_id)
        .expect("filled_project 必须有非主总线轨")
        .id;
    let track = project.tracks.get_mut(&track_id).expect("刚找到的展示轨");
    track.devices.clear();
    let mut eq = builtin_effect_device(BuiltinEffect::Eq).expect("契约里必须有 EQ");
    // 设备卡的延迟读数只对外置插件通道出文案；把 EQ 投影成外置效果并落 32 采样，
    // 让「参数旋钮 / 上下移 / 延迟读数」在同一行真正相遇。
    eq.kind = yeban_model::DeviceKind::ExternalEffect;
    eq.latency_samples = 32;
    track.devices.push(eq);
    project.validate().expect("单台外置 EQ 的工程必须合法");

    let fixture = Fixture::with_project(project, 2);
    let project = fixture.undo.project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let row = view
        .devices
        .iter()
        .find(|row| row.first_writable.is_some() && !row.latency.is_empty())
        .expect("刚插入的外置 EQ 必须同时有可写参数与延迟读数");
    let slot = row.slot_index;
    let ui = fixture.port.ui().clone_strong();
    let mut port = fixture.port;
    port.refresh_tree(None).expect("抓活窗口几何");

    let knob_id = format!("device-{slot}-param-knob");
    let knob = port
        .tree()
        .find_by_id(&knob_id)
        .unwrap_or_else(|| panic!("活窗口里必须有 {knob_id}"));
    assert_eq!(knob.role.to_string(), "slider", "{knob_id} 必须是旋钮");

    for direction in ["move-up", "move-down"] {
        let id = format!("device-{slot}-{direction}");
        let node = port
            .tree()
            .find_by_id(&id)
            .unwrap_or_else(|| panic!("参数旋钮不能挤掉机架按钮 {id}"));
        assert_eq!(node.role.to_string(), "button", "{id} 必须仍可点");
    }

    let param = ui
        .get_device_params()
        .row_data(slot)
        .unwrap_or_else(|| panic!("device-params[{slot}] 必须有可写参数投影"));
    let writable = row
        .first_writable
        .as_ref()
        .expect("筛选条件已保证 first_writable");
    assert_eq!(
        param.name.as_str(),
        writable.name,
        "旋钮必须绑定第一可写参数"
    );
    assert_eq!(
        ui.get_device_latencies()
            .row_data(slot)
            .expect("同一行必须有延迟读数")
            .to_string(),
        row.latency,
        "延迟读数不能被参数旋钮替换；同一行两条读数必须并存"
    );
}
