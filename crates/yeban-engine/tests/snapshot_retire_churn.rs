//! `[MUST-GATE-012]` 的**运行期**判据：高频交换压测下音频线程**零释放**、

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::meter::meter_channel;
use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
use yeban_engine::rt::EngineRuntime;
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot, release_probe, retire_channel};
use yeban_model::YebanProjectV1;

/// 交换轮数（"分多轮"：每轮一个独立的 槽 + 队列 + 音频线程，独立对账）。
const ROUNDS: usize = 5;
/// 每轮的高频交换次数 ⇒ 总计 [`ROUNDS`] × 10 000 = 50 000 次。
const SWAPS_PER_ROUND: u64 = 10_000;
/// 每轮尾段"只发布、不排空"的交换数：故意制造退役积压，供主线程归属窗口消费。
const BACKLOG_PER_ROUND: u64 = 512;
/// 退役队列容量：必须容得下尾段积压（否则会走 `stash` 寄存路径）。
const RETIRE_CAPACITY: usize = 4096;
/// 一次 `drain` 的上限（主线程排空"整批"）。
const DRAIN_ALL: usize = 1 << 20;
/// 60Hz 排空的节拍：16.67 ms ÷ (128 帧 ÷ 48 kHz = 2.667 ms) = 6.25 个量子。
const QUANTA_PER_60HZ_TICK: u64 = 5;

/// 节拍观测窗口数：把每轮的高频交换段按**主线程进度**（交换序号）等分成这么多个窗口，
const TICK_WINDOWS: usize = 64;
/// 允许"一拍都没跑"的窗口数上限（64 个窗口里的 2 个 ⇒ 允许 3% 的窗口被整段抢占）。
const MAX_IDLE_TICK_WINDOWS: usize = 2;
/// **每个窗口**的节拍数下界（拍）。窗口 = 157 次交换 ⇒ 8 拍 = 约 1 拍 / 20 次交换。
const MIN_WINDOW_TICKS: u64 = 8;
/// 单次交换的等待预算：超过它说明音频线程没在推进（而不是"慢"）⇒ 记失败而不是挂死。
const SWAP_TIMEOUT: Duration = Duration::from_secs(5);
/// "排空前积压"的上限（条）。
const MAX_PENDING_BEFORE_DRAIN: usize = 256;
/// 音频线程每轮最多能跑的量子数上限（防跑飞；同时也是"长时压测"的规模证明）。
const MAX_AUDIO_QUANTA: u64 = 4_000_000;
/// harness 整体 wall-clock 上限：单次交换预算只约束"失败"路径（连续 9 次超时即中止），
/// "慢但成功"路径（低核争用下每次握手都慢、却不超时）此前无任何整体上界，
/// 可静默跑数十分钟且无输出（T-FIX-2019526 实测单核每轮 63s、正常 11.7s）。
/// 超限由看门狗线程响亮 fail 并打印进度，绝不静默挂死。
const WALL_CAP: Duration = Duration::from_secs(600);
/// 覆盖 [`WALL_CAP`] 的环境变量（秒）：仅供人为构造"超限响亮 fail"的验证，
/// 默认不设时恒为 [`WALL_CAP`]；设了却解析不了是配置错误，响亮 panic 不静默回退。
const WALL_CAP_ENV: &str = "YEBAN_CHURN_WALL_CAP_SECS";

const AUDIO_RUNNING: u8 = 0;
const AUDIO_STOP: u8 = 1;

struct CountingAllocator;

thread_local! {
    /// 本线程是否在观测窗口内（`const` 初始化 ⇒ 无惰性分配、无析构器 ⇒ 分配器里可安全访问）。
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static DEALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn armed_here() -> bool {
    ARMED.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: 每个方法都只是"按线程计数 + 原样转发给 `System`"，不改变指针/布局语义，
// 也不持有任何跨调用状态（计数器是线程局部的 `Cell`，访问不分配、不加锁）。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if armed_here() {
            let _ = ALLOCS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `layout` 合法（`GlobalAlloc` 的契约）。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if armed_here() {
            let _ = DEALLOCS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `ptr` 来自本分配器且 `layout` 与分配时一致。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if armed_here() {
            let _ = ALLOCS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `ptr`/`layout` 合法且 `new_size > 0`。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// 本线程一个观测窗口的分配读数。
#[derive(Clone, Copy, Debug, Default)]
struct AllocWindow {
    allocations: u64,
    deallocations: u64,
}

fn arm_alloc_window() {
    let _ = ALLOCS.try_with(|count| count.set(0));
    let _ = DEALLOCS.try_with(|count| count.set(0));
    let _ = ARMED.try_with(|armed| armed.set(true));
}

fn close_alloc_window() -> AllocWindow {
    let _ = ARMED.try_with(|armed| armed.set(false));
    AllocWindow {
        allocations: ALLOCS.try_with(Cell::get).unwrap_or(0),
        deallocations: DEALLOCS.try_with(Cell::get).unwrap_or(0),
    }
}

static AUDIO_STATE: AtomicU8 = AtomicU8::new(AUDIO_RUNNING);
/// 音频线程最近一次**已完成**的块所看到的快照 revision。
static LAST_REVISION: AtomicU64 = AtomicU64::new(1);
/// 音频线程累计完成的渲染量子数（= 主线程 60Hz 排空的"音频时钟"）。
static AUDIO_QUANTA: AtomicU64 = AtomicU64::new(0);

/// 看门狗进度读数：当前轮次序号（0 起，= 已完成轮数）。
static PROGRESS_ROUND: AtomicU64 = AtomicU64::new(0);
/// 看门狗进度读数：本轮已推进到的交换序号（0 起）。
static PROGRESS_SWAPS: AtomicU64 = AtomicU64::new(0);
/// 看门狗进度读数：当前阶段（见 `STAGE_*`）。
static PROGRESS_STAGE: AtomicU8 = AtomicU8::new(STAGE_IDLE);

const STAGE_IDLE: u8 = 0;
const STAGE_STARTUP: u8 = 1;
const STAGE_CHURN: u8 = 2;
const STAGE_BACKLOG: u8 = 3;
const STAGE_JOIN: u8 = 4;
const STAGE_ATTRIBUTION: u8 = 5;
const STAGE_DONE: u8 = 6;

fn stage_name(stage: u8) -> &'static str {
    match stage {
        STAGE_STARTUP => "音频线程启动等待",
        STAGE_CHURN => "高频交换",
        STAGE_BACKLOG => "尾段积压",
        STAGE_JOIN => "等待音频线程 join",
        STAGE_ATTRIBUTION => "归属窗口对账",
        STAGE_DONE => "全部轮次完成",
        _ => "未开始",
    }
}

fn set_stage(stage: u8) {
    PROGRESS_STAGE.store(stage, Ordering::Relaxed);
}

/// 整体 wall-clock 上限（默认 [`WALL_CAP`]，可经 [`WALL_CAP_ENV`] 覆盖做超限验证）。
fn wall_cap() -> Duration {
    match std::env::var(WALL_CAP_ENV) {
        Ok(raw) => {
            let secs: u64 = raw
                .parse()
                .unwrap_or_else(|_| panic!("{WALL_CAP_ENV}={raw:?} 不是合法秒数"));
            Duration::from_secs(secs)
        }
        Err(_) => WALL_CAP,
    }
}

/// 起看门狗线程：超整体上限即打印进度并以失败码退出整个 harness。
/// 用独立线程而非主循环检查，是为了连"主线程卡在 join / 音频线程卡在量子内"
/// 这类主线程无机会自查的阶段也覆盖到——超限一律响亮，绝不静默挂死。
fn spawn_wall_cap_watchdog(cap: Duration) {
    let started = Instant::now();
    std::thread::spawn(move || {
        loop {
            if started.elapsed() > cap {
                eprintln!(
                    "[MUST-GATE-012] FAIL: 整体 wall-clock 超限（上限 {:?}，已跑 {:?}）：\
                     已完成 {} / {ROUNDS} 轮，本轮交换进度 {} / {}，阶段={}，\
                     音频量子={}，音频已观察 revision={}",
                    cap,
                    started.elapsed(),
                    PROGRESS_ROUND.load(Ordering::Relaxed),
                    PROGRESS_SWAPS.load(Ordering::Relaxed),
                    SWAPS_PER_ROUND + BACKLOG_PER_ROUND,
                    stage_name(PROGRESS_STAGE.load(Ordering::Relaxed)),
                    AUDIO_QUANTA.load(Ordering::Relaxed),
                    LAST_REVISION.load(Ordering::Relaxed),
                );
                std::process::exit(1);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

/// 等待退避：纯自旋的主线程会在低核上饿死音频线程、把每次握手拖慢一个数量级
/// （T-FIX-2019526 单核实测每轮 63s vs 正常 11.7s），故每 4096 次 spin 让出一次 CPU；
/// 返回 `true` 表示到了检查等待预算的节拍。
fn spin_backoff(spins: &mut u32) -> bool {
    std::hint::spin_loop();
    *spins = spins.wrapping_add(1);
    if spins.is_multiple_of(4096) {
        std::thread::yield_now();
        true
    } else {
        false
    }
}

/// 一轮压测的参数。
#[derive(Clone, Copy, Debug)]
struct RoundSpec {
    label: &'static str,
    swaps: u64,
    backlog: u64,
    /// 是否在**播放中**交换快照（借 `transport_rt_zero_alloc` 的既有 harness：`Play` + `SeekTicks`）。
    transport: bool,
}

/// 音频线程在窗口内测到的全部读数（由 `join` 交回主线程；**窗口外**才能构造/打印）。
#[derive(Clone, Copy, Debug, Default)]
struct AudioReport {
    thread_id: Option<ThreadId>,
    window: AllocWindow,
    /// 本线程在窗口内跑过的 `EngineSnapshot` 析构次数（**必须为 0**）。
    snapshot_releases: u64,
    quanta: u64,
    switches: u64,
    stash_events: u64,
    transport_commands: u64,
    transport_quanta: u64,
    elapsed_ms: u128,
    /// **`EngineStats` 的退役读数镜像**（`line/engine-stats` 的交付：`needs` N2/N5）。
    mirror: RetireMirror,
}

/// `EngineStats` 里的退役队列 / 释放线程读数（与队列自身的读数逐项对账）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RetireMirror {
    pending: u64,
    drained: u64,
    drain_calls: u64,
    pruned: u64,
    release_thread_is_main: bool,
    foreign_drains: u64,
    stash_events: u64,
}

/// 一轮压测的全部读数 + 该轮的失败项。
#[derive(Debug, Default)]
struct RoundReport {
    label: String,
    swaps: u64,
    publishes: u64,
    audio: AudioReport,
    /// 主线程 60Hz 循环排空次数与回收条数。
    drain_calls: u64,
    drained_during_churn: u64,
    pruned_during_churn: u64,
    /// 尾段积压（主线程归属窗口的输入）。
    backlog_before_attribution: usize,
    drained_in_attribution: usize,
    pruned_in_attribution: usize,
    /// 归属窗口 A（只 `prune`）：全局释放数 vs **主线程**释放数（必须相等）。
    released_in_prune: u64,
    watched_in_prune: u64,
    prune_window: AllocWindow,
    /// 归属窗口 B（只 `drain`，此时队列里每条都是**最后一个强引用**）：
    released_in_drain: u64,
    watched_in_drain: u64,
    drain_window: AllocWindow,
    /// 两个归属窗口合计（打印用）。
    released_in_attribution: u64,
    /// 排空节拍。
    max_quanta_between_drains: u64,
    max_pending_before_drain: usize,
    /// 60Hz 节拍**触发次数**（不管队列当时是否有货；空队列的 `drain` 不计入
    tick_triggers: u64,
    /// 分窗样本的**汇总读数**（原始样本是 `run_round` 的局部数组）。
    idle_tick_windows: usize,
    min_window_ticks: u64,
    median_window_max_gap: u64,
    max_window_max_gap: u64,
    /// 高频交换段结束时的音频时钟读数（旧"平均排空间隔"形态的分母；现在只打印）。
    churn_quanta: u64,
    /// 零泄漏对账。
    created: u64,
    released_total: u64,
    live: usize,
    queue_pending: usize,
    slot_pending: usize,
    release_thread_is_main: bool,
    foreign_drains: u64,
    /// 音频线程读到的 `EngineStats` 退役读数镜像（与 `queue_*` / `release_thread_is_main`
    mirror: RetireMirror,
    /// 静止点见证（`line/engine-mirror-race`）：
    static_double_read_equal: bool,
    static_producer_ends: usize,
    static_exact_pending: usize,
    /// 最后一个"应该什么都不剩"的窗口的读数。
    quiet_window: AllocWindow,
    quiet_released: u64,
    wall_ms: u128,
    /// 音频时间等价长度（量子 × 128 帧 ÷ 48 kHz）。
    audio_seconds: f64,
    failures: Vec<String>,
}

/// 在预算内等待音频线程观察到 `target` revision；超时返回 `false`（**不挂死**）。
fn wait_for_revision(
    target: u64,
    budget: Duration,
    queue: &mut yeban_engine::snapshot::RetireQueue,
    slot: &SnapshotSlot,
    report: &mut RoundReport,
    last_drain_quanta: &mut u64,
    window_max_gap: &mut u64,
) -> bool {
    let started = Instant::now();
    let mut spins = 0u32;
    loop {
        let quanta = AUDIO_QUANTA.load(Ordering::Acquire);
        let gap = quanta.saturating_sub(*last_drain_quanta);
        if gap > report.max_quanta_between_drains {
            report.max_quanta_between_drains = gap;
        }
        if gap > *window_max_gap {
            *window_max_gap = gap;
        }
        if gap >= QUANTA_PER_60HZ_TICK {
            report.tick_triggers += 1;
            let pending = queue.pending();
            if pending > report.max_pending_before_drain {
                report.max_pending_before_drain = pending;
            }
            report.drained_during_churn += queue.drain(DRAIN_ALL) as u64;
            report.pruned_during_churn += slot.prune() as u64;
            *last_drain_quanta = quanta;
        }
        if LAST_REVISION.load(Ordering::Acquire) >= target {
            return true;
        }
        if spin_backoff(&mut spins) && started.elapsed() > budget {
            return false;
        }
    }
}

/// 等一次交换被观察到，但**不**排空（尾段积压阶段专用）。
fn wait_for_revision_inert(target: u64, budget: Duration) -> bool {
    let started = Instant::now();
    let mut spins = 0u32;
    while LAST_REVISION.load(Ordering::Acquire) < target {
        if spin_backoff(&mut spins) && started.elapsed() > budget {
            return false;
        }
    }
    true
}

/// 旧形态（`churn_quanta / tick_triggers`）的**对照读数**，只打印不作断言。
fn mean_quanta_per_tick(report: &RoundReport) -> f64 {
    report.churn_quanta as f64 / report.tick_triggers.max(1) as f64
}

/// 关掉当前节拍窗口：把样本（最长无排空间隔 + 节拍数）落进数组，并清零窗口内累加量。
fn close_tick_window(
    index: usize,
    max_gaps: &mut [u64; TICK_WINDOWS],
    ticks: &mut [u64; TICK_WINDOWS],
    window_max_gap: &mut u64,
    last_drain_quanta: u64,
    tick_triggers: u64,
    tick_base: &mut u64,
) {
    let tail = AUDIO_QUANTA
        .load(Ordering::Acquire)
        .saturating_sub(last_drain_quanta);
    if tail > *window_max_gap {
        *window_max_gap = tail;
    }
    max_gaps[index] = *window_max_gap;
    ticks[index] = tick_triggers - *tick_base;
    *window_max_gap = 0;
    *tick_base = tick_triggers;
}

/// 跑一轮：独立的 槽 / 退役队列 / 音频线程 / 对账。
fn run_round(spec: &RoundSpec, project: &YebanProjectV1, main_thread: ThreadId) -> RoundReport {
    let mut report = RoundReport {
        label: spec.label.to_owned(),
        ..RoundReport::default()
    };
    let mut failures: Vec<String> = Vec::new();

    let started = Instant::now();

    let initial = EngineSnapshot::from_project(project, 1).expect("夹具工程必须能投影成快照");
    let sample_rate = initial.sample_rate();
    let slot: Arc<SnapshotSlot> = SnapshotSlot::new(initial);
    let (retire, mut queue) = retire_channel(RETIRE_CAPACITY);
    let (mut sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(4096);
    let runtime = EngineRuntime::new(&slot, retire, receiver, publisher);

    let audio_total_before = release_probe::total();
    let scheduled = spec.swaps + spec.backlog;

    AUDIO_STATE.store(AUDIO_RUNNING, Ordering::Release);
    LAST_REVISION.store(1, Ordering::Release);
    AUDIO_QUANTA.store(0, Ordering::Release);

    let audio_handle = {
        let mut runtime = runtime;
        std::thread::spawn(move || -> AudioReport {
            let thread_id = std::thread::current().id();
            let mut output = vec![0.0f32; DEFAULT_BLOCK_FRAMES * 2];

            runtime.process_quantum(&mut output, 2);
            LAST_REVISION.store(runtime.revision().unwrap_or(1), Ordering::Release);

            release_probe::reset_current_thread();
            release_probe::watch_current_thread();
            arm_alloc_window();
            let window_started = Instant::now();

            while AUDIO_STATE.load(Ordering::Acquire) == AUDIO_RUNNING {
                runtime.process_quantum(&mut output, 2);
                let quanta = AUDIO_QUANTA.fetch_add(1, Ordering::Release) + 1;
                if quanta > MAX_AUDIO_QUANTA {
                    break;
                }
                if let Some(revision) = runtime.revision()
                    && revision != LAST_REVISION.load(Ordering::Relaxed)
                {
                    LAST_REVISION.store(revision, Ordering::Release);
                }
            }
            let elapsed = window_started.elapsed();
            let window = close_alloc_window();
            let stats = runtime.stats();
            let stash_events = runtime.snapshot_stash_events();
            let mirror = RetireMirror {
                pending: stats.retire_pending,
                drained: stats.retire_drained,
                drain_calls: stats.retire_drain_calls,
                pruned: stats.retire_pruned,
                release_thread_is_main: stats.release_thread_is_main,
                foreign_drains: stats.foreign_drains,
                stash_events: stats.snapshot_stash_events,
            };
            let quanta = AUDIO_QUANTA.load(Ordering::Acquire);
            drop(runtime);
            let snapshot_releases = release_probe::released_by_current_thread();
            release_probe::unwatch_current_thread();
            AudioReport {
                thread_id: Some(thread_id),
                window,
                snapshot_releases,
                quanta,
                switches: stats.snapshot_switches,
                stash_events,
                transport_commands: stats.transport_commands,
                transport_quanta: stats.transport_quanta,
                elapsed_ms: elapsed.as_millis(),
                mirror,
            }
        })
    };

    set_stage(STAGE_STARTUP);
    let startup_deadline = Instant::now();
    let mut startup_spins = 0u32;
    while AUDIO_QUANTA.load(Ordering::Acquire) == 0 {
        if spin_backoff(&mut startup_spins) && startup_deadline.elapsed() > SWAP_TIMEOUT {
            failures.push("音频线程在预算内没有跑出一个量子".to_owned());
            break;
        }
    }

    if spec.transport {
        let accepted = sender.publish(&[EngineEvent::Transport {
            command: TransportCommand::Play,
        }]);
        if accepted != 1 {
            failures.push("走带 Play 命令没被事件通道接受（通道太小？）".to_owned());
        }
    }

    let mut revision = 1u64;
    let mut last_drain_quanta = 0u64;
    let mut transport_commands_sent = u64::from(spec.transport);
    let mut handshake_failures = 0usize;

    let per_window = (spec.swaps as usize).div_ceil(TICK_WINDOWS).max(1);
    let windows_used = ((spec.swaps as usize).div_ceil(per_window)).min(TICK_WINDOWS);
    let mut window_max_gaps = [0u64; TICK_WINDOWS];
    let mut window_ticks = [0u64; TICK_WINDOWS];
    let mut window_index = 0usize;
    let mut window_max_gap = 0u64;
    let mut window_tick_base = 0u64;

    set_stage(STAGE_CHURN);
    for index in 0..scheduled {
        PROGRESS_SWAPS.store(index, Ordering::Relaxed);
        let in_backlog = index >= spec.swaps;
        if index == spec.swaps {
            set_stage(STAGE_BACKLOG);
            report.churn_quanta = AUDIO_QUANTA.load(Ordering::Acquire);
            close_tick_window(
                window_index,
                &mut window_max_gaps,
                &mut window_ticks,
                &mut window_max_gap,
                last_drain_quanta,
                report.tick_triggers,
                &mut window_tick_base,
            );
        } else if !in_backlog {
            let this_window = (index as usize / per_window).min(TICK_WINDOWS - 1);
            if this_window != window_index {
                close_tick_window(
                    window_index,
                    &mut window_max_gaps,
                    &mut window_ticks,
                    &mut window_max_gap,
                    last_drain_quanta,
                    report.tick_triggers,
                    &mut window_tick_base,
                );
                window_index = this_window;
            }
        }
        revision += 1;
        let snapshot = match EngineSnapshot::from_project(project, revision) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                failures.push(format!("revision {revision} 投影失败: {error}"));
                break;
            }
        };
        slot.publish(snapshot);

        let observed = if in_backlog {
            wait_for_revision_inert(revision, SWAP_TIMEOUT)
        } else {
            wait_for_revision(
                revision,
                SWAP_TIMEOUT,
                &mut queue,
                &slot,
                &mut report,
                &mut last_drain_quanta,
                &mut window_max_gap,
            )
        };
        if !observed {
            failures.push(format!(
                "音频线程在 {:?} 内没有观察到 revision {revision}（交换握手失败）",
                SWAP_TIMEOUT
            ));
            handshake_failures += 1;
            if handshake_failures > 8 {
                break;
            }
        }

        if spec.transport && !in_backlog && index % 500 == 0 {
            let accepted = sender.publish(&[EngineEvent::Transport {
                command: TransportCommand::SeekTicks(index * 37),
            }]);
            if accepted == 1 {
                transport_commands_sent += 1;
            } else {
                failures.push(format!("走带 SeekTicks(index={index}) 未被接受"));
            }
        }
    }
    report.churn_quanta = AUDIO_QUANTA.load(Ordering::Acquire);

    if windows_used < TICK_WINDOWS || windows_used < 2 {
        failures.push(format!(
            "分窗规模不足：{} 次交换 ÷ {} 个窗口 = {} 次/窗 —— 节拍判据就没有样本",
            spec.swaps, TICK_WINDOWS, per_window
        ));
    }
    window_max_gaps[..windows_used].sort_unstable();
    report.median_window_max_gap = window_max_gaps[windows_used / 2];
    report.max_window_max_gap = window_max_gaps[..windows_used]
        .iter()
        .copied()
        .max()
        .unwrap_or(0);
    report.idle_tick_windows = window_ticks[..windows_used]
        .iter()
        .filter(|&&ticks| ticks == 0)
        .count();
    report.min_window_ticks = window_ticks[..windows_used]
        .iter()
        .copied()
        .min()
        .unwrap_or(0);

    report.backlog_before_attribution = queue.pending();

    AUDIO_STATE.store(AUDIO_STOP, Ordering::Release);
    set_stage(STAGE_JOIN);
    let audio = match audio_handle.join() {
        Ok(audio) => audio,
        Err(_) => {
            failures.push("音频线程 panic 了".to_owned());
            AudioReport::default()
        }
    };
    report.audio = audio;
    set_stage(STAGE_ATTRIBUTION);
    report.swaps = spec.swaps;
    report.publishes = scheduled;

    let pending_after_audio = queue.pending() as u64;
    let pruned_after_audio = slot.pruned();
    let mirror = report.audio.mirror;
    let mirror_checks: [(&str, u64, u64); 5] = [
        ("retire_pending", mirror.pending, pending_after_audio),
        ("retire_drained", mirror.drained, queue.dropped()),
        (
            "retire_drain_calls",
            mirror.drain_calls,
            queue.drain_calls(),
        ),
        ("retire_pruned", mirror.pruned, pruned_after_audio),
        (
            "foreign_drains",
            mirror.foreign_drains,
            queue.foreign_drains(),
        ),
    ];
    for (label, mirrored, authoritative) in mirror_checks {
        if mirrored != authoritative {
            failures.push(format!(
                "EngineStats 镜像与队列读数不一致：{label} 镜像={mirrored} 权威={authoritative}"
            ));
        }
    }
    if mirror.release_thread_is_main != (queue.release_thread() == Some(main_thread)) {
        failures.push(format!(
            "EngineStats 的释放线程归属与队列自身的判据不一致：镜像={} 队列={:?}（主线程={main_thread:?}）",
            mirror.release_thread_is_main,
            queue.release_thread()
        ));
    }
    if mirror.stash_events != report.audio.stash_events {
        failures.push(format!(
            "EngineStats 的 stash 计数与 EngineRuntime::snapshot_stash_events() 不一致：{} vs {}",
            mirror.stash_events, report.audio.stash_events
        ));
    }
    report.mirror = mirror;

    let snapshot_readings = |queue: &yeban_engine::snapshot::RetireQueue,
                             slot: &SnapshotSlot|
     -> (u64, u64, u64, u64, u64, u64, u64) {
        (
            queue.pending() as u64,
            queue.dropped(),
            queue.drain_calls(),
            queue.foreign_drains(),
            slot.pruned(),
            queue.accounting().pushed(),
            queue.accounting().pending(),
        )
    };
    let static_read_a = snapshot_readings(&queue, &slot);
    for _ in 0..64 {
        std::hint::spin_loop();
    }
    std::thread::yield_now();
    let static_read_b = snapshot_readings(&queue, &slot);
    report.static_double_read_equal = static_read_a == static_read_b;
    if !report.static_double_read_equal {
        failures.push(format!(
            "静止点前后两次读数不相等（静止是假的）：第一次={static_read_a:?} 第二次={static_read_b:?}"
        ));
    }
    report.static_producer_ends = Arc::strong_count(queue.accounting());
    if report.static_producer_ends != 1 {
        failures.push(format!(
            "静止点上还有 {} 个 `RetireAccounting` 强引用（应为 1 = 只剩队列这一端）—— 生产者可能还在",
            report.static_producer_ends
        ));
    }
    report.static_exact_pending = queue.pending();

    if report.static_exact_pending < spec.backlog as usize {
        failures.push(format!(
            "见证不成立：静止点精确待回收 {} 条 < 尾段积压 {} 条 —— 压测没造出非平凡值",
            report.static_exact_pending, spec.backlog
        ));
    }
    if mirror.drained == 0 || mirror.drain_calls == 0 || mirror.pruned == 0 {
        failures.push(format!(
            "见证不成立：镜像里的 drained={} / drain_calls={} / pruned={} 有 0 —— 比较的是空读数",
            mirror.drained, mirror.drain_calls, mirror.pruned
        ));
    }
    let pushed_now = queue.accounting().pushed();
    let drained_now = queue.accounting().drained();
    if pushed_now.saturating_sub(drained_now) != pending_after_audio {
        failures.push(format!(
            "静止点上入队/出队账不平：pushed={pushed_now} − drained={drained_now} ≠ 精确待回收={pending_after_audio}"
        ));
    }
    println!(
        "[MUST-GATE-012] 静止点见证「{}」: 精确待回收={} 镜像={} pushed={} drained={} drain_calls={} pruned={} \
         双读相等={} 生产端强引用={}",
        report.label,
        report.static_exact_pending,
        mirror.pending,
        pushed_now,
        drained_now,
        queue.drain_calls(),
        pruned_after_audio,
        report.static_double_read_equal,
        report.static_producer_ends,
    );

    let prune_total_before = release_probe::total();
    report.prune_window = {
        release_probe::reset_current_thread();
        release_probe::watch_current_thread();
        arm_alloc_window();
        report.pruned_in_attribution = slot.prune();
        let window = close_alloc_window();
        report.watched_in_prune = release_probe::released_by_current_thread();
        release_probe::unwatch_current_thread();
        window
    };
    report.released_in_prune = release_probe::total().saturating_sub(prune_total_before);

    let drain_total_before = release_probe::total();
    report.drain_window = {
        release_probe::reset_current_thread();
        release_probe::watch_current_thread();
        arm_alloc_window();
        report.drained_in_attribution = queue.drain(DRAIN_ALL);
        let window = close_alloc_window();
        report.watched_in_drain = release_probe::released_by_current_thread();
        release_probe::unwatch_current_thread();
        window
    };
    report.released_in_drain = release_probe::total().saturating_sub(drain_total_before);
    report.released_in_attribution = report.released_in_prune + report.released_in_drain;

    let quiet_total_before = release_probe::total();
    report.quiet_window = {
        arm_alloc_window();
        let drained = queue.drain(DRAIN_ALL);
        let pruned = slot.prune();
        if drained != 0 || pruned != 0 {
            failures.push(format!(
                "排空之后仍有残留：drain={drained} prune={pruned} —— 60Hz 循环没排干净"
            ));
        }
        close_alloc_window()
    };
    report.quiet_released = release_probe::total().saturating_sub(quiet_total_before);

    report.queue_pending = queue.pending();
    report.slot_pending = slot.pending_len();
    report.release_thread_is_main = queue.release_thread() == Some(main_thread);
    report.foreign_drains = queue.foreign_drains();
    report.drain_calls = queue.drain_calls();
    report.created = 1 + scheduled;
    report.released_total = release_probe::total().saturating_sub(audio_total_before);
    let anchor = slot.current();
    report.live = Arc::strong_count(&anchor).saturating_sub(1);

    report.wall_ms = started.elapsed().as_millis();
    report.audio_seconds =
        (report.audio.quanta as f64) * (DEFAULT_BLOCK_FRAMES as f64) / f64::from(sample_rate);

    if report.audio.thread_id == Some(main_thread) {
        failures
            .push("音频线程与主线程是同一个线程 —— 这条判据就没有并行性，必须换真线程".to_owned());
    }
    if report.audio.window.deallocations != 0 {
        failures.push(format!(
            "音频线程窗口内发生了 {} 次堆释放 —— [MUST-GATE-012] 一票否决",
            report.audio.window.deallocations
        ));
    }
    if report.audio.window.allocations != 0 {
        failures.push(format!(
            "音频线程窗口内发生了 {} 次堆分配 —— `process_quantum` 调用树必须零分配",
            report.audio.window.allocations
        ));
    }
    if report.audio.snapshot_releases != 0 {
        failures.push(format!(
            "音频线程上释放了 {} 个快照 —— 旧快照必须经退役队列交回主线程",
            report.audio.snapshot_releases
        ));
    }
    if !report.release_thread_is_main {
        failures.push(format!(
            "退役队列的释放线程不是主线程：release_thread={:?}（主线程={main_thread:?}）",
            queue.release_thread()
        ));
    }
    if report.foreign_drains != 0 {
        failures.push(format!(
            "有 {} 次 `drain` 发生在释放线程之外 —— 释放没有集中在主线程",
            report.foreign_drains
        ));
    }
    if report.released_in_prune != report.watched_in_prune {
        failures.push(format!(
            "prune 窗口里有 {} 次释放，但只有 {} 次发生在主线程 —— 释放线程不唯一",
            report.released_in_prune, report.watched_in_prune
        ));
    }
    if report.released_in_drain != report.watched_in_drain
        || report.released_in_drain != report.drained_in_attribution as u64
    {
        failures.push(format!(
            "drain 窗口：出队 {} 条、全局释放 {} 次、主线程释放 {} 次 —— 三者必须相等",
            report.drained_in_attribution, report.released_in_drain, report.watched_in_drain
        ));
    }
    if report.released_in_drain == 0 {
        failures.push("drain 窗口一次释放都没发生 —— 这条判据是空转（假绿）".to_owned());
    }
    if report.pruned_in_attribution < spec.backlog as usize
        || report.drained_in_attribution < spec.backlog as usize
    {
        failures.push(format!(
            "归属窗口清掉的不够多：prune={} drain={}，尾段积压是 {} 条 —— 压测没造出积压",
            report.pruned_in_attribution, report.drained_in_attribution, spec.backlog
        ));
    }
    if report.prune_window.allocations != 0 || report.drain_window.allocations != 0 {
        failures.push(format!(
            "主线程 60Hz 排空窗口内有分配：prune={} drain={} —— 排空路径必须零分配",
            report.prune_window.allocations, report.drain_window.allocations
        ));
    }
    if report.quiet_released != 0 || report.quiet_window.allocations != 0 {
        failures.push(format!(
            "静默窗口仍有动作：released={} allocations={}",
            report.quiet_released, report.quiet_window.allocations
        ));
    }
    if report.created != report.released_total + report.live as u64 {
        failures.push(format!(
            "零泄漏对账等式破：创建 {} ≠ 释放 {} + 存活 {}",
            report.created, report.released_total, report.live
        ));
    }
    if report.live != 1 {
        failures.push(format!(
            "轮末存活 {} 个快照（应恰为 anchor 持有的 1 个）—— 有引用没交回",
            report.live
        ));
    }
    if report.queue_pending != 0 || report.slot_pending != 0 {
        failures.push(format!(
            "轮末仍有待回收项：queue.pending={} slot.pending={} —— 60Hz 循环没排空",
            report.queue_pending, report.slot_pending
        ));
    }
    if report.audio.stash_events != 0 {
        failures.push(format!(
            "发生了 {} 次退役队列满寄存（容量 {}）—— 高频压测被容量打折",
            report.audio.stash_events, RETIRE_CAPACITY
        ));
    }
    if report.audio.switches < spec.swaps {
        failures.push(format!(
            "音频线程只切换了 {} 次快照，压测要求 ≥ {} 次",
            report.audio.switches, spec.swaps
        ));
    }
    if report.drained_during_churn == 0 {
        failures.push("60Hz 循环一次都没排空 —— 排空路径未被覆盖".to_owned());
    }
    if report.idle_tick_windows > MAX_IDLE_TICK_WINDOWS {
        failures.push(format!(
            "60Hz 节拍在 {} / {} 个窗口里一拍都没跑（上限 {} 个空窗口）⇒ 排空循环被整段饿死；\
             旧均值为 {:.2} 个量子，单点最大间隔 {} 个量子",
            report.idle_tick_windows,
            TICK_WINDOWS,
            MAX_IDLE_TICK_WINDOWS,
            mean_quanta_per_tick(&report),
            report.max_quanta_between_drains
        ));
    }
    if report.min_window_ticks < MIN_WINDOW_TICKS {
        failures.push(format!(
            "60Hz 节拍最少的窗口只记到 {} 拍（每个窗口的下界 {MIN_WINDOW_TICKS}，\
             结构下界 {} 拍/窗）⇒ 排空周期在整段运行里退化；旧均值为 {:.2} 个量子，\
             中位窗口最长间隔 {} 个量子",
            report.min_window_ticks,
            (spec.swaps as usize).div_ceil(TICK_WINDOWS) / QUANTA_PER_60HZ_TICK as usize,
            mean_quanta_per_tick(&report),
            report.median_window_max_gap
        ));
    }
    if report.max_window_max_gap == 0 {
        failures.push("分窗见证不成立：所有窗口的最长间隔都是 0 —— 没有样本".to_owned());
    }
    if report.max_pending_before_drain > MAX_PENDING_BEFORE_DRAIN {
        failures.push(format!(
            "排空前积压达到 {} 条（上限 {MAX_PENDING_BEFORE_DRAIN}）—— 主线程排空没跟上交换速率",
            report.max_pending_before_drain
        ));
    }
    if spec.transport {
        if report.audio.transport_commands < transport_commands_sent {
            failures.push(format!(
                "走带只应用了 {} 条命令（发出 {} 条）—— 播放中交换没被真正覆盖",
                report.audio.transport_commands, transport_commands_sent
            ));
        }
        if report.audio.transport_quanta == 0 {
            failures.push("播放中交换：没有任何推进量子（走带根本没在走）".to_owned());
        }
    }

    report.failures = failures;
    report
}

/// 在**显式 ≥16 MiB 栈**的线程里跑 `main` 主体（尊重 `RUST_MIN_STACK` 放大，避免 macOS debug 栈溢出），并把它的 [`ExitCode`] 原样传出去。
fn run_main_with_rt_stack(body: impl FnOnce() -> ExitCode + Send + 'static) -> ExitCode {
    const MIN_RT_TEST_STACK: usize = 16 * 1024 * 1024;
    let stack_size = std::env::var("RUST_MIN_STACK")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .map_or(MIN_RT_TEST_STACK, |v| v.max(MIN_RT_TEST_STACK));
    std::thread::Builder::new()
        .stack_size(stack_size)
        .spawn(body)
        .expect("起判据线程")
        .join()
        .expect("判据线程不得 panic")
}

fn main() -> ExitCode {
    run_main_with_rt_stack(judgement_body)
}

/// 判据主体（**原 `main` 的主体，逐行原样**）。
fn judgement_body() -> ExitCode {
    let mut failures: Vec<String> = Vec::new();
    let main_thread = std::thread::current().id();
    let project = yeban_model::samples::filled_project();

    let cap = wall_cap();
    spawn_wall_cap_watchdog(cap);
    println!(
        "[MUST-GATE-012] 规模: {ROUNDS} 轮 × {SWAPS_PER_ROUND} 次交换 + 每轮 {BACKLOG_PER_ROUND} 次尾段积压 = {} 次发布（目标 ≥ 50 000）；整体 wall-clock 上限 {cap:?}",
        ROUNDS as u64 * (SWAPS_PER_ROUND + BACKLOG_PER_ROUND)
    );

    arm_alloc_window();
    let probe = Vec::<u8>::with_capacity(64);
    let allocator_selfcheck = close_alloc_window();
    drop(probe);
    arm_alloc_window();
    drop(Vec::<u8>::with_capacity(64));
    let allocator_selfcheck_free = close_alloc_window();
    if allocator_selfcheck.allocations == 0 || allocator_selfcheck_free.deallocations == 0 {
        failures.push(format!(
            "计数分配器没有判别力：alloc={} dealloc={}",
            allocator_selfcheck.allocations, allocator_selfcheck_free.deallocations
        ));
    }
    println!(
        "[MUST-GATE-012] 仪器自检: 分配器 alloc={} dealloc={}",
        allocator_selfcheck.allocations, allocator_selfcheck_free.deallocations
    );

    release_probe::reset_current_thread();
    release_probe::watch_current_thread();
    let before_total = release_probe::total();
    drop(EngineSnapshot::from_project(&project, 0).expect("自检快照"));
    let probe_releases = release_probe::released_by_current_thread();
    release_probe::unwatch_current_thread();
    let probe_total = release_probe::total().saturating_sub(before_total);
    if probe_releases != 1 || probe_total != 1 {
        failures.push(format!(
            "释放探针没有判别力：本线程释放 {probe_releases}（应 1）、全局 {probe_total}（应 1）"
        ));
    }
    println!("[MUST-GATE-012] 仪器自检: 释放探针 本线程={probe_releases} 全局={probe_total}");

    let specs: Vec<RoundSpec> = (0..ROUNDS)
        .map(|index| {
            let transport = index + 1 == ROUNDS;
            RoundSpec {
                label: if transport {
                    "播放中交换（走带 harness）"
                } else if index == 0 {
                    "高频交换"
                } else {
                    "高频交换（复跑）"
                },
                swaps: SWAPS_PER_ROUND,
                backlog: BACKLOG_PER_ROUND,
                transport,
            }
        })
        .collect();

    let mut total_swaps = 0u64;
    let mut total_backlog = 0u64;
    let mut total_wall_ms = 0u128;
    let mut total_audio_seconds = 0.0f64;
    let mut total_released = 0u64;
    let mut total_created = 0u64;
    let mut total_audio_allocations = 0u64;
    let mut total_audio_deallocations = 0u64;
    let mut total_audio_releases = 0u64;
    let mut total_attribution = 0u64;

    for (round_index, spec) in specs.iter().enumerate() {
        PROGRESS_ROUND.store(round_index as u64, Ordering::Relaxed);
        PROGRESS_SWAPS.store(0, Ordering::Relaxed);
        let report = run_round(spec, &project, main_thread);
        total_swaps += report.swaps;
        total_backlog += report.publishes - report.swaps;
        total_wall_ms += report.wall_ms;
        total_audio_seconds += report.audio_seconds;
        total_released += report.released_total;
        total_created += report.created;
        total_audio_allocations += report.audio.window.allocations;
        total_audio_deallocations += report.audio.window.deallocations;
        total_audio_releases += report.audio.snapshot_releases;
        total_attribution += report.released_in_attribution;

        println!(
            "[MUST-GATE-012] 轮「{}」: swaps={} publishes={} quanta={} audio_s={:.1} wall_ms={} audio_ms={} \
             audio_alloc={} audio_dealloc={} audio_releases={} switches={} stash={} \
             drain_calls={} drained(churn)={} pruned(churn)={} max_pending_before_drain={} \
             max_quanta_between_drains={} tick_triggers={} backlog={} \
             tick_windows(idle={}/{} median_max_gap={} max_max_gap={} min_ticks={} legacy_mean_gap={:.2}) \
             prune(pruned={} released={} watched={} alloc={}) drain(drained={} released={} watched={} alloc={}) \
             created={} released={} live={} queue_pending={} slot_pending={} release_thread_is_main={} foreign_drains={} \
             stats_mirror(pending={} drained={} drain_calls={} pruned={} release_thread_is_main={} foreign_drains={} stash={})",
            report.label,
            report.swaps,
            report.publishes,
            report.audio.quanta,
            report.audio_seconds,
            report.wall_ms,
            report.audio.elapsed_ms,
            report.audio.window.allocations,
            report.audio.window.deallocations,
            report.audio.snapshot_releases,
            report.audio.switches,
            report.audio.stash_events,
            report.drain_calls,
            report.drained_during_churn,
            report.pruned_during_churn,
            report.max_pending_before_drain,
            report.max_quanta_between_drains,
            report.tick_triggers,
            report.backlog_before_attribution,
            report.idle_tick_windows,
            TICK_WINDOWS,
            report.median_window_max_gap,
            report.max_window_max_gap,
            report.min_window_ticks,
            mean_quanta_per_tick(&report),
            report.pruned_in_attribution,
            report.released_in_prune,
            report.watched_in_prune,
            report.prune_window.allocations,
            report.drained_in_attribution,
            report.released_in_drain,
            report.watched_in_drain,
            report.drain_window.allocations,
            report.created,
            report.released_total,
            report.live,
            report.queue_pending,
            report.slot_pending,
            report.release_thread_is_main,
            report.foreign_drains,
            report.mirror.pending,
            report.mirror.drained,
            report.mirror.drain_calls,
            report.mirror.pruned,
            report.mirror.release_thread_is_main,
            report.mirror.foreign_drains,
            report.mirror.stash_events,
        );

        for failure in &report.failures {
            let line = format!("轮「{}」: {failure}", report.label);
            eprintln!("[MUST-GATE-012] FAIL: {line}");
            failures.push(line);
        }
    }

    PROGRESS_ROUND.store(ROUNDS as u64, Ordering::Relaxed);
    set_stage(STAGE_DONE);

    if total_swaps < 50_000 {
        failures.push(format!(
            "总交换次数 {total_swaps} < 50 000 —— 没达到 [MUST-GATE-012] 的「高频」规模"
        ));
    }
    if total_created != total_released + ROUNDS as u64 {
        failures.push(format!(
            "全局对账等式破：创建 {total_created} ≠ 释放 {total_released} + 存活 {}（每轮 1 个 anchor）",
            ROUNDS
        ));
    }
    if total_audio_deallocations != 0 || total_audio_releases != 0 {
        failures.push(format!(
            "音频线程总计释放 {total_audio_deallocations} 次堆 / {total_audio_releases} 个快照 —— 一票否决"
        ));
    }

    println!(
        "[MUST-GATE-012] 汇总: rounds={ROUNDS} swaps={total_swaps} (+{total_backlog} 尾段积压) \
         wall_ms={total_wall_ms} audio_time_s={total_audio_seconds:.1} \
         音频线程 alloc={total_audio_allocations} dealloc={total_audio_deallocations} \
         快照析构={total_audio_releases}；创建={total_created} 释放={total_released} 存活={ROUNDS}；\
         主线程归属窗口释放={total_attribution}"
    );
    println!(
        "[MUST-GATE-012] 对账等式: 创建 {total_created} == 释放 {total_released} + 存活 {ROUNDS} ⇒ {}",
        if total_created == total_released + ROUNDS as u64 {
            "成立（零泄漏）"
        } else {
            "不成立"
        }
    );

    if failures.is_empty() {
        println!(
            "[MUST-GATE-012] ok: {total_swaps} 次高频交换 / {total_audio_seconds:.1} 秒等价音频时长，\
             音频线程堆释放 0 次、快照析构 0 次；全部旧快照在主线程 60Hz 循环中释放；零泄漏对账成立"
        );
        ExitCode::SUCCESS
    } else {
        eprintln!("[MUST-GATE-012] 失败 {} 项", failures.len());
        ExitCode::FAILURE
    }
}
