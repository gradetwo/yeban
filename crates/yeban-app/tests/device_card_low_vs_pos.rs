//! 任务单 `T-FIX-2004156`：设备机架卡「LOW」格点击必须只改 EQ 低架增益，⛔ 不得再落到
//! PolySynth 的 `wt_pos`（`wt_pos` 在模型里根本不是一个参数名 —— 解析失败后回退到
//! 该设备 `params[0]`，实机看到的就是 `cutoff_hz 1200 → 85`）。
//!
//! 三组判据：
//! 1. `.slint` 落点判据（**红对照**）：`lower_dock.slint` 的 `dev_p1_touch` 必须按 `idx`
//!    分流 —— `idx == 0`（POS 格）才写 `wt-pos-val`/`set-wt-pos`，LOW 格（其余 idx）只写
//!    `set-eq-low-gain`。基线（905f79a）两条都被无条件写进同一个 `clicked`，本判据为红。
//! 2. 转发判据（**红对照**）：`set-eq-low-gain` 必须落到 `device-param-changed("eq",
//!    "eq_low_gain", ..)`。基线里这个回调根本不存在。
//! 3. JSON 判据（活窗口，真 `wire_aether_actions`）：`device_param_changed` 落点本身
//!    的副作用 —— LOW 只动 `eq_low_gain`、POS 只动合成器参数，工程 JSON 可证。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{BuiltinEffect, ViewState, builtin_effect_device};
use yeban_app::host::{self, ProductionLoop};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

mod aether_project_support;

const NOW_MS: u64 = 1_700_000_000_000;
const LOWER_DOCK: &str = include_str!("../ui/lower_dock.slint");
const APP_SLINT: &str = include_str!("../ui/app.slint");

/// 取出 `dev_p1_touch := TouchArea { .. }` 到下一个 `dev_p2_touch` 之间的源码片。
fn primary_device_card_click_source() -> &'static str {
    let start = LOWER_DOCK
        .find("dev_p1_touch := TouchArea {")
        .expect("lower_dock.slint 必须有 dev_p1_touch");
    let end = LOWER_DOCK[start..]
        .find("dev_p2_touch")
        .map(|offset| start + offset)
        .expect("dev_p1_touch 之后必须紧跟 dev_p2_touch");
    &LOWER_DOCK[start..end]
}

/// 判据 1（红对照）：POS 格才写 `wt-pos`，LOW 格只写 EQ 低架增益。
#[test]
fn low_cell_writes_eq_low_gain_and_only_the_pos_cell_writes_wt_pos() {
    let source = primary_device_card_click_source();
    assert!(
        source.contains("if idx == 0"),
        "设备卡主参数格的 clicked 必须按 idx 分流（基线是无条件写成 POS 的换档）：\n{source}"
    );
    let branch = source.find("if idx == 0").expect("上面已断言存在 idx 分流");
    let else_at = source[branch..]
        .find("else")
        .map(|offset| branch + offset)
        .expect("设备卡主参数格必须有 LOW 分支");
    let wt_pos_at = source
        .find("root.set-wt-pos")
        .expect("POS 格仍须保留 set-wt-pos（POS→wt_pos 的既有落点不变）");
    assert!(
        branch < wt_pos_at && wt_pos_at < else_at,
        "set-wt-pos 必须落在 idx == 0（POS 格）分支内，不得在 LOW 分支或无条件执行：\n{source}"
    );
    let eq_at = source
        .find("root.set-eq-low-gain(")
        .expect("LOW 格必须调用 set-eq-low-gain");
    assert!(
        eq_at > else_at,
        "set-eq-low-gain 必须落在 LOW 分支（idx != 0）内：\n{source}"
    );
    assert!(
        !source[..branch].contains("root.set-wt-pos"),
        "idx 分流之前不许无条件写 wt-pos：\n{source}"
    );
}

/// 判据 2（红对照）：`set-eq-low-gain` 必须转发到 EQ 设备的 `eq_low_gain`。
#[test]
fn set_eq_low_gain_forwards_to_the_eq_device_param() {
    assert!(
        LOWER_DOCK.contains("callback set-eq-low-gain(float);"),
        "lower_dock 必须声明 LOW 格的 set-eq-low-gain 回调"
    );
    assert!(
        APP_SLINT.contains(
            "set-eq-low-gain(db) => { root.device-param-changed(\"eq\", \"eq_low_gain\", db); }"
        ),
        "set-eq-low-gain 必须原样转发到 device-param-changed(\"eq\", \"eq_low_gain\", db)"
    );
}

/// 判据 3（JSON）：`device_param_changed` 两条落点的副作用在工程 JSON 里互不串台。
#[test]
fn low_param_and_pos_param_touch_different_json_fields() {
    let loaded = aether_project_support::load("device_card_low_vs_pos");
    let mut project = loaded.project;
    // 给带合成器的那条轨装一台内置 EQ（与实机"机架里 PolySynth + EQ 两张卡"同形）。
    if let Some(track_id) = project
        .tracks
        .values()
        .find(|track| {
            track
                .devices
                .iter()
                .any(|device| device.params.iter().any(|p| p.name == "cutoff"))
        })
        .map(|track| track.id)
        && let Some(eq) = builtin_effect_device(BuiltinEffect::Eq)
    {
        project
            .tracks
            .get_mut(&track_id)
            .expect("刚找到的轨")
            .devices
            .push(eq);
    }
    project.validate().expect("装 EQ 后工程必须合法");
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<device-card>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let project_rc = Rc::new(RefCell::new(project.clone()));

    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();

    host::wire_transport(
        ui,
        Rc::clone(&engine),
        Some(Rc::clone(&project_rc)),
        Some(Rc::clone(&undo)),
    );
    host::wire_view_callbacks(ui);
    host::wire_keys(
        ui,
        Rc::new(RefCell::new(InputContext::default())),
        Some(Rc::clone(&undo)),
        Some(Rc::clone(&engine)),
        Some(Rc::clone(&project_rc)),
    );
    host::wire_bpm_commit(ui, &undo);
    host::wire_mixer_edit(ui, &undo);
    host::wire_track_arm(ui);
    host::wire_track_select(ui, &undo);
    host::wire_track_strip(ui, &undo);
    host::wire_undo(ui, &undo);
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
    );

    // 选中第一条轨并挂一台 EQ（与实机"设备机架里有一张 EQ 卡"同形）。
    ui.invoke_track_selected(1);

    let read = |project: &YebanProjectV1| {
        let mut eq_low = None;
        let mut cutoff = None;
        for track in project.tracks.values() {
            for device in &track.devices {
                for param in &device.params {
                    if param.name == "eq_low_gain" {
                        eq_low = Some(param.value);
                    }
                    if param.name == "cutoff" {
                        cutoff = Some(param.value);
                    }
                }
            }
        }
        (eq_low, cutoff)
    };

    let (eq_before, cutoff_before) = read(&undo.try_project().expect("装 EQ 后的工程"));
    assert!(
        eq_before.is_some(),
        "工程里必须真的有一台带 eq_low_gain 的 EQ"
    );

    // LOW 格落点：只改 EQ 低架增益。
    ui.invoke_device_param_changed("eq".into(), "eq_low_gain".into(), -6.0);
    let (eq_after, cutoff_after) = read(&undo.try_project().expect("改 EQ 后工程"));
    assert!(
        (eq_after.expect("EQ 仍在") + 6.0).abs() < 1e-3,
        "LOW 落点必须把 eq_low_gain 写成 −6.0，实测 {eq_after:?}"
    );
    assert_eq!(
        cutoff_after, cutoff_before,
        "LOW 落点不许碰合成器 cutoff_hz（实机 1200→85 就是这么来的）"
    );

    // POS 格落点：`wt_pos` 在模型里无对应参数名，既有回退落在该设备 params[0]（实机即
    // cutoff_hz）。本判据只钉"它不动 EQ"。
    ui.invoke_device_param_changed("wavetable".into(), "wt_pos".into(), 85.0);
    let (eq_pos, cutoff_pos) = read(&undo.try_project().expect("改 POS 后工程"));
    assert!(
        (eq_pos.expect("EQ 仍在") + 6.0).abs() < 1e-3,
        "POS 落点不许回头改 EQ 低架增益（两格必须互不串台），实测 {eq_pos:?}"
    );

    // `wt_pos` 在模型里没有同名参数 ⇒ 既有回退落到该合成器 `params[0]`（实机即 `cutoff`，
    // 1200 → 85）。本单按任务单口径保留 POS 的既有落点，只钉"它不动 EQ"。
    assert_eq!(
        cutoff_pos,
        Some(85.0),
        "POS 落点按既有回退写到合成器 params[0]（cutoff）＝85.0（任务单口径：点 POS 只改 cutoff）"
    );

    println!(
        "[json] eq_low_gain {eq_before:?} -> {eq_after:?}（LOW 格）；cutoff（POS 格回退）{cutoff_before:?} -> {cutoff_pos:?}"
    );
}
