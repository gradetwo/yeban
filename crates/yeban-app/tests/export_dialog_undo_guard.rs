//! T-FIX-2005492（F-01）：模态开着时撤销 / 重做和弦必须到不了宿主。
//!
//! 病灶：`app.slint` 的集中守卫（`key-handler`）只拦**无修饰键**的裸键；
//! `Ctrl/Cmd+Z`、`Ctrl/Cmd+Shift+Z`、`Ctrl/Cmd+Y` 穿过它直达
//! `trigger-shortcut` ⇒ `input.rs` 第 3 步把 `z` / `y` 解成 Undo/Redo，
//! 项目在弹窗后面被**静默**改动（本票在守卫后补了一臂，只拦撤销 / 重做族）。
//!
//! ## 判据（每枚都是独立 `#[test]`，自带对照腿）
//!
//! | 判据 | 场景 | 断言 |
//! | :--- | :--- | :--- |
//! | `ctrl_z_does_not_undo_while_export_dialog_is_open` | 导出弹窗开着、焦点在按钮格（Tab ×5 → 5 格） | `Ctrl+Z` 后 `undo-depth` 仍为 1 |
//! | `ctrl_z_undoes_when_no_modal_is_open` | 无模态 | `Ctrl+Z` 后深度 1 → 0（对照：和弦本身能到宿主） |
//! | `ctrl_shift_z_does_not_redo_while_export_dialog_is_open` | 先 `invoke_undo_step` 造可重做历史，再开弹窗、Tab ×5 | `Ctrl+Shift+Z` 后深度仍为 0 |
//! | `ctrl_shift_z_redoes_when_no_modal_is_open` | 无模态（同上预备） | `Ctrl+Shift+Z` 后深度 0 → 1（对照） |
//! | `ctrl_y_does_not_redo_while_export_dialog_is_open` | 同 ③ 的预备与焦点 | `Ctrl+Y` 后深度仍为 0 |
//! | `ctrl_y_redoes_when_no_modal_is_open` | 无模态（同上预备） | `Ctrl+Y` 后深度 0 → 1（对照） |
//!
//! ## 注入通道（⛔ 别换成 `dispatch_key_chord`）
//!
//! 修饰键走**真实平台通道**：先 `dispatch_key_press(KeyCode::Control)`
//! （`i-slint-core` 的 `window.rs` 在修饰键的 `KeyPressed` 上更新窗口
//! 修饰态），再 `dispatch_key_press(KeyCode::Character('z'))`，于是
//! `.slint` 的 `key-handler` 收到的 `z` 自带 `control=true` —— 与用户
//! 真键盘同一条路。`dispatch_key_chord` 调的是 `invoke_key_action`，
//! **绕过** `key-handler` 守卫（见 `live_surface.rs` 里那段说明），
//! 拿它测本票只会得到一条永远为绿的空判据。
//!
//! ## 修饰键不释放（有意为之）
//!
//! `LiveUi` 没有 `dispatch_key_release`（见 `live_surface.rs`：只有
//! `dispatch_key_press` / `dispatch_key_chord`）；而本文件每个判据都在
//! 组合键后**立即断言并结束** —— 窗口随 `LiveUi` 一起丢弃，残留的修饰态
//! 到不了下一个判据。⛔ 不要在同一个判据里先按组合键、再按裸键
//! （`Tab` / `Esc`）：残留的 Ctrl 会把它们变成 `Ctrl+Tab` / `Ctrl+Esc`。
//! 需要「按住—松开—再按裸键」的场景，应先给 `LiveUi` 补一个
//! `dispatch_key_release`，而不是在这里绕路。
//!
//! ## 播种
//!
//! 撤销深度用 `device_bypass_all.rs` 同款播种：展示轨挂两台设备，
//! `invoke_device_bypass_all()` 一次提交一条 `Batch` ⇒ 深度恰好 1。
//! （`build_live_ui_with` 装配里 `wire_device_rack` 已接线，见
//! `live_surface.rs`；`wire_keys` 同样已接 `options.undo` 那个端口。）

#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的一部分 ⇒ 其余项在本测试目标里是 dead_code（`-D warnings` 会判红）。
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use std::rc::Rc;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{DeviceDefinition, DeviceKind, YebanProjectV1};
use yeban_ui_test_port::port::{KeyCode, Permission};

/// 会话打开时刻（与 `tests/export_dialog_key_capture.rs` 同一个夹具常量）。
const NOW_MS: u64 = 1_700_000_000_000;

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

/// 活窗口 + 真撤销端口（⛔ 不能用 `..Default::default()` 的 `undo: None`：
/// 撤销判据要的就是 `wire_keys` 那个端口），并播种深度 1。
fn build() -> live::LiveUi {
    let (project, track_id) = project_with_two_devices();
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<export-dialog-undo-guard>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("撤销会话必须能打开"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&undo)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let ui = live.ui().clone_strong();
    ui.set_selected_track_id(track_id.to_string().into());
    // 一次「全部旁通」= 一条 Batch = 一个撤销节点（见 device_bypass_all.rs）。
    ui.invoke_device_bypass_all();
    assert_eq!(
        ui.get_undo_depth(),
        1,
        "播种必须留一个撤销节点（否则判据没有判别力）"
    );
    live
}

/// 经真宿主回调打开导出弹窗（播种秒数 + 取焦）。
fn open_dialog(ui: &yeban_app::ui::MainWindow) {
    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "宿主入口必须打开导出弹窗");
    assert_eq!(
        ui.get_export_wav_focused_control(),
        0,
        "打开落 0 格（路径框）"
    );
    assert_eq!(ui.get_export_wav_focused_field(), 0, "打开落路径框");
    assert!(!ui.get_shortcut_layer_focused(), "打开后快捷键层失去焦点");
}

fn press(live: &mut live::LiveUi, key: KeyCode) {
    live.dispatch_key_press(key)
        .expect("按键注入必须落到活窗口（Interactive 档）");
}

/// 焦点走到按钮格：`Tab` ×5（与 `export_dialog_key_capture.rs` 同款轮转：
/// 0 → 1 → 2 → 3 → 4 → 5，第一格按钮）。
fn focus_button_cell(live: &mut live::LiveUi, ui: &yeban_app::ui::MainWindow) {
    for _ in 0..5 {
        press(live, KeyCode::Tab);
    }
    assert_eq!(
        ui.get_export_wav_focused_control(),
        5,
        "焦点必须先走到按钮格（5 格）"
    );
}

/// 按住 Ctrl，再按一次字符键。修饰键**不释放**（见文件头说明）。
fn ctrl_char(live: &mut live::LiveUi, ch: char) {
    press(live, KeyCode::Control);
    press(live, KeyCode::Character(ch));
}

/// 按住 Ctrl+Shift，再按一次字符键。修饰键**不释放**（见文件头说明）。
fn ctrl_shift_char(live: &mut live::LiveUi, ch: char) {
    press(live, KeyCode::Control);
    press(live, KeyCode::Shift);
    press(live, KeyCode::Character(ch));
}

/// 先撤销一步，造出可重做历史（走 UI 回调，不走按键，免得先占修饰态）。
fn seed_redoable(ui: &yeban_app::ui::MainWindow) {
    ui.invoke_undo_step();
    assert_eq!(
        ui.get_undo_depth(),
        0,
        "预备：撤销后深度须为 0（否则没有可重做历史）"
    );
}

#[test]
fn ctrl_z_does_not_undo_while_export_dialog_is_open() {
    let mut live = build();
    let ui = live.ui().clone_strong();
    open_dialog(&ui);
    focus_button_cell(&mut live, &ui);
    ctrl_char(&mut live, 'z');
    assert_eq!(
        ui.get_undo_depth(),
        1,
        "模态开着时 Ctrl+Z 须不撤销（判据本体：无修复时深度会掉到 0）"
    );
    assert!(ui.get_export_wav_open(), "Ctrl+Z 须不关弹窗");
}

#[test]
fn ctrl_z_undoes_when_no_modal_is_open() {
    let mut live = build();
    let ui = live.ui().clone_strong();
    assert!(!ui.get_export_wav_open(), "起点：导出弹窗必须关着");
    ctrl_char(&mut live, 'z');
    assert_eq!(
        ui.get_undo_depth(),
        0,
        "无模态时 Ctrl+Z 必须真撤销（对照腿：和弦本身能到宿主）"
    );
}

#[test]
fn ctrl_shift_z_does_not_redo_while_export_dialog_is_open() {
    let mut live = build();
    let ui = live.ui().clone_strong();
    seed_redoable(&ui);
    open_dialog(&ui);
    focus_button_cell(&mut live, &ui);
    ctrl_shift_char(&mut live, 'z');
    assert_eq!(
        ui.get_undo_depth(),
        0,
        "模态开着时 Ctrl+Shift+Z 须不重做（判据本体：无修复时深度会回到 1）"
    );
    assert!(ui.get_export_wav_open(), "Ctrl+Shift+Z 须不关弹窗");
}

#[test]
fn ctrl_shift_z_redoes_when_no_modal_is_open() {
    let mut live = build();
    let ui = live.ui().clone_strong();
    seed_redoable(&ui);
    ctrl_shift_char(&mut live, 'z');
    assert_eq!(
        ui.get_undo_depth(),
        1,
        "无模态时 Ctrl+Shift+Z 必须真重做（对照腿）"
    );
}

#[test]
fn ctrl_y_does_not_redo_while_export_dialog_is_open() {
    let mut live = build();
    let ui = live.ui().clone_strong();
    seed_redoable(&ui);
    open_dialog(&ui);
    focus_button_cell(&mut live, &ui);
    ctrl_char(&mut live, 'y');
    assert_eq!(
        ui.get_undo_depth(),
        0,
        "模态开着时 Ctrl+Y 须不重做（判据本体：无修复时深度会回到 1）"
    );
    assert!(ui.get_export_wav_open(), "Ctrl+Y 须不关弹窗");
}

#[test]
fn ctrl_y_redoes_when_no_modal_is_open() {
    let mut live = build();
    let ui = live.ui().clone_strong();
    seed_redoable(&ui);
    ctrl_char(&mut live, 'y');
    assert_eq!(
        ui.get_undo_depth(),
        1,
        "无模态时 Ctrl+Y 必须真重做（对照腿）"
    );
}
