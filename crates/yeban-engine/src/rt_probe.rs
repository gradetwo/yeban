//! 实时路径的**可插桩边界**：零锁等待与零阻塞 I/O 的**运行期**仪器 `[MUST-GATE-001]`。

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::thread::LocalKey;

thread_local! {
    /// 本线程是否在观测窗口内。
    static ARMED: Cell<bool> = const { Cell::new(false) };
    /// 窗口内 [`quantum_enter`] 被调用的次数（"探针位置确实被跑到"的证据）。
    static QUANTA_VISITS: Cell<u64> = const { Cell::new(0) };
    /// 窗口内 [`RtLockProbe::try_lock_once`] **成功**取得的次数（见证：探针真的能操作锁）。
    static LOCK_TRY_SUCCESSES: Cell<u64> = const { Cell::new(0) };
    /// 窗口内 [`RtLockProbe::try_lock_once`] 遇到"已被持有"的次数（`try` 不等待，不算违规）。
    static LOCK_TRY_FAILURES: Cell<u64> = const { Cell::new(0) };
    /// 窗口内 **阻塞式** 加锁尝试次数（**必须为 0**）。
    static LOCK_BLOCKING: Cell<u64> = const { Cell::new(0) };
    /// 窗口内阻塞式加锁**真的等过**（发现已被别的线程持有）的次数（**必须为 0**）。
    static LOCK_WAITS: Cell<u64> = const { Cell::new(0) };
    /// 窗口内进入 I/O 边界的次数（**必须为 0**：连诊断事件都不许产生）。
    static IO_REQUESTS: Cell<u64> = const { Cell::new(0) };
    /// 窗口内**真的转交给了已安装 sink** 的次数（**必须为 0**）。
    static IO_OPS: Cell<u64> = const { Cell::new(0) };
    /// 窗口内走 [`note_suppressed`]（**只记数**的实时诊断出口）的次数。
    static SUPPRESSED: Cell<u64> = const { Cell::new(0) };
    /// 本线程的探针身份（0 = 尚未分配；首次需要时从全局计数器取一个）。
    static TOKEN: Cell<u64> = const { Cell::new(0) };
}

/// 进程内累计的量子探针进入次数（所有线程）。
static QUANTA_VISITS_TOTAL: AtomicU64 = AtomicU64::new(0);
/// 进程内累计的阻塞式加锁尝试（所有线程）。
static LOCK_BLOCKING_TOTAL: AtomicU64 = AtomicU64::new(0);
/// 进程内累计的锁等待（所有线程）。
static LOCK_WAITS_TOTAL: AtomicU64 = AtomicU64::new(0);
/// 进程内累计的 I/O 边界进入次数（所有线程）。
static IO_REQUESTS_TOTAL: AtomicU64 = AtomicU64::new(0);
/// 进程内累计的"真的转交给 sink"的次数（所有线程）。
static IO_OPS_TOTAL: AtomicU64 = AtomicU64::new(0);
/// 非声明 RT 线程上的阻塞式加锁尝试（**防串账**的对照量）。
static FOREIGN_LOCK_BLOCKING: AtomicU64 = AtomicU64::new(0);
/// 非声明 RT 线程上的锁等待。
static FOREIGN_LOCK_WAITS: AtomicU64 = AtomicU64::new(0);
/// 非声明 RT 线程上的 I/O 边界进入次数。
static FOREIGN_IO_REQUESTS: AtomicU64 = AtomicU64::new(0);
/// 非声明 RT 线程上的"真的转交给 sink"的次数。
static FOREIGN_IO_OPS: AtomicU64 = AtomicU64::new(0);
/// 进程内累计的**被抑制诊断**（[`note_suppressed`]；所有线程）。
static SUPPRESSED_TOTAL: AtomicU64 = AtomicU64::new(0);
/// 被抑制诊断按**事件种类**的累计分布（下标 = [`RtDiagEvent::index`]）。
static SUPPRESSED_BY_KIND: [AtomicU64; RtDiagEvent::COUNT] =
    [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
/// 非声明 RT 线程上的被抑制诊断（防串账的对照量）。
static FOREIGN_SUPPRESSED: AtomicU64 = AtomicU64::new(0);
/// 线程身份发号器（`ThreadId` 的数值形态在 stable 上不可用，因此自己发号）。
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(0);
/// 被判据声明为"实时线程"的那个身份（0 = 未声明）。
static RT_TOKEN: AtomicU64 = AtomicU64::new(0);
/// 已安装的诊断出口（`OnceLock` 的读取是**原子 load**，实时路径上不阻塞、不分配）。
static SINK: OnceLock<Arc<dyn RtDiagSink>> = OnceLock::new();
/// 实时路径上**唯一**被允许出现的锁对象（生产代码里无人加锁；判据在此处见证）。
static RT_PATH_LOCK: RtLockProbe = RtLockProbe::new();

/// 自增一个线程局部计数（thread teardown 期间静默跳过，**绝不**从探针里 panic）。
fn bump(cell: &'static LocalKey<Cell<u64>>) {
    let _ = cell.try_with(|count| count.set(count.get().saturating_add(1)));
}

/// 读一个线程局部计数。
fn read(cell: &'static LocalKey<Cell<u64>>) -> u64 {
    cell.try_with(Cell::get).unwrap_or(0)
}

/// 本线程是否在观测窗口内。
fn armed_here() -> bool {
    ARMED.try_with(Cell::get).unwrap_or(false)
}

/// 本线程的探针身份（首次调用时分配一个稳定编号，不分配内存）。
#[must_use]
pub fn current_thread_token() -> u64 {
    TOKEN
        .try_with(|token| {
            let current = token.get();
            if current != 0 {
                return current;
            }
            let assigned = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed).saturating_add(1);
            token.set(assigned);
            assigned
        })
        .unwrap_or(0)
}

/// 把**当前线程**声明为实时线程（判据在开窗口之前、实时线程上调用一次）。
pub fn declare_rt_thread() {
    RT_TOKEN.store(current_thread_token(), Ordering::Relaxed);
    warm_up();
}

/// 在**窗口之外**先把探针锁"开一次"，把首次加锁的一次性开销挤出测量窗口。
pub fn warm_up() {
    let _ = RT_PATH_LOCK.try_lock_once();
}

/// 被声明为实时线程的那个身份（0 = 尚未声明）。
#[must_use]
pub fn rt_thread_token() -> u64 {
    RT_TOKEN.load(Ordering::Relaxed)
}

/// 当前线程相对于已声明 RT 线程是否是"外线程"（未声明时恒为 `false`）。
fn foreign_here(token: u64) -> bool {
    let rt = RT_TOKEN.load(Ordering::Relaxed);
    rt != 0 && token != rt
}

/// 开始观测**本线程**上的量子探针 / 锁探针 / I/O 边界（在窗口之外调用）。
pub fn watch_current_thread() {
    let _ = ARMED.try_with(|armed| armed.set(true));
}

/// 结束观测**本线程**（计数保留，供 [`window_current_thread`] 读回）。
pub fn unwatch_current_thread() {
    let _ = ARMED.try_with(|armed| armed.set(false));
}

/// 清空**本线程**的窗口计数（不改动开关）。
pub fn reset_current_thread() {
    for cell in [
        &QUANTA_VISITS,
        &LOCK_TRY_SUCCESSES,
        &LOCK_TRY_FAILURES,
        &LOCK_BLOCKING,
        &LOCK_WAITS,
        &IO_REQUESTS,
        &IO_OPS,
        &SUPPRESSED,
    ] {
        let _ = cell.try_with(|count| count.set(0));
    }
}

/// 本线程最近一个观测窗口的读数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RtProbeWindow {
    /// [`quantum_enter`] 被调用的次数（= 本窗口内处理的量子数）。
    pub quanta_visits: u64,
    /// [`RtLockProbe::try_lock_once`] 成功取得锁的次数（见证：探针真的能锁）。
    pub lock_try_successes: u64,
    /// [`RtLockProbe::try_lock_once`] 因已被持有而失败的次数（`try` 不等待，不算违规）。
    pub lock_try_failures: u64,
    /// **阻塞式**加锁尝试次数（`MUST-GATE-001` 要求 0）。
    pub lock_blocking_attempts: u64,
    /// 阻塞式加锁**真的等过**的次数（`MUST-GATE-001` 要求 0）。
    pub lock_waits: u64,
    /// 进入 I/O 边界的次数（`MUST-GATE-001` 要求 0）。
    pub io_requests: u64,
    /// **真的转交给已安装 sink**（即真的发生 I/O）的次数（`MUST-GATE-001` 要求 0）。
    pub io_ops: u64,
    /// 走 [`note_suppressed`]（**纯计数**的实时诊断出口）的次数。
    pub suppressed_diag_events: u64,
}

/// 读回本线程的窗口读数。
#[must_use]
pub fn window_current_thread() -> RtProbeWindow {
    RtProbeWindow {
        quanta_visits: read(&QUANTA_VISITS),
        lock_try_successes: read(&LOCK_TRY_SUCCESSES),
        lock_try_failures: read(&LOCK_TRY_FAILURES),
        lock_blocking_attempts: read(&LOCK_BLOCKING),
        lock_waits: read(&LOCK_WAITS),
        io_requests: read(&IO_REQUESTS),
        io_ops: read(&IO_OPS),
        suppressed_diag_events: read(&SUPPRESSED),
    }
}

/// 进程内累计读数（跨线程；用**差值**做单窗口对账）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RtProbeTotals {
    /// 所有线程累计的 [`quantum_enter`] 次数。
    pub quanta_visits: u64,
    /// 所有线程累计的阻塞式加锁尝试次数。
    pub lock_blocking_attempts: u64,
    /// 所有线程累计的锁等待次数。
    pub lock_waits: u64,
    /// 所有线程累计的 I/O 边界进入次数。
    pub io_requests: u64,
    /// 所有线程累计的"真的转交给 sink"的次数。
    pub io_ops: u64,
    /// **非声明 RT 线程**上的阻塞式加锁尝试次数（防串账的对照量）。
    pub foreign_lock_blocking_attempts: u64,
    /// 非声明 RT 线程上的锁等待次数。
    pub foreign_lock_waits: u64,
    /// 非声明 RT 线程上的 I/O 边界进入次数。
    pub foreign_io_requests: u64,
    /// 非声明 RT 线程上的"真的转交给 sink"的次数。
    pub foreign_io_ops: u64,
    /// 所有线程累计的**被抑制诊断**（[`note_suppressed`]；这些调用**没有**产生 I/O）。
    pub suppressed_diag_events: u64,
    /// 被抑制诊断按事件种类的累计分布（下标 = [`RtDiagEvent::index`]）。
    pub suppressed_by_kind: [u64; RtDiagEvent::COUNT],
    /// 非声明 RT 线程上的被抑制诊断次数。
    pub foreign_suppressed_diag_events: u64,
}

/// 读回进程总量。
#[must_use]
pub fn totals() -> RtProbeTotals {
    RtProbeTotals {
        quanta_visits: QUANTA_VISITS_TOTAL.load(Ordering::Relaxed),
        lock_blocking_attempts: LOCK_BLOCKING_TOTAL.load(Ordering::Relaxed),
        lock_waits: LOCK_WAITS_TOTAL.load(Ordering::Relaxed),
        io_requests: IO_REQUESTS_TOTAL.load(Ordering::Relaxed),
        io_ops: IO_OPS_TOTAL.load(Ordering::Relaxed),
        foreign_lock_blocking_attempts: FOREIGN_LOCK_BLOCKING.load(Ordering::Relaxed),
        foreign_lock_waits: FOREIGN_LOCK_WAITS.load(Ordering::Relaxed),
        foreign_io_requests: FOREIGN_IO_REQUESTS.load(Ordering::Relaxed),
        foreign_io_ops: FOREIGN_IO_OPS.load(Ordering::Relaxed),
        suppressed_diag_events: SUPPRESSED_TOTAL.load(Ordering::Relaxed),
        suppressed_by_kind: [
            SUPPRESSED_BY_KIND[0].load(Ordering::Relaxed),
            SUPPRESSED_BY_KIND[1].load(Ordering::Relaxed),
            SUPPRESSED_BY_KIND[2].load(Ordering::Relaxed),
        ],
        foreign_suppressed_diag_events: FOREIGN_SUPPRESSED.load(Ordering::Relaxed),
    }
}

/// 实时路径**每个量子**调用一次（[`crate::rt::EngineRuntime`] 的 `render_block` 开头）。
pub fn quantum_enter() {
    if !armed_here() {
        return;
    }
    bump(&QUANTA_VISITS);
    QUANTA_VISITS_TOTAL.fetch_add(1, Ordering::Relaxed);
    let _ = RT_PATH_LOCK.try_lock_once();
}

/// 实时路径上唯一被允许出现的锁对象。
#[must_use]
pub fn rt_path_lock() -> &'static RtLockProbe {
    &RT_PATH_LOCK
}

/// 实时路径的诊断出口（**唯一**的 I/O 边界）。
pub fn diag(event: RtDiagEvent) {
    let token = current_thread_token();
    let armed = armed_here();
    let foreign = foreign_here(token);

    IO_REQUESTS_TOTAL.fetch_add(1, Ordering::Relaxed);
    if foreign {
        FOREIGN_IO_REQUESTS.fetch_add(1, Ordering::Relaxed);
    }
    if armed {
        bump(&IO_REQUESTS);
    }

    if let Some(sink) = SINK.get() {
        IO_OPS_TOTAL.fetch_add(1, Ordering::Relaxed);
        if foreign {
            FOREIGN_IO_OPS.fetch_add(1, Ordering::Relaxed);
        }
        if armed {
            bump(&IO_OPS);
        }
        sink.emit(event);
    }
}

/// **只记数、绝不产生 I/O** 的实时诊断出口（`N6` 裁决 = 选项 A）。
pub fn note_suppressed(event: RtDiagEvent) {
    let token = current_thread_token();
    let armed = armed_here();
    let foreign = foreign_here(token);

    SUPPRESSED_TOTAL.fetch_add(1, Ordering::Relaxed);
    SUPPRESSED_BY_KIND[event.index()].fetch_add(1, Ordering::Relaxed);
    if foreign {
        FOREIGN_SUPPRESSED.fetch_add(1, Ordering::Relaxed);
    }
    if armed {
        bump(&SUPPRESSED);
    }
}

/// 某一类被抑制诊断的**进程累计**次数（非 RT 读者用；`totals()` 的按种类视图）。
#[must_use]
pub fn suppressed_by_kind(event: RtDiagEvent) -> u64 {
    SUPPRESSED_BY_KIND[event.index()].load(Ordering::Relaxed)
}

/// 实时路径可能产生的诊断事件（无负载、`Copy`，因此热路径上零分配）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtDiagEvent {
    /// 退役队列满：读者把旧快照暂时寄存（`SnapshotReader::retire_or_stash`）。
    SnapshotRetireStash,
    /// 电平计量容量不足：某节点本量子没有被计量（`EngineRuntime::render_block`）。
    MeterCapacityDrop,
    /// 音频线程拿到了 `None` 快照（写者尚未发布任何快照）。
    NoSnapshot,
}

impl RtDiagEvent {
    /// 事件种类数（[`Self::index`] 的取值范围是 `0..COUNT`）。
    pub const COUNT: usize = 3;

    /// 稳定下标：只用于把被抑制诊断分进 [`SUPPRESSED_BY_KIND`] 的桶。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::SnapshotRetireStash => 0,
            Self::MeterCapacityDrop => 1,
            Self::NoSnapshot => 2,
        }
    }

    /// 供 sink 打的固定文本（**不含**任何格式化参数 ⇒ 实时路径上不分配）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SnapshotRetireStash => "snapshot-retire-stash",
            Self::MeterCapacityDrop => "meter-capacity-drop",
            Self::NoSnapshot => "no-snapshot",
        }
    }
}

/// 诊断出口的后端（**测试专用计数后端**就在这里接）。
pub trait RtDiagSink: Send + Sync {
    /// 处理一条诊断事件。
    fn emit(&self, event: RtDiagEvent);
}

/// 安装诊断出口（**整个进程只能装一次**，通常在打开设备之前）。
pub fn install_diag_sink(sink: Arc<dyn RtDiagSink>) -> Result<(), Arc<dyn RtDiagSink>> {
    SINK.set(sink)
}

/// 计数 / 见证型锁：包住一个真的 `std::sync::Mutex<()>`，并把三种加锁行为分开计数。
pub struct RtLockProbe {
    inner: Mutex<()>,
}

impl RtLockProbe {
    /// 新建一把探针锁（`const`，可放进 `static`）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(()),
        }
    }

    /// **阻塞式**加锁：计入"阻塞尝试"；一旦发现已被别的线程持有，再计一次"等待"，然后真的等。
    pub fn lock(&self) -> MutexGuard<'_, ()> {
        let token = current_thread_token();
        let armed = armed_here();
        let foreign = foreign_here(token);

        LOCK_BLOCKING_TOTAL.fetch_add(1, Ordering::Relaxed);
        if foreign {
            FOREIGN_LOCK_BLOCKING.fetch_add(1, Ordering::Relaxed);
        }
        if armed {
            bump(&LOCK_BLOCKING);
        }

        match self.inner.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                LOCK_WAITS_TOTAL.fetch_add(1, Ordering::Relaxed);
                if foreign {
                    FOREIGN_LOCK_WAITS.fetch_add(1, Ordering::Relaxed);
                }
                if armed {
                    bump(&LOCK_WAITS);
                }
                self.inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            }
        }
    }

    /// **非阻塞**试探：立即返回是否拿到锁（不等待 ⇒ 实时路径上允许）。
    pub fn try_lock_once(&self) -> bool {
        match self.inner.try_lock() {
            Ok(guard) => {
                drop(guard);
                if armed_here() {
                    bump(&LOCK_TRY_SUCCESSES);
                }
                true
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                drop(poisoned.into_inner());
                if armed_here() {
                    bump(&LOCK_TRY_SUCCESSES);
                }
                true
            }
            Err(TryLockError::WouldBlock) => {
                if armed_here() {
                    bump(&LOCK_TRY_FAILURES);
                }
                false
            }
        }
    }
}

impl Default for RtLockProbe {
    fn default() -> Self {
        Self::new()
    }
}
