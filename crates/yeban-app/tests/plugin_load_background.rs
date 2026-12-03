//! T-FIX-340：插件装载必须在**后台线程**跑，UI 线程只等排空；慢插件可取消、可超时。
//!
//! 五条判据：① 快插件后台完成后插入；② 慢插件装载中途 UI 响应、取消后工程不动；
//! ③ 超时标记失败且不插入设备；④ 在飞第二次点击响亮拒绝；
//! ⑤ 换工程后旧结果丢弃。
//!
//! Tier-1 无头平台没有事件循环代理 ⇒ 工作线程的 `upgrade_in_event_loop` 返回 `Err`，
//! 排空走确定性路径：等结局进槽 → join 工作线程 → 在测试（UI）线程直接 apply。
//! 生产路径走同一段 `apply_pending_plugin_load`，只差“谁请它排空”。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, PluginLoadState};
use yeban_app::plugin_panel::PluginRow;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

const NOW_MS: u64 = 1_760_000_000_000;

fn window(initial: &yeban_model::YebanProjectV1) -> (Tier1Window, MainWindow) {
    let tier1 = Tier1Window::install(Size::new(1440, 900)).expect("装 Tier-1 无头平台");
    let view = ViewState::from_project(initial).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("生产窗口构造入口");
    (tier1, ui)
}

fn stub_row(path: &str) -> PluginRow {
    PluginRow {
        path: path.to_owned(),
        vendor: "stub".to_owned(),
        class_name: String::new(),
        class_id: String::new(),
        kind: "instrument".to_owned(),
        usable: true,
        skipped: false,
        error: None,
        ara: false,
        disabled: false,
    }
}

fn select_first_track(ui: &MainWindow, project: &yeban_model::YebanProjectV1) -> EntityId {
    let track = yeban_app::bridge::display_track(project, None).expect("夹具工程必须有可装载的轨");
    let track_id = track.id;
    ui.set_selected_track_id(track_id.to_canonical_string().into());
    track_id
}

fn device_count(port: &UndoPort, track_id: EntityId) -> usize {
    port.try_project()
        .expect("端口里必须有工程")
        .tracks
        .get(&track_id)
        .expect("目标轨必须在工程里")
        .devices
        .len()
}

fn device_names(port: &UndoPort, track_id: EntityId) -> Vec<String> {
    port.try_project()
        .expect("端口里必须有工程")
        .tracks
        .get(&track_id)
        .expect("目标轨必须在工程里")
        .devices
        .iter()
        .map(|device| device.name.clone())
        .collect()
}

fn setup(
    stub_path: &str,
) -> (
    Tier1Window,
    MainWindow,
    Rc<UndoPort>,
    PluginLoadState,
    EntityId,
    usize,
    String,
) {
    let initial = yeban_model::samples::filled_project();
    let (tier1, ui) = window(&initial);
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<plugin-load-bg>", "yeban-app", initial.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let track_id = select_first_track(&ui, &initial);
    let before_count = device_count(&port, track_id);
    let before_fingerprint = port.fingerprint().expect("初始工程指纹");
    let load_state = host::wire_plugin_panel(&ui, Some(Rc::clone(&port)));
    host::seed_plugin_panel_rows(&ui, vec![stub_row(stub_path)], Some(0));
    (
        tier1,
        ui,
        port,
        load_state,
        track_id,
        before_count,
        before_fingerprint,
    )
}

fn assert_ui_responsive(ui: &MainWindow) {
    ui.set_playhead_ticks(123456);
    assert_eq!(
        ui.get_playhead_ticks(),
        123456,
        "装载在飞时 UI 线程必须照常响应（属性往返）"
    );
}

fn drain(ui: &MainWindow, port: &UndoPort, state: &PluginLoadState) -> bool {
    assert!(
        state.wait_for_plugin_load_outcome(Duration::from_secs(10)),
        "结局必须在 10 秒内进槽"
    );
    assert!(
        host::wait_for_pending_plugin_load(state),
        "必须真的等到一个工作线程（join）"
    );
    host::apply_pending_plugin_load(ui, state, Some(port))
}

#[test]
fn loading_a_fast_plugin_commits_after_background_completion() {
    let (_tier1, ui, port, load_state, track_id, before_count, _before) = setup("stub:sine");
    ui.invoke_plugin_load();
    assert!(
        ui.get_plugin_loading(),
        "触发后加载行必须立刻亮起（中间态在 spawn 之前同步写）"
    );
    assert_eq!(
        ui.get_plugin_notice().to_string(),
        "正在验证加载插件…",
        "触发后状态行必须是中文的正在验证加载"
    );
    assert_ui_responsive(&ui);
    assert!(drain(&ui, &port, &load_state), "排空必须真的落了一个结果");
    assert_eq!(
        device_count(&port, track_id),
        before_count + 1,
        "排空后目标轨设备数必须 +1"
    );
    assert!(
        device_names(&port, track_id).contains(&"stub:sine".to_string()),
        "排空后目标轨必须有 stub:sine，实际：{:?}",
        device_names(&port, track_id)
    );
    assert!(!ui.get_plugin_loading(), "排空后加载行必须收掉");
    assert_eq!(
        ui.get_plugin_error().to_string(),
        "",
        "成功排空后不得有错误"
    );
    assert!(
        ui.get_plugin_notice()
            .to_string()
            .contains("已装载 stub:sine"),
        "成功排空后通知必须是已装载，实际：{}",
        ui.get_plugin_notice()
    );
}

#[test]
fn loading_a_slow_plugin_keeps_the_ui_responsive_and_cancels_cleanly() {
    let (_tier1, ui, port, load_state, track_id, before_count, before) = setup("stub:slow");
    let started = std::time::Instant::now();
    ui.invoke_plugin_load();
    assert!(
        load_state.is_in_flight(),
        "触发后慢装载必须还在飞（回调必须立刻返回、加载必须慢到能被观测到）"
    );
    assert!(
        ui.get_plugin_loading(),
        "触发后加载行必须立刻亮起（中间态在 spawn 之前同步写）"
    );
    assert_ui_responsive(&ui);
    ui.invoke_cancel_plugin_load();
    assert_eq!(
        ui.get_plugin_notice().to_string(),
        "正在取消…",
        "点取消后状态行必须立刻是正在取消（⛔ 不等工作线程）"
    );
    assert!(drain(&ui, &port, &load_state), "排空必须真的落了一个结果");
    eprintln!(
        "[yeban-app] T-FIX-340 判据：慢装载取消全程耗时 {:.0} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(before.as_str()),
        "取消后端口里的工程必须一位不动"
    );
    assert_eq!(
        device_count(&port, track_id),
        before_count,
        "取消后目标轨设备数必须一位不动"
    );
    assert!(!ui.get_plugin_loading(), "排空后加载行必须收掉");
    assert_eq!(
        ui.get_plugin_error().to_string(),
        "",
        "取消不是失败，不得写错误"
    );
    assert_eq!(
        ui.get_plugin_notice().to_string(),
        "已取消插件装载（当前工程一位不动）",
        "取消的通知必须是已取消（⛔ 不是失败）"
    );
}

#[test]
fn loading_a_slow_plugin_times_out_when_it_exceeds_the_threshold() {
    let (_tier1, ui, port, load_state, track_id, before_count, before) = setup("stub:slow");
    load_state.set_timeout(Duration::from_millis(500));
    ui.invoke_plugin_load();
    assert!(load_state.is_in_flight(), "触发后慢装载必须还在飞");
    assert!(
        load_state.wait_for_plugin_load_outcome(Duration::from_secs(10)),
        "超时的结局必须在 10 秒内进槽"
    );
    assert!(
        host::apply_pending_plugin_load(&ui, &load_state, Some(port.as_ref())),
        "排空必须真的落了一个结果"
    );
    assert!(
        ui.get_plugin_error().to_string().contains("超时"),
        "超时的错误必须含「超时」，实际：{}",
        ui.get_plugin_error()
    );
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(before.as_str()),
        "超时后端口里的工程必须一位不动"
    );
    assert_eq!(
        device_count(&port, track_id),
        before_count,
        "超时后目标轨设备数必须一位不动"
    );
    assert!(!ui.get_plugin_loading(), "排空后加载行必须收掉");
    assert!(
        !host::apply_pending_plugin_load(&ui, &load_state, Some(port.as_ref())),
        "超时排空后槽里必须已无结局（第二次排空返回 false）"
    );
    assert!(
        host::wait_for_pending_plugin_load(&load_state),
        "必须真的等到一个工作线程（join）"
    );
    assert_eq!(
        device_count(&port, track_id),
        before_count,
        "慢工作线程跑完后设备数仍必须一位不动（迟到结果已丢弃）"
    );
}

#[test]
fn a_second_click_while_loading_is_rejected_without_a_second_worker() {
    let (_tier1, ui, port, load_state, track_id, before_count, _before) = setup("stub:slow");
    ui.invoke_plugin_load();
    assert!(load_state.is_in_flight(), "触发后慢装载必须还在飞");
    ui.invoke_plugin_load();
    assert_eq!(
        ui.get_plugin_error().to_string(),
        "已有插件正在装载，请等它完成或取消",
        "第二次点击必须响亮拒绝（在飞错误）"
    );
    assert!(
        load_state.is_in_flight(),
        "拒绝后装载仍必须在飞（⛔ 不是被第二轮顶掉）"
    );
    assert!(drain(&ui, &port, &load_state), "排空必须真的落了一个结果");
    assert_eq!(
        device_count(&port, track_id),
        before_count + 1,
        "排空后目标轨设备数必须恰好 +1（第二次点击不得再插一个）"
    );
    assert!(!ui.get_plugin_loading(), "排空后加载行必须收掉");
}

#[test]
fn a_load_abandoned_by_a_project_switch_is_dropped_not_committed() {
    let (_tier1, ui, port, load_state, track_id, before_count, before) = setup("stub:slow");
    ui.invoke_plugin_load();
    assert!(load_state.is_in_flight(), "触发后慢装载必须还在飞");
    host::reset_plugin_panel_for_project_switch(&ui);
    assert!(
        load_state.wait_for_plugin_load_outcome(Duration::from_secs(10)),
        "结局必须在 10 秒内进槽"
    );
    assert!(
        host::wait_for_pending_plugin_load(&load_state),
        "必须真的等到一个工作线程（join）"
    );
    assert!(
        !host::apply_pending_plugin_load(&ui, &load_state, Some(port.as_ref())),
        "换工程后排空必须返回 false（旧代际的结果直接丢弃）"
    );
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(before.as_str()),
        "换工程后端口里的工程必须一位不动"
    );
    assert_eq!(
        device_count(&port, track_id),
        before_count,
        "换工程后目标轨设备数必须一位不动"
    );
    assert!(!ui.get_plugin_loading(), "排空后加载行必须收掉");
}
