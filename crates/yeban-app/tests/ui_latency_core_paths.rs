//! L-09：四条核心输入路径的延迟埋点门禁。
//!
//! 本判据**真实调用**宿主回调，而不是只给采集器灌合成样本：
//! - 走带：`transport-toggle-play` 回调；
//! - 滚轮：`arrangement-wheel` 回调；
//! - 音色：`track-instrument-apply` 回调；
//! - 自动保存：`autosave_draft_tick` 一跳。
//!
//! 每条路径至少产生 5 个真实样本，并按 p95 ≤ 50 ms、p99 ≤ 100 ms 硬断言。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host::{
    autosave_draft_tick, wire_aether_actions, wire_arrangement_wheel, wire_transport,
};
use yeban_app::ui::MainWindow;
use yeban_app::ui_latency::global_latency_collector;
use yeban_app::ui_scheduler::{UiTimer, frames_for, pump};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::port::Permission;

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};

const NOW_MS: u64 = 1_700_000_000_000;
const SAMPLES_PER_PATH: usize = 5;

fn window_and_port(name: &str) -> (MainWindow, Rc<UndoPort>) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(name, "yeban-app", project.clone(), NOW_MS).expect("打开会话"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            engine_quanta: 0,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    (live.ui().clone_strong(), port)
}

fn assert_budget(operation: &str) {
    let collector = global_latency_collector().lock().expect("延迟采集器可锁");
    let summary = collector.summarize_inputs();
    let stats = summary
        .get(operation)
        .unwrap_or_else(|| panic!("{operation} 没有任何真实样本：埋点没接上"));
    eprintln!(
        "[latency] {operation}: n={} p50={}us p95={}us p99={}us max={}us",
        stats.count, stats.p50_us, stats.p95_us, stats.p99_us, stats.max_us
    );
    assert!(
        stats.count >= SAMPLES_PER_PATH,
        "{operation} 样本数 {} < {SAMPLES_PER_PATH}",
        stats.count
    );
    assert!(
        stats.p95_us <= 50_000,
        "{operation} p95={}us 超过 50ms",
        stats.p95_us
    );
    assert!(
        stats.p99_us <= 100_000,
        "{operation} p99={}us 超过 100ms",
        stats.p99_us
    );
}

#[test]
fn scheduler_is_anchored_to_the_single_heartbeat_and_polling_is_gone() {
    let main = include_str!("../src/main.rs");
    assert!(
        main.contains("yeban_app::ui_scheduler::pump()"),
        "主心跳没有推进帧分频调度器"
    );

    let host = include_str!("../src/host.rs");
    assert!(
        !host.contains("slint::Timer::default()"),
        "宿主仍保留独立周期性 slint::Timer；必须走 ui_scheduler::UiTimer"
    );
    assert!(
        !host.contains("thread::sleep(poll)"),
        "WAV 进度 ticker 仍在 50ms 轮询等待；应改为 Condvar/状态机唤醒"
    );
    assert!(
        host.contains("ProgressStop"),
        "WAV 进度 ticker 缺少停止/唤醒状态"
    );
}

#[test]
fn scheduler_uses_frame_counts_and_staggers_same_period_jobs() {
    use std::time::Duration;

    assert_eq!(frames_for(Duration::from_millis(50)), 3);
    assert_eq!(frames_for(Duration::from_millis(300)), 19);

    let a = Rc::new(Cell::new(0));
    let b = Rc::new(Cell::new(0));
    let hits_a = Rc::clone(&a);
    let hits_b = Rc::clone(&b);
    let timer_a = UiTimer::default();
    let timer_b = UiTimer::default();
    timer_a.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(48),
        move || {
            hits_a.set(hits_a.get() + 1);
        },
    );
    timer_b.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(48),
        move || {
            hits_b.set(hits_b.get() + 1);
        },
    );

    let mut same_frame = false;
    for _ in 0..12 {
        let before = (a.get(), b.get());
        pump();
        if a.get() > before.0 && b.get() > before.1 {
            same_frame = true;
        }
    }
    assert!(!same_frame, "同周期任务必须在不同帧错峰触发");
    assert!(a.get() >= 3 && b.get() >= 3, "两个任务都应按 3 帧周期运行");

    timer_a.stop();
    let stopped_at = a.get();
    for _ in 0..6 {
        pump();
    }
    assert_eq!(a.get(), stopped_at, "stop 后不得继续触发");
}

#[test]
fn four_core_input_paths_are_instrumented_and_meet_budget() {
    let (ui, port) = window_and_port("ui-latency-core-paths");
    let project = port.try_project().expect("权威工程");
    let view = ViewState::from_project(&project).expect("工程可投影");
    let engine = Rc::new(RefCell::new(EngineHost::new()));

    wire_transport(
        &ui,
        Rc::clone(&engine),
        Some(Rc::new(RefCell::new(project.clone()))),
        Some(Rc::new(UndoPort::new(
            UndoSession::open(
                "ui-latency-core-paths-undo",
                "yeban-app",
                project.clone(),
                NOW_MS,
            )
            .expect("副撤销会话"),
        ))),
    );
    wire_arrangement_wheel(&ui, &port);
    wire_aether_actions(
        &ui,
        Rc::clone(&port),
        Rc::clone(&engine),
        Rc::new(RefCell::new(view)),
        Rc::new(yeban_app::file_picker::NoPicker),
    );

    for _ in 0..SAMPLES_PER_PATH {
        ui.invoke_transport_toggle_play();
        ui.invoke_arrangement_wheel(0.0, 8.0, true, false, 0.0, 0.0, 0.0);
        ui.invoke_track_instrument_apply(1, "builtin:piano".into(), "".into());
    }

    let last_written = Rc::new(RefCell::new(port.revision_key()));
    let last_generation = Rc::new(Cell::new(yeban_app::autosave::save_generation()));
    for _ in 0..SAMPLES_PER_PATH {
        let _ = autosave_draft_tick(&ui, &port, &last_written, &last_generation);
    }

    assert_budget("transport-play");
    assert_budget("arrangement-wheel");
    assert_budget("track-instrument-apply");
    assert_budget("autosave-draft");
}
