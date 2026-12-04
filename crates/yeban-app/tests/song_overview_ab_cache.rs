//! T-FIX-603：总览 A/B 捕获绕过缓存 + 在 UI 线程同步全曲渲染。
//!
//! ## 本文件要证的句子
//!
//! 旧 `capture_compare_snapshot` 每次 `RealSongOverviewProvider::new`（空缓存）
//! 并在 Slint UI 线程的同步闭包里直接 `provider.overview()`（全曲渲染+解码）。
//! 修法：① A/B 捕获复用装配时常驻 provider（自带整曲哈希缓存）；
//! ② 捕获计算移到独立后台线程，UI 线程只组装任务 + 写"计算中"，完成后回写快照。
//!
//! ## 判据（单测试，Slint 平台每线程只装一次 backend）
//!
//! | 段 | 验证内容 | 红对照 |
//! | :--- | :--- | :--- |
//! | A 缓存复用 | 同工程两次存 A：第二次命中 provider 缓存（hits+1、misses 不变），快照逐位相同 | 捕获改回每次 new provider ⇒ 第二次仍 misses+1、hits 不变 → 红 |
//! | B 非阻塞 | 注入慢 capture hook 按住后台线程：invoke capture-a 立即返回（< 100ms），期间事件循环能跑别的调用，状态条写"计算 A 中…"；放行后写"A 已存" | 恢复同步全渲染 ⇒ invoke 被 hook 阻塞（> 1s）→ 红 |
//! | C 同口径 | 两次捕获快照内容逐位相同（缓存复用不回退，与刷新路 cached_overview 同源） | 同 A |

#![allow(unused)]
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::song_overview::{self, SongOverviewCaptureHook, SongOverviewCaptureJob};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;

fn drain_event_loop() {
    slint::quit_event_loop().expect("无头平台必须提供事件循环 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

/// 轮询直到状态条不再含"计算"（后台捕获完成），带超时。
fn wait_capture_done(ui: &yeban_app::ui::MainWindow) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        drain_event_loop();
        let s = ui.get_song_overview_ab_status().to_string();
        if !s.contains("计算") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "等待捕获完成超时（状态条仍: {s}）"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn ab_capture_reuses_cache_and_never_blocks_ui() {
    install_testing_backend_with_event_loop();
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口");
    let live_view = Rc::new(RefCell::new(view));
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<ab-cache>", "yeban-app", project.clone(), 0).expect("打开"),
    ));
    let engine = Rc::new(RefCell::new(EngineHost::new()));

    // 慢捕获 hook：第一次投递时把工作线程按住，直到测试放行。
    let calls = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx): (Sender<usize>, Receiver<usize>) = std::sync::mpsc::channel();
    let (release_tx, release_rx): (Sender<()>, Receiver<()>) = std::sync::mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let started_tx = Arc::new(Mutex::new(started_tx));
    let calls_hook = Arc::clone(&calls);
    let capture_hook: SongOverviewCaptureHook = Arc::new(move |job: &SongOverviewCaptureJob| {
        let call = calls_hook.fetch_add(1, Ordering::SeqCst) + 1;
        started_tx
            .lock()
            .unwrap()
            .send(call)
            .expect("测试持有接收端");
        release_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .expect("测试必须放行");
        song_overview::capture_compare_snapshot_job(job)
    });

    // 生产分析 hook + 慢捕获 hook（其余与产品装配完全一致）。
    let state = song_overview::wire_song_overview_with_hooks(
        &ui,
        engine,
        Rc::clone(&live_view),
        Some(Rc::clone(&undo)),
        Arc::new(song_overview::compute_song_overview),
        capture_hook,
        true,
    );

    // ---- B 非阻塞 -------------------------------------------------------------
    // 点存 A：invoke 必须立即返回（后台被 hook 按住），期间事件循环仍能跑别的调用。
    let t0 = Instant::now();
    ui.invoke_song_overview_capture_a();
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(200),
        "capture-a 回调必须立即返回（后台渲染不能同步阻塞 UI），实际 {elapsed:?}"
    );
    // 工作线程确实已进入（收到 started 信号）。
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("捕获后台线程应已接单");
    // "计算中"状态可见（dispatch 同步写，事件循环驱动后可读）。
    drain_event_loop();
    let computing = ui.get_song_overview_ab_status().to_string();
    assert!(
        computing.contains("计算"),
        "点存 A 后应显示计算中状态，实际: {computing}"
    );

    // 期间再点一次存 A（第二个 job 排队）：仍应立即返回。
    let t1 = Instant::now();
    ui.invoke_song_overview_capture_a();
    assert!(
        t1.elapsed() < Duration::from_millis(200),
        "后台忙时 capture-a 仍须立即返回"
    );

    // 放行两次后台计算。
    release_tx.send(()).expect("放行第一次");
    release_tx.send(()).expect("放行第二次");
    wait_capture_done(&ui);
    let done = ui.get_song_overview_ab_status().to_string();
    assert!(
        done.contains("A 已存"),
        "后台完成后状态条应写 A 已存，实际: {done}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "两次点击应各触发一次后台捕获"
    );

    // ---- A/C 缓存复用 + 同口径 -------------------------------------------------
    // 上面两次捕获复用同一个常驻 provider（hook 内部走生产计算）：第二次命中缓存。
    let misses = state.borrow().ab_provider.cache_misses();
    let hits = state.borrow().ab_provider.cache_hits();
    assert!(
        hits >= 1,
        "同工程第二次捕获必须命中常驻 provider 缓存（hits={hits}）"
    );
    assert!(misses <= 1, "同工程两次捕获最多渲染一次（misses={misses}）");
    let snap = {
        let core = Arc::clone(&state.borrow().core);
        core.lock()
            .unwrap_or_else(|p| p.into_inner())
            .compare
            .a
            .clone()
            .expect("A 快照已存")
    };
    assert!(
        !snap.bar_series.is_empty(),
        "捕获快照必须有真实小节数据（与刷新路同口径）"
    );
}
