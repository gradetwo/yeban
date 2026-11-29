//! T-FIX-601：换工程后总览 A/B 状态条仍显示旧工程"A 已存 / 对比摘要"。
//!
//! ## 本文件要证的句子
//!
//! `song_overview_ab_status` 是窗口属性，Slint 默认值空串不会因换工程复位；
//! 而新会话 `SongOverviewCore.compare` 已被 `wire_song_overview` 重建为
//! `AbCompare::default()`（A/B 全空）。于是状态条残留旧工程的"A 已存"是关键假状态：
//! 用户按"对比"却收到"先存 A 与 B，再对比"。
//!
//! ## 判据（真行为，非字符串 grep）
//!
//! | 判据 | 验证内容 | 红对照（删装配末尾的复位） |
//! | :--- | :--- | :--- |
//! | `capture_a_then_rewire_clears_ab_status_and_compare_refuses` | 真 `invoke_song_overview_capture_a` 写入"A 已存" ⇒ 重新 `wire_song_overview`（换工程重装配，新 compare=default）⇒ ab-status 空、compare 回"先存 A 与 B，再对比" | 重新装配后 ab-status 仍是"A 已存" ⇒ 红 |

#![allow(unused)]
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::song_overview;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

const NOW_MS: u64 = 1_700_000_000_000;

fn drain_event_loop() {
    slint::quit_event_loop().expect("无头平台必须提供事件循环 proxy（否则本判据不成立）");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

/// 存 A 是异步任务（工作线程算、事件循环落状态）：排空事件循环直到状态条落定。
fn wait_for_ab_status(ui: &MainWindow, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        drain_event_loop();
        let status = ui.get_song_overview_ab_status().to_string();
        if status.contains(needle) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "等待 A/B 状态出现「{needle}」超时，实际: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 可重装配的活台句柄。
type Rig = (
    MainWindow,
    Rc<RefCell<EngineHost>>,
    Rc<RefCell<ViewState>>,
    Rc<UndoPort>,
    Rc<RefCell<song_overview::SongOverviewLive>>,
);

/// 建真活窗口 + 产品那一个 `wire_song_overview`，返回可重装配的句柄。
fn rig() -> Rig {
    install_testing_backend_with_event_loop();
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("工程投影");
    let scene = yeban_app::scene::DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("主窗口");
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    let live_view = Rc::new(RefCell::new(view));
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<ab-reset>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ));
    let state = song_overview::wire_song_overview(
        &ui,
        Rc::clone(&engine),
        Rc::clone(&live_view),
        Some(Rc::clone(&undo)),
    );
    (ui, engine, live_view, undo, state)
}

/// 真行为：存 A ⇒ 状态条写"A 已存"；换工程重装配 ⇒ 状态条清空且"对比"拒绝。
fn scenario_capture_a_then_rewire_clears_ab_status_and_compare_refuses() {
    let (ui, engine, live_view, undo, _state) = rig();
    let ui = &ui;

    // ① 真 capture-a：状态条写入"A 已存 · N 小节"（不是手工 set 属性）。
    ui.invoke_song_overview_capture_a();
    let stored = wait_for_ab_status(ui, "A 已存");

    // ② 换工程重装配：main.rs 换工程会重跑 wire_callbacks → wire_song_overview，
    //    新 compare = AbCompare::default()。状态条必须跟着复位到空串。
    song_overview::wire_song_overview(
        ui,
        Rc::clone(&engine),
        Rc::clone(&live_view),
        Some(Rc::clone(&undo)),
    );
    let after_rewire = ui.get_song_overview_ab_status().to_string();
    assert!(
        after_rewire.is_empty(),
        "换工程重装配后 A/B 状态条必须清空（旧工程'{stored}'不得残留），实际: '{after_rewire}'"
    );

    // ③ 此时按"对比"：新会话 A/B 全空 ⇒ 提示先存 A 与 B，不得复用旧摘要。
    ui.invoke_song_overview_compare_ab();
    let compare = ui.get_song_overview_ab_status().to_string();
    assert!(
        compare.contains("先存 A 与 B") || compare.contains("先存A与B"),
        "空 compare 下点对比应提示先存 A 与 B，实际: {compare}"
    );
    assert!(
        !compare.contains("小节") || compare.contains("先存"),
        "旧工程的对比摘要不得带到新工程: {compare}"
    );
}

/// T-FIX-585 ① 只存 A 后点对比：状态必须响亮提示"先存 A 与 B"，且快照/工程都不被改动。
/// （原住 song_overview_panel.rs：该文件其余判据用 Tier-1 平台，与本文件的
/// 事件循环后端同进程混装会撞平台初始化，故 A/B 行为判据统一住本文件。）
fn scenario_tfix585_compare_with_only_one_snapshot_is_a_loud_refusal_and_writes_nothing() {
    let (ui, _engine, _live_view, undo, state) = rig();
    let ui = &ui;
    let before = serde_json::to_string(&undo.project()).expect("序列化工程");

    ui.invoke_song_overview_capture_a();
    let a_status = wait_for_ab_status(ui, "A 已存");
    assert!(a_status.contains("A 已存"), "存 A 必须有回执: {a_status}");

    ui.invoke_song_overview_compare_ab();
    let status = ui.get_song_overview_ab_status().to_string();
    assert!(
        status.contains("先存 A 与 B"),
        "只存一侧对比必须响亮提示补齐两侧: {status}"
    );
    let state_borrow = state.borrow();
    let core = state_borrow
        .core
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(core.compare.a.is_some(), "A 快照应保留");
    assert!(core.compare.b.is_none(), "拒绝时不得伪造 B 快照");
    drop(core);
    drop(state_borrow);
    let after = serde_json::to_string(&undo.project()).expect("序列化工程");
    assert_eq!(before, after, "A/B 快照与对比不得写进工程");
}

/// T-FIX-585 ② A/B 都存后对比：状态含成功摘要与对比小节数，且该小节数来自两份快照本身
///    （即与 `get_song_overview` 同一 provider 的口径，不是 UI 垫条后的小节数）。
fn scenario_tfix585_compare_after_both_captures_reports_summary_from_the_snapshots() {
    let (ui, _engine, _live_view, _undo, state) = rig();
    let ui = &ui;

    ui.invoke_song_overview_capture_a();
    let _ = wait_for_ab_status(ui, "A 已存");
    ui.invoke_song_overview_capture_b();
    let captured = wait_for_ab_status(ui, "B 已存");
    assert!(captured.contains("B 已存"), "存 B 必须有回执: {captured}");

    let state_borrow = state.borrow();
    let core = state_borrow
        .core
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let expected_bars = core.compare.a.as_ref().expect("A 快照").bar_series.len();
    assert!(expected_bars > 0, "MCP 快照必须有可分析的小节");
    assert_eq!(
        expected_bars,
        core.compare.b.as_ref().expect("B 快照").bar_series.len(),
        "两次捕获必须同一口径"
    );
    drop(core);
    drop(state_borrow);

    ui.invoke_song_overview_compare_ab();
    let status = ui.get_song_overview_ab_status().to_string();
    assert!(
        status.starts_with("A→B"),
        "成功对比必须有 A→B 摘要: {status}"
    );
    assert!(
        status.contains(&format!("比 {expected_bars} 小节")),
        "对比小节数必须来自同一份快照（期望 {expected_bars}）: {status}"
    );
}

/// 平台每进程只能装一次且绑定安装线程（见
/// `install_testing_backend_with_event_loop` 的约束）：三条 A/B 判据必须住在
/// 同一个 `#[test]` 里顺序跑，拆成三个 `#[test]` 会被 libtest 分到别的线程，
/// 窗口创建即报 platform initialized in another thread。
#[test]
fn ab_status_scenarios() {
    scenario_capture_a_then_rewire_clears_ab_status_and_compare_refuses();
    scenario_tfix585_compare_with_only_one_snapshot_is_a_loud_refusal_and_writes_nothing();
    scenario_tfix585_compare_after_both_captures_reports_summary_from_the_snapshots();
}
