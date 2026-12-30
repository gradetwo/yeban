//! `[MUST-GATE-001]` 的**运行期**断言：实时回调路径 **零分配 / 零释放 / 零锁等待 / 零阻塞 I/O**。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use yeban_engine::audio_clip::AudioPcm;
use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::graph::{LatencyTable, PdcPlan};
use yeban_engine::meter::{MeterCollector, MeterFrame, SCRATCH_METERS, meter_channel};
use yeban_engine::mixer::audition_preroll_frames;
use yeban_engine::param::{
    MASTER_GAIN_SLOT, TRACK_GAIN_SLOT, TRACK_PAN_LEFT_SLOT, TRACK_PAN_RIGHT_SLOT,
};
use yeban_engine::ring::{
    DEFAULT_EVENT_CAPACITY, EngineEvent, EventSender, ParamAddress, SCRATCH_EVENTS,
    TransportCommand, event_channel,
};
use yeban_engine::rt::{AutomationTargets, EngineRuntime, EngineStats};
use yeban_engine::rt_probe::{self, RtDiagEvent, RtDiagSink, RtLockProbe};
use yeban_engine::snapshot::{
    EngineSnapshot, RetireQueue, SnapshotSlot, TrackParams, retire_channel,
};
use yeban_engine::transport::TransportState;
use yeban_model::samples::filled_project;
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, BlockSize, CurveType,
    DeviceDefinition, DeviceKind, EntityId, Op, ParameterValue, RoutingEdge, RoutingGraph,
    RoutingKind, SampleRate, StampedOp, TrackKind, TrackV3, YebanProjectV1,
};

mod support;

use support::{
    MixSpec, NoteSpec, audio_clip_asset, audio_clip_project_at, note_project, tuned_project,
};

/// ① 纯渲染窗口的量子数（沿用第一版 `[MUST-GATE-001]` 的规模）。
const PURE_QUANTA: u64 = 10_000;
/// ⭐ ㊸ **总线路由**窗口的量子数（任务单 `#154`）。
const BUS_ROUTING_QUANTA: u64 = 2_000;
/// ⭐ ㊹ **总线插入链**窗口的量子数（任务单 `#158`）。
const BUS_INSERT_QUANTA: u64 = 2_000;
/// ⭐ ㊺ **主总线插入链**窗口的量子数（任务单 `#173`）。
const MASTER_INSERT_QUANTA: u64 = 2_000;
/// ② 逐步交换次数（每次交换后处理 1 个量子）。
const SWAP_STEPWISE: u64 = 63;
/// ② 高频交换次数（每量子一发一换）。
const SWAP_BURST: u64 = 1_000;
/// ③ 走带命令轮数（`Stop`/`Play`/`SeekTicks`/`Play` 轮转）。
const TRANSPORT_ROUNDS: u64 = 200;
/// ③ 播放中的量子数。
const TRANSPORT_PLAY_QUANTA: u64 = 2_000;
/// ③ 停住后的量子数（时钟必须冻结、输出必须静音）。
const TRANSPORT_STOP_QUANTA: u64 = 500;
/// ④ 计量场景的量子数（每 5 个量子做一次 UI 抽干）。
const METER_QUANTA: u64 = 10_000;
/// ④ UI 抽干节拍（量子）。
const METER_TICK_QUANTA: u64 = 5;
/// ④ 单独测量的 UI 抽干次数。
const METER_DRAIN_ROUNDS: u64 = 1_000;
/// ⑤ 自动化场景的量子数（每量子一批 `SetParam`）。
const AUTOMATION_QUANTA: u64 = 2_000;
/// ⑥ 混音链场景的量子数。
const MIX_QUANTA: u64 = 2_000;
/// ⑫ 控制面读取 `EngineStats` 的窗口：每量子读一次（读数路径不许引入分配/锁/I-O）。
const STATS_QUANTA: u64 = 2_000;
/// ⑪ 外线程活动窗口内的量子数（窗口**跨**外线程的 3 次加锁 + 2 次真实 I/O）。
const ATTRIBUTION_QUANTA: u64 = 400;
/// 外线程的阻塞加锁次数（判据 ⑪ 要求它们落在 `foreign_*` 桶里）。
const FOREIGN_LOCKS: u64 = 3;
/// 外线程的诊断（真实 I/O）次数。
const FOREIGN_DIAGS: u64 = 2;
/// 线程握手的等待预算（超时 ⇒ 记失败而不是挂死）。
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(5);
/// 每量子 128 帧 @ 120 BPM / 960 PPQ / 48 kHz ⇒ 1 tick = 25 样本。
const SAMPLES_PER_TICK: u64 = 25;
/// ⑬ 回调缓冲的**边界长度**（帧）：真实 `cpal` 回调拿到的长度不保证是
const CALLBACK_FRAME_EDGES: [usize; 8] = [1, 2, 3, 127, 128, 129, 1024, 1025];
/// ⑬ 非帧对齐的缓冲**样本**数：129 = 64 帧 + 1 个不属于任何完整帧的残余样本。
const CALLBACK_ODD_TAIL_SAMPLES: usize = 129;
/// ⑬ 每种长度各推几轮（覆盖"同一长度反复来"的稳态）。
const CALLBACK_ROUNDS: u64 = 25;
/// ⑭ 每个（采样率, 项目声明缓冲长度）组合下渲染的量子数。
const SAMPLE_RATE_QUANTA: u64 = 40;
/// ⑮ 播放中的"编辑 / 撤销 → 重新发布快照"轮数（= 发布次数 = 窗口数）。
const UNDO_CHURN_QUANTA: u64 = 2_000;
/// ⑮ 主线程排空退役队列的节拍（量子）：128 帧 @48 kHz ⇒ 5 量子 ≈ 13.3 ms ≈ 75 Hz，
const UNDO_CHURN_DRAIN_EVERY: u64 = 5;
/// ⑯ 洪峰持续量子数。
const FLOOD_QUANTA: u64 = 500;
/// ⑰ PDC 延迟线稳态窗口的量子数。
const PDC_QUANTA: u64 = 2_000;
/// ⑰ PDC **跨快照重新武装**窗口的量子数（覆盖 `rearm` 的 `set_delay` 分支）。
const PDC_REARM_QUANTA: u64 = 1_000;
/// ⑰d PDC **槽位重绑**窗口的量子数（覆盖 `rearm` 里"换主人就清线"那一支）。
const PDC_REBIND_QUANTA: u64 = 64;
/// ⑱ 故意不足的**退役队列容量**（条）：生产装配是 64（`Rig::new`）。
const STASH_RETIRE_CAPACITY: usize = 1;
/// ⑱ 的快照交换轮数（每轮：窗口外发布 + 窗口内 1 个量子）。
const STASH_ROUNDS: u64 = 64;
/// ⑲ 的轨道数：**故意超过**电平暂存容量（`SCRATCH_METERS`）—— 母线要占一个槽，
const OVERSIZE_TRACKS: usize = SCRATCH_METERS + 44;
/// ⑲ 的量子数（每个量子都会在 `render_block` 的电平容量分支产生**一次**纯计数诊断）。
const METER_OVERFLOW_QUANTA: u64 = 100;
/// ㉑ 节拍器**开启**侧的量子数（全程打拍：帧位置反算 + 逐样本乘加 + 跨量子游标）。
const METRONOME_QUANTA: u64 = 2_000;
/// ㉑ 节拍器**关闭**侧的量子数（覆盖"整段跳过"的分支）。
const METRONOME_OFF_QUANTA: u64 = 200;
/// ㉑ 夹具的一拍帧数：`filled_project` = 128 BPM / 48 kHz / 4-4
const METRONOME_FRAMES_PER_BEAT: u64 = 22_500;
/// ㉒ 每轨插入混响：逐样本窗口的量子数（两条轨 ⇒ 2 × 10 000 × 128 帧）。
const REVERB_QUANTA: u64 = 10_000;
/// ㉒ 同采样率的重新武装轮数（每轮：窗口外发布 + 窗口内 1 个量子）。
const REVERB_REARM_ROUNDS: u64 = 31;

/// 包住 [`System`] 的计数型分配器。
struct CountingAllocator;

thread_local! {
    /// 本线程是否在观测窗口内（`const` 初始化 ⇒ 无惰性分配、无析构器）。
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
    static DEALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// 本线程是否在分配观测窗口内（`try_with`：线程 teardown 期间绝不 panic）。
fn alloc_armed_here() -> bool {
    ARMED.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: 每个方法都只是"按线程计数 + 原样转发给 `System`"，不改变指针/布局语义，
// 也不持有任何跨调用状态（计数器是线程局部 `Cell`，访问不分配、不加锁）。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if alloc_armed_here() {
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `layout` 合法（`GlobalAlloc` 的契约）。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if alloc_armed_here() {
            let _ = DEALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `ptr` 来自本分配器且 `layout` 与分配时一致。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if alloc_armed_here() {
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `ptr`/`layout` 合法且 `new_size > 0`。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// `[MUST-GATE-001]` 的四元组（锁与 I/O 各带两个分量：尝试/等待、请求/实际发生）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Quad {
    /// 窗口内的堆分配次数（**必须为 0**）。
    allocations: u64,
    /// 窗口内的堆释放次数（**必须为 0**）。
    deallocations: u64,
    /// 窗口内的**阻塞式**加锁尝试（**必须为 0**）。
    lock_blocking: u64,
    /// 窗口内阻塞式加锁**真的等过**的次数（**必须为 0**）。
    lock_waits: u64,
    /// 窗口内进入 I/O 边界的次数（**必须为 0**）。
    io_requests: u64,
    /// 窗口内**真的转交给 sink**（真的发生 I/O）的次数（**必须为 0**）。
    io_ops: u64,
}

impl Quad {
    /// 四元组是否全 0。
    const fn is_zero(&self) -> bool {
        self.allocations == 0
            && self.deallocations == 0
            && self.lock_blocking == 0
            && self.lock_waits == 0
            && self.io_requests == 0
            && self.io_ops == 0
    }

    /// 累加（用于"多个子窗口合成一个场景"）。
    fn add(&mut self, other: &Self) {
        self.allocations = self.allocations.saturating_add(other.allocations);
        self.deallocations = self.deallocations.saturating_add(other.deallocations);
        self.lock_blocking = self.lock_blocking.saturating_add(other.lock_blocking);
        self.lock_waits = self.lock_waits.saturating_add(other.lock_waits);
        self.io_requests = self.io_requests.saturating_add(other.io_requests);
        self.io_ops = self.io_ops.saturating_add(other.io_ops);
    }

    /// 人读的一行。
    fn describe(&self) -> String {
        format!(
            "alloc={} dealloc={} lock_blocking={} lock_waits={} io_requests={} io_ops={}",
            self.allocations,
            self.deallocations,
            self.lock_blocking,
            self.lock_waits,
            self.io_requests,
            self.io_ops
        )
    }
}

/// 一个观测窗口的读数（四元组 + 探针见证量）。
#[derive(Clone, Copy, Debug, Default)]
struct Reading {
    /// 四元组。
    quad: Quad,
    /// 窗口内 `render_block` 经过探针的次数（**必须等于**本窗口处理的量子数）。
    visits: u64,
    /// 窗口内探针**成功**操作那把锁的次数（**必须等于** `visits`：探针真有牙）。
    try_successes: u64,
    /// 窗口内探针试探失败的次数（正常情况下 0：实时路径上无人持有那把锁）。
    try_failures: u64,
    /// 窗口内走 `rt_probe::note_suppressed`（**纯计数**的实时诊断出口）的次数。
    suppressed: u64,
}

/// 在"必须四元组全 0"的窗口内执行 `body`。
fn window<F: FnOnce()>(body: F) -> Reading {
    let _ = ALLOCATIONS.try_with(|count| count.set(0));
    let _ = DEALLOCATIONS.try_with(|count| count.set(0));
    rt_probe::reset_current_thread();
    rt_probe::watch_current_thread();
    let _ = ARMED.try_with(|armed| armed.set(true));

    body();

    let _ = ARMED.try_with(|armed| armed.set(false));
    rt_probe::unwatch_current_thread();
    let probe = rt_probe::window_current_thread();
    Reading {
        quad: Quad {
            allocations: ALLOCATIONS.try_with(Cell::get).unwrap_or(0),
            deallocations: DEALLOCATIONS.try_with(Cell::get).unwrap_or(0),
            lock_blocking: probe.lock_blocking_attempts,
            lock_waits: probe.lock_waits,
            io_requests: probe.io_requests,
            io_ops: probe.io_ops,
        },
        visits: probe.quanta_visits,
        try_successes: probe.lock_try_successes,
        try_failures: probe.lock_try_failures,
        suppressed: probe.suppressed_diag_events,
    }
}

/// 一个场景的累计读数（由若干子窗口合成）+ 见证自检。
#[derive(Default)]
struct Scenario {
    label: &'static str,
    windows: u64,
    expected_quanta: u64,
    visits: u64,
    try_successes: u64,
    try_failures: u64,
    /// 窗口内走纯计数诊断出口的次数（见 [`Reading::suppressed`]）。
    suppressed: u64,
    quad: Quad,
    mismatches: Vec<String>,
    notes: Vec<String>,
}

impl Scenario {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            ..Self::default()
        }
    }

    /// 吸收一个子窗口，并断言"探针位置见证"：窗口里确实跑了 `expected_quanta` 个量子。
    fn absorb(&mut self, expected_quanta: u64, reading: &Reading) {
        self.windows += 1;
        self.expected_quanta = self.expected_quanta.saturating_add(expected_quanta);
        self.visits = self.visits.saturating_add(reading.visits);
        self.try_successes = self.try_successes.saturating_add(reading.try_successes);
        self.try_failures = self.try_failures.saturating_add(reading.try_failures);
        self.suppressed = self.suppressed.saturating_add(reading.suppressed);
        self.quad.add(&reading.quad);
        if reading.visits != expected_quanta {
            self.mismatches.push(format!(
                "子窗口 #{} 期望探针经过 {expected_quanta} 次，实际 {} 次",
                self.windows, reading.visits
            ));
        }
    }

    /// 记一条"覆盖度"证据（人读 + 防假绿）。
    fn note(&mut self, note: impl Into<String>) {
        self.notes.push(note.into());
    }

    /// 见证自检是否成立：探针被跑到过、并且真的能操作那把锁。
    fn witness_ok(&self) -> bool {
        self.visits == self.expected_quanta
            && self.mismatches.is_empty()
            && self.try_successes == self.visits
            && self.try_failures == 0
    }

    fn detail(&self) -> String {
        format!(
            "{}；四元组[{}]；子窗口={} 探针经过={}（期望 {}）试探成功={} 试探失败={}；纯计数诊断={}；{}",
            self.label,
            self.quad.describe(),
            self.windows,
            self.visits,
            self.expected_quanta,
            self.try_successes,
            self.try_failures,
            self.suppressed,
            if self.notes.is_empty() {
                "（无附加证据）".to_owned()
            } else {
                self.notes.join("；")
            }
        )
    }
}

/// 判据表的一行。
struct Criterion {
    id: &'static str,
    title: &'static str,
    ok: bool,
    detail: String,
}

/// 判据收集器：所有判据都跑完再统一打印（一条红不掩盖后面的读数）。
#[derive(Default)]
struct Report {
    criteria: Vec<Criterion>,
}

impl Report {
    fn new() -> Self {
        Self::default()
    }

    fn assert(
        &mut self,
        id: &'static str,
        title: &'static str,
        ok: bool,
        detail: impl Into<String>,
    ) {
        self.criteria.push(Criterion {
            id,
            title,
            ok,
            detail: detail.into(),
        });
    }

    /// 普通场景共用的判定：四元组全 0 **且** 见证成立 **且** 连"纯计数诊断"都为 0。
    fn scenario(&mut self, id: &'static str, title: &'static str, scenario: &Scenario) {
        let ok = scenario.quad.is_zero() && scenario.witness_ok() && scenario.suppressed == 0;
        self.assert(id, title, ok, scenario.detail());
    }

    fn failures(&self) -> usize {
        self.criteria.iter().filter(|c| !c.ok).count()
    }

    fn finish(self) -> ExitCode {
        let passed = self.criteria.iter().filter(|c| c.ok).count();
        let total = self.criteria.len();
        for criterion in &self.criteria {
            println!(
                "[MUST-GATE-001] 判据 {} {} {}",
                criterion.id,
                if criterion.ok { "PASS" } else { "FAIL" },
                criterion.title
            );
            println!("             {}", criterion.detail);
        }
        println!("[MUST-GATE-001] 判据汇总: {passed} / {total} 通过");
        if self.failures() == 0 {
            println!(
                "[MUST-GATE-001] ok: 全部场景（纯渲染 / 快照交换 / 走带 / 电平计量 / 自动化 / 混音链 / \
                 回调缓冲长度边界 / 采样率与声明缓冲切换 / 播放中编辑-撤销 / 满批事件洪峰 / \
                 PDC 补偿延迟线 / 退役队列欠容 / 电平容量不足 / 节拍器 / 每轨插入混响 / 每轨鼓机音源 / \
                 环音符窃取淡出窗口 / 发送-总线路由）四元组全 0；两条溢出路径（N6 选项 A）\
                 走纯计数出口而**仍然** io_requests==0 && io_ops==0（且 suppressed_diag_events>0 ⇒ \
                 真的跑到了溢出）；控制面读取 EngineStats 的读取路径同样全 0；\
                 探针有牙（正对照 + 注入）；线程归属与外线程活动已对账；\
                 实时音频片段 1 000 量子（`Arc<[f32]>` 读 + 绝对帧 → 素材帧 → 逐帧乘加，\
                 最后一个量子 256 个样本全非零作覆盖度见证）同样四元组全 0"
            );
            ExitCode::SUCCESS
        } else {
            for criterion in self.criteria.iter().filter(|c| !c.ok) {
                eprintln!(
                    "[MUST-GATE-001] FAIL 判据 {} {}: {}",
                    criterion.id, criterion.title, criterion.detail
                );
            }
            eprintln!("[MUST-GATE-001] FAIL: {} 条判据未通过", self.failures());
            ExitCode::FAILURE
        }
    }
}

/// 见证型诊断后端：每次 [`rt_probe::diag`] 都会**真的**写一个临时文件并打印一行。
struct WitnessSink {
    file: std::fs::File,
    path: std::path::PathBuf,
    emits: AtomicU64,
    bytes: AtomicU64,
}

impl WitnessSink {
    fn emits(&self) -> u64 {
        self.emits.load(Ordering::SeqCst)
    }

    fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::SeqCst)
    }
}

impl RtDiagSink for WitnessSink {
    fn emit(&self, event: RtDiagEvent) {
        use std::io::Write;

        let line = event.as_str().as_bytes();
        let _ = (&self.file).write_all(line);
        let _ = (&self.file).write_all(b"\n");
        let mut stderr = std::io::stderr().lock();
        let _ = stderr.write_all(line);
        let _ = stderr.write_all(b"\n");
        drop(stderr);

        self.emits.fetch_add(1, Ordering::SeqCst);
        self.bytes
            .fetch_add((line.len() as u64 + 1) * 2, Ordering::SeqCst);
    }
}

/// 安装见证 sink（整个进程一次）；返回句柄供判据读计数。
fn install_witness_sink() -> Arc<WitnessSink> {
    let path = std::env::temp_dir().join(format!(
        "yeban-rt-zero-alloc-witness-{}.log",
        std::process::id()
    ));
    let file = std::fs::File::create(&path).expect("见证 sink 必须能创建临时文件");
    let witness = Arc::new(WitnessSink {
        file,
        path,
        emits: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
    });
    let sink: Arc<dyn RtDiagSink> = witness.clone();
    if rt_probe::install_diag_sink(sink).is_err() {
        panic!("本进程只允许安装一次诊断出口");
    }
    rt_probe::diag(RtDiagEvent::NoSnapshot);
    witness
}

/// 判据用的引擎装配（快照槽 + 退役队列 + 事件生产端 + 电平消费者 + 渲染驱动）。
struct Rig {
    slot: Arc<SnapshotSlot>,
    queue: RetireQueue,
    sender: EventSender,
    collector: MeterCollector,
    runtime: EngineRuntime,
    output: Vec<f32>,
}

impl Rig {
    fn new(project: &YebanProjectV1, revision: u64, meter_capacity: usize) -> Self {
        Self::with_capacities(project, revision, meter_capacity, 64, 64)
    }

    /// 同 [`Self::new`]，但显式打开母线限制器（`#302` 的 ⑥c 覆盖窗用）。
    fn new_with_limiter(project: &YebanProjectV1, revision: u64, meter_capacity: usize) -> Self {
        let snapshot = EngineSnapshot::from_project_with_limiter(project, revision, true)
            .expect("夹具工程必须能编译成快照");
        Self::from_snapshot(snapshot, meter_capacity, 64, 64)
    }

    /// 显式给出**全部四个**通道容量。
    fn with_capacities(
        project: &YebanProjectV1,
        revision: u64,
        meter_capacity: usize,
        retire_capacity: usize,
        event_capacity: usize,
    ) -> Self {
        let snapshot =
            EngineSnapshot::from_project(project, revision).expect("夹具工程必须能编译成快照");
        Self::from_snapshot(snapshot, meter_capacity, retire_capacity, event_capacity)
    }

    /// 用**已经构造好的快照**装配（⑲ 需要"轨道数超过电平暂存容量"的快照，
    fn from_snapshot(
        snapshot: EngineSnapshot,
        meter_capacity: usize,
        retire_capacity: usize,
        event_capacity: usize,
    ) -> Self {
        let slot = SnapshotSlot::new(snapshot);
        let (retire, queue) = retire_channel(retire_capacity);
        let (sender, receiver) = event_channel(event_capacity);
        let (publisher, collector) = meter_channel(meter_capacity);
        let runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
        Self {
            slot,
            queue,
            sender,
            collector,
            runtime,
            output: vec![0.0f32; DEFAULT_BLOCK_FRAMES * 2],
        }
    }

    /// 把输出缓冲准备到至少 `samples` 长（`resize` 会分配 ⇒ **只在窗口之外调用**）。
    fn reserve_output(&mut self, samples: usize) {
        if self.output.len() < samples {
            self.output.resize(samples, 0.0);
        }
    }

    /// 推一次**任意帧数**的回调缓冲（交错、2 声道）——
    fn callback_frames(&mut self, frames: usize) {
        let samples = frames * 2;
        let Self {
            runtime, output, ..
        } = self;
        runtime.process_quantum(&mut output[..samples], 2);
    }

    /// 推一次**非帧对齐**的缓冲：`samples` 个样本里最后 1 个不属于任何完整帧
    fn callback_samples(&mut self, samples: usize) {
        let Self {
            runtime, output, ..
        } = self;
        runtime.process_quantum(&mut output[..samples], 2);
    }

    /// 推一个 128 帧的量子。
    fn step(&mut self) {
        self.output.fill(0.0);
        self.runtime.process_quantum(&mut self.output, 2);
    }

    /// 在观测窗口内推 `quanta` 个量子。
    fn pump(&mut self, quanta: u64) -> Reading {
        window(|| {
            for _ in 0..quanta {
                self.step();
            }
        })
    }

    /// 预热：一次性惰性路径（FPU 武装、首份快照武装、波表/包络模板）不计入判据。
    fn preheat(&mut self) {
        self.step();
    }

    /// 发一条走带命令（**窗口之外**：控制线程允许分配）。
    fn send_transport(&mut self, command: TransportCommand) {
        let batch = [EngineEvent::Transport { command }];
        let written = self.sender.publish(&batch);
        assert_eq!(written, 1, "走带命令必须被通道接受（{command:?}）");
    }

    fn stats(&self) -> EngineStats {
        self.runtime.stats()
    }
}

/// 256 个交叠音符（整个测量窗口里都有声部在跑）。
fn saturated_notes() -> Vec<NoteSpec> {
    (0..256u64)
        .map(|index| NoteSpec::at(index * 240, 480, 60 + (index % 12) as u8, 100))
        .collect()
}

fn scenario_pure_render(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("①纯渲染");
    scenario.absorb(PURE_QUANTA, &rig.pump(PURE_QUANTA));
    let stats = rig.stats();
    scenario.note(format!(
        "quanta={} meter_frames={} event_bulk_pops={} limiter_reductions={}",
        stats.quanta, stats.meter_frames, stats.event_bulk_pops, stats.limiter_gain_reductions
    ));
    report.scenario(
        "①",
        "[MUST-GATE-001] 纯渲染 10 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "①c",
        "覆盖度：10 000 量子确实被处理",
        stats.quanta >= PURE_QUANTA && stats.event_bulk_pops >= PURE_QUANTA,
        format!(
            "quanta={}（要求 ≥ {PURE_QUANTA}）event_bulk_pops={}（每量子一次批量出队）",
            stats.quanta, stats.event_bulk_pops
        ),
    );
}

fn scenario_snapshot_swap(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("②快照交换");
    let mut released_on_main = 0u64;

    for revision in 2..=(SWAP_STEPWISE + 1) {
        let next = EngineSnapshot::from_project(&project, revision).expect("快照必须能编译");
        rig.slot.publish(next);
        scenario.absorb(1, &rig.pump(1));
        released_on_main += rig.queue.drain(64) as u64;
    }

    for offset in 0..SWAP_BURST {
        let revision = SWAP_STEPWISE + 2 + offset;
        let next = EngineSnapshot::from_project(&project, revision).expect("快照必须能编译");
        rig.slot.publish(next);
        scenario.absorb(1, &rig.pump(1));
        if offset % 8 == 0 {
            released_on_main += rig.queue.drain(64) as u64;
        }
    }
    released_on_main += rig.queue.drain(64) as u64;

    let stats = rig.stats();
    scenario.note(format!(
        "发布={} 实际切换={} 主线程回收={released_on_main} 退役队列满寄存={}",
        SWAP_STEPWISE + SWAP_BURST,
        stats.snapshot_switches,
        rig.runtime.snapshot_stash_events()
    ));
    report.scenario(
        "②",
        "[MUST-GATE-001] 快照交换（63 次逐步 + 1 000 次高频）：四元组全 0",
        &scenario,
    );

    report.assert(
        "②c",
        "覆盖度：高频交换真的发生且旧快照在主线程回收",
        stats.snapshot_switches >= SWAP_BURST && released_on_main > 0,
        format!(
            "实际切换={}（要求 ≥ {SWAP_BURST}）主线程回收={released_on_main}（> 0）",
            stats.snapshot_switches
        ),
    );
}

fn scenario_transport(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("③走带");

    for round in 0..TRANSPORT_ROUNDS {
        let command = match round % 4 {
            0 => TransportCommand::Stop,
            1 => TransportCommand::Play,
            2 => TransportCommand::SeekTicks(round * 37),
            _ => TransportCommand::Play,
        };
        rig.send_transport(command);
        scenario.absorb(1, &rig.pump(1));
    }

    let scene_bpm = rig.runtime.transport().bpm() + 17.0;
    rig.runtime.queue_scene_launch(
        None,
        scene_bpm,
        yeban_model::LaunchQuantization::Bar,
        yeban_model::TimeSignature {
            numerator: 4,
            denominator: 4,
        },
    );
    assert!(
        rig.runtime.has_pending_scene_launch(),
        "覆盖度前提：排队必须成立（否则下面的生效读数恒 0）"
    );

    rig.send_transport(TransportCommand::Play);
    scenario.absorb(TRANSPORT_PLAY_QUANTA, &rig.pump(TRANSPORT_PLAY_QUANTA));

    rig.send_transport(TransportCommand::Stop);
    scenario.absorb(1, &rig.pump(1));
    let frozen_before = rig.runtime.position_ticks();
    scenario.absorb(TRANSPORT_STOP_QUANTA, &rig.pump(TRANSPORT_STOP_QUANTA));
    let frozen_after = rig.runtime.position_ticks();

    let stats = rig.stats();
    scenario.note(format!(
        "走带命令={} 推进量子={} 位置 tick={} 冻结前后={frozen_before}->{frozen_after}",
        stats.transport_commands, stats.transport_quanta, stats.position_ticks
    ));
    report.scenario(
        "③",
        "[MUST-GATE-001] 走带 Play/Stop/Seek：四元组全 0",
        &scenario,
    );

    report.assert(
        "③d",
        "⭐ 覆盖度：量化场景启动在**本见证的窗口内**真的生效过（实时路径被走过）",
        stats.scene_launches_applied >= 1,
        format!(
            "scene_launches_applied={}（要求 ≥ 1；否则新路径未被本见证覆盖）",
            stats.scene_launches_applied
        ),
    );
    report.assert(
        "③c",
        "覆盖度：命令被应用、推进发生过、停住窗口时钟冻结",
        stats.transport_commands >= TRANSPORT_ROUNDS
            && stats.transport_quanta > 0
            && stats.transport_state == TransportState::Stopped
            && frozen_before == frozen_after,
        format!(
            "命令={}（要求 ≥ {TRANSPORT_ROUNDS}）推进量子={} 状态={:?} 停住窗口位置 {} -> {}",
            stats.transport_commands,
            stats.transport_quanta,
            stats.transport_state,
            frozen_before,
            frozen_after
        ),
    );
}

fn scenario_metering(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("④电平计量");
    let mut scratch = [MeterFrame::default(); 512];
    let mut ui_ticks = 0u64;
    let mut drained = 0u64;
    let mut insane = 0u64;

    for _ in 0..(METER_QUANTA / METER_TICK_QUANTA) {
        scenario.absorb(METER_TICK_QUANTA, &rig.pump(METER_TICK_QUANTA));
        let popped = rig.collector.tick(&mut scratch);
        for frame in &scratch[..popped] {
            if !frame.is_sane() {
                insane += 1;
            }
        }
        drained += popped as u64;
        ui_ticks += 1;
    }

    let drain_reading = window(|| {
        for _ in 0..METER_DRAIN_ROUNDS {
            let popped = rig.collector.tick(&mut scratch);
            std::hint::black_box(popped);
        }
    });

    let stats = rig.stats();
    scenario.note(format!(
        "UI 抽干={ui_ticks} 次/共 {drained} 帧 非有限帧={insane} 每量子批量发布={} 计量帧={}",
        stats.meter_bulk_publishes, stats.meter_frames
    ));
    report.scenario(
        "④",
        "[MUST-GATE-001] 电平计量 10 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "④c",
        "覆盖度：每量子恰好一次批量发布、UI 真的抽到帧且全部有限",
        stats.meter_bulk_publishes >= METER_QUANTA && drained > 0 && insane == 0,
        format!(
            "批量发布={}（要求 ≥ {METER_QUANTA}）抽到帧={drained} 非有限帧={insane}",
            stats.meter_bulk_publishes
        ),
    );

    report.assert(
        "④d",
        "UI 侧抽干 1 000 次：零分配零释放（不把控制侧的内存压力带进实时线程）",
        drain_reading.quad.allocations == 0 && drain_reading.quad.deallocations == 0,
        format!(
            "抽干窗口四元组[{}]（探针经过={}）",
            drain_reading.quad.describe(),
            drain_reading.visits
        ),
    );
}

fn scenario_automation(report: &mut Report) {
    let mut fixture = note_project(&[NoteSpec::at(0, 4_800, 60, 100)]);
    let track = fixture.track;
    let target = AutomationTarget::TrackVolume { track_id: track };
    let mut lane = AutomationLane {
        target,
        points: BTreeMap::new(),
        read_enabled: true,
        write_mode: AutomationWriteMode::Off,
        domain: None,
        bound_device_id: None,
    };
    for (tick, value) in [(0u64, -6.0f32), (2_400, 3.0), (4_800, -12.0)] {
        let id = EntityId::new();
        lane.points.insert(
            id,
            AutomationPoint {
                id,
                tick,
                value,
                curve: CurveType::Linear,
            },
        );
    }
    fixture
        .project
        .tracks
        .get_mut(&track)
        .expect("夹具里必须有那条 MIDI 轨")
        .automation_lanes
        .insert(target, lane);

    let master = fixture.master;
    let master_target = AutomationTarget::TrackVolume { track_id: master };
    let mut master_lane = AutomationLane {
        target: master_target,
        points: BTreeMap::new(),
        read_enabled: true,
        write_mode: AutomationWriteMode::Off,
        domain: None,
        bound_device_id: None,
    };
    for (tick, value) in [(0u64, -3.0f32), (2_400, 0.0), (4_800, -9.0)] {
        let id = EntityId::new();
        master_lane.points.insert(
            id,
            AutomationPoint {
                id,
                tick,
                value,
                curve: CurveType::Linear,
            },
        );
    }
    fixture
        .project
        .tracks
        .get_mut(&master)
        .expect("夹具里必须有主总线轨")
        .automation_lanes
        .insert(master_target, master_lane);

    let mut rig = Rig::new(&fixture.project, 1, 4096);
    rig.preheat();
    let frames_before = rig.stats().param_gain_frames;
    let master_frames_before = rig.stats().param_master_gain_frames;
    let pan_frames_before = rig.runtime.pan_automation_frames();

    let mut scenario = Scenario::new("⑤自动化求值");
    let mut lowest = f32::INFINITY;
    let mut highest = f32::NEG_INFINITY;
    let mut master_lowest = f32::INFINITY;
    let mut master_highest = f32::NEG_INFINITY;
    let mut published = 0u64;

    for quantum in 0..AUTOMATION_QUANTA {
        let tick = (quantum * DEFAULT_BLOCK_FRAMES as u64) / SAMPLES_PER_TICK;
        let value = fixture
            .project
            .automation_value_at(&target, tick)
            .expect("目标必须存在于夹具工程里")
            .unwrap_or(0.0);
        lowest = lowest.min(value);
        highest = highest.max(value);

        let value = yeban_dsp::math::db_to_gain(value);

        let master_value = fixture
            .project
            .automation_value_at(&master_target, tick)
            .expect("主总线目标必须存在于夹具工程里")
            .unwrap_or(0.0);
        master_lowest = master_lowest.min(master_value);
        master_highest = master_highest.max(master_value);
        let master_value = yeban_dsp::math::db_to_gain(master_value);

        let batch = [
            EngineEvent::SetParam {
                target: ParamAddress::new(track, TRACK_GAIN_SLOT),
                value,
            },
            EngineEvent::SetParam {
                target: ParamAddress::new(master, MASTER_GAIN_SLOT),
                value: master_value,
            },
            EngineEvent::SetParam {
                target: ParamAddress::new(track, TRACK_PAN_LEFT_SLOT),
                value: 0.3 + 0.6 * ((quantum % 40) as f32 / 39.0),
            },
            EngineEvent::SetParam {
                target: ParamAddress::new(track, TRACK_PAN_RIGHT_SLOT),
                value: 0.9 - 0.6 * ((quantum % 40) as f32 / 39.0),
            },
        ];
        published += rig.sender.publish(&batch) as u64;

        scenario.absorb(1, &rig.pump(1));
    }

    let stats = rig.stats();
    scenario.note(format!(
        "求值 {AUTOMATION_QUANTA} 次（轨值域 {lowest:.3} .. {highest:.3} / \
         主总线值域 {master_lowest:.3} .. {master_highest:.3}）发布 {published} 条 实时侧应用 {} 条",
        stats.events_applied
    ));
    report.scenario(
        "⑤",
        "[MUST-GATE-001] 自动化求值 2 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑤c",
        "覆盖度：自动化曲线真的被求值（值在动）且事件真的被实时侧出队",
        highest > lowest && stats.events_applied >= AUTOMATION_QUANTA,
        format!(
            "值域 {lowest:.3} .. {highest:.3}（必须不同）实时侧应用={}（要求 ≥ {AUTOMATION_QUANTA}）",
            stats.events_applied
        ),
    );

    let gain_frames = stats.param_gain_frames.saturating_sub(frames_before);
    report.assert(
        "⑤d",
        "覆盖度：参数目标表真的把增益乘进了样本（见证读数 = 量子数 × 128）",
        gain_frames == AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64
            && stats.param_gain_rejects == 0
            && stats.param_unmapped_events == 0,
        format!(
            "乘过的帧数={gain_frames}（要求 {}）；非法值={} 未映射={}（都要求 0）",
            AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64,
            stats.param_gain_rejects,
            stats.param_unmapped_events
        ),
    );

    let pan_frames = rig
        .runtime
        .pan_automation_frames()
        .saturating_sub(pan_frames_before);
    report.assert(
        "⑤f",
        "覆盖度：声相自动化真的走**逐样本平滑**路径（见证读数 = 量子数 × 128）",
        pan_frames == AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64
            && rig.runtime.pan_automation_value_rejects() == 0,
        format!(
            "平滑声相乘过的帧数={pan_frames}（要求 {}，即窗口内每一帧）；声相值拒绝={}（要求 0）",
            AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64,
            rig.runtime.pan_automation_value_rejects()
        ),
    );

    let master_gain_frames = stats
        .param_master_gain_frames
        .saturating_sub(master_frames_before);
    report.assert(
        "⑤e",
        "覆盖度：主总线槽位也把增益乘进了样本（见证读数 = 量子数 × 128，且逐轨读数不冒充它）",
        master_gain_frames == AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64
            && stats.param_unmapped_events == 0
            && stats.param_gain_rejects == 0,
        format!(
            "主总线乘过的帧数={master_gain_frames}（要求 {}）；逐轨乘过的帧数={gain_frames}；\
             未映射={} 非法值={}（都要求 0）",
            AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64,
            stats.param_unmapped_events,
            stats.param_gain_rejects
        ),
    );
}

fn scenario_mix_chain(report: &mut Report) {
    let mut notes = saturated_notes();
    notes.extend((0..40u64).map(|index| NoteSpec::at(0, 96_000, 48 + (index % 12) as u8, 100)));
    let mut fixture = tuned_project(
        &notes,
        MixSpec {
            volume_db: 6.0,
            pan: -1.0,
            cutoff_hz: Some(2_000.0),
            resonance: 0.4,
        },
    );
    fixture
        .project
        .tracks
        .get_mut(&fixture.master)
        .expect("`tuned_project` 的母线在 tracks 里")
        .volume_db = 6.0;

    let mut rig = Rig::new_with_limiter(&fixture.project, 1, 8192);
    rig.preheat();

    let mut scenario = Scenario::new("⑥限制器/混音链");
    let mut nan = 0u64;
    let reading = window(|| {
        for _ in 0..MIX_QUANTA {
            rig.step();
            nan += rig.output.iter().filter(|sample| sample.is_nan()).count() as u64;
        }
    });
    scenario.absorb(MIX_QUANTA, &reading);

    let stats = rig.stats();
    let armed_master_gain = rig.runtime.armed_master_gain();
    let right_nonzero = rig
        .output
        .iter()
        .skip(1)
        .step_by(2)
        .filter(|sample| **sample != 0.0)
        .count();
    scenario.note(format!(
        "限制器压过={} 最大压限={:.4} 声部窃取={} 触发音符={} NaN={nan} 右声道非零={right_nonzero} \
         主总线武装增益={armed_master_gain:.4}",
        stats.limiter_gain_reductions,
        stats.limiter_max_reduction,
        stats.voice_steals,
        stats.notes_triggered
    ));
    report.scenario(
        "⑥",
        "[MUST-GATE-001] 限制器/混音链 2 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑥c",
        "覆盖度：限制器真的压过、声部窃取真的发生、声相真的在线、\
         **主总线推子**真的被武装成非单位增益、输出无 NaN",
        stats.limiter_gain_reductions > 0
            && stats.voice_steals > 0
            && right_nonzero == 0
            && nan == 0
            && armed_master_gain.to_bits() != 1.0f32.to_bits(),
        format!(
            "压过样本={}（要求 > 0）窃取={}（要求 > 0）右声道非零={right_nonzero}（要求 0）\
             NaN={nan}（要求 0）主总线武装增益={armed_master_gain}（要求 ≠ 1.0，否则新增的乘没被走到）",
            stats.limiter_gain_reductions, stats.voice_steals
        ),
    );
}

/// ㉔：**环音符**（`EngineEvent::NoteOn` / `NoteOff`）把复音池灌满 ⇒ 第 17 条触发
fn scenario_ring_note_steal_fade(report: &mut Report) {
    let fixture = note_project(&[]);
    let track = fixture.track;
    let project = fixture.project;
    let mut rig = Rig::new(&project, 1, 8192);
    rig.preheat();

    for step in 0..16u8 {
        assert_eq!(
            rig.sender.publish(&[EngineEvent::NoteOn {
                track,
                pitch: 60 + step,
                velocity: 100,
            }]),
            1,
            "灌池的每一条 NoteOn 都必须被通道接受"
        );
    }
    rig.step();
    assert_eq!(
        rig.stats().poly_active_voices,
        16,
        "⭐ 前置：16 条环音符必须先真的占满池"
    );

    assert_eq!(
        rig.sender.publish(&[EngineEvent::NoteOn {
            track,
            pitch: 80,
            velocity: 100,
        }]),
        1
    );

    let mut scenario = Scenario::new("㉔环音符窃取淡出窗口");

    scenario.absorb(1, &rig.pump(1));
    let after_steal = rig.stats();

    assert_eq!(
        rig.sender
            .publish(&[EngineEvent::NoteOff { track, pitch: 80 }]),
        1
    );
    scenario.absorb(1, &rig.pump(1));
    scenario.absorb(64, &rig.pump(64));

    let stats = rig.stats();
    scenario.note(format!(
        "窃取={}（要求 > 0）松键孤儿={}（要求 0）器件触发={} 收尾声部={}（要求 15 = 仍按住的 15 条）\
         淡出窗口内被接住的释放＝窗口 B（触发量子与窃取量子已错开 ⇒ pending 不会被回收丢掉）",
        stats.note_steals,
        stats.orphan_note_offs,
        stats.poly_notes_triggered,
        stats.poly_active_voices
    ));
    report.scenario(
        "㉔",
        "[MUST-GATE-001] 环音符窃取淡出窗口（NoteOn 分支 / NoteOff 分支 / 挂起匹配支路）：四元组全 0",
        &scenario,
    );

    report.assert(
        "㉔c",
        "覆盖度：池真的被环音符灌满并窃取、窗口内的释放真的被挂起音符接住（孤儿 0）、\
         被窃取的那一个槽真的回收（15 条仍按住）",
        after_steal.note_steals > 0
            && after_steal.poly_active_voices == 16
            && stats.note_steals > 0
            && stats.orphan_note_offs == 0
            && stats.poly_active_voices == 15,
        format!(
            "窃取后 note_steals={} 声部={}（要求 16，即淡出窗口里被窃取者仍占着槽）；\
             收尾 note_steals={} orphan_note_offs={}（要求 0）声部={}（要求 15）",
            after_steal.note_steals,
            after_steal.poly_active_voices,
            stats.note_steals,
            stats.orphan_note_offs,
            stats.poly_active_voices
        ),
    );
}

/// 非帧对齐缓冲的哨兵值。
const TAIL_SENTINEL: f32 = f32::NAN;

/// ⑬：把**回调缓冲长度**当成被测变量。
fn scenario_callback_buffer_edges(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    rig.send_transport(TransportCommand::Play);
    let largest = *CALLBACK_FRAME_EDGES.last().unwrap_or(&1);
    rig.reserve_output(largest * 2);
    rig.reserve_output(CALLBACK_ODD_TAIL_SAMPLES);

    let mut scenario = Scenario::new("⑬回调缓冲长度边界");
    let mut expected_blocks = 0u64;
    let mut aligned_sentinel_leaks = 0u64;
    let mut odd_tail_sentinels = 0u64;
    let mut odd_tail_expected = 0u64;
    let mut frames_served = 0u64;

    let reading = window(|| {
        for _ in 0..CALLBACK_ROUNDS {
            for &frames in &CALLBACK_FRAME_EDGES {
                expected_blocks += frames.div_ceil(DEFAULT_BLOCK_FRAMES) as u64;
                frames_served += frames as u64;
                rig.output.fill(TAIL_SENTINEL);
                rig.callback_frames(frames);
                aligned_sentinel_leaks += rig.output[..frames * 2]
                    .iter()
                    .filter(|sample| sample.is_nan())
                    .count() as u64;
            }
            let frames = CALLBACK_ODD_TAIL_SAMPLES / 2;
            expected_blocks += frames.div_ceil(DEFAULT_BLOCK_FRAMES) as u64;
            odd_tail_expected += 1;
            rig.output.fill(TAIL_SENTINEL);
            rig.callback_samples(CALLBACK_ODD_TAIL_SAMPLES);
            odd_tail_sentinels += rig.output[..CALLBACK_ODD_TAIL_SAMPLES]
                .iter()
                .filter(|sample| sample.is_nan())
                .count() as u64;
        }
    });
    scenario.absorb(expected_blocks, &reading);
    scenario.note(format!(
        "长度集合={CALLBACK_FRAME_EDGES:?} × {CALLBACK_ROUNDS} 轮 + 每轮一次 {CALLBACK_ODD_TAIL_SAMPLES} 样本；\
         共喂入 {frames_served} 帧 / {expected_blocks} 个量子；帧对齐缓冲残留哨兵={aligned_sentinel_leaks}（要求 0）"
    ));
    report.scenario(
        "⑬",
        "[MUST-GATE-001] 回调缓冲长度边界（1..1025 帧 + 非帧对齐）：四元组全 0",
        &scenario,
    );

    rig.output.fill(TAIL_SENTINEL);
    let split = window(|| rig.callback_frames(largest));
    report.assert(
        "⑬c",
        "覆盖度：非帧对齐缓冲只留下约定的残余样本；单次 1 025 帧真的被切成 9 个量子",
        aligned_sentinel_leaks == 0
            && odd_tail_sentinels == odd_tail_expected
            && split.visits == largest.div_ceil(DEFAULT_BLOCK_FRAMES) as u64
            && split.visits > 1,
        format!(
            "帧对齐残留哨兵={aligned_sentinel_leaks}（要求 0）；非对齐 129 样本的残余哨兵={odd_tail_sentinels}\
             （要求 {odd_tail_expected}，即每轮恰好 1 个）；单次 {largest} 帧 ⇒ 量子数={}（要求 9）",
            split.visits
        ),
    );
}

/// ⑭：渲染途中切换**采样率**与项目声明的 `block_size`（每条都是一次快照修订）。
fn scenario_declared_audio_config_switch(report: &mut Report) {
    let fixture = note_project(&saturated_notes());
    let mut project = fixture.project;
    let mut rig = Rig::new(&project, 1, 4096);
    rig.send_transport(TransportCommand::Play);
    rig.preheat();

    let mut scenario = Scenario::new("⑭采样率/声明缓冲切换");
    let mut observed: Vec<f32> = Vec::new();
    let mut expected: Vec<f32> = Vec::new();
    let mut revision = 2u64;
    let ticks_before = rig.stats().position_ticks;

    for _ in 0..2 {
        for rate in SampleRate::ALL {
            for block in BlockSize::ALL {
                project.audio_config.sample_rate = rate;
                project.audio_config.block_size = block;
                let next =
                    EngineSnapshot::from_project(&project, revision).expect("快照必须能编译");
                rig.slot.publish(next);
                revision += 1;
                scenario.absorb(SAMPLE_RATE_QUANTA, &rig.pump(SAMPLE_RATE_QUANTA));
                observed.push(rig.stats().quanta_per_second.unwrap_or(f32::NAN));
                expected.push(rate.hz() as f32 / DEFAULT_BLOCK_FRAMES as f32);
            }
        }
    }

    let stats = rig.stats();
    let distinct = observed
        .iter()
        .fold(Vec::<f32>::new(), |mut seen, value| {
            if !seen.contains(value) {
                seen.push(*value);
            }
            seen
        })
        .len();
    scenario.note(format!(
        "切换 {} 次（{} 采样率 × {} 声明缓冲 × 2 轮）；武装的量子/秒={distinct} 个不同值；\
         走带位置 {ticks_before} -> {} tick；合成样本={}",
        observed.len(),
        SampleRate::ALL.len(),
        BlockSize::ALL.len(),
        stats.position_ticks,
        stats.rendered_samples
    ));
    report.scenario(
        "⑭",
        "[MUST-GATE-001] 采样率/声明缓冲切换 2 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑭c",
        "覆盖度：每次切换都真的重新武装（量子/秒逐项等于 采样率/128，且与声明缓冲无关）",
        observed == expected
            && distinct == SampleRate::ALL.len()
            && stats.position_ticks > ticks_before,
        format!(
            "武装值逐项比对={}（要求 true；{} 项）；不同值={distinct}（要求 {}）；\
             走带 {ticks_before} -> {}（要求前进）",
            observed == expected,
            observed.len(),
            SampleRate::ALL.len(),
            stats.position_ticks
        ),
    );
}

/// ⑮：**播放中**每量子做一次「走 `Op` 层的编辑或它的逆操作（撤销）→ 重新发布快照」，
fn scenario_undo_churn_while_playing(report: &mut Report) {
    let fixture = note_project(&saturated_notes());
    let track = fixture.track;
    let mut project = fixture.project;
    let mut rig = Rig::new(&project, 1, 4096);
    rig.send_transport(TransportCommand::Play);
    rig.preheat();

    let base = project
        .tracks
        .get(&track)
        .expect("夹具必须有那条 MIDI 轨")
        .volume_db;
    let edit = StampedOp::user_ui(
        1,
        Op::SetParam {
            target: AutomationTarget::TrackVolume { track_id: track },
            old_val: base,
            new_val: base + 6.0,
        },
    );

    let mut scenario = Scenario::new("⑮播放中编辑/撤销");
    let mut released_on_main = 0u64;
    let mut edits = 0u64;
    let mut undos = 0u64;

    for index in 0..UNDO_CHURN_QUANTA {
        if index % 2 == 0 {
            edit.apply(&mut project)
                .expect("SetParam 必须能应用到夹具工程");
            edits += 1;
        } else {
            edit.apply_inverse(&mut project)
                .expect("SetParam 的逆操作必须能应用");
            undos += 1;
        }
        let next = EngineSnapshot::from_project(&project, index + 2).expect("快照必须能编译");
        rig.slot.publish(next);
        scenario.absorb(1, &rig.pump(1));
        if index % UNDO_CHURN_DRAIN_EVERY == 0 {
            released_on_main += rig.queue.drain(64) as u64;
        }
    }
    released_on_main += rig.queue.drain(64) as u64;

    let stats = rig.stats();
    scenario.note(format!(
        "编辑={edits} 撤销={undos} 发布={UNDO_CHURN_QUANTA}；实际切换={} 主线程回收={released_on_main}；\
         走带位置={} tick 状态={:?}；释放线程=主线程?{} 外线程排空={} 退役满寄存={}",
        stats.snapshot_switches,
        stats.position_ticks,
        stats.transport_state,
        stats.release_thread_is_main,
        stats.foreign_drains,
        stats.snapshot_stash_events
    ));
    report.scenario(
        "⑮",
        "[MUST-GATE-001] 播放中编辑/撤销 2 000 轮 + 2 000 次快照交换：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑮c",
        "覆盖度：编辑与撤销都真的应用过；快照真的切过；走带在走；旧快照只在主线程释放且无积压",
        edits > 0
            && undos > 0
            && stats.snapshot_switches >= UNDO_CHURN_QUANTA
            && stats.position_ticks > 0
            && released_on_main > 0
            && stats.release_thread_is_main
            && stats.foreign_drains == 0
            && stats.snapshot_stash_events == 0,
        format!(
            "编辑={edits}（要求 >0）撤销={undos}（要求 >0）切换={}（要求 ≥{UNDO_CHURN_QUANTA}）\
             位置={}（要求 >0）主线程回收={released_on_main}（要求 >0）释放归属主线程={} \
             外线程排空={}（要求 0）退役满寄存={}（要求 0）",
            stats.snapshot_switches,
            stats.position_ticks,
            stats.release_thread_is_main,
            stats.foreign_drains,
            stats.snapshot_stash_events
        ),
    );
}

/// ⑯：每量子发布**一整批** `SCRATCH_EVENTS` = 128 条事件（参数 + 音符 + 走带混排），
fn scenario_event_flood(report: &mut Report) {
    let fixture = note_project(&saturated_notes());
    let track = fixture.track;
    let project = fixture.project;
    let mut rig = Rig::with_capacities(&project, 1, 4096, 64, DEFAULT_EVENT_CAPACITY);
    rig.send_transport(TransportCommand::Play);
    rig.preheat();

    let mut scenario = Scenario::new("⑯满批事件洪峰");
    let mut batch = [EngineEvent::IDLE; SCRATCH_EVENTS];
    let mut published = 0u64;

    for _ in 0..FLOOD_QUANTA {
        for (slot, event) in batch.iter_mut().enumerate() {
            *event = match slot % 4 {
                0 => EngineEvent::SetParam {
                    target: ParamAddress::new(track, (slot % 8) as u16),
                    value: (slot as f32) * 0.5 - 8.0,
                },
                1 => EngineEvent::NoteOn {
                    track,
                    pitch: 48 + (slot % 12) as u8,
                    velocity: 100,
                },
                2 => EngineEvent::NoteOff {
                    track,
                    pitch: 48 + (slot % 12) as u8,
                },
                _ => EngineEvent::Transport {
                    command: TransportCommand::Play,
                },
            };
        }
        published += rig.sender.publish(&batch) as u64;
        scenario.absorb(1, &rig.pump(1));
    }

    let stats = rig.stats();
    scenario.note(format!(
        "每量子 {SCRATCH_EVENTS} 条 × {FLOOD_QUANTA} 量子 = 尝试 {} 条，通道接受 {published} 条；\
         实时侧应用={} 批量出队={}（要求 = {FLOOD_QUANTA}）；通道容量={}",
        FLOOD_QUANTA * SCRATCH_EVENTS as u64,
        stats.events_applied,
        stats.event_bulk_pops,
        rig.sender.capacity()
    ));
    report.scenario(
        "⑯",
        "[MUST-GATE-001] 满批事件洪峰（128 条/量子）500 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑯c",
        "覆盖度：每一条都被通道接受并被实时侧出队计数（满块边界真的走到）",
        published == FLOOD_QUANTA * SCRATCH_EVENTS as u64
            && stats.events_applied >= FLOOD_QUANTA * SCRATCH_EVENTS as u64
            && stats.event_bulk_pops >= FLOOD_QUANTA,
        format!(
            "接受={published}（要求 {}）实时侧应用={}（要求 ≥{}）批量出队={}（要求 ≥{FLOOD_QUANTA}）",
            FLOOD_QUANTA * SCRATCH_EVENTS as u64,
            stats.events_applied,
            FLOOD_QUANTA * SCRATCH_EVENTS as u64,
            stats.event_bulk_pops
        ),
    );
}

/// `filled_project()` 里各节点自身的延迟在**跨快照重新武装**时乘上的倍数。
const PDC_REARM_FACTOR: u32 = 3;

/// ⑰：**PDC 延迟线的逐样本环形读写真的在实时窗口里跑**，且四元组仍全 0。
fn scenario_pdc_delay_lines(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let plan = EngineSnapshot::from_project(&project, 1).expect("快照必须能编译");
    let armed = armed_pdc(&rig, &project, plan.pdc());
    let (positive, total) = (armed.positive, armed.total);

    let mut scenario = Scenario::new("⑰PDC 延迟线");

    let mut nonzero = 0u64;
    let reading = window(|| {
        for _ in 0..PDC_QUANTA {
            rig.step();
            nonzero += rig.output.iter().filter(|sample| **sample != 0.0).count() as u64;
        }
    });
    scenario.absorb(PDC_QUANTA, &reading);
    scenario.note(format!(
        "武装延迟>0 的节点={positive} 延迟和={total} 帧；窗口内非零样本={nonzero}"
    ));

    let mut latencies = LatencyTable::new();
    for (node, frames) in LatencyTable::from_project(&project).iter() {
        latencies.set(*node, frames.saturating_mul(PDC_REARM_FACTOR));
    }
    let rearmed = EngineSnapshot::from_project_with_latencies(&project, 2, &latencies)
        .expect("快照必须能编译");
    rig.slot.publish(rearmed);
    scenario.absorb(PDC_REARM_QUANTA, &rig.pump(PDC_REARM_QUANTA));

    let stats = rig.stats();
    let rearm_plan = EngineSnapshot::from_project_with_latencies(&project, 2, &latencies)
        .expect("快照必须能编译");
    let after = armed_pdc(&rig, &project, rearm_plan.pdc());

    report.scenario(
        "⑰",
        "[MUST-GATE-001] PDC 补偿延迟线（2 000 量子稳态 + 1 000 量子重新武装）：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑰c",
        "覆盖度：武装延迟逐节点等于计划、至少一条 > 0、窗口里真有样本流过、重新武装后等于新计划",
        armed.mismatches.is_empty()
            && positive >= 1
            && total > 0
            && nonzero > 0
            && after.mismatches.is_empty()
            && after.positive >= 1
            && after.total == total * u64::from(PDC_REARM_FACTOR)
            && stats.pdc_processed_blocks >= PDC_QUANTA + PDC_REARM_QUANTA
            && stats.pdc_unarmed_nodes == 0
            && stats.pdc_clamped_frames == 0,
        format!(
            "装配差异={:?}（要求空）武装>0 节点={positive}（≥1）延迟和={total}（>0）窗口非零样本={nonzero}（>0）\
             重新武装后差异={:?}（要求空）延迟和={}（要求 {}）延迟线真的处理过={}（要求 ≥{}）             未武装节点={} 被钳帧数={}（均要求 0）",
            armed.mismatches,
            after.mismatches,
            after.total,
            total * u64::from(PDC_REARM_FACTOR),
            stats.pdc_processed_blocks,
            PDC_QUANTA + PDC_REARM_QUANTA,
            stats.pdc_unarmed_nodes,
            stats.pdc_clamped_frames
        ),
    );

    let mut rebind_scenario = Scenario::new("⑰dPDC 槽位重绑");
    let rebind = support::pdc_rebind_fixture();
    let rebind_base = rig.runtime.pdc_rebindings();
    let rebind_pruned =
        EngineSnapshot::from_project(&rebind.pruned, 9).expect("剪枝快照必须能编译");
    rig.slot.publish(rebind_pruned);
    rebind_scenario.absorb(PDC_REBIND_QUANTA, &rig.pump(PDC_REBIND_QUANTA));
    let rebind_after = rig.runtime.pdc_rebindings();
    let rebind_delay = rig.runtime.armed_pdc_delay(&rebind.keeper);
    rebind_scenario.note(format!(
        "重绑计数 {rebind_base} → {rebind_after}（剪掉键序最小的那条轨 ⇒ 后面的节点各下移一格）；         读者停在 revision={:?}；幸存支路武装延迟={rebind_delay:?} 帧（要求 {:?}）",
        rig.runtime.revision(),
        Some(support::PDC_REBIND_LATENCY as usize)
    ));
    report.assert(
        "⑰d",
        "[MUST-GATE-001] PDC 槽位重绑（节点集合变小的重新武装，快照边界一次 `fill` 清线）：四元组全 0",
        rebind_scenario.quad.is_zero()
            && rebind_scenario.witness_ok()
            && rebind_scenario.suppressed == 0
            && rebind_after > rebind_base
            && rebind_delay == Some(support::PDC_REBIND_LATENCY as usize),
        rebind_scenario.detail(),
    );
}

/// 逐节点比对"装置里武装的延迟"与"计划里的 `D(v)`"。
struct ArmedPdc {
    mismatches: Vec<String>,
    positive: usize,
    total: u64,
}

fn armed_pdc(rig: &Rig, project: &YebanProjectV1, plan: &PdcPlan) -> ArmedPdc {
    let mut armed = ArmedPdc {
        mismatches: Vec::new(),
        positive: 0,
        total: 0,
    };
    for id in project.tracks.keys() {
        match (plan.compensation(id), rig.runtime.armed_pdc_delay(id)) {
            (Some(want), Some(got)) if want as usize == got => {
                if got > 0 {
                    armed.positive += 1;
                    armed.total += got as u64;
                }
            }
            // T-FIX-2020133：`CompensationBank` 跳过 0 帧补偿条目以免占槽，
            // 故 `计划 Some(0)` 对应 `武装 None`。
            (Some(0) | None, None) => {}
            (want, got) => armed
                .mismatches
                .push(format!("{id:?}: 计划 {want:?} vs 武装 {got:?}")),
        }
    }
    armed
}

/// ⑱：退役队列**容量不足**（容量 1 + 控制面**故意**不排空）64 轮。
fn scenario_retire_queue_overflow(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::with_capacities(&project, 1, 4096, STASH_RETIRE_CAPACITY, 64);
    rig.preheat();
    let stash_before = rig.stats().snapshot_stash_events;

    let mut scenario = Scenario::new("⑱退役队列欠容");
    for revision in 2..=(STASH_ROUNDS + 1) {
        let next = EngineSnapshot::from_project(&project, revision).expect("快照必须能编译");
        rig.slot.publish(next);
        scenario.absorb(1, &rig.pump(1));
    }

    let stats = rig.stats();
    let stash_events = stats.snapshot_stash_events.saturating_sub(stash_before);
    scenario.note(format!(
        "退役队列容量={STASH_RETIRE_CAPACITY} 发布={STASH_ROUNDS} 实际切换={} 领域计数 stash_events={stash_events} \
         （读者停在 revision={:?}）；纯计数诊断={}（按种类累计到进程为止 stash={}）",
        stats.snapshot_switches,
        rig.runtime.revision(),
        scenario.suppressed,
        rt_probe::suppressed_by_kind(RtDiagEvent::SnapshotRetireStash)
    ));

    report.assert(
        "⑱",
        "[MUST-GATE-001] 退役队列欠容走纯计数：四元组全 0（含 io_requests/io_ops）",
        scenario.quad.is_zero() && scenario.witness_ok() && scenario.suppressed >= 1,
        scenario.detail(),
    );

    report.assert(
        "⑱c",
        "覆盖度：溢出真的发生（领域计数 > 0）且纯计数出口次数与它逐次相等",
        stash_events >= 1 && scenario.suppressed == stash_events,
        format!(
            "领域计数 stash_events={stash_events}（要求 ≥1）纯计数诊断={}（要求相等）；\
             退役队列里滞留={}（容量 {STASH_RETIRE_CAPACITY}）",
            scenario.suppressed, stats.retire_pending
        ),
    );
}

/// ⑲：电平计量**容量不足**（轨道数 > `SCRATCH_METERS - 1`）100 量子。
fn scenario_meter_capacity_overflow(report: &mut Report) {
    let mut rig = Rig::from_snapshot(oversized_meter_snapshot(1), 4096, 64, 64);
    rig.preheat();

    let drops_per_quantum = (OVERSIZE_TRACKS - (SCRATCH_METERS - 1)) as u64;
    let before = rig.stats();

    let mut scenario = Scenario::new("⑲电平容量不足");
    scenario.absorb(METER_OVERFLOW_QUANTA, &rig.pump(METER_OVERFLOW_QUANTA));

    let stats = rig.stats();
    let drops = stats
        .meter_capacity_drops
        .saturating_sub(before.meter_capacity_drops);
    let publishes = stats
        .meter_bulk_publishes
        .saturating_sub(before.meter_bulk_publishes);
    let frames = stats.meter_frames.saturating_sub(before.meter_frames);
    let dropped_frames = stats
        .meter_dropped_frames
        .saturating_sub(before.meter_dropped_frames);
    let offered_frames = SCRATCH_METERS as u64 * METER_OVERFLOW_QUANTA;
    scenario.note(format!(
        "轨道数={OVERSIZE_TRACKS}（母线 + {} 条普通轨；暂存槽={SCRATCH_METERS}，母线占 1）\
         量子={METER_OVERFLOW_QUANTA}；容量丢弃={drops}（要求 {drops_per_quantum}/量子）\
         批量发布={publishes}（要求 1/量子）；纯计数诊断={}；\
         电平帧：写入={frames} 丢弃={dropped_frames} 本应发布={offered_frames}\
         （写入 + 丢弃必须等于它）；\
         ⚠ 电平队列写入帧数={frames} **不是**计量工作量：SPSC 环容量 4096、本场景不抽干 \
         ⇒ 15 个满批（{SCRATCH_METERS} 帧/量子）之后 `publish` 只能写 0 条",
        OVERSIZE_TRACKS - 1,
        scenario.suppressed
    ));

    report.assert(
        "⑲",
        "[MUST-GATE-001] 电平容量不足走纯计数：四元组全 0（含 io_requests/io_ops）",
        scenario.quad.is_zero() && scenario.witness_ok() && scenario.suppressed >= 1,
        scenario.detail(),
    );

    report.assert(
        "⑲c",
        "覆盖度：容量溢出真的发生（丢弃计数逐量子对得上、每量子一次批量发布）且纯计数出口每量子恰好一次",
        drops == drops_per_quantum * METER_OVERFLOW_QUANTA
            && publishes == METER_OVERFLOW_QUANTA
            && scenario.suppressed == METER_OVERFLOW_QUANTA,
        format!(
            "容量丢弃={drops}（要求 {} = {drops_per_quantum}×{METER_OVERFLOW_QUANTA}；含 MeterBank 淘汰数，\
             因此这条等式也证明电平槽从未溢出）批量发布={publishes}（要求 {METER_OVERFLOW_QUANTA}）\
             纯计数诊断={}（要求 {METER_OVERFLOW_QUANTA}）",
            drops_per_quantum * METER_OVERFLOW_QUANTA,
            scenario.suppressed
        ),
    );

    report.assert(
        "⑲d",
        "[ARCH-UI-002] SPSC 环满的丢帧可读且精确：写入 + 丢弃 == 本应发布帧数（四元组同一窗口）",
        dropped_frames > 0
            && frames + dropped_frames == offered_frames
            && stats.is_meter_lagging()
            && stats.is_meter_lagging_since(&before),
        format!(
            "电平帧：写入={frames} 丢弃={dropped_frames} 合计={} 本应发布={offered_frames}\
             （{SCRATCH_METERS}×{METER_OVERFLOW_QUANTA}）is_meter_lagging={} \
             增量判定={}；环容量 4096 + 不抽干 ⇒ 丢弃是**预期**的",
            frames + dropped_frames,
            stats.is_meter_lagging(),
            stats.is_meter_lagging_since(&before)
        ),
    );
}

/// ⑲e：电平容量不足的判定是**严格大于**（`line/engine-26` 注入 R17 的处置）。
fn scenario_meter_capacity_boundary(report: &mut Report) {
    /// 边界场景的量子数（每个量子都在判定边界上走一次）。
    const BOUNDARY_QUANTA: u64 = 64;

    let budget = SCRATCH_METERS - 1;
    let mut rig = Rig::from_snapshot(
        meter_snapshot_with_tracks(1, budget),
        1 << 20, // 环足够大 ⇒ 本场景不测丢帧，只测判定边界
        64,
        64,
    );
    rig.preheat();
    let before = rig.stats();

    let mut scenario = Scenario::new("⑲e电平容量边界");
    scenario.absorb(BOUNDARY_QUANTA, &rig.pump(BOUNDARY_QUANTA));

    let stats = rig.stats();
    let drops = stats
        .meter_capacity_drops
        .saturating_sub(before.meter_capacity_drops);
    let publishes = stats
        .meter_bulk_publishes
        .saturating_sub(before.meter_bulk_publishes);
    let frames = stats.meter_frames.saturating_sub(before.meter_frames);
    let dropped_frames = stats
        .meter_dropped_frames
        .saturating_sub(before.meter_dropped_frames);
    let offered_frames = SCRATCH_METERS as u64 * BOUNDARY_QUANTA;
    scenario.note(format!(
        "普通轨={budget}（恰好 = 暂存槽 {SCRATCH_METERS} − 1）量子={BOUNDARY_QUANTA}；\
         容量丢弃={drops}（要求 0）批量发布={publishes}（要求 {BOUNDARY_QUANTA}）；\
         纯计数诊断={}（要求 0：边界是**严格大于**）；\
         本应发布的帧数={offered_frames} = 写入 {frames} + 丢弃 {dropped_frames}",
        scenario.suppressed
    ));

    report.assert(
        "⑲e",
        "电平容量判定是严格大于：轨道数**恰好等于**暂存槽 − 1 时零丢弃、零被抑制诊断，\
         且本量子仍发满一批（覆盖度）",
        scenario.quad.is_zero()
            && scenario.witness_ok()
            && scenario.suppressed == 0
            && drops == 0
            && publishes == BOUNDARY_QUANTA
            && frames + dropped_frames == offered_frames,
        scenario.detail(),
    );
}

/// ㉑：节拍器**开启**（2 000 量子全程打拍）+ **关闭**（200 量子，整段跳过）。
fn scenario_metronome(report: &mut Report) {
    let mut project = filled_project();
    project.transport.metronome_enabled = true;
    assert_eq!(project.bpm, 128.0, "夹具速度是判据算术的一部分");
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("㉑节拍器");
    scenario.absorb(METRONOME_QUANTA, &rig.pump(METRONOME_QUANTA));

    let stats = rig.stats();
    let armed = rig.runtime.armed_metronome_enabled();
    let ticks_per_beat = rig.runtime.armed_metronome_ticks_per_beat();
    let beats_per_bar = rig.runtime.armed_metronome_beats_per_bar();
    let total_frames = (METRONOME_QUANTA + 1) * DEFAULT_BLOCK_FRAMES as u64;
    let expected_clicks = total_frames / METRONOME_FRAMES_PER_BEAT + 1;
    scenario.note(format!(
        "武装开关={armed} 每拍 tick={ticks_per_beat} 每小节拍数={beats_per_bar}；\
         点击次数={}（期望 {expected_clicks} = {total_frames} 帧 ÷ {METRONOME_FRAMES_PER_BEAT} + 1）；\
         位置 tick={}",
        stats.metronome_clicks, stats.position_ticks
    ));
    report.scenario(
        "㉑",
        "[MUST-GATE-001] 节拍器 2 000 量子（全程打拍）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉑c",
        "覆盖度：节拍器开关与拍栅格真的来自快照（4/4 = 960 tick、4 拍一小节），\
         且咔哒声按拍栅格逐拍触发（次数与算术相等）",
        armed
            && ticks_per_beat == 960
            && beats_per_bar == 4
            && stats.metronome_clicks == expected_clicks,
        format!(
            "武装开关={armed}（要求 true）每拍 tick={ticks_per_beat}（要求 960）\
             每小节拍数={beats_per_bar}（要求 4）点击次数={}（要求 {expected_clicks}）",
            stats.metronome_clicks
        ),
    );

    let off_project = filled_project();
    assert!(
        !off_project.transport.metronome_enabled,
        "关侧的夹具前提：模型默认关节拍器"
    );
    let mut off_rig = Rig::new(&off_project, 1, 4096);
    off_rig.preheat();
    let mut off_scenario = Scenario::new("㉑关闭侧");
    off_scenario.absorb(METRONOME_OFF_QUANTA, &off_rig.pump(METRONOME_OFF_QUANTA));
    let off_stats = off_rig.stats();
    let off_armed = off_rig.runtime.armed_metronome_enabled();
    off_scenario.note(format!(
        "武装开关={off_armed} 点击次数={} 位置 tick={}；\
         ⚠ 本窗口 {METRONOME_OFF_QUANTA} 个量子 = {} 帧，覆盖 2 个拍点 \
         （0 / {METRONOME_FRAMES_PER_BEAT}）⇒ '一次都不触发'不是'没走到拍点'",
        off_stats.metronome_clicks,
        off_stats.position_ticks,
        METRONOME_OFF_QUANTA * DEFAULT_BLOCK_FRAMES as u64
    ));
    report.scenario(
        "㉑b",
        "[MUST-GATE-001] 节拍器关闭 200 量子（整段跳过）：四元组全 0",
        &off_scenario,
    );
    report.assert(
        "㉑d",
        "关闭时武装标志为假、一次都不触发（这是'关掉时逐位不变'的运行期前提）",
        !off_armed && off_stats.metronome_clicks == 0,
        format!(
            "武装开关={off_armed}（要求 false）点击次数={}（要求 0；本窗口跨过 2 个拍点）",
            off_stats.metronome_clicks
        ),
    );
}

/// ㊷ 的窗口量子数：1 000 量子 = 128 000 帧 < 摆放的 9 600 tick = 240 000 帧
const AUDIO_CLIP_QUANTA: u64 = 1_000;
/// ㊷ 的摆放时值（tick）：9 600 tick = 240 000 帧 = 5 s @120 BPM / 48 kHz。
const AUDIO_CLIP_DURATION_TICKS: u64 = 9_600;

/// ㊷：**实时音频片段**（`ClipContent::Audio`）在实时窗口内四元组全 0（任务单 `#135`）。
fn scenario_audio_clip(report: &mut Report) {
    let fixture = audio_clip_project_at(0, AUDIO_CLIP_DURATION_TICKS, 0.0);
    let rate = fixture.project.audio_config.sample_rate.hz();
    let frames = usize::try_from(rate).expect("采样率放得进 usize") * 5;
    let samples: Arc<[f32]> = Arc::from(vec![0.5f32; frames].into_boxed_slice());
    let pcm = AudioPcm::new(samples, 1, rate).expect("单声道 5 s 常量 PCM 必须合法");
    let snapshot = EngineSnapshot::from_project(&fixture.project, 1)
        .expect("音频片段夹具必须能编译成快照")
        .with_audio_asset(&audio_clip_asset(), pcm)
        .expect("注入的 PCM 采样率必须与快照一致");
    assert_eq!(snapshot.audio_spans(), 1, "夹具前提：一条音频摆放");
    assert_eq!(snapshot.audio_pcm_spans(), 1, "夹具前提：该摆放已注入 PCM");

    let mut rig = Rig::from_snapshot(snapshot, 4096, 64, 64);
    rig.preheat();
    let mut scenario = Scenario::new("㊷音频片段");
    scenario.absorb(AUDIO_CLIP_QUANTA, &rig.pump(AUDIO_CLIP_QUANTA));

    let nonzero = rig.output.iter().filter(|sample| **sample != 0.0).count();
    let peak = rig
        .output
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    let expected_peak = 0.5;
    let stats = rig.stats();
    scenario.note(format!(
        "PCM 单声道 0.5 @ {rate} Hz；最后量子的非零样本={nonzero}/{} 峰值={peak:.9}         （期望 {expected_peak:.9}）；走带位置帧={}",
        rig.output.len(),
        stats.position_ticks,
    ));
    report.scenario(
        "㊷",
        "[MUST-GATE-001] 实时音频片段 1 000 量子（Arc<[f32]> 读 + 逐帧乘加）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㊷b",
        "覆盖度：音频片段真的在实时窗口里出声（最后一个量子 256 个样本全非零、峰值 = 素材 × 1.0；`#300` 中心恒等）",
        nonzero == rig.output.len() && (peak - expected_peak).abs() < 1e-6,
        format!(
            "非零样本={nonzero}（要求 {}）峰值={peak:.9}（要求 {expected_peak:.9}）",
            rig.output.len()
        ),
    );
}

/// 一张效果器设备（本场景用）。
fn insert_effect(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

/// ㉒：每轨插入**混响** —— 预分配 + 逐样本处理 + **换采样率守卫**，四元组全 0。
fn scenario_reverb_insert(report: &mut Report) {
    let notes = saturated_notes();
    let (mut project, both_track, only_track) = support::two_track_project(&notes, &notes);
    {
        let entry = project
            .tracks
            .get_mut(&both_track)
            .expect("夹具里必须有那条 MIDI 轨");
        entry.devices = vec![insert_effect(
            "Strip+Reverb",
            &[
                ("eq_low_gain", 6.0),
                ("cutoff_hz", 6_000.0),
                ("threshold_db", -30.0),
                ("ratio", 8.0),
                ("reverb_size", 1.0),
                ("reverb_wet", 1.0),
                ("reverb_predelay", 0.02),
            ],
        )];
    }
    {
        let entry = project
            .tracks
            .get_mut(&only_track)
            .expect("夹具里必须有那条 MIDI 轨");
        entry.devices = vec![insert_effect(
            "Reverb",
            &[("reverb_size", 0.9), ("reverb_wet", 0.8)],
        )];
    }

    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    assert_eq!(
        rig.runtime.armed_reverb_slot_count(),
        2,
        "夹具的两条轨都必须武装混响（否则本场景是空转）"
    );
    assert_eq!(
        rig.runtime.armed_reverb_sample_rate(),
        48_000,
        "延迟线池必须按初始快照的采样率武装"
    );

    let mut scenario = Scenario::new("㉒每轨插入混响");
    let before = rig.stats().insert_reverb_frames;
    scenario.absorb(REVERB_QUANTA, &rig.pump(REVERB_QUANTA));
    let after_render = rig.stats();
    let rendered_frames = after_render.insert_reverb_frames.saturating_sub(before);

    let mut revision = 2u64;
    for _ in 0..REVERB_REARM_ROUNDS {
        let next = EngineSnapshot::from_project(&project, revision).expect("快照");
        rig.slot.publish(next);
        revision += 1;
        scenario.absorb(1, &rig.pump(1));
        let _ = rig.queue.drain(64);
    }
    let after_rearm = rig.stats();
    let rearmed_slots = rig.runtime.armed_reverb_slot_count();
    assert_eq!(
        rearmed_slots, 2,
        "同采样率重新武装之后混响必须仍然武装（否则 ② 是空转）"
    );

    let mut shifted = project.clone();
    shifted.audio_config.sample_rate = SampleRate::Hz44100;
    let shifted_snapshot = EngineSnapshot::from_project(&shifted, revision).expect("换采样率快照");
    rig.slot.publish(shifted_snapshot);
    scenario.absorb(1, &rig.pump(1));
    let after_shift = rig.stats();
    let shifted_slots = rig.runtime.armed_reverb_slot_count();
    let shifted_delta = after_shift
        .insert_reverb_frames
        .saturating_sub(after_rearm.insert_reverb_frames);

    let expected_frames = 2 * REVERB_QUANTA * DEFAULT_BLOCK_FRAMES as u64;
    scenario.note(format!(
        "① 混响处理帧数 {before} -> {}（本窗口 {rendered_frames}，期望 {expected_frames} = \
         2 轨 × {REVERB_QUANTA} 量子 × {DEFAULT_BLOCK_FRAMES} 帧；预热那 1 个量子不计入本窗口）；\
         ② {REVERB_REARM_ROUNDS} 次重新武装后槽位={rearmed_slots}；\
         ③ 换 44.1 kHz 后槽位={shifted_slots} 拒绝累计={} 该量子新增处理帧数={shifted_delta}",
        after_render.insert_reverb_frames, after_shift.insert_reverb_rate_rejects,
    ));
    report.scenario(
        "㉒",
        "[MUST-GATE-001] 每轨插入混响 10 032 量子（含 31 次重新武装与 1 次换采样率）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉒c",
        "覆盖度：混响整窗都在处理（帧数 = 2 轨 × 量子数 × 128）＋ 换采样率时整段不武装并计数",
        rendered_frames == expected_frames
            && shifted_slots == 0
            && after_shift.insert_reverb_rate_rejects == 1
            && shifted_delta == 0,
        format!(
            "本窗口处理帧数={rendered_frames}（要求 {expected_frames}）；\
             换采样率后槽位={shifted_slots}（要求 0）拒绝累计={}（要求 1）\
             该量子新增处理帧数={shifted_delta}（要求 0）",
            after_shift.insert_reverb_rate_rejects
        ),
    );
}

/// ㉓ 的量子数（与 ㉒ 同量级）。
const DRUM_QUANTA: u64 = 10_000;
/// ㉓ 的重新武装轮数。
const DRUM_REARM_ROUNDS: u64 = 31;
/// ㉓ 的鼓机键位映射（五个鼓件各一个音高）。
const DRUM_SCENE_MAP: [f32; 5] = [36.0, 38.0, 42.0, 46.0, 39.0];

/// 一张**内置乐器**设备（㉓ 用；与 [`insert_effect`] 的区别只有 `kind`）。
fn instrument_device(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

/// 一台**键位映射写全**的鼓机设备。
fn drum_scene_device(extra: &[(&str, f32)]) -> DeviceDefinition {
    let mut params = vec![
        ("kick_note", DRUM_SCENE_MAP[0]),
        ("snare_note", DRUM_SCENE_MAP[1]),
        ("closed_hat_note", DRUM_SCENE_MAP[2]),
        ("open_hat_note", DRUM_SCENE_MAP[3]),
        ("clap_note", DRUM_SCENE_MAP[4]),
    ];
    params.extend_from_slice(extra);
    instrument_device("Yeban Drums", &params)
}

/// ㉓ 的鼓机音符：与 [`saturated_notes`] 同一个时间栅格（每 240 tick 起音），
fn drum_scene_notes() -> Vec<NoteSpec> {
    (0..256u64)
        .map(|index| {
            NoteSpec::at(
                index * 240,
                480,
                DRUM_SCENE_MAP[(index % 5) as usize] as u8,
                100,
            )
        })
        .collect()
}

/// ㉓：每轨**鼓机音源** —— 逐样本触发/渲染 + 重新武装 + 换采样率 + 换回音源，四元组全 0。
fn scenario_drum_instrument(report: &mut Report) {
    let (mut project, drum_track, poly_track) =
        support::two_track_project(&drum_scene_notes(), &saturated_notes());
    {
        let entry = project
            .tracks
            .get_mut(&drum_track)
            .expect("夹具里必须有那条鼓机轨");
        entry.devices = vec![drum_scene_device(&[
            ("kick_decay_s", 0.40),
            ("master_level", 0.9),
        ])];
    }
    {
        let entry = project
            .tracks
            .get_mut(&poly_track)
            .expect("夹具里必须有那条复音轨");
        entry.devices = vec![instrument_device(
            "Hollow",
            &[("cutoff_hz", 800.0), ("resonance", 0.3)],
        )];
    }

    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    assert_eq!(
        rig.runtime.armed_drum_slot_count(),
        1,
        "夹具的鼓机轨必须被武装（否则本场景是空转）"
    );
    assert!(rig.runtime.armed_drums(&drum_track).is_some());

    let window_start = DEFAULT_BLOCK_FRAMES as u64;
    let window_end = (DRUM_QUANTA + 1) * DEFAULT_BLOCK_FRAMES as u64;
    let expected_hits = (0..256u64)
        .filter(|index| {
            let start = index * 240 * 25;
            start >= window_start && start < window_end
        })
        .count() as u64;

    let mut scenario = Scenario::new("㉓鼓机音源");
    let before_hits = rig.stats().drum_hits;
    scenario.absorb(DRUM_QUANTA, &rig.pump(DRUM_QUANTA));
    let after_render = rig.stats();
    let hits = after_render.drum_hits.saturating_sub(before_hits);

    let mut revision = 2u64;
    for _ in 0..DRUM_REARM_ROUNDS {
        let next = EngineSnapshot::from_project(&project, revision).expect("快照");
        rig.slot.publish(next);
        revision += 1;
        scenario.absorb(1, &rig.pump(1));
        let _ = rig.queue.drain(64);
    }
    let rearmed_slots = rig.runtime.armed_drum_slot_count();

    let mut shifted = project.clone();
    shifted.audio_config.sample_rate = SampleRate::Hz44100;
    let shifted_snapshot = EngineSnapshot::from_project(&shifted, revision).expect("换采样率快照");
    rig.slot.publish(shifted_snapshot);
    scenario.absorb(1, &rig.pump(1));
    let shifted_slots = rig.runtime.armed_drum_slot_count();
    revision += 1;

    let mut swapped = project.clone();
    {
        let entry = swapped
            .tracks
            .get_mut(&drum_track)
            .expect("夹具里必须有那条鼓机轨");
        entry.devices = vec![instrument_device("Hollow", &[("cutoff_hz", 800.0)])];
    }
    let swapped_snapshot = EngineSnapshot::from_project(&swapped, revision).expect("换回快照");
    rig.slot.publish(swapped_snapshot);
    scenario.absorb(1, &rig.pump(1));
    let swapped_slots = rig.runtime.armed_drum_slot_count();

    scenario.note(format!(
        "① 鼓击 {before_hits} -> {}（本窗口 {hits}，期望 {expected_hits} = 窗口内起音数；\
         预热那 1 个量子不计入本窗口）；② {DRUM_REARM_ROUNDS} 次重新武装后槽位={rearmed_slots}；\
         ③ 换 44.1 kHz 后槽位={shifted_slots}（对比 ㉒ 的混响：那里要求 0）；\
         ④ 换回复音合成器后槽位={swapped_slots}",
        after_render.drum_hits
    ));
    report.scenario(
        "㉓",
        "[MUST-GATE-001] 每轨鼓机音源 10 034 量子（含 31 次重新武装、1 次换采样率、1 次换回音源）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉓c",
        "覆盖度：整窗鼓击数 = 窗口内起音数；换采样率后仍武装（对比 ㉒ 的拒绝）；换回复音后不武装",
        hits == expected_hits && rearmed_slots == 1 && shifted_slots == 1 && swapped_slots == 0,
        format!(
            "本窗口鼓击={hits}（要求 {expected_hits}）；重新武装后槽位={rearmed_slots}（要求 1）；\
             换采样率后槽位={shifted_slots}（要求 1）；换回复音后槽位={swapped_slots}（要求 0）"
        ),
    );
}

/// ㉙ 的量子数（与 ㉓ 同量级）。
const SFZ_QUANTA: u64 = 10_000;

/// ㉙ 的 SFZ 文本：两条区域各管一个音高（⛔ 不共用一条 ⇒ 每个音符都真的触发）。
const SFZ_SCENE_TEXT: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                              ampeg_attack=0.0005 ampeg_attackcc1=0.0005\n\
                              <region> sample=b.wav key=64 pitch_keycenter=60 volume=-6 \
                              ampeg_attack=0.0005 ampeg_attackcc1=0.0005\n";

/// ⭐ ㉙ 的 **CC 腿**量子数（任务单 `#107`；窗口里探针恒为 `Some`）。
const SFZ_CC_QUANTA: u64 = 1_000;

/// ㉙ 的 SFZ 音符：与 [`drum_scene_notes`] 同一个时间栅格（每 240 tick 起音），
fn sfz_scene_notes() -> Vec<NoteSpec> {
    (0..256u64)
        .map(|index| NoteSpec::at(index * 240, 480, if index % 2 == 0 { 60 } else { 64 }, 100))
        .collect()
}

/// ㉙：每轨 **SFZ 音源** —— 触发＋逐声部渲染 ＋ **1 次换采样率**，四元组全 0。
fn scenario_sfz_instrument(report: &mut Report) {
    use yeban_engine::sfz_instrument::{InMemorySample, SfzInstrument, SfzPlan};

    let fixture = note_project(&sfz_scene_notes());
    let track = fixture.track;
    let instrument =
        SfzInstrument::load(SFZ_SCENE_TEXT.to_owned(), &Default::default()).expect("SFZ 必须成功");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let plan = SfzPlan::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    let snapshot = EngineSnapshot::from_project(&fixture.project, 1)
        .expect("快照")
        .with_sfz(track, plan);

    let mut rig = Rig::from_snapshot(snapshot, 4096, 64, 64);
    rig.preheat();

    let mut scenario = Scenario::new("㉙SFZ 音源");

    let mut energy = 0.0f64;
    let first = window(|| {
        for _ in 0..SFZ_QUANTA {
            rig.step();
            energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    scenario.absorb(SFZ_QUANTA, &first);

    let mut shifted = fixture.project.clone();
    shifted.audio_config.sample_rate = SampleRate::Hz44100;
    let shifted_plan = SfzPlan::prepare(&instrument, &sample, 44_100.0).expect("摊平不得报错");
    let shifted_snapshot = EngineSnapshot::from_project(&shifted, 2)
        .expect("换采样率快照")
        .with_sfz(track, shifted_plan);
    rig.slot.publish(shifted_snapshot);
    scenario.absorb(1, &rig.pump(1));

    let applied_before = rig.stats().events_applied;
    let written = rig.sender.publish(&[EngineEvent::ControlChange {
        controller: 1,
        value: 64,
    }]);
    assert_eq!(written, 1, "CC 事件必须被通道接受");
    let mut cc_energy = 0.0f64;
    let cc = window(|| {
        for _ in 0..SFZ_CC_QUANTA {
            rig.step();
            cc_energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    scenario.absorb(SFZ_CC_QUANTA, &cc);
    let cc_state = rig.runtime.control_change(1);
    let armed = rig.runtime.control_change_armed();
    let applied_after = rig.stats().events_applied;

    scenario.note(format!(
        "① 10 000 量子总能量 = {energy:.3}（> 0 ⇒ SFZ 声部真的在发声）；\
         ② 换 44.1 kHz 之后的 1 个量子：⛔ 未重建摊平表（控制侧在窗口外重摊平）；\
         ③ CC 腿 {SFZ_CC_QUANTA} 量子（探针 `Some`）：总能量 = {cc_energy:.3}、\
         `control_change(1)` = {cc_state:?}、armed = {armed}、\
         `events_applied` {applied_before} → {applied_after}"
    ));
    report.scenario(
        "㉙",
        "[MUST-GATE-001] 每轨 SFZ 音源 11 001 量子（含 1 次换采样率 ＋ 1 000 量子 CC 探针腿）：\
         四元组全 0",
        &scenario,
    );
    report.assert(
        "㉙c",
        "覆盖度：窗口内真的在发声（总能量 > 0 ⇒ 不是'SFZ 没武装、静默跳过'的空转分支）",
        energy > 0.0,
        format!("窗口内总能量 = {energy:.6}"),
    );
    report.assert(
        "㉙d",
        "CC 腿：`EngineEvent::ControlChange` 真的推进了会话运行态（`control_change(1) == Some(64)`）\
         且该窗口内 `events_applied` ＋1",
        cc_state == Some(64) && armed && applied_after == applied_before + 1,
        format!(
            "control_change(1) = {cc_state:?}、armed = {armed}、\
             events_applied {applied_before} → {applied_after}"
        ),
    );
    report.assert(
        "㉙e",
        "CC 腿覆盖度：探针为 `Some` 的那 1 000 个量子内 SFZ 声部仍在发声（总能量 > 0）",
        cc_energy > 0.0,
        format!("CC 腿总能量 = {cc_energy:.6}"),
    );
}

/// 造一份**轨道数超过电平暂存容量**的快照：母线 + [`OVERSIZE_TRACKS`] 条普通轨。
fn oversized_meter_snapshot(revision: u64) -> EngineSnapshot {
    meter_snapshot_with_tracks(revision, OVERSIZE_TRACKS)
}

/// 造一份**恰好 `tracks` 条普通轨**（外加母线）的快照。
fn meter_snapshot_with_tracks(revision: u64, tracks_wanted: usize) -> EngineSnapshot {
    let master = EntityId::new();
    let mut routing = RoutingGraph {
        nodes: vec![master],
        ..RoutingGraph::default()
    };
    let mut tracks: BTreeMap<EntityId, TrackParams> = BTreeMap::new();
    tracks.insert(
        master,
        TrackParams::from_track(
            &TrackV3 {
                id: master,
                ..TrackV3::default()
            },
            0,
        ),
    );
    for _ in 0..tracks_wanted {
        let track = EntityId::new();
        routing.nodes.push(track);
        let edge = EntityId::new();
        routing.edges.insert(
            edge,
            RoutingEdge {
                id: edge,
                source_node: track,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        tracks.insert(
            track,
            TrackParams::from_track(
                &TrackV3 {
                    id: track,
                    ..TrackV3::default()
                },
                0,
            ),
        );
    }
    EngineSnapshot::from_parts(
        revision,
        SampleRate::Hz48000.hz(),
        DEFAULT_BLOCK_FRAMES,
        2,
        master,
        tracks,
        &routing,
        &LatencyTable::new(),
    )
    .expect("超量轨道快照必须能编译")
}

/// ⑳ 的量子数（回调体被调用的次数）。
#[cfg(feature = "device")]
const CALLBACK_BODY_QUANTA: u64 = 2_000;
/// ⑳ 的预热量子数（`Rig::preheat` 一次）—— 记账期望值要把这一笔算进去。
#[cfg(feature = "device")]
const CALLBACK_BODY_PREHEAT: u64 = 1;

/// ⑳ **设备回调体**：`yeban_engine::device::render_callback`。
#[cfg(feature = "device")]
fn scenario_device_callback_body(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    rig.send_transport(TransportCommand::Play);
    rig.reserve_output(DEFAULT_BLOCK_FRAMES * 2);

    let mut scenario = Scenario::new("⑳设备回调体");
    let reading = window(|| {
        for _ in 0..CALLBACK_BODY_QUANTA {
            let Rig {
                runtime, output, ..
            } = &mut rig;
            yeban_engine::device::render_callback(
                runtime,
                &mut output[..DEFAULT_BLOCK_FRAMES * 2],
                2,
            );
        }
    });
    scenario.absorb(CALLBACK_BODY_QUANTA, &reading);

    let stats = rig.stats();
    let expected = CALLBACK_BODY_PREHEAT + CALLBACK_BODY_QUANTA;
    scenario.note(format!(
        "回调体 `yeban_engine::device::render_callback` 被调用 {CALLBACK_BODY_QUANTA} 次 \
         ⇒ 量子 {}（期望 {expected} = 预热 {CALLBACK_BODY_PREHEAT} + {CALLBACK_BODY_QUANTA}）；\
         走带位置 {} tick",
        stats.quanta, stats.position_ticks,
    ));
    report.scenario(
        "⑳",
        "[MUST-GATE-001] 设备回调体（`render_callback`，cpal 闭包调用的同一个函数）：四元组全 0",
        &scenario,
    );
    report.assert(
        "⑳-记账",
        "[MUST-GATE-001] 设备回调体的量子记账见证（跑到了才可能全 0）",
        stats.quanta == expected,
        format!(
            "quanta={} 期望={expected}（预热 {CALLBACK_BODY_PREHEAT} + 窗口 {CALLBACK_BODY_QUANTA}）",
            stats.quanta
        ),
    );
}

/// ㊻ 的回调次数（每次 256 个**设备**帧）。
#[cfg(feature = "device")]
const CONVERTED_CALLBACK_CALLS: u64 = 2_000;
/// ㊻ 每次回调的设备帧数（44100 Hz 下 ≈ 5.8 ms ⇒ 每次回调至少推一个工程量子）。
#[cfg(feature = "device")]
const CONVERTED_CALLBACK_FRAMES: usize = 256;

/// ㊻ **异率设备回调体**：`yeban_engine::device::render_callback_converted`。
#[cfg(feature = "device")]
fn scenario_device_callback_body_converted(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    rig.send_transport(TransportCommand::Play);

    let runtime = rig.runtime;
    let mut state =
        yeban_engine::device::ConvertedOutput::with_rates(Box::new(runtime), 48_000, 44_100, 2)
            .expect("异率（48000 → 44100）必须能组装转换状态");
    let mut buffer = vec![0.0f32; CONVERTED_CALLBACK_FRAMES * 2];

    let mut scenario = Scenario::new("㊻异率设备回调体");
    let quanta_before = state.stats().quanta;
    let reading = window(|| {
        for _ in 0..CONVERTED_CALLBACK_CALLS {
            yeban_engine::device::render_callback_converted(&mut state, &mut buffer, 2);
        }
    });
    let quanta_in_window = state.stats().quanta - quanta_before;
    scenario.absorb(quanta_in_window, &reading);
    let converter = state.converter();
    scenario.note(format!(
        "转换回调体 `yeban_engine::device::render_callback_converted` 被调用 \
         {CONVERTED_CALLBACK_CALLS} 次（每次 {CONVERTED_CALLBACK_FRAMES} 设备帧）⇒ \
         窗口内量子 {quanta_in_window}；转换器记账：收到 {} 工程帧 / 发出 {} 设备帧",
        converter.received(),
        converter.emitted(),
    ));
    report.scenario(
        "㊻",
        "[MUST-GATE-001] 异率设备回调体（`render_callback_converted`，cpal 异率闭包调用的同一个函数）：四元组全 0",
        &scenario,
    );
    let expected_emitted = CONVERTED_CALLBACK_CALLS * CONVERTED_CALLBACK_FRAMES as u64;
    report.assert(
        "㊻-记账",
        "[MUST-GATE-001] 异率设备回调体的记账见证（量子/输入帧/输出帧三方对账）",
        quanta_in_window >= CONVERTED_CALLBACK_CALLS
            && converter.received() == quanta_in_window * DEFAULT_BLOCK_FRAMES as u64
            && converter.emitted() == expected_emitted,
        format!(
            "窗口量子={quanta_in_window}（≥ 回调数 {CONVERTED_CALLBACK_CALLS}）；\
             收到={}（期望 窗口量子 × {DEFAULT_BLOCK_FRAMES}）；\
             发出={}（期望 {expected_emitted}）",
            converter.received(),
            converter.emitted(),
        ),
    );
}

/// ⑦b 的争用对照锁（`static` ⇒ 两个线程共享同一把）。
static CONTENTION_LOCK: RtLockProbe = RtLockProbe::new();
/// ⑦b 的握手：持有方已取到锁。
static CONTENTION_HELD: AtomicBool = AtomicBool::new(false);
/// ⑦b 的握手：持有方已放手。
static CONTENTION_RELEASED: AtomicBool = AtomicBool::new(false);
/// ⑦b 持有方持锁的时长：主线程要在这段时间内进窗口并阻塞加锁。
const CONTENTION_HOLD: Duration = Duration::from_millis(250);
/// ⑪ 的握手：外线程可以开始活动了。
static FOREIGN_GO: AtomicBool = AtomicBool::new(false);
/// ⑪ 的握手：外线程的活动已完成。
static FOREIGN_DONE: AtomicBool = AtomicBool::new(false);
/// ⑪ 外线程用的锁（**不是**实时路径那把 —— 不许干扰"试探永远成功"这条见证）。
static ATTRIBUTION_LOCK: RtLockProbe = RtLockProbe::new();

/// 有界自旋等待（超时返回 `false`：判据记失败而不是挂死）。
fn spin_until(flag: &AtomicBool, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !flag.load(Ordering::Acquire) {
        if Instant::now() > deadline {
            return false;
        }
        std::hint::spin_loop();
    }
    true
}

fn probe_teeth(report: &mut Report, witness: &Arc<WitnessSink>) {
    let probe = RtLockProbe::new();
    let _ = probe.try_lock_once();
    let locking = window(|| {
        for _ in 0..3 {
            drop(probe.lock());
        }
    });
    report.assert(
        "⑦a",
        "锁探针有牙：非 RT 路径上 3 次阻塞加锁被计数（0 次等待、四元组其余分量仍 0）",
        locking.quad.lock_blocking == 3
            && locking.quad.lock_waits == 0
            && locking.quad.allocations == 0
            && locking.quad.deallocations == 0
            && locking.quad.io_requests == 0
            && locking.quad.io_ops == 0,
        format!(
            "窗口四元组[{}]（锁分量必须非 0：证明这个计数器不是空转）",
            locking.quad.describe()
        ),
    );

    let _ = CONTENTION_LOCK.try_lock_once(); // 温暖（窗口之外）
    CONTENTION_HELD.store(false, Ordering::Release);
    CONTENTION_RELEASED.store(false, Ordering::Release);
    let holder = thread::spawn(|| {
        let _guard = CONTENTION_LOCK.lock();
        CONTENTION_HELD.store(true, Ordering::Release);
        thread::sleep(CONTENTION_HOLD);
        CONTENTION_RELEASED.store(true, Ordering::Release);
    });
    let held = spin_until(&CONTENTION_HELD, HANDSHAKE_LIMIT);
    let contended = window(|| {
        drop(CONTENTION_LOCK.lock());
    });
    let joined = holder.join().is_ok();
    let released = CONTENTION_RELEASED.load(Ordering::Acquire);
    report.assert(
        "⑦b",
        "等待有牙：锁已被别的线程持有时，阻塞加锁被记成 1 次等待",
        held
            && joined
            && released
            && contended.quad.lock_blocking == 1
            && contended.quad.lock_waits == 1,
        format!(
            "握手(held={held} joined={joined} released={released}) 争用窗口四元组[{}]（要求 lock_waits == 1）",
            contended.quad.describe()
        ),
    );

    let path = witness.path.clone();
    let lines_before = count_lines(&path, RtDiagEvent::MeterCapacityDrop.as_str());
    let emits_before = witness.emits();
    let bytes_before = witness.bytes();

    let io_reading = window(|| {
        for _ in 0..3 {
            rt_probe::diag(RtDiagEvent::MeterCapacityDrop);
        }
    });

    let emits_after = witness.emits();
    let bytes_after = witness.bytes();
    let lines_after = count_lines(&path, RtDiagEvent::MeterCapacityDrop.as_str());
    report.assert(
        "⑦c",
        "I/O 探针有牙：非 RT 路径上 3 次诊断 = 3 次真实写（文件 + 打印）",
        io_reading.quad.io_requests == 3
            && io_reading.quad.io_ops == 3
            && emits_after.saturating_sub(emits_before) == 3
            && bytes_after > bytes_before
            && lines_after.saturating_sub(lines_before) == 3,
        format!(
            "窗口四元组[{}]；sink 计数 emits {} -> {} bytes {} -> {}；见证文件里该事件行数 {} -> {}",
            io_reading.quad.describe(),
            emits_before,
            emits_after,
            bytes_before,
            bytes_after,
            lines_before,
            lines_after
        ),
    );

    report.assert(
        "⑦d",
        "见证 sink 零分配：同一窗口的分配分量仍为 0（注入变红的归因干净）",
        io_reading.quad.allocations == 0 && io_reading.quad.deallocations == 0,
        format!(
            "诊断窗口 alloc={} dealloc={}（真实文件/控制台 I/O 不计入堆分配）",
            io_reading.quad.allocations, io_reading.quad.deallocations
        ),
    );
}

/// 数一数见证文件里某个诊断事件出现了几行（**读文件在窗口之外**）。
fn count_lines(path: &std::path::Path, needle: &str) -> u64 {
    std::fs::read_to_string(path)
        .map(|content| content.lines().filter(|line| *line == needle).count() as u64)
        .unwrap_or(0)
}

fn window_semantics(report: &mut Report) {
    let mut noise: Vec<Box<[u8; 64]>> = Vec::new();
    for _ in 0..1_000 {
        noise.push(Box::new([0u8; 64]));
    }
    let empty = window(|| {
        std::hint::black_box(&noise);
    });
    let outside_ok = empty.quad.is_zero() && empty.visits == 0;

    let inside = window(|| {
        std::hint::black_box(Vec::<u8>::with_capacity(64));
    });
    let inside_ok = inside.quad.allocations == 1 && inside.quad.deallocations == 1;

    rt_probe::unwatch_current_thread();
    rt_probe::reset_current_thread();
    let totals_before = rt_probe::totals();
    let probe = RtLockProbe::new();
    drop(probe.lock());
    rt_probe::diag(RtDiagEvent::NoSnapshot);
    let totals_after = rt_probe::totals();
    let unarmed_window = rt_probe::window_current_thread();
    let unarmed_ok = unarmed_window.lock_blocking_attempts == 0
        && unarmed_window.io_requests == 0
        && totals_after.lock_blocking_attempts > totals_before.lock_blocking_attempts
        && totals_after.io_requests > totals_before.io_requests;

    report.assert(
        "⑩",
        "ARMED 窗口语义：窗口外不计数（无噪声）、窗口内有牙（1 次分配被看见）、未武装不进窗口",
        outside_ok && inside_ok && unarmed_ok,
        format!(
            "窗口外 1 000 次分配后空窗口[{}]；窗口内 1 次分配 {} alloc/{} dealloc；\
             未武装窗口 lock_blocking={} io_requests={}（总量已 +{} / +{}）",
            empty.quad.describe(),
            inside.quad.allocations,
            inside.quad.deallocations,
            unarmed_window.lock_blocking_attempts,
            unarmed_window.io_requests,
            totals_after.lock_blocking_attempts - totals_before.lock_blocking_attempts,
            totals_after.io_requests - totals_before.io_requests
        ),
    );
}

fn thread_attribution(report: &mut Report, witness: &Arc<WitnessSink>) {
    let totals_before = rt_probe::totals();
    let emits_before = witness.emits();

    let _ = ATTRIBUTION_LOCK.try_lock_once();

    let foreign = thread::spawn(|| {
        if !spin_until(&FOREIGN_GO, HANDSHAKE_LIMIT) {
            return rt_probe::window_current_thread();
        }
        for _ in 0..FOREIGN_LOCKS {
            drop(ATTRIBUTION_LOCK.lock());
        }
        for _ in 0..FOREIGN_DIAGS {
            rt_probe::diag(RtDiagEvent::SnapshotRetireStash);
        }
        let window = rt_probe::window_current_thread();
        FOREIGN_DONE.store(true, Ordering::Release);
        window
    });

    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("⑪线程归属");
    let mut foreign_finished = false;
    let reading = window(|| {
        for _ in 0..(ATTRIBUTION_QUANTA / 2) {
            rig.step();
        }
        FOREIGN_GO.store(true, Ordering::Release);
        foreign_finished = spin_until(&FOREIGN_DONE, HANDSHAKE_LIMIT);
        for _ in 0..(ATTRIBUTION_QUANTA / 2) {
            rig.step();
        }
    });
    scenario.absorb(ATTRIBUTION_QUANTA, &reading);

    let foreign_window = foreign.join().expect("外线程必须正常结束");
    let totals_after = rt_probe::totals();
    let emits_after = witness.emits();

    let lock_delta = totals_after
        .lock_blocking_attempts
        .saturating_sub(totals_before.lock_blocking_attempts);
    let foreign_lock_delta = totals_after
        .foreign_lock_blocking_attempts
        .saturating_sub(totals_before.foreign_lock_blocking_attempts);
    let io_delta = totals_after
        .io_requests
        .saturating_sub(totals_before.io_requests);
    let foreign_io_delta = totals_after
        .foreign_io_requests
        .saturating_sub(totals_before.foreign_io_requests);
    let emit_delta = emits_after.saturating_sub(emits_before);

    scenario.note(format!(
        "外线程：阻塞加锁 {FOREIGN_LOCKS} 次（归属 foreign={foreign_lock_delta} / 全局 +{lock_delta}），\
         诊断 {FOREIGN_DIAGS} 次（归属 foreign={foreign_io_delta} / 全局 +{io_delta}），\
         见证 sink 实写 {emit_delta} 次；外线程自己的窗口 lock={} io={}",
        foreign_window.lock_blocking_attempts, foreign_window.io_requests
    ));
    report.scenario(
        "⑪",
        "[MUST-GATE-001] 实时窗口跨外线程活动：四元组仍全 0",
        &scenario,
    );

    report.assert(
        "⑪c",
        "线程归属：外线程的操作落在 foreign_* 桶里，且它真的发生了（不是空转）",
        foreign_finished
            && foreign_lock_delta == FOREIGN_LOCKS
            && foreign_io_delta == FOREIGN_DIAGS
            && emit_delta == FOREIGN_DIAGS
            && foreign_window.lock_blocking_attempts == 0
            && foreign_window.io_requests == 0,
        format!(
            "握手完成={foreign_finished}；foreign 加锁={foreign_lock_delta}（要求 {FOREIGN_LOCKS}）\
             foreign 诊断={foreign_io_delta}（要求 {FOREIGN_DIAGS}）见证 sink 实写={emit_delta}\
             （要求 {FOREIGN_DIAGS}）；外线程窗口 lock={} io={}（要求 0/0：它没开窗口）",
            foreign_window.lock_blocking_attempts, foreign_window.io_requests
        ),
    );
}

/// `[MUST-GATE-001]` 的延伸：**读**引擎健康读数这件事本身不许把实时路径拖下水。
fn stats_read_path(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    rig.step();

    let mut last = rig.stats();
    let mut scenario = Scenario::new("⑫统计面读取");
    let reading = window(|| {
        for _ in 0..STATS_QUANTA {
            rig.step();
            let stats = std::hint::black_box(rig.stats());
            assert!(
                stats.quanta >= last.quanta,
                "读 stats() 不得让引擎读数回退（{} < {}）",
                stats.quanta,
                last.quanta
            );
            last = stats;
        }
    });
    scenario.absorb(STATS_QUANTA, &reading);
    scenario.note(format!(
        "窗口内读了 {} 次 stats()（含退役队列原子量）；最后 quanta={} retire_pending={} \
         release_thread_is_main={} foreign_drains={}",
        STATS_QUANTA,
        last.quanta,
        last.retire_pending,
        last.release_thread_is_main,
        last.foreign_drains
    ));
    report.scenario(
        "⑫",
        "控制面读取 EngineStats：每量子读一次，四元组仍全 0（无锁 / 零分配 / 零 I-O）",
        &scenario,
    );

    let vec_new = window(|| {
        std::hint::black_box(Vec::<u8>::new());
    });
    let vec_capacity = window(|| {
        std::hint::black_box(Vec::<u8>::with_capacity(1));
    });
    report.assert(
        "⑫b",
        "注入口径：`Vec::new()` **不分配**（无效注入），`Vec::with_capacity(1)` 分配 1 次（有效注入）",
        vec_new.quad.allocations == 0
            && vec_new.quad.deallocations == 0
            && vec_capacity.quad.allocations == 1
            && vec_capacity.quad.deallocations == 1,
        format!(
            "`Vec::new()` 窗口[{}]；`Vec::with_capacity(1)` 窗口[{}]",
            vec_new.quad.describe(),
            vec_capacity.quad.describe()
        ),
    );
}

fn instrument_self_check(report: &mut Report) {
    let dropped = window(|| {
        let buffer = Vec::<u8>::with_capacity(128);
        std::hint::black_box(&buffer);
        drop(buffer);
    });
    report.assert(
        "S",
        "仪器自检：分配器在窗口内能看见 1 次分配 + 1 次释放（有判别力）",
        dropped.quad.allocations == 1 && dropped.quad.deallocations == 1,
        format!(
            "自检窗口[{}]（若这里是 0，后面的所有 0 都没有意义）",
            dropped.quad.describe()
        ),
    );

    let cold_probe = RtLockProbe::new();
    let cold = window(|| {
        let _ = std::hint::black_box(cold_probe.try_lock_once());
    });
    let warm = window(|| {
        let _ = std::hint::black_box(cold_probe.try_lock_once());
    });
    report.assert(
        "T",
        "探针自身的陷阱已登记：新锁首触可能分配一次（平台相关，读数只打印），温暖之后恒为 0",
        warm.quad.allocations == 0 && warm.quad.deallocations == 0 && cold.quad.allocations <= 1,
        format!(
            "冷窗口[{}]（macOS 实测应为 alloc=1 bytes=64）暖窗口[{}]（必须为 0）",
            cold.quad.describe(),
            warm.quad.describe()
        ),
    );
}

/// ⭐ A④ 剩余件 1：**输入回调体**（`push_input_block`）的零分配窗口。
fn scenario_input_callback_body(report: &mut Report) {
    use yeban_engine::record::{push_input_block, record_channel};

    let (mut sender, _receiver) = record_channel(64, 2);
    let block: Vec<f32> = (0..512 * 2).map(|i| (i % 61) as f32 / 61.0).collect();

    let mut scenario = Scenario::new("㉔输入回调体");
    let reading = window(|| {
        for _ in 0..64 {
            let accepted = push_input_block(&mut sender, &block, 2);
            assert!(accepted <= 512, "接受帧数不得超过块内帧数");
            let _ = sender.dropped_frames();
        }
    });
    println!(
        "[record] 输入回调体窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    scenario.absorb(0, &reading);
    report.scenario(
        "㉔",
        "输入回调体（push_input_block）：四元组全 0",
        &scenario,
    );
}

/// ㉕ 的量子数（对照臂与已挂臂各跑这么多）。
const AUDITION_QUANTA: u64 = 2_000;

/// 第二份版本用的修订号。刻意与主快照的 `1` **不同** ⇒「连错槽」会在 ㉕b 上变红。
const AUDITION_PROPOSAL_REVISION: u64 = 7;

/// `[ARCH-RT-005]` 片 1：引擎能**持有**第二份可渲染版本，而**持有它不改变任何输出**。
fn scenario_audition_branch(report: &mut Report) {
    let project = filled_project();

    let mut control = Rig::new(&project, 1, 4096);
    control.preheat();
    let mut control_samples: Vec<f32> = Vec::new();
    for _ in 0..AUDITION_QUANTA {
        control.step();
        control_samples.extend_from_slice(&control.output);
    }

    let mut rig = Rig::new(&project, 1, 4096);
    let proposal = EngineSnapshot::from_project(&project, AUDITION_PROPOSAL_REVISION)
        .expect("第二份快照必须能建");
    let proposal_slot = SnapshotSlot::new(proposal);
    let (proposal_retire, _proposal_queue) = retire_channel(8);
    rig.runtime
        .attach_audition_branch(&proposal_slot, proposal_retire);
    rig.preheat();
    let mut armed_samples: Vec<f32> = Vec::new();
    for _ in 0..AUDITION_QUANTA {
        rig.step();
        armed_samples.extend_from_slice(&rig.output);
    }

    let first_diff = armed_samples
        .iter()
        .zip(control_samples.iter())
        .position(|(armed, control)| armed.to_bits() != control.to_bits());
    report.assert(
        "㉕a",
        "[ARCH-RT-005] 片 1 对照臂：挂上第二份版本后输出**逐字节不变**",
        armed_samples.len() == control_samples.len() && first_diff.is_none(),
        format!(
            "已挂={} 样本 / 未挂={} 样本；首个不同的样本下标={first_diff:?}",
            armed_samples.len(),
            control_samples.len()
        ),
    );

    report.assert(
        "㉕b",
        "在册见证：第二读者持有的是**第二份**快照（修订号对得上）",
        rig.runtime.has_audition_branch()
            && rig.runtime.audition_held_revision() == Some(AUDITION_PROPOSAL_REVISION),
        format!(
            "has_branch={} held_revision={:?}（期望 Some({AUDITION_PROPOSAL_REVISION})）",
            rig.runtime.has_audition_branch(),
            rig.runtime.audition_held_revision()
        ),
    );

    let mut scenario = Scenario::new("㉕ A/B 第二份版本（片 1：只持有）");
    scenario.absorb(AUDITION_QUANTA, &rig.pump(AUDITION_QUANTA));
    let stats = rig.stats();
    scenario.note(format!(
        "quanta={} event_bulk_pops={}（窗口内每量子一次批量出队）",
        stats.quanta, stats.event_bulk_pops
    ));
    report.scenario(
        "㉕",
        "[MUST-GATE-001] 已挂第二份版本时 2 000 量子：四元组全 0（第二读者从不 begin_block）",
        &scenario,
    );
}

/// ㉖ 的量子数。
const AUDITION_ZERO_ALLOC_QUANTA: u64 = 2_000;

/// `[ARCH-RT-005]` 片 2b/2c：**试听期的回调路径**四元组全 0。
fn scenario_audition_zero_alloc(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);

    let proposal_for_reader =
        Arc::new(EngineSnapshot::from_project(&project, 7).expect("提案快照必须能建"));
    let proposal_for_slot = EngineSnapshot::from_project(&project, 7).expect("提案快照必须能建");
    let proposal_slot = SnapshotSlot::new(proposal_for_slot);
    let (retire, proposal_queue) = retire_channel(8);
    rig.runtime.attach_audition_branch(&proposal_slot, retire);
    rig.preheat();

    let admission = rig.runtime.begin_audition(
        &proposal_for_reader,
        AutomationTargets::empty(),
        AutomationTargets::empty(),
    );
    report.assert(
        "㉖a",
        "同源提案的试听**被接受**（拓扑一致 ⇒ ⛔ 不是被拒绝后测了个空闲窗口）",
        admission.is_ok() && rig.runtime.is_auditioning(),
        format!(
            "begin_audition={admission:?} is_auditioning={}（拒绝原因会写在这里）",
            rig.runtime.is_auditioning()
        ),
    );
    report.assert(
        "㉖b",
        "切换帧来自走带（`audition_switch_frame()` 的读数）",
        rig.runtime.audition_switch_frame().is_some(),
        format!("switch_frame={:?}", rig.runtime.audition_switch_frame()),
    );

    let mut scenario = Scenario::new("㉖ A/B 试听（并发渲染 + 等功率混合）");
    scenario.absorb(
        AUDITION_ZERO_ALLOC_QUANTA,
        &rig.pump(AUDITION_ZERO_ALLOC_QUANTA),
    );
    let rendered = rig.runtime.audition_blocks_read();
    scenario.note(format!(
        "第二分支渲染块数={rendered:?}（期望 Some({AUDITION_ZERO_ALLOC_QUANTA})）         switch_frame={:?}",
        rig.runtime.audition_switch_frame()
    ));
    report.scenario(
        "㉖",
        "[MUST-GATE-001] 试听期 2 000 量子：四元组全 0（含第二分支的武装）",
        &scenario,
    );
    report.assert(
        "㉖c",
        "覆盖率：窗口内第二分支**每块都被真的渲染**（⛔ 不是空闲窗口的假绿）",
        rendered == Some(AUDITION_ZERO_ALLOC_QUANTA),
        format!("audition_blocks_read={rendered:?}（期望 Some({AUDITION_ZERO_ALLOC_QUANTA})）"),
    );
    let _ = &proposal_queue;
}

/// 建好"已挂第二分支 + 已开始试听"的 rig，返回 rig 与预滚帧数。
fn rig_in_audition(report: &mut Report, id: &'static str) -> (Rig, u64, Vec<u32>) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    let proposal = Arc::new(EngineSnapshot::from_project(&project, 7).expect("提案快照"));
    let slot = SnapshotSlot::new(EngineSnapshot::from_project(&project, 7).expect("提案快照"));
    let (retire, queue) = retire_channel(8);
    rig.runtime.attach_audition_branch(&slot, retire);
    rig.preheat();
    let rate = 48_000u32;
    let preroll = audition_preroll_frames(rate as f32) as u64;
    let admission = rig.runtime.begin_audition(
        &proposal,
        AutomationTargets::empty(),
        AutomationTargets::empty(),
    );
    report.assert(
        id,
        "试听被接受（拓扑同源）",
        admission.is_ok() && rig.runtime.is_auditioning(),
        format!("begin_audition={admission:?}"),
    );
    let _keep = queue;
    (rig, preroll, Vec::new())
}

/// ㉗：窗口**跨过切换帧** —— 淡化那一段本身也必须零分配。
fn scenario_audition_crossfade_window(report: &mut Report) {
    let (mut rig, _preroll, _) = rig_in_audition(report, "㉗a");
    let mut sink = [0.0f32; DEFAULT_BLOCK_FRAMES * 2];
    while rig
        .runtime
        .audition_frames_until_switch()
        .is_some_and(|until| until > 8 * DEFAULT_BLOCK_FRAMES as u64)
    {
        rig.runtime.process_quantum(&mut sink, 2);
    }
    let before = rig.runtime.audition_frames_until_switch();
    let mut scenario = Scenario::new("㉗ 试听期**跨淡化**窗口");
    scenario.absorb(
        AUDITION_ZERO_ALLOC_QUANTA,
        &rig.pump(AUDITION_ZERO_ALLOC_QUANTA),
    );
    let after = rig.runtime.audition_frames_until_switch();
    scenario.note(format!(
        "切换倒计时 before={before:?} after={after:?}（必须跨过 0 ⇒ 淡化真的发生在本窗口内）"
    ));
    report.scenario(
        "㉗",
        "[MUST-GATE-001] 跨淡化窗口 2 000 量子：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉗b",
        "覆盖率：窗口**跨过**切换帧（⛔ 不是整段都在淡化之前/之后）",
        before.is_some_and(|until| until > 0) && after == Some(0),
        format!("before={before:?} after={after:?}"),
    );
}

/// ㉘：在**预滚窗口内**请求试听 ⇒ 切换**顺延到再下一拍**，且顺延后的窗口仍零分配。
fn scenario_audition_preroll_window(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    let preroll = audition_preroll_frames(48_000.0) as u64;
    let mut sink = [0.0f32; DEFAULT_BLOCK_FRAMES * 2];
    let mut steps = 0u64;
    while rig.runtime.frames_until_audition_switch() >= preroll {
        rig.runtime.process_quantum(&mut sink, 2);
        steps += 1;
        assert!(steps < 20_000, "夹具没能在合理步数内进入预滚窗口");
    }
    let raw = rig.runtime.frames_until_audition_switch();
    let proposal = Arc::new(EngineSnapshot::from_project(&project, 7).expect("提案快照"));
    let slot = SnapshotSlot::new(EngineSnapshot::from_project(&project, 7).expect("提案快照"));
    let (retire, queue) = retire_channel(8);
    rig.runtime.attach_audition_branch(&slot, retire);
    let admission = rig.runtime.begin_audition(
        &proposal,
        AutomationTargets::empty(),
        AutomationTargets::empty(),
    );
    report.assert(
        "㉘a",
        "预滚窗口内请求试听：被接受，且切换**顺延**到再下一拍",
        admission.is_ok()
            && rig
                .runtime
                .audition_frames_until_switch()
                .is_some_and(|stored| stored >= preroll && stored != raw),
        format!(
            "raw={raw} 预滚={preroll} stored={:?}（stored 必须 ≥ 预滚且 ≠ raw）",
            rig.runtime.audition_frames_until_switch()
        ),
    );
    let mut scenario = Scenario::new("㉘ 试听期**预滚顺延**窗口");
    scenario.absorb(
        AUDITION_ZERO_ALLOC_QUANTA,
        &rig.pump(AUDITION_ZERO_ALLOC_QUANTA),
    );
    scenario.note(format!(
        "第二分支渲染块数={:?}（期望 Some({AUDITION_ZERO_ALLOC_QUANTA})）",
        rig.runtime.audition_blocks_read()
    ));
    report.scenario(
        "㉘",
        "[MUST-GATE-001] 预滚顺延后 2 000 量子：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉘b",
        "覆盖率：顺延后第二分支**每块都被真的渲染**",
        rig.runtime.audition_blocks_read() == Some(AUDITION_ZERO_ALLOC_QUANTA),
        format!(
            "audition_blocks_read={:?}（期望 Some({AUDITION_ZERO_ALLOC_QUANTA})）",
            rig.runtime.audition_blocks_read()
        ),
    );
    let _ = &queue;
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

/// ⭐ ㊸ **发送/总线路由**（任务单 `#154`）：一条轨 `SendToAux` 到一条 aux，
fn scenario_bus_routing(report: &mut Report) {
    let fixture = note_project(&[NoteSpec::at(0, 960, 60, 40)]);
    let master = fixture.master;
    let track = fixture.track;
    let aux = EntityId::new();
    let muted_aux = EntityId::new();
    let mut project = fixture.project;
    project.tracks.insert(
        aux,
        TrackV3 {
            id: aux,
            name: "Aux".to_owned(),
            kind: TrackKind::AuxReturn,
            pan: -0.5,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        muted_aux,
        TrackV3 {
            id: muted_aux,
            name: "MutedAux".to_owned(),
            kind: TrackKind::AuxReturn,
            mute: true,
            ..TrackV3::default()
        },
    );
    project.tracks.get_mut(&master).expect("夹具的 master").pan = 0.5;
    project.routing_graph.nodes.push(aux);
    project.routing_graph.nodes.push(muted_aux);
    for destination in [aux, muted_aux] {
        let send = EntityId::new();
        project.routing_graph.edges.insert(
            send,
            RoutingEdge {
                id: send,
                source_node: track,
                destination_node: destination,
                kind: RoutingKind::SendToAux,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let back = EntityId::new();
        project.routing_graph.edges.insert(
            back,
            RoutingEdge {
                id: back,
                source_node: destination,
                destination_node: master,
                kind: RoutingKind::BusToMaster,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具必须能编译成快照");
    let uses_buses = snapshot.routing().uses_buses();
    let bus_pan_active = snapshot
        .bus_outputs()
        .iter()
        .any(|stage| stage.pan_left() != 1.0 || stage.pan_right() != 1.0);
    let bus_gate_active = snapshot
        .bus_outputs()
        .iter()
        .any(|stage| stage.gate() == 0.0);
    let master_pan_active = snapshot.master_pan_left() != 1.0 || snapshot.master_pan_right() != 1.0;
    drop(snapshot);
    let mut rig = Rig::new(&project, 1, 64);
    rig.preheat();

    let mut energy = 0.0f64;
    let reading = window(|| {
        for _ in 0..BUS_ROUTING_QUANTA {
            rig.step();
            energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    let mut scenario = Scenario::new("㊸总线路由");
    scenario.absorb(BUS_ROUTING_QUANTA, &reading);
    scenario.note(format!(
        "{BUS_ROUTING_QUANTA} 量子；uses_buses={uses_buses}；窗口内总能量={energy:.6}；\
         bus_pan_active={bus_pan_active}、bus_gate_active={bus_gate_active}、\
         master_pan_active={master_pan_active}"
    ));
    report.scenario(
        "㊸",
        "[MUST-GATE-001] 发送/总线路由 2 000 量子（SendToAux → 总线暂存 → BusToMaster）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㊸c",
        "覆盖度：夹具启用总线暂存池且窗口内真的出声（⇒ 零分配读数不是空转分支）",
        uses_buses && energy > 0.0,
        format!("uses_buses={uses_buses}、窗口内总能量={energy:.6}"),
    );
    report.assert(
        "㊸d",
        "覆盖度：非恒等 bus pan ＋ bus mute gate ＋ master pan 三条分支都在窗口内被武装",
        bus_pan_active && bus_gate_active && master_pan_active,
        format!(
            "bus_pan_active={bus_pan_active}、bus_gate_active={bus_gate_active}、\
             master_pan_active={master_pan_active}"
        ),
    );
}

/// ⭐ ㊹ **总线插入链**（任务单 `#158`）：一条轨 `SendToAux` 到一条**挂湿混响**的 aux，
fn scenario_bus_insert(report: &mut Report) {
    let fixture = note_project(&[NoteSpec::at(0, 960, 60, 40)]);
    let master = fixture.master;
    let track = fixture.track;
    let aux = EntityId::new();
    let mut project = fixture.project;
    project.tracks.insert(
        aux,
        TrackV3 {
            id: aux,
            name: "Aux".to_owned(),
            kind: TrackKind::AuxReturn,
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "Reverb".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: vec![
                    ParameterValue {
                        name: "reverb_size".to_owned(),
                        value: 0.8,
                        unit: None,
                        param_id: None,
                    },
                    ParameterValue {
                        name: "reverb_wet".to_owned(),
                        value: 1.0,
                        unit: None,
                        param_id: None,
                    },
                ],
                latency_samples: 0,
                plugin: None,
                ir_asset: None,
            }],
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(aux);
    let send = EntityId::new();
    project.routing_graph.edges.insert(
        send,
        RoutingEdge {
            id: send,
            source_node: track,
            destination_node: aux,
            kind: RoutingKind::SendToAux,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    let back = EntityId::new();
    project.routing_graph.edges.insert(
        back,
        RoutingEdge {
            id: back,
            source_node: aux,
            destination_node: master,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具必须能编译成快照");
    let uses_buses = snapshot.routing().uses_buses();
    drop(snapshot);
    let mut rig = Rig::new(&project, 1, 64);
    rig.preheat();
    let before = rig.stats();

    let mut energy = 0.0f64;
    let reading = window(|| {
        for _ in 0..BUS_INSERT_QUANTA {
            rig.step();
            energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    let after = rig.stats();
    let reverb_frames = after
        .insert_reverb_frames
        .saturating_sub(before.insert_reverb_frames);
    let expected_frames = BUS_INSERT_QUANTA * DEFAULT_BLOCK_FRAMES as u64;
    let mut scenario = Scenario::new("㊹总线插入链");
    scenario.absorb(BUS_INSERT_QUANTA, &reading);
    scenario.note(format!(
        "{BUS_INSERT_QUANTA} 量子；uses_buses={uses_buses}；窗口内总能量={energy:.6}；\
         窗口内 insert_reverb_frames={reverb_frames}（期望 {expected_frames}）"
    ));
    report.scenario(
        "㊹",
        "[MUST-GATE-001] 总线插入链 2 000 量子（SendToAux → aux 混响 → BusToMaster）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㊹c",
        "覆盖度：夹具启用总线暂存池、窗口内真的出声、且总线混响每量子恰好处理一次",
        uses_buses && energy > 0.0 && reverb_frames == expected_frames,
        format!(
            "uses_buses={uses_buses}、窗口内总能量={energy:.6}、\
             insert_reverb_frames={reverb_frames}（期望 {expected_frames}）"
        ),
    );
}

/// ⭐ ㊺ **主总线插入链**（任务单 `#173`）：主总线轨挂 **EQ ＋ 湿混响 ＋ 卷积混响**
fn scenario_master_insert(report: &mut Report) {
    let fixture = note_project(&[NoteSpec::at(0, 960, 60, 40)]);
    let master = fixture.master;
    let mut project = fixture.project;
    project
        .tracks
        .get_mut(&master)
        .expect("夹具里必须有主总线轨")
        .devices = vec![
        DeviceDefinition {
            id: EntityId::new(),
            name: "Master EQ".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "eq_low_gain".to_owned(),
                    value: 12.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "eq_low_freq".to_owned(),
                    value: 200.0,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        },
        DeviceDefinition {
            id: EntityId::new(),
            name: "Master Reverb".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "reverb_size".to_owned(),
                    value: 0.8,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "reverb_wet".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        },
        DeviceDefinition {
            id: EntityId::new(),
            name: "Master Convolution".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![ParameterValue {
                name: "conv_wet".to_owned(),
                value: 1.0,
                unit: None,
                param_id: None,
            }],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        },
    ];
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具必须能编译成快照");
    let master_armed = snapshot.inserts().contains_key(&master);
    drop(snapshot);
    let mut rig = Rig::new(&project, 1, 64);
    rig.preheat();
    let before = rig.stats();

    let mut energy = 0.0f64;
    let reading = window(|| {
        for _ in 0..MASTER_INSERT_QUANTA {
            rig.step();
            energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    let after = rig.stats();
    let master_frames = after
        .master_insert_frames
        .saturating_sub(before.master_insert_frames);
    let strip_frames = after
        .insert_strip_frames
        .saturating_sub(before.insert_strip_frames);
    let reverb_frames = after
        .insert_reverb_frames
        .saturating_sub(before.insert_reverb_frames);
    let convolution_frames = after
        .insert_convolution_frames
        .saturating_sub(before.insert_convolution_frames);
    let expected_frames = MASTER_INSERT_QUANTA * DEFAULT_BLOCK_FRAMES as u64;
    let mut scenario = Scenario::new("㊺主总线插入链");
    scenario.absorb(MASTER_INSERT_QUANTA, &reading);
    scenario.note(format!(
        "{MASTER_INSERT_QUANTA} 量子；投影含主总线链={master_armed}；窗口内总能量={energy:.6}；\
         窗口内 master_insert_frames={master_frames}（期望 {expected_frames}）；\
         insert strip/reverb/convolution={strip_frames}/{reverb_frames}/{convolution_frames}\
         （期望各 {expected_frames}）"
    ));
    report.scenario(
        "㊺",
        "[MUST-GATE-001] 主总线插入链 2 000 量子（EQ ＋ 湿混响 ＋ 卷积 → master）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㊺c",
        "覆盖度：投影含主总线链、窗口内真的出声、且四路计数都每量子恰好一次",
        master_armed
            && energy > 0.0
            && master_frames == expected_frames
            && strip_frames == expected_frames
            && reverb_frames == expected_frames
            && convolution_frames == expected_frames,
        format!(
            "投影含主总线链={master_armed}、窗口内总能量={energy:.6}、\
             master_insert_frames={master_frames}（期望 {expected_frames}）、\
             strip/reverb/convolution={strip_frames}/{reverb_frames}/{convolution_frames}\
             （期望各 {expected_frames}）"
        ),
    );
}

fn main() -> ExitCode {
    run_main_with_rt_stack(judgement_body)
}

/// 判据主体（**原 `main` 的主体，逐行原样**）。
fn judgement_body() -> ExitCode {
    let mut report = Report::new();

    rt_probe::declare_rt_thread();
    let witness = install_witness_sink();

    instrument_self_check(&mut report);
    window_semantics(&mut report);
    scenario_pure_render(&mut report);
    scenario_snapshot_swap(&mut report);
    scenario_transport(&mut report);
    scenario_metering(&mut report);
    scenario_automation(&mut report);
    scenario_mix_chain(&mut report);
    scenario_callback_buffer_edges(&mut report);
    scenario_declared_audio_config_switch(&mut report);
    scenario_undo_churn_while_playing(&mut report);
    scenario_event_flood(&mut report);
    scenario_pdc_delay_lines(&mut report);
    scenario_retire_queue_overflow(&mut report);
    scenario_meter_capacity_overflow(&mut report);
    scenario_meter_capacity_boundary(&mut report);
    #[cfg(feature = "device")]
    scenario_device_callback_body(&mut report);
    #[cfg(feature = "device")]
    scenario_device_callback_body_converted(&mut report);
    scenario_metronome(&mut report);
    scenario_audio_clip(&mut report);
    scenario_reverb_insert(&mut report);
    scenario_drum_instrument(&mut report);
    scenario_sfz_instrument(&mut report);
    scenario_bus_routing(&mut report);
    scenario_bus_insert(&mut report);
    scenario_master_insert(&mut report);
    scenario_audition_branch(&mut report);
    scenario_audition_zero_alloc(&mut report);
    scenario_audition_crossfade_window(&mut report);
    scenario_audition_preroll_window(&mut report);
    scenario_ring_note_steal_fade(&mut report);
    scenario_input_callback_body(&mut report);
    prepared_sfz_callback_path_allocates_nothing();
    prepared_sfz_reverse_callback_path_allocates_nothing();
    prepared_sfz_amplitude_callback_path_allocates_nothing();
    prepared_sfz_tune_callback_path_allocates_nothing();
    prepared_sfz_pitch_callback_path_allocates_nothing();
    prepared_sfz_volume_callback_path_allocates_nothing();
    prepared_sfz_gain_callback_path_allocates_nothing();
    six_studio_plugins_rt_callback_allocates_nothing();
    scenario_pfl_afl_and_mod_routes(&mut report);
    probe_teeth(&mut report, &witness);
    thread_attribution(&mut report, &witness);
    stats_read_path(&mut report);

    let _ = std::fs::remove_file(&witness.path);

    report.finish()
}

fn scenario_pfl_afl_and_mod_routes(report: &mut Report) {
    let mut project = filled_project();
    let track_ids: Vec<_> = project
        .tracks
        .iter()
        .filter(|(id, _)| **id != project.master_bus_track_id)
        .map(|(id, _)| *id)
        .collect();
    if let Some(&first_track) = track_ids.first() {
        if let Some(tr) = project.tracks.get_mut(&first_track) {
            tr.solo = true;
        }
        project.mod_routes.push(yeban_model::ModRoute {
            id: yeban_model::EntityId::new(),
            source: yeban_model::ModSource::Lfo {
                waveform: yeban_model::ModWaveform::Sine,
                rate_hz: 2.0,
                phase: 0.0,
            },
            target: yeban_model::AutomationTarget::TrackVolume {
                track_id: first_track,
            },
            depth: -6.0,
            enabled: true,
        });
        project.mod_routes.push(yeban_model::ModRoute {
            id: yeban_model::EntityId::new(),
            source: yeban_model::ModSource::EnvFollower {
                source_track_id: first_track,
                attack_ms: 5.0,
                release_ms: 50.0,
            },
            target: yeban_model::AutomationTarget::TrackPan {
                track_id: first_track,
            },
            depth: 0.5,
            enabled: true,
        });
    }
    let mut rig = Rig::new(&project, 1, 4096);
    rig.runtime
        .monitor_controls()
        .set_solo_mode(yeban_engine::mixer::SoloMode::Pfl);
    rig.preheat();

    let mut scenario = Scenario::new("PFL/AFL与实时调制路由");
    scenario.absorb(128, &rig.pump(128));
    rig.runtime
        .monitor_controls()
        .set_solo_mode(yeban_engine::mixer::SoloMode::Afl);
    scenario.absorb(128, &rig.pump(128));
    report.scenario(
        "PFL/MOD",
        "[ARCH-RT-001] PFL/AFL Cue 路由 + LFO/EnvFollower 实时调制 256 量子：四元组全 0",
        &scenario,
    );
}

/// ⭐ SFZ 摊平后的**回调路径**零分配场景。
fn prepared_sfz_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument};

    let instrument = SfzInstrument::load(
        "<region> sample=a.wav key=60 pitch_keycenter=60\n".to_owned(),
        &Default::default(),
    )
    .expect("最小 SFZ 必须成功");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");

    let mut out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into(60, 100, &mut out);
            }
        }
    });
    println!(
        "[sfz] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    assert_eq!(reading.quad.allocations, 0, "⭐ 回调路径不得有任何堆分配");
    assert_eq!(reading.quad.deallocations, 0, "⭐ 回调路径不得有任何堆释放");
}

/// ⭐ 任务单 `#113`：**反向**（`direction=reverse`）的回调路径零分配场景。
fn prepared_sfz_reverse_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    const REVERSE_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                   offset=0 end=479 direction=reverse\n";
    let instrument = SfzInstrument::load(REVERSE_FIXTURE.to_owned(), &Default::default())
        .expect("反向夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].direction(),
        yeban_sfz::PlayDirection::Reverse,
        "⭐ 夹具必须真的带上 `direction=reverse`（否则本场景是空转）"
    );

    let mut pool = SfzVoicePool::new(48_000.0);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut nonzero = 0usize;
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into(60, 100, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
            );
        }
    });
    for block in 0..8u32 {
        flat_out.fill(0.0);
        let _ = prepared.render_block_into(60, 100, &mut flat_out);
        nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
        let _ = block;
    }
    println!(
        "[sfz-reverse] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!("[sfz-reverse] 反向摊平路的非零样本数（窗口外见证）= {nonzero}");
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 反向回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 反向回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 反向回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 反向回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 反向摊平路必须真的出声（⛔ 防空转）");
}

/// ⭐ 任务单 `#115`：**增益族目标（`amplitude`）**的回调路径零分配场景。
fn prepared_sfz_amplitude_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    const AMPLITUDE_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                     amp_veltrack=0 amplitude=50 amplitude_oncc1=50\n";
    let instrument = SfzInstrument::load(AMPLITUDE_FIXTURE.to_owned(), &Default::default())
        .expect("振幅夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `amplitude_oncc1` 调制项（否则本场景是空转）"
    );

    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 100 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    println!(
        "[sfz-amplitude] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!("[sfz-amplitude] 振幅调制路的非零样本数（窗口外见证）= {nonzero}");
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 振幅回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 振幅回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 振幅回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 振幅回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 振幅调制路必须真的出声（⛔ 防空转）");
}

/// ⭐⭐ 任务单 `#116`：**`tune` 目标（`tune_onccN`）**的回调路径零分配场景。
fn prepared_sfz_tune_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    const TUNE_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                amp_veltrack=0 tune_oncc1=1200\n";
    let instrument = SfzInstrument::load(TUNE_FIXTURE.to_owned(), &Default::default())
        .expect("音高夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `tune_oncc1` 调制项（否则本场景是空转）"
    );

    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 127 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    let ratio = prepared.regions()[0].tune_ratio_with_cc(cc_arg);
    println!(
        "[sfz-tune] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!(
        "[sfz-tune] 音高调制路的非零样本数（窗口外见证）= {nonzero}；\
         cc = 127 处的速率乘子 = {ratio}（公式 = 2.0）"
    );
    assert_eq!(
        ratio, 2.0,
        "⭐ cc = 127、delta = 1200 音分 ⇒ 乘子恰一个八度"
    );
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 音高回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 音高回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 音高回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 音高回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 音高调制路必须真的出声（⛔ 防空转）");
}

/// ⭐⭐ 任务单 `#118`：**`pitch` 族（`pitch_onccN`）**的回调路径零分配场景。
fn prepared_sfz_pitch_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    const PITCH_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                 amp_veltrack=0 pitch_oncc1=1200\n";
    let instrument = SfzInstrument::load(PITCH_FIXTURE.to_owned(), &Default::default())
        .expect("音高夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `pitch_oncc1` 调制项（否则本场景是空转）"
    );

    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 127 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    let ratio = prepared.regions()[0].tune_ratio_with_cc(cc_arg);
    println!(
        "[sfz-pitch] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!(
        "[sfz-pitch] 音高调制路的非零样本数（窗口外见证）= {nonzero}；\
         cc = 127 处的速率乘子 = {ratio}（公式 = 2.0）"
    );
    assert_eq!(
        ratio, 2.0,
        "⭐ cc = 127、delta = 1200 音分 ⇒ 乘子恰一个八度"
    );
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 音高回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 音高回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 音高回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 音高回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 音高调制路必须真的出声（⛔ 防空转）");
}

/// ⭐⭐ 任务单 `#119`：**`volume` 族（`volume_onccN`）**的回调路径零分配场景。
fn prepared_sfz_volume_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    const VOLUME_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                  amp_veltrack=0 volume=0 volume_oncc1=6\n";
    let instrument = SfzInstrument::load(VOLUME_FIXTURE.to_owned(), &Default::default())
        .expect("音量夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `volume_oncc1` 调制项（否则本场景是空转）"
    );

    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 127 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    let ratio = prepared.regions()[0].volume_ratio_with_cc(cc_arg);
    println!(
        "[sfz-volume] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!(
        "[sfz-volume] 音量调制路的非零样本数（窗口外见证）= {nonzero}；\
         cc = 127 处的线性增益乘子 = {ratio}（公式 = 10^(6/20) ≈ 1.9952621）"
    );
    assert!(
        (ratio - 1.995_262_1).abs() < 1.0e-6,
        "⭐ cc = 127、delta = 6 dB ⇒ 乘子 ≈ 1.9952621（实得 {ratio}）"
    );
    assert_ne!(ratio, 1.0, "⭐ 有牙：乘子必须真的不是 `1.0`");
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 音量回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 音量回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 音量回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 音量回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 音量调制路必须真的出声（⛔ 防空转）");
}

/// ⭐⭐ 任务单 `#124`：**`gain` 拼写（`gain_ccN` —— `volume` 页 Modulation 表里逐字的
fn prepared_sfz_gain_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    const GAIN_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                amp_veltrack=0 gain=0 gain_cc1=6\n";
    let instrument = SfzInstrument::load(GAIN_FIXTURE.to_owned(), &Default::default())
        .expect("`gain_ccN` 夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `gain_cc1` 调制项（否则本场景是空转）"
    );

    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 127 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    let ratio = prepared.regions()[0].volume_ratio_with_cc(cc_arg);
    println!(
        "[sfz-gain] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!(
        "[sfz-gain] `gain` 拼写调制路的非零样本数（窗口外见证）= {nonzero}；\
         cc = 127 处的线性增益乘子 = {ratio}（公式 = 10^(6/20) ≈ 1.9952621）"
    );
    assert!(
        (ratio - 1.995_262_1).abs() < 1.0e-6,
        "⭐ cc = 127、`gain_cc1=6` ⇒ 乘子 ≈ 1.9952621（实得 {ratio}）"
    );
    assert_ne!(ratio, 1.0, "⭐ 有牙：乘子必须真的不是 `1.0`");
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ `gain` 拼写回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ `gain` 拼写回调路径不得有任何堆释放"
    );
    assert_eq!(
        reading.quad.lock_blocking, 0,
        "⭐ `gain` 拼写回调路径不得等锁"
    );
    assert_eq!(
        reading.quad.io_ops, 0,
        "⭐ `gain` 拼写回调路径不得有任何 I/O"
    );
    assert!(nonzero > 0, "⭐ `gain` 拼写调制路必须真的出声（⛔ 防空转）");
}

/// 六大新增工作室插件（AmpCab+内置WAV IR、MultibandComp+外部侧链、DeEsser、
/// MicroPitch、VocalRider、VocalShifter）同轨实时回调零分配判据 + MeterFrame 三段 GR 读数验证。
fn six_studio_plugins_rt_callback_allocates_nothing() {
    use support::{NoteSpec, two_track_project};
    use yeban_engine::meter::MeterFrame;
    use yeban_model::{
        DeviceDefinition, DeviceKind, EntityId, ParameterValue, RoutingEdge, RoutingKind,
    };

    let (mut project, key_track, fx_track) = two_track_project(
        &[NoteSpec::at(0, 1920, 36, 127)],
        &[NoteSpec::at(0, 1920, 60, 110)],
    );
    project.tracks.get_mut(&key_track).unwrap().volume_db = 6.0;

    let sc_id = EntityId::new();
    project.routing_graph.edges.insert(
        sc_id,
        RoutingEdge {
            id: sc_id,
            source_node: key_track,
            destination_node: fx_track,
            kind: RoutingKind::Sidechain,
            gain_db: Some(0.0),
            source_lane: None,
            dest_lane: None,
        },
    );

    let make_dev = |name: &str, params: &[(&str, f32)], ir: Option<&str>| DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(k, v)| ParameterValue {
                name: (*k).to_owned(),
                value: *v,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: ir.map(str::to_owned),
    };

    let fx_devices = &mut project.tracks.get_mut(&fx_track).unwrap().devices;
    fx_devices.push(make_dev(
        "Vocal Rider",
        &[("vocal_rider_target_db", -14.0), ("vocal_rider_mix", 0.8)],
        None,
    ));
    fx_devices.push(make_dev(
        "De-Esser",
        &[
            ("deesser_freq_hz", 6500.0),
            ("deesser_q", 1.8),
            ("deesser_threshold_db", -24.0),
        ],
        None,
    ));
    fx_devices.push(make_dev(
        "Multiband Comp",
        &[
            ("mb_low_thresh_db", -36.0),
            ("mb_low_ratio", 10.0),
            ("mb_attack_ms", 1.0),
            ("mb_sc_low_only", 1.0),
        ],
        None,
    ));
    fx_devices.push(make_dev(
        "Amp & Cab",
        &[("amp_drive", 0.6), ("amp_mix", 0.5)],
        Some("ir:cab-4x12-v30"),
    ));
    fx_devices.push(make_dev(
        "MicroPitch",
        &[("micropitch_cents", 9.0), ("micropitch_mix", 0.3)],
        None,
    ));
    fx_devices.push(make_dev(
        "Vocal Shifter",
        &[
            ("vocal_shifter_pitch_st", 12.0),
            ("vocal_shifter_formant_st", 2.0),
            ("vocal_shifter_mix", 0.35),
        ],
        None,
    ));
    fx_devices.push(make_dev(
        "Exciter",
        &[("exc_drive_db", 8.0), ("exc_asym", 0.35), ("exc_mix", 0.3)],
        None,
    ));
    fx_devices.push(make_dev(
        "Limiter",
        &[("limiter_threshold_db", -6.0), ("limiter_ceiling_db", -1.0)],
        None,
    ));
    fx_devices.push(make_dev(
        "Transient",
        &[("transient_attack", 0.3), ("transient_sustain", -0.2)],
        None,
    ));
    fx_devices.push(make_dev(
        "BitCrusher",
        &[
            ("crush_bits", 10.0),
            ("crush_down", 2.0),
            ("crush_mix", 0.3),
        ],
        None,
    ));
    fx_devices.push(make_dev(
        "Noise",
        &[
            ("noise_level", 0.05),
            ("noise_color", 0.5),
            ("noise_seed", 42.0),
        ],
        None,
    ));
    fx_devices.push(make_dev(
        "Comb",
        &[
            ("comb_freq_hz", 220.0),
            ("comb_feedback", 0.4),
            ("comb_mix", 0.25),
        ],
        None,
    ));

    let snapshot = EngineSnapshot::from_project(&project, 1).expect("六插件快照应成功");
    let slot = SnapshotSlot::new(snapshot);
    let (retire, _retire_queue) = retire_channel(64);
    let (mut sender, receiver) = event_channel(64);
    let (publisher, mut collector) = meter_channel(8192);
    let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);

    let mut out = vec![0.0f32; DEFAULT_BLOCK_FRAMES * 2];
    runtime.process_quantum(&mut out, 1);

    // 预发 5 条实时 SetParam（覆盖 AmpCab / MultibandComp / DeEsser / VocalRider / VocalShifter），
    // 确保回调窗口内实时参数更新路径同样 0 堆分配 / 0 锁 / 0 I/O。
    let live_events = [
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_amp_cab_field(
                    yeban_dsp::device_param::AmpCabField::Drive,
                ),
            ),
            value: 0.55,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_multiband_comp_field(
                    yeban_dsp::device_param::MultibandCompField::LowThresholdDb,
                ),
            ),
            value: -32.0,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_deesser_field(
                    yeban_dsp::device_param::DeEsserField::ThresholdDb,
                ),
            ),
            value: -26.0,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_vocal_rider_field(
                    yeban_dsp::device_param::VocalRiderField::TargetDb,
                )
                .expect("TargetDb 应可实时自动化"),
            ),
            value: -16.0,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_vocal_shifter_field(
                    yeban_dsp::device_param::VocalShifterField::Mix,
                ),
            ),
            value: 0.4,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_exciter_field(
                    yeban_dsp::device_param::ExciterField::Mix,
                ),
            ),
            value: 0.45,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_limiter_field(
                    yeban_dsp::device_param::LimiterField::ThresholdDb,
                )
                .expect("ThresholdDb 应可实时自动化"),
            ),
            value: -8.0,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_transient_field(
                    yeban_dsp::device_param::TransientField::Attack,
                ),
            ),
            value: 0.5,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_crusher_field(
                    yeban_dsp::device_param::CrusherField::Mix,
                ),
            ),
            value: 0.4,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_noise_field(yeban_dsp::device_param::NoiseField::Seed),
            ),
            value: 123.0,
        },
        EngineEvent::SetParam {
            target: ParamAddress::new(
                fx_track,
                yeban_engine::param::encode_comb_field(yeban_dsp::device_param::CombField::FreqHz),
            ),
            value: 330.0,
        },
    ];
    let _ = sender.publish(&live_events);

    let mut nonzero = 0usize;
    let reading = window(|| {
        for _ in 0..16 {
            out.fill(0.0);
            runtime.process_quantum(&mut out, 1);
            nonzero += out.iter().filter(|s| **s != 0.0).count();
        }
    });

    println!(
        "[studio-6fx] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={} nonzero={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops,
        nonzero
    );
    assert_eq!(reading.quad.allocations, 0, "六大插件实时回调不得有堆分配");
    assert_eq!(
        reading.quad.deallocations, 0,
        "六大插件实时回调不得有堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "六大插件实时回调不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "六大插件实时回调不得有 I/O");
    assert!(nonzero > 0, "六大插件串联应产生非零音频输出");

    let mut scratch = [MeterFrame::default(); 256];
    let n = collector.drain_latest(&mut scratch);
    let fx_frame = scratch[..n]
        .iter()
        .find(|f| f.node == fx_track)
        .expect("MeterCollector 应收到 fx_track 的 MeterFrame");
    assert!(
        fx_frame.multiband_gr_db[0] < -0.5,
        "MeterFrame 应携带实时 MultibandComp 低频段 GR 读数，实际 {:?}",
        fx_frame.multiband_gr_db
    );
}
