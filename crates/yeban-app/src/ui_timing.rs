//! T-FIX-2006630：UI 计时核心（延迟治理第一期）。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::ui_latency::{
    LATENCY_LOG_SCHEMA, LatencyDefectKind, LatencyLogRecord, LatencyRecordKind, TimingCoreSink,
    global_latency_collector, monotonic_us,
};

/// 单次采样发布的开销预算（微秒）。超过则降采样率。
pub const SAMPLING_OVERHEAD_BUDGET_US: u64 = 100;
/// 一帧的预算（微秒）：16 ms ≈ 62.5 Hz。
pub const FRAME_BUDGET_US: u64 = 16_000;
/// 既有绘制回调 p99 门限（微秒）：2 ms。本模块只测量并沿用该口径，不改门限。
pub const PAINT_P99_BUDGET_US: u64 = 2_000;
/// 16 ms 心跳自身的预算（微秒）：4 ms。
pub const HEARTBEAT_BUDGET_US: u64 = 4_000;

/// T-FIX-2015992：心跳一跳内可选重活的分步预算。`tick_started` 是本跳开始
/// 时刻；本跳已耗时超过心跳预算（4 ms）时返回 `true`，调用方应把可选重活
/// （波形重投影、工程视图重建）推迟到下一跳，不得丢弃。
#[must_use]
pub fn heartbeat_heavy_step_over_budget(tick_started: Instant) -> bool {
    tick_started.elapsed() > Duration::from_micros(HEARTBEAT_BUDGET_US)
}
/// 主线程「事件」阈值（微秒）：8 ms。
pub const LONG_TASK_EVENT_US: u64 = 8_000;
/// 主线程「卡顿」阈值（微秒）：50 ms。
pub const LONG_TASK_JANK_US: u64 = 50_000;
/// 主线程「缺陷」阈值（微秒）：200 ms。
pub const LONG_TASK_DEFECT_US: u64 = 200_000;
/// 样本 detail 里「已扣除的用户等待段」的标记名（`T-FIX-2019602`）。
const USER_WAIT_DETAIL: &str = "user_wait";

const RING_CAPACITY: usize = 8_192;
const MAX_OPERATIONS: usize = 64;
const SUMMARY_INTERVAL: Duration = Duration::from_secs(1);
const FLUSH_INTERVAL: Duration = Duration::from_millis(5);
const AGGREGATE_WINDOW: usize = 4_096;
/// `T-FIX-2019671`：日志单文件轮转阈值。采样默认开启且空转约 40 KB/s，
/// 无上限时实测累计 17.68 GB 能把用户盘写满；8 MiB 约合空转 3 分钟多，
/// 足够覆盖一次延迟诊断的近期窗口，轮转只是同目录 rename，开销可忽略。
const LOG_ROTATE_BYTES: u64 = 8 * 1024 * 1024;
/// `T-FIX-2019671`：保留的轮转归档数（`.1`..`.4`）。活跃文件加归档总上限
/// 约 5 × 8 MiB = 40 MiB，量级 MB 级且有界。
const LOG_MAX_ARCHIVES: u32 = 4;

/// 一次长任务的分级。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LongTaskLevel {
    /// 低于 8 ms，不构成事件。
    None,
    /// >= 8 ms 且 < 50 ms。
    Event,
    /// >= 50 ms 且 < 200 ms。
    Jank,
    /// >= 200 ms。
    Defect,
}

impl LongTaskLevel {
    /// 分级短名，用于日志 `detail`。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Event => "event",
            Self::Jank => "jank",
            Self::Defect => "defect",
        }
    }
}

/// 按 8 / 50 / 200 ms 分级；边界值归入更高一档。
#[must_use]
pub const fn classify_long_task(duration_us: u64) -> LongTaskLevel {
    if duration_us >= LONG_TASK_DEFECT_US {
        LongTaskLevel::Defect
    } else if duration_us >= LONG_TASK_JANK_US {
        LongTaskLevel::Jank
    } else if duration_us >= LONG_TASK_EVENT_US {
        LongTaskLevel::Event
    } else {
        LongTaskLevel::None
    }
}

/// 一次 operation 的分位统计（微秒，最近秩法）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatencyStats {
    /// 样本数。
    pub count: usize,
    /// 50 分位。
    pub p50_us: u64,
    /// 95 分位。
    pub p95_us: u64,
    /// 99 分位。
    pub p99_us: u64,
    /// 最大值。
    pub max_us: u64,
    /// 超过 8 ms 的样本数。
    pub over_event: usize,
    /// 超过 50 ms 的样本数。
    pub over_jank: usize,
    /// 超过 200 ms 的样本数。
    pub over_defect: usize,
}

impl LatencyStats {
    /// 空统计。
    pub const EMPTY: Self = Self {
        count: 0,
        p50_us: 0,
        p95_us: 0,
        p99_us: 0,
        max_us: 0,
        over_event: 0,
        over_jank: 0,
        over_defect: 0,
    };

    /// 对一组微秒样本求分位；空集返回 [`Self::EMPTY`]。
    #[must_use]
    pub fn from_samples(samples: &[u64]) -> Self {
        if samples.is_empty() {
            return Self::EMPTY;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        Self {
            count: sorted.len(),
            p50_us: percentile(&sorted, 50),
            p95_us: percentile(&sorted, 95),
            p99_us: percentile(&sorted, 99),
            max_us: *sorted.last().unwrap_or(&0),
            over_event: sorted.iter().filter(|&&v| v >= LONG_TASK_EVENT_US).count(),
            over_jank: sorted.iter().filter(|&&v| v >= LONG_TASK_JANK_US).count(),
            over_defect: sorted.iter().filter(|&&v| v >= LONG_TASK_DEFECT_US).count(),
        }
    }
}

/// 最近秩法分位：`ceil(p/100 * n)` 对应的升序下标。
#[must_use]
fn percentile(sorted: &[u64], p: u8) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (u64::from(p) * sorted.len() as u64).div_ceil(100);
    let index = usize::try_from(rank.saturating_sub(1)).unwrap_or(0);
    sorted[index.min(sorted.len() - 1)]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum SampleKind {
    FramePaint = 1,
    FramePresent = 2,
    Heartbeat = 3,
    MainTask = 4,
    AudioBlock = 5,
    /// 采集器的一次输入到响应采样（`T-FIX-2015988` 接入）。
    InputResponse = 6,
    /// 采集器的一次进展刷新采样（`T-FIX-2015988` 接入）。
    ProgressRefresh = 7,
    /// 采集器的一次阶段变化采样（`T-FIX-2015988` 接入）。
    PhaseChange = 8,
    /// 采集器的一次取消四时刻汇总（`T-FIX-2015988` 接入）。
    CancelFourPoint = 9,
    /// 采集器的一条缺陷事件（`T-FIX-2015988` 接入）。
    Defect = 10,
    /// 帧探针不可用时的降级 tick 间隔样本（`T-FIX-2019560`）：事件循环
    /// 定时器相邻两拍的间隔，不是绘制耗时，绝不冒充 `frame.paint`。
    FrameIntervalFallback = 11,
}

impl SampleKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::FramePaint => "frame_paint",
            Self::FramePresent => "frame_present",
            Self::Heartbeat => "heartbeat",
            Self::MainTask => "main_task",
            Self::AudioBlock => "audio_block",
            Self::InputResponse => "input_response",
            Self::ProgressRefresh => "progress_refresh",
            Self::PhaseChange => "phase_change",
            Self::CancelFourPoint => "cancel_four_point",
            Self::Defect => "defect",
            Self::FrameIntervalFallback => "frame_interval_fallback",
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::FramePaint),
            2 => Some(Self::FramePresent),
            3 => Some(Self::Heartbeat),
            4 => Some(Self::MainTask),
            5 => Some(Self::AudioBlock),
            6 => Some(Self::InputResponse),
            7 => Some(Self::ProgressRefresh),
            8 => Some(Self::PhaseChange),
            9 => Some(Self::CancelFourPoint),
            10 => Some(Self::Defect),
            11 => Some(Self::FrameIntervalFallback),
            _ => None,
        }
    }

    const fn record_kind(self) -> LatencyRecordKind {
        match self {
            Self::FramePaint | Self::FramePresent | Self::FrameIntervalFallback => {
                LatencyRecordKind::Frame
            }
            Self::Heartbeat => LatencyRecordKind::Heartbeat,
            Self::MainTask => LatencyRecordKind::MainTask,
            Self::AudioBlock => LatencyRecordKind::AudioBlock,
            Self::InputResponse => LatencyRecordKind::InputResponse,
            Self::ProgressRefresh => LatencyRecordKind::ProgressRefresh,
            Self::PhaseChange => LatencyRecordKind::PhaseChange,
            Self::CancelFourPoint => LatencyRecordKind::CancelFourPoint,
            Self::Defect => LatencyRecordKind::Defect,
        }
    }

    /// 采集器记录种类 → 环形缓冲采样种类（`T-FIX-2015988`：`emit_record` 的入口映射）。
    const fn from_record_kind(kind: LatencyRecordKind) -> Self {
        match kind {
            LatencyRecordKind::Frame => Self::FramePaint,
            LatencyRecordKind::Heartbeat => Self::Heartbeat,
            LatencyRecordKind::MainTask => Self::MainTask,
            LatencyRecordKind::AudioBlock => Self::AudioBlock,
            LatencyRecordKind::InputResponse => Self::InputResponse,
            LatencyRecordKind::ProgressRefresh => Self::ProgressRefresh,
            LatencyRecordKind::PhaseChange => Self::PhaseChange,
            LatencyRecordKind::CancelFourPoint => Self::CancelFourPoint,
            LatencyRecordKind::Defect => Self::Defect,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum DefectCode {
    None = 0,
    FrameBudgetExceeded = 1,
    HeartbeatBudgetExceeded = 2,
    SamplingOverheadExceeded = 3,
    LongTaskEvent = 4,
    LongTaskJank = 5,
    LongTaskDefect = 6,
    InputResponseOverP95Budget = 7,
    InputResponseOverP99Budget = 8,
    FirstFeedbackExceeded = 9,
    ProgressRefreshGapExceeded = 10,
    MissingFirstFeedback = 11,
    PhaseChangeDisplayExceeded = 12,
    CancelConfirmExceeded = 13,
    CancelWorkerStopExceeded = 14,
    CancelCleanupExceeded = 15,
    CancelIncompleteTimestamp = 16,
    ClockInversion = 17,
}

impl DefectCode {
    const fn to_kind(self) -> Option<LatencyDefectKind> {
        match self {
            Self::None => None,
            Self::FrameBudgetExceeded => Some(LatencyDefectKind::FrameBudgetExceeded),
            Self::HeartbeatBudgetExceeded => Some(LatencyDefectKind::HeartbeatBudgetExceeded),
            Self::SamplingOverheadExceeded => Some(LatencyDefectKind::SamplingOverheadExceeded),
            Self::LongTaskEvent => Some(LatencyDefectKind::LongTaskEvent),
            Self::LongTaskJank => Some(LatencyDefectKind::LongTaskJank),
            Self::LongTaskDefect => Some(LatencyDefectKind::LongTaskDefect),
            Self::InputResponseOverP95Budget => Some(LatencyDefectKind::InputResponseOverP95Budget),
            Self::InputResponseOverP99Budget => Some(LatencyDefectKind::InputResponseOverP99Budget),
            Self::FirstFeedbackExceeded => Some(LatencyDefectKind::FirstFeedbackExceeded),
            Self::ProgressRefreshGapExceeded => Some(LatencyDefectKind::ProgressRefreshGapExceeded),
            Self::MissingFirstFeedback => Some(LatencyDefectKind::MissingFirstFeedback),
            Self::PhaseChangeDisplayExceeded => Some(LatencyDefectKind::PhaseChangeDisplayExceeded),
            Self::CancelConfirmExceeded => Some(LatencyDefectKind::CancelConfirmExceeded),
            Self::CancelWorkerStopExceeded => Some(LatencyDefectKind::CancelWorkerStopExceeded),
            Self::CancelCleanupExceeded => Some(LatencyDefectKind::CancelCleanupExceeded),
            Self::CancelIncompleteTimestamp => Some(LatencyDefectKind::CancelIncompleteTimestamp),
            Self::ClockInversion => Some(LatencyDefectKind::ClockInversion),
        }
    }

    const fn from_kind(kind: Option<LatencyDefectKind>) -> Self {
        match kind {
            None => Self::None,
            Some(LatencyDefectKind::FrameBudgetExceeded) => Self::FrameBudgetExceeded,
            Some(LatencyDefectKind::HeartbeatBudgetExceeded) => Self::HeartbeatBudgetExceeded,
            Some(LatencyDefectKind::SamplingOverheadExceeded) => Self::SamplingOverheadExceeded,
            Some(LatencyDefectKind::LongTaskEvent) => Self::LongTaskEvent,
            Some(LatencyDefectKind::LongTaskJank) => Self::LongTaskJank,
            Some(LatencyDefectKind::LongTaskDefect) => Self::LongTaskDefect,
            Some(LatencyDefectKind::InputResponseOverP95Budget) => Self::InputResponseOverP95Budget,
            Some(LatencyDefectKind::InputResponseOverP99Budget) => Self::InputResponseOverP99Budget,
            Some(LatencyDefectKind::FirstFeedbackExceeded) => Self::FirstFeedbackExceeded,
            Some(LatencyDefectKind::ProgressRefreshGapExceeded) => Self::ProgressRefreshGapExceeded,
            Some(LatencyDefectKind::MissingFirstFeedback) => Self::MissingFirstFeedback,
            Some(LatencyDefectKind::PhaseChangeDisplayExceeded) => Self::PhaseChangeDisplayExceeded,
            Some(LatencyDefectKind::CancelConfirmExceeded) => Self::CancelConfirmExceeded,
            Some(LatencyDefectKind::CancelWorkerStopExceeded) => Self::CancelWorkerStopExceeded,
            Some(LatencyDefectKind::CancelCleanupExceeded) => Self::CancelCleanupExceeded,
            Some(LatencyDefectKind::CancelIncompleteTimestamp) => Self::CancelIncompleteTimestamp,
            Some(LatencyDefectKind::ClockInversion) => Self::ClockInversion,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
    operation: u8,
    kind: u8,
    timestamp_us: u64,
    duration_us: u64,
    budget_us: u64,
    over_budget: bool,
    defect: u8,
    /// 归因 operation 编号（`T-FIX-2019560`：heartbeat 样本同期最长子
    /// operation；0 表示无归因）。
    detail_op: u8,
    /// 归因 operation 的 self-time（微秒；无归因时 0）。
    detail_us: u64,
}

struct Slot {
    sequence: AtomicU64,
    operation: AtomicU8,
    kind: AtomicU8,
    timestamp_us: AtomicU64,
    duration_us: AtomicU64,
    budget_us: AtomicU64,
    over_budget: AtomicBool,
    defect: AtomicU8,
    detail_op: AtomicU8,
    detail_us: AtomicU64,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            sequence: AtomicU64::new(0),
            operation: AtomicU8::new(0),
            kind: AtomicU8::new(0),
            timestamp_us: AtomicU64::new(0),
            duration_us: AtomicU64::new(0),
            budget_us: AtomicU64::new(0),
            over_budget: AtomicBool::new(false),
            defect: AtomicU8::new(0),
            detail_op: AtomicU8::new(0),
            detail_us: AtomicU64::new(0),
        }
    }
}

/// 主线程写、后台线程读的单生产者单消费者环形缓冲。
struct SampleRing {
    slots: Box<[Slot]>,
    head: AtomicU64,
    tail: AtomicU64,
}

impl SampleRing {
    fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            slots: (0..capacity).map(|_| Slot::default()).collect(),
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
        }
    }

    fn push(&self, sample: Sample) {
        let capacity = self.slots.len() as u64;
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= capacity {
            self.head.fetch_max(
                tail.wrapping_add(1).saturating_sub(capacity),
                Ordering::AcqRel,
            );
        }
        let slot = &self.slots[(tail as usize) % self.slots.len()];
        slot.operation.store(sample.operation, Ordering::Relaxed);
        slot.kind.store(sample.kind, Ordering::Relaxed);
        slot.timestamp_us
            .store(sample.timestamp_us, Ordering::Relaxed);
        slot.duration_us
            .store(sample.duration_us, Ordering::Relaxed);
        slot.budget_us.store(sample.budget_us, Ordering::Relaxed);
        slot.over_budget
            .store(sample.over_budget, Ordering::Relaxed);
        slot.defect.store(sample.defect, Ordering::Relaxed);
        slot.detail_op.store(sample.detail_op, Ordering::Relaxed);
        slot.detail_us.store(sample.detail_us, Ordering::Relaxed);
        slot.sequence.store(tail.wrapping_add(1), Ordering::Release);
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
    }

    fn drain_into(&self, out: &mut Vec<Sample>) {
        let capacity = self.slots.len() as u64;
        let mut head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            self.head.store(tail, Ordering::Release);
            return;
        }
        if tail.wrapping_sub(head) > capacity {
            head = tail.wrapping_sub(capacity);
        }
        while head < tail {
            let slot = &self.slots[(head as usize) % self.slots.len()];
            let before = slot.sequence.load(Ordering::Acquire);
            if before == head.wrapping_add(1) {
                let sample = Sample {
                    operation: slot.operation.load(Ordering::Relaxed),
                    kind: slot.kind.load(Ordering::Relaxed),
                    timestamp_us: slot.timestamp_us.load(Ordering::Relaxed),
                    duration_us: slot.duration_us.load(Ordering::Relaxed),
                    budget_us: slot.budget_us.load(Ordering::Relaxed),
                    over_budget: slot.over_budget.load(Ordering::Relaxed),
                    defect: slot.defect.load(Ordering::Relaxed),
                    detail_op: slot.detail_op.load(Ordering::Relaxed),
                    detail_us: slot.detail_us.load(Ordering::Relaxed),
                };
                let after = slot.sequence.load(Ordering::Acquire);
                if before == after && after == head.wrapping_add(1) {
                    out.push(sample);
                }
            }
            head = head.wrapping_add(1);
        }
        self.head.store(tail, Ordering::Release);
    }
}

static OPERATION_HASHES: [AtomicU64; MAX_OPERATIONS] =
    [const { AtomicU64::new(0) }; MAX_OPERATIONS];
static OPERATION_NAMES: OnceLock<Mutex<[Option<&'static str>; MAX_OPERATIONS]>> = OnceLock::new();

fn operation_table() -> &'static Mutex<[Option<&'static str>; MAX_OPERATIONS]> {
    OPERATION_NAMES.get_or_init(|| {
        let mut table: [Option<&'static str>; MAX_OPERATIONS] = [None; MAX_OPERATIONS];
        table[0] = Some("other");
        Mutex::new(table)
    })
}

fn lock_table() -> std::sync::MutexGuard<'static, [Option<&'static str>; MAX_OPERATIONS]> {
    operation_table()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn operation_hash(name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash | 1
}

/// 操作名入表：静态字面量与运行期 `String` 共用同一实现（表有界，首次入表时泄漏一份拷贝）。
fn intern_operation(name: &str) -> u8 {
    let hash = operation_hash(name);
    for (index, slot_hash) in OPERATION_HASHES.iter().enumerate().skip(1) {
        let current = slot_hash.load(Ordering::Relaxed);
        if current == hash {
            return u8::try_from(index).unwrap_or(0);
        }
        if current == 0
            && slot_hash
                .compare_exchange(0, hash, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            lock_table()[index] = Some(Box::leak(name.to_owned().into_boxed_str()));
            return u8::try_from(index).unwrap_or(0);
        }
    }
    0
}

fn operation_name(index: u8) -> &'static str {
    let index = usize::from(index);
    lock_table()
        .get(index)
        .copied()
        .flatten()
        .unwrap_or("other")
}

fn escape_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// UI 计时核心的全局句柄。
pub struct TimingCore {
    ring: Arc<SampleRing>,
    enabled: bool,
    frame_stride: AtomicU64,
    frame_sequence: AtomicU64,
    overhead_hits: AtomicU64,
    overhead_warned: AtomicBool,
    log_path: PathBuf,
    /// 本进程会话 id（`T-FIX-2015988`：`pid + 启动纳秒`，写进日志会话头）。
    session_id: String,
    /// 本进程启动墙钟（Unix 毫秒，`T-FIX-2015988`：写进日志会话头）。
    session_started_unix_ms: u64,
}

impl TimingCore {
    fn new() -> Self {
        let enabled = std::env::var("YEBAN_UI_TIMING")
            .map(|value| !matches!(value.as_str(), "0" | "off" | "false" | "no"))
            .unwrap_or(true);
        for name in [
            "frame.paint",
            "frame.present",
            "frame.interval_fallback",
            "heartbeat",
            "main_task",
            "audio.block",
            "timing.overhead",
        ] {
            let _ = intern_operation(name);
        }
        let started_nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        Self {
            ring: Arc::new(SampleRing::new(RING_CAPACITY)),
            enabled,
            frame_stride: AtomicU64::new(1),
            frame_sequence: AtomicU64::new(0),
            overhead_hits: AtomicU64::new(0),
            overhead_warned: AtomicBool::new(false),
            log_path: default_log_path(),
            session_id: format!("yeban-{}-{started_nanos:x}", std::process::id()),
            session_started_unix_ms: u64::try_from(started_nanos / 1_000_000).unwrap_or(0),
        }
    }

    /// 会话头行（JSONL）：会话 id、进程 id、进程启动墙钟、应用版本、日志格式版本。
    /// 落盘线程在打开日志文件后先写这一行；多进程追加写同一文件时仍能按会话切分。
    #[must_use]
    pub fn session_header_line(&self) -> String {
        format!(
            "{{\"schema\":\"yeban.ui.latency.session.v1\",\"session_id\":\"{}\",\"pid\":{},\"started_unix_ms\":{},\"app_version\":\"{}\",\"log_schema\":\"{}\"}}",
            escape_json(&self.session_id),
            std::process::id(),
            self.session_started_unix_ms,
            env!("CARGO_PKG_VERSION"),
            LATENCY_LOG_SCHEMA,
        )
    }

    /// 采样是否开启（`YEBAN_UI_TIMING=0/off/false/no` 关闭）。
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// 当前日志路径。
    #[must_use]
    pub fn log_path(&self) -> &std::path::Path {
        &self.log_path
    }

    /// 当前帧采样步长（1 表示逐帧）。
    #[must_use]
    pub fn frame_stride(&self) -> u64 {
        self.frame_stride.load(Ordering::Relaxed)
    }

    fn push_sample(
        &self,
        operation: &'static str,
        kind: SampleKind,
        duration_us: u64,
        timestamp_us: u64,
        budget_us: Option<u64>,
        defect: Option<LatencyDefectKind>,
    ) {
        self.push_sample_full(
            intern_operation(operation),
            kind,
            duration_us,
            timestamp_us,
            budget_us,
            defect.is_some(),
            defect,
            0,
            0,
        );
    }

    /// 已编号操作的采样入环（`push_sample` 与 `emit_record` 的公共落点）。
    /// `over_budget` 单独传参：采集器记录的超预算标记不总带缺陷码（例如输入到响应只超 p95）。
    #[allow(clippy::too_many_arguments)]
    fn push_sample_full(
        &self,
        operation: u8,
        kind: SampleKind,
        duration_us: u64,
        timestamp_us: u64,
        budget_us: Option<u64>,
        over_budget: bool,
        defect: Option<LatencyDefectKind>,
        detail_op: u8,
        detail_us: u64,
    ) {
        if !self.enabled {
            return;
        }
        self.ring.push(Sample {
            operation,
            kind: kind as u8,
            timestamp_us,
            duration_us,
            budget_us: budget_us.unwrap_or(0),
            over_budget,
            defect: DefectCode::from_kind(defect) as u8,
            detail_op,
            detail_us,
        });
    }

    /// 把一条采集器记录推入环形缓冲（`TimingCoreSink` 适配器的唯一入口）。
    /// 记录的 `detail` 不进环形缓冲：输入到响应记录的到达时刻可由
    /// `timestamp_us - duration_us` 还原；其余 `detail` 只作人阅读。
    /// 只做原子写与一次短锁，不进实时音频线程、不落盘（落盘是后台线程的事）。
    pub fn emit_record(&self, record: &LatencyLogRecord) {
        let kind = SampleKind::from_record_kind(record.kind);
        self.push_sample_full(
            intern_operation(&record.operation),
            kind,
            record.duration_us,
            record.timestamp_us,
            record.budget_us,
            record.over_budget,
            record.defect,
            0,
            0,
        );
    }

    /// 渲染通知器不可用时记一条零耗时 `frame.probe_unavailable` 样本。
    /// 软件渲染器（`i-slint-renderer-software`）不实现 `set_rendering_notifier`，
    /// 无 GPU 的 Windows 会落到它上面：此前安装失败只往 stderr 打印一行，
    /// 日志里永远等不到任何 `frame` 样本却无从查证；此后失败本身也进日志。
    pub fn record_frame_probe_unavailable(&self) {
        if !self.enabled {
            return;
        }
        self.push_sample(
            "frame.probe_unavailable",
            SampleKind::MainTask,
            0,
            monotonic_us(),
            None,
            None,
        );
    }

    /// 记录一帧：绘制回调耗时 + 呈现时刻 + 距上一帧的间隔（第一帧无间隔）。
    pub fn record_frame(
        &self,
        paint_us: u64,
        timestamp_us: u64,
        interval_us: Option<u64>,
        frame_index: u64,
    ) {
        if !self.enabled || !self.frame_selected() {
            return;
        }
        let paint_defect =
            (paint_us > FRAME_BUDGET_US).then_some(LatencyDefectKind::FrameBudgetExceeded);
        if paint_defect.is_some() {
            eprintln!(
                "[ui-timing] frame paint {paint_us}us > {FRAME_BUDGET_US}us (frame={frame_index})"
            );
        }
        self.push_sample(
            "frame.paint",
            SampleKind::FramePaint,
            paint_us,
            timestamp_us,
            Some(FRAME_BUDGET_US),
            paint_defect,
        );
        let interval_defect = interval_us
            .filter(|value| *value > FRAME_BUDGET_US)
            .map(|_| LatencyDefectKind::FrameBudgetExceeded);
        self.push_sample(
            "frame.present",
            SampleKind::FramePresent,
            interval_us.unwrap_or(0),
            timestamp_us,
            Some(FRAME_BUDGET_US),
            interval_defect,
        );
    }

    /// 降级帧间隔样本（`T-FIX-2019560`）：帧探针不可用时由事件循环
    /// 定时器相邻两拍的间隔充当帧节奏证据。tick 周期等于帧预算，正常
    /// 抖动必然略超 16 ms，故缺陷阈值取两帧（错过一整拍才算掉帧），
    /// `budget_us` 如实写两帧；kind 与真探针可区分，不伪造 paint。
    pub fn record_frame_interval_fallback(&self, interval_us: u64, timestamp_us: u64) {
        if !self.enabled || !self.frame_selected() {
            return;
        }
        let budget_us = FRAME_BUDGET_US * 2;
        let defect = (interval_us > budget_us).then_some(LatencyDefectKind::FrameBudgetExceeded);
        if defect.is_some() {
            eprintln!(
                "[ui-timing] frame interval fallback {interval_us}us > {budget_us}us (degraded probe)"
            );
        }
        self.push_sample(
            "frame.interval_fallback",
            SampleKind::FrameIntervalFallback,
            interval_us,
            timestamp_us,
            Some(budget_us),
            defect,
        );
    }

    fn frame_selected(&self) -> bool {
        let stride = self.frame_stride.load(Ordering::Relaxed).max(1);
        if stride == 1 {
            return true;
        }
        let sequence = self.frame_sequence.fetch_add(1, Ordering::Relaxed);
        sequence.is_multiple_of(stride)
    }

    /// 心跳闭包的完整一跳（含早退路径，由 RAII 保证一定记录）。
    pub fn record_heartbeat(&self, duration_us: u64) {
        self.record_heartbeat_attributed(duration_us, None, 0);
    }

    /// 带 operation 归因的心跳样本（`T-FIX-2019560`）：`longest` 是本跳内
    /// self-time 最长的子 operation 及其 self-time；>200 ms 时日志 detail
    /// 与 stderr 都能直接定位同期长任务，不再只有总时长。`duration_us` 是
    /// 已扣除用户等待段的有效耗时（`T-FIX-2019602`），`wait_us` 是被扣除
    /// 的等待量，只进 detail 可见、不参与分级。
    pub fn record_heartbeat_attributed(
        &self,
        duration_us: u64,
        longest: Option<(&'static str, u64)>,
        wait_us: u64,
    ) {
        if !self.enabled {
            return;
        }
        let level = classify_long_task(duration_us);
        let defect = match level {
            LongTaskLevel::Defect => Some(LatencyDefectKind::LongTaskDefect),
            LongTaskLevel::Jank => Some(LatencyDefectKind::LongTaskJank),
            LongTaskLevel::Event => Some(LatencyDefectKind::LongTaskEvent),
            LongTaskLevel::None if duration_us > HEARTBEAT_BUDGET_US => {
                Some(LatencyDefectKind::HeartbeatBudgetExceeded)
            }
            LongTaskLevel::None => None,
        };
        if level != LongTaskLevel::None {
            match longest {
                Some((operation, self_us)) => eprintln!(
                    "[ui-timing] heartbeat {duration_us}us ({}) longest_op={operation} longest_op_self_us={self_us}",
                    level.as_str()
                ),
                None => {
                    eprintln!("[ui-timing] heartbeat {duration_us}us ({})", level.as_str());
                }
            }
        }
        let (detail_op, detail_us) = match longest {
            Some((operation, self_us)) => (intern_operation(operation), self_us),
            None if wait_us > 0 => (intern_operation(USER_WAIT_DETAIL), wait_us),
            None => (0, 0),
        };
        self.push_sample_full(
            intern_operation("heartbeat"),
            SampleKind::Heartbeat,
            duration_us,
            monotonic_us(),
            Some(HEARTBEAT_BUDGET_US),
            defect.is_some(),
            defect,
            detail_op,
            detail_us,
        );
    }

    /// 主线程任务耗时；超过 8 / 50 / 200 ms 时按级别写缺陷并打印告警。
    /// `duration_us` 是已扣除用户等待段的有效耗时（`T-FIX-2019602`：
    /// 原生对话框里等用户操作的墙钟不是主线程阻塞，不得记成长任务）；
    /// `wait_us` 是被扣除的等待量，只进 detail 可见、不参与分级。
    pub fn record_main_task(&self, operation: &'static str, duration_us: u64, wait_us: u64) {
        if !self.enabled {
            return;
        }
        let level = classify_long_task(duration_us);
        let defect = match level {
            LongTaskLevel::None => None,
            LongTaskLevel::Event => Some(LatencyDefectKind::LongTaskEvent),
            LongTaskLevel::Jank => Some(LatencyDefectKind::LongTaskJank),
            LongTaskLevel::Defect => Some(LatencyDefectKind::LongTaskDefect),
        };
        if defect.is_some() {
            eprintln!(
                "[ui-timing] long task {operation} {duration_us}us ({})",
                level.as_str()
            );
        }
        let (detail_op, detail_us) = if wait_us > 0 {
            (intern_operation(USER_WAIT_DETAIL), wait_us)
        } else {
            (0, 0)
        };
        self.push_sample_full(
            intern_operation(operation),
            SampleKind::MainTask,
            duration_us,
            monotonic_us(),
            Some(LONG_TASK_EVENT_US),
            defect.is_some(),
            defect,
            detail_op,
            detail_us,
        );
    }

    /// 采样自身开销；连续超预算 3 次后把帧步长升到 4，并只告警一次。
    pub fn note_sampling_overhead(&self, overhead_us: u64) {
        if !self.enabled || overhead_us <= SAMPLING_OVERHEAD_BUDGET_US {
            return;
        }
        let hits = self.overhead_hits.fetch_add(1, Ordering::Relaxed) + 1;
        if hits >= 3 && !self.overhead_warned.swap(true, Ordering::AcqRel) {
            self.frame_stride.store(4, Ordering::Release);
            eprintln!(
                "[ui-timing] sampling overhead {overhead_us}us > {SAMPLING_OVERHEAD_BUDGET_US}us; frame stride -> 4"
            );
            self.push_sample(
                "timing.overhead",
                SampleKind::MainTask,
                overhead_us,
                monotonic_us(),
                Some(SAMPLING_OVERHEAD_BUDGET_US),
                Some(LatencyDefectKind::SamplingOverheadExceeded),
            );
        }
    }
}

static GLOBAL_CORE: OnceLock<TimingCore> = OnceLock::new();

/// 进程级 UI 计时核心（首次调用时创建，采样默认开启）。
#[must_use]
pub fn global() -> &'static TimingCore {
    GLOBAL_CORE.get_or_init(TimingCore::new)
}

fn default_log_path() -> PathBuf {
    if let Ok(path) = std::env::var("YEBAN_UI_LATENCY_LOG")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    #[allow(unused_mut)]
    let mut base = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    #[cfg(target_os = "windows")]
    if base.is_none() {
        base = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("APPDATA")
                    .ok()
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| {
                std::env::var("USERPROFILE")
                    .ok()
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join("AppData").join("Local"))
            });
    }
    #[cfg(target_os = "macos")]
    if base.is_none() {
        base = std::env::var("HOME")
            .ok()
            .filter(|value| !value.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
            });
    }
    let base = base
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".local").join("share"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("yeban").join("ui-latency.log")
}

static FLUSHER_STARTED: OnceLock<()> = OnceLock::new();
static FLUSHER_STOP: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// 后台落盘线程的守卫：主程序退出时 `Drop` 置停止位并 join，保证尾部样本落盘。
#[derive(Default)]
pub struct TimingGuard {
    stop: Option<Arc<AtomicBool>>,
    join: Option<JoinHandle<()>>,
}

impl Drop for TimingGuard {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Release);
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// 启动进程级计时核心的后台落盘线程；重复调用是幂等的。
#[must_use]
pub fn install_global() -> TimingGuard {
    let core = global();
    if !core.enabled() {
        return TimingGuard::default();
    }
    if FLUSHER_STARTED.get().is_some() {
        return TimingGuard::default();
    }
    let stop = FLUSHER_STOP
        .get_or_init(|| Arc::new(AtomicBool::new(false)))
        .clone();
    let ring = Arc::clone(&core.ring);
    let path = core.log_path.clone();
    let session_header = core.session_header_line();
    // T-FIX-2015988：把输入延迟采集器的记录接进同一份 `ui-latency.log`。
    // 此前 `attach_timing_core_sink` 全仓零调用，`InputResponseGuard` 的采样
    // 只留在采集器内存里，随进程退出丢弃，日志里永远等不到 `input_response`。
    global_latency_collector()
        .lock()
        .unwrap_or_else(|poisoned| {
            eprintln!("yeban: ui-latency collector lock poisoned; recovering to attach sink");
            poisoned.into_inner()
        })
        .attach_timing_core_sink(Box::new(TimingCoreSinkAdapter));
    let thread_stop = Arc::clone(&stop);
    let join = std::thread::Builder::new()
        .name("yeban-ui-timing".to_owned())
        .spawn(move || flusher_loop(&ring, &path, &thread_stop, session_header))
        .ok();
    let _ = FLUSHER_STARTED.set(());
    TimingGuard {
        stop: Some(stop),
        join,
    }
}

/// [`TimingCoreSink`] 的进程内适配器：把采集器的记录推入计时核心的环形缓冲，
/// 随后台落盘线程写入同一份 `ui-latency.log`；只做原子写与一次短锁，不进实时音频线程。
struct TimingCoreSinkAdapter;

impl TimingCoreSink for TimingCoreSinkAdapter {
    fn emit(&self, record: &LatencyLogRecord) {
        global().emit_record(record);
    }
}

/// 落盘 detail 单源构造（`T-FIX-2019560`）：kind、帧步长，heartbeat
/// 归因存在时追加 `longest_op`/`longest_op_self_us`；正常与 exit flush
/// 共用，exit 路径不再丢 kind 与归因。
fn sample_detail(
    sample: &Sample,
    kind: SampleKind,
    frame_stride: u64,
    suffix: Option<&str>,
) -> String {
    let mut detail = format!("kind={} frame_stride={frame_stride}", kind.as_str());
    if sample.detail_op != 0 {
        let detail_op = operation_name(sample.detail_op);
        if detail_op == USER_WAIT_DETAIL {
            detail.push_str(&format!(" user_wait_us={}", sample.detail_us));
        } else {
            detail.push_str(&format!(
                " longest_op={detail_op} longest_op_self_us={}",
                sample.detail_us
            ));
        }
    }
    if let Some(suffix) = suffix {
        detail.push(' ');
        detail.push_str(suffix);
    }
    detail
}

fn flusher_loop(
    ring: &SampleRing,
    path: &std::path::Path,
    stop: &AtomicBool,
    session_header: String,
) {
    // T-FIX-2019671：带大小轮转的落盘 writer；打开时若既存文件已超阈值
    // 先轮转再写会话头，存量巨型日志由此进入归档淘汰序列而非继续增长。
    // T-FIX-2015988：会话头（会话 id、进程 id、启动墙钟）在每个新活跃
    // 文件开头写一行，多进程追加写同一文件时仍能按会话切分。
    let mut log = RotatingLog::open(path, session_header, LOG_ROTATE_BYTES, LOG_MAX_ARCHIVES);
    if !log.is_open() {
        eprintln!(
            "[ui-timing] cannot open latency log {}; samples will only be aggregated in memory",
            path.display()
        );
    }
    let mut aggregated: BTreeMap<u8, Vec<u64>> = BTreeMap::new();
    let mut last_summary = Instant::now();
    let mut samples = Vec::with_capacity(256);
    loop {
        samples.clear();
        ring.drain_into(&mut samples);
        for sample in samples.drain(..) {
            let kind = some_or_continue!(SampleKind::from_code(sample.kind));
            let name = operation_name(sample.operation);
            let defect = DefectCode::from_u8(sample.defect).and_then(DefectCode::to_kind);
            let record = LatencyLogRecord {
                schema: LATENCY_LOG_SCHEMA,
                kind: kind.record_kind(),
                operation: name.to_owned(),
                timestamp_us: sample.timestamp_us,
                duration_us: sample.duration_us,
                budget_us: (sample.budget_us != 0).then_some(sample.budget_us),
                over_budget: sample.over_budget,
                defect,
                detail: sample_detail(&sample, kind, global().frame_stride(), None),
            };
            log.write_line(&record.to_jsonl());
            let bucket = aggregated.entry(sample.operation).or_default();
            bucket.push(sample.duration_us);
            if bucket.len() > AGGREGATE_WINDOW {
                let cut = bucket.len() - AGGREGATE_WINDOW;
                bucket.drain(..cut);
            }
        }
        if last_summary.elapsed() >= SUMMARY_INTERVAL {
            last_summary = Instant::now();
            // 多进程同写一文件时本进程计数看不到他人增长，每秒摘要时
            // 以文件实际大小校准，轮转判定不被低估。
            log.refresh_size();
            write_summaries(&mut log, &aggregated);
        }
        if stop.load(Ordering::Acquire) {
            samples.clear();
            ring.drain_into(&mut samples);
            for sample in samples.drain(..) {
                let kind = some_or_continue!(SampleKind::from_code(sample.kind));
                let name = operation_name(sample.operation);
                let defect = DefectCode::from_u8(sample.defect).and_then(DefectCode::to_kind);
                let record = LatencyLogRecord {
                    schema: LATENCY_LOG_SCHEMA,
                    kind: kind.record_kind(),
                    operation: name.to_owned(),
                    timestamp_us: sample.timestamp_us,
                    duration_us: sample.duration_us,
                    budget_us: (sample.budget_us != 0).then_some(sample.budget_us),
                    over_budget: sample.over_budget,
                    defect,
                    detail: sample_detail(
                        &sample,
                        kind,
                        global().frame_stride(),
                        Some("flush_on_exit"),
                    ),
                };
                log.write_line(&record.to_jsonl());
            }
            write_summaries(&mut log, &aggregated);
            log.flush();
            return;
        }
        std::thread::sleep(FLUSH_INTERVAL);
    }
}

// --- log rotation (T-FIX-2019671) ---
/// 带大小轮转与总上限的 JSONL 落盘 writer（`T-FIX-2019671`）。
///
/// 活跃文件达到 `rotate_bytes` 后轮转：归档 `.1`..`.{max_archives}` 依次
/// 后移、最旧的删除、活跃文件改名为 `.1`、新活跃文件以会话头开头，故
/// 文件数与总字节恒有界（约 `(max_archives + 1) × rotate_bytes`，另加
/// 单行溢出）。打开时既存文件已超阈值同样先轮转，存量巨型日志进入
/// 归档淘汰序列。轮转或写入失败响亮告警（每类失败告警一次、成功后
/// 复位）并继续追加当前文件，样本不因轮转失败被丢弃。
struct RotatingLog {
    path: PathBuf,
    file: Option<std::fs::File>,
    /// 活跃文件当前字节数（含打开前既存内容与他人进程的增长校准）。
    size: u64,
    rotate_bytes: u64,
    max_archives: u32,
    session_header: String,
    rotate_warned: bool,
    write_warned: bool,
}

impl RotatingLog {
    fn open(
        path: &std::path::Path,
        session_header: String,
        rotate_bytes: u64,
        max_archives: u32,
    ) -> Self {
        let mut log = Self {
            path: path.to_path_buf(),
            file: None,
            size: std::fs::metadata(path).map_or(0, |meta| meta.len()),
            rotate_bytes: rotate_bytes.max(1),
            max_archives,
            session_header,
            rotate_warned: false,
            write_warned: false,
        };
        if log.size >= log.rotate_bytes
            && let Err(error) = log.rotate_files()
        {
            eprintln!(
                "[ui-timing] cannot rotate oversized latency log {}: {error}; appending to it",
                log.path.display()
            );
            log.rotate_warned = true;
        }
        log.file = log.open_active();
        if log.file.is_some() {
            let header = log.session_header.clone();
            log.write_line(&header);
            log.flush();
        }
        log
    }

    fn is_open(&self) -> bool {
        self.file.is_some()
    }

    fn open_active(&mut self) -> Option<std::fs::File> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!(
                "[ui-timing] cannot create log directory {}: {error}",
                parent.display()
            );
            return None;
        }
        match OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            Ok(file) => {
                self.size = file.metadata().map_or(self.size, |meta| meta.len());
                Some(file)
            }
            Err(error) => {
                eprintln!(
                    "[ui-timing] cannot open latency log {}: {error}",
                    self.path.display()
                );
                None
            }
        }
    }

    /// 以文件实际大小校准计数（多进程同写时他人增长也计入轮转判定）。
    fn refresh_size(&mut self) {
        if let Ok(meta) = std::fs::metadata(&self.path) {
            self.size = self.size.max(meta.len());
        }
    }

    fn archive_path(&self, index: u32) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    /// 归档后移并把活跃文件改名为 `.1`；缺失的归档跳过，其余错误上抛。
    fn rotate_files(&mut self) -> std::io::Result<()> {
        if self.max_archives == 0 {
            std::fs::remove_file(&self.path)?;
            self.size = 0;
            return Ok(());
        }
        match std::fs::remove_file(self.archive_path(self.max_archives)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        for index in (1..self.max_archives).rev() {
            match std::fs::rename(self.archive_path(index), self.archive_path(index + 1)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        std::fs::rename(&self.path, self.archive_path(1))?;
        self.size = 0;
        Ok(())
    }

    /// 关闭活跃文件、轮转、重开并写会话头。失败时重开原文件继续追加，
    /// 错误上抛给调用方告警；样本不丢。
    fn try_rotate(&mut self) -> std::io::Result<()> {
        self.flush();
        self.file = None;
        let result = self.rotate_files();
        self.file = self.open_active();
        if result.is_ok() && self.file.is_some() {
            let header = self.session_header.clone();
            self.write_line(&header);
        }
        result
    }

    fn write_line(&mut self, line: &str) {
        if self.file.is_none() {
            return;
        }
        if self.size >= self.rotate_bytes {
            match self.try_rotate() {
                Ok(()) => self.rotate_warned = false,
                Err(error) => {
                    if !self.rotate_warned {
                        eprintln!(
                            "[ui-timing] cannot rotate latency log {}: {error}; \
                             continuing to append, samples are not dropped",
                            self.path.display()
                        );
                        self.rotate_warned = true;
                    }
                    // 轮转持续失败时不要每行重试 rename 风暴：计数清零，
                    // 待计数再达阈值或每秒 refresh_size 校准后重试，
                    // 期间照常追加。
                    self.size = 0;
                }
            }
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        match writeln!(file, "{line}") {
            Ok(()) => {
                self.size += line.len() as u64 + 1;
                self.write_warned = false;
            }
            Err(error) => {
                if !self.write_warned {
                    eprintln!(
                        "[ui-timing] cannot write latency log {}: {error}",
                        self.path.display()
                    );
                    self.write_warned = true;
                }
            }
        }
    }

    fn flush(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
    }
}
// --- end log rotation (T-FIX-2019671) ---

fn write_summaries(log: &mut RotatingLog, aggregated: &BTreeMap<u8, Vec<u64>>) {
    for (operation, samples) in aggregated {
        if samples.is_empty() {
            continue;
        }
        let stats = LatencyStats::from_samples(samples);
        let line = format!(
            "{{\"schema\":\"yeban.ui.latency.summary.v1\",\"operation\":\"{}\",\"count\":{},\"p50_us\":{},\"p95_us\":{},\"p99_us\":{},\"max_us\":{},\"over_8ms\":{},\"over_50ms\":{},\"over_200ms\":{}}}",
            escape_json(operation_name(*operation)),
            stats.count,
            stats.p50_us,
            stats.p95_us,
            stats.p99_us,
            stats.max_us,
            stats.over_event,
            stats.over_jank,
            stats.over_defect,
        );
        log.write_line(&line);
    }
}

impl DefectCode {
    const fn from_u8(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::None),
            1 => Some(Self::FrameBudgetExceeded),
            2 => Some(Self::HeartbeatBudgetExceeded),
            3 => Some(Self::SamplingOverheadExceeded),
            4 => Some(Self::LongTaskEvent),
            5 => Some(Self::LongTaskJank),
            6 => Some(Self::LongTaskDefect),
            7 => Some(Self::InputResponseOverP95Budget),
            8 => Some(Self::InputResponseOverP99Budget),
            9 => Some(Self::FirstFeedbackExceeded),
            10 => Some(Self::ProgressRefreshGapExceeded),
            11 => Some(Self::MissingFirstFeedback),
            12 => Some(Self::PhaseChangeDisplayExceeded),
            13 => Some(Self::CancelConfirmExceeded),
            14 => Some(Self::CancelWorkerStopExceeded),
            15 => Some(Self::CancelCleanupExceeded),
            16 => Some(Self::CancelIncompleteTimestamp),
            17 => Some(Self::ClockInversion),
            _ => None,
        }
    }
}

/// scope 栈一帧（`T-FIX-2019560`）：子 scope 累计耗时用于算 self-time；
/// `wait_us` 是本帧存续期间被 [`exclude_user_wait`] 扣除的用户等待段
/// （`T-FIX-2019602`），结算时从墙钟里减掉再分级。
struct ScopeFrame {
    operation: &'static str,
    child_us: u64,
    wait_us: u64,
}

/// 线程本地 scope 栈与当前 heartbeat 的最长子 operation 归因。
/// 只在主线程的 scope 入口/出口触碰，无锁、无跨线程共享。
#[derive(Default)]
struct ScopeStack {
    frames: Vec<ScopeFrame>,
    longest_op: Option<&'static str>,
    longest_self_us: u64,
}

thread_local! {
    static SCOPE_STACK: RefCell<ScopeStack> = RefCell::new(ScopeStack::default());
}

/// scope 入栈；heartbeat 入栈时清零上一跳的归因。
fn scope_push(operation: &'static str) {
    SCOPE_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        if operation == "heartbeat" {
            stack.longest_op = None;
            stack.longest_self_us = 0;
        }
        stack.frames.push(ScopeFrame {
            operation,
            child_us: 0,
            wait_us: 0,
        });
    });
}

/// scope 出栈并结算归因：有效耗时 = 墙钟 − 用户等待段（`T-FIX-2019602`），
/// self-time = 有效耗时 − 子 scope 有效耗时，父 scope 不掩盖叶子。
/// 返回 `(有效耗时, 被扣除的等待量, heartbeat 最长子 operation 归因)`；
/// 非 heartbeat 出栈时归因恒为 `None`。
fn scope_pop(operation: &'static str, duration_us: u64) -> (u64, u64, Option<(&'static str, u64)>) {
    SCOPE_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        let Some(position) = stack
            .frames
            .iter()
            .rposition(|frame| frame.operation == operation)
        else {
            return (duration_us, 0, None);
        };
        let frame = stack.frames.remove(position);
        let effective_us = duration_us.saturating_sub(frame.wait_us);
        let self_us = effective_us.saturating_sub(frame.child_us);
        if let Some(parent) = stack.frames.last_mut() {
            parent.child_us = parent.child_us.saturating_add(effective_us);
        }
        if operation == "heartbeat" {
            let longest = stack.longest_op.map(|op| (op, stack.longest_self_us));
            stack.longest_op = None;
            stack.longest_self_us = 0;
            return (effective_us, frame.wait_us, longest);
        }
        if stack
            .frames
            .iter()
            .any(|frame| frame.operation == "heartbeat")
            && self_us > stack.longest_self_us
        {
            stack.longest_op = Some(operation);
            stack.longest_self_us = self_us;
        }
        (effective_us, frame.wait_us, None)
    })
}

/// 在用户等待段内执行 `f`（`T-FIX-2019602`）：原生文件对话框 / 覆盖确认
/// 这类**等用户操作**的墙钟不是主线程阻塞——此前「新建工程」在系统另存
/// 对话框里停数分钟，整段被记成 `action.new_project` 长任务 defect，
/// 污染卡顿统计。此处把这段从当前所有活跃 [`TimingScope`] 帧里扣除
/// （嵌套的 `input.key_action` 与 `action.*` 各扣一份），结算时只按
/// 有效耗时以 8/50/200 ms 分级；被扣除量仍进样本 detail 可见。
/// 无活跃 scope 时只是直通执行。唯一定义：原生对话框边界
/// （`file_picker::NativeFilePicker`）统一走这里，调用点不得各写一份。
pub fn exclude_user_wait<T>(f: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = f();
    note_user_wait(duration_us(started));
    value
}

/// 把一段用户等待量记到当前所有活跃 scope 帧上（[`exclude_user_wait`]
/// 的结算半边，单列出来供判据以确定量模拟分钟级等待，不真睡）。
fn note_user_wait(wait_us: u64) {
    if wait_us == 0 {
        return;
    }
    SCOPE_STACK.with(|stack| {
        for frame in &mut stack.borrow_mut().frames {
            frame.wait_us = frame.wait_us.saturating_add(wait_us);
        }
    });
}

/// 主线程任务入口的 RAII 计时器。`Drop` 记录一次 [`TimingCore::record_main_task`]
/// （heartbeat scope 记录带归因的心跳样本）。
pub struct TimingScope {
    operation: &'static str,
    started: Instant,
    finished: bool,
}

impl TimingScope {
    /// 对任意主线程 operation 开始计时。
    #[must_use]
    pub fn new(operation: &'static str) -> Self {
        scope_push(operation);
        Self {
            operation,
            started: Instant::now(),
            finished: false,
        }
    }

    /// 16 ms 心跳一跳；预算 4 ms，超过 8/50/200 ms 仍按长任务分级。
    #[must_use]
    pub fn heartbeat() -> Self {
        Self::new("heartbeat")
    }

    /// 结束计时并立即落一条样本；重复调用只记一次。
    pub fn finish(mut self) -> u64 {
        self.finished = true;
        self.record()
    }

    fn record(&self) -> u64 {
        let wall_us = duration_us(self.started);
        let (effective_us, wait_us, longest) = scope_pop(self.operation, wall_us);
        if self.operation == "heartbeat" {
            global().record_heartbeat_attributed(effective_us, longest, wait_us);
        } else {
            global().record_main_task(self.operation, effective_us, wait_us);
        }
        effective_us
    }
}

impl Drop for TimingScope {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.record();
    }
}

fn duration_us(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// 在作用域内测一次主线程操作，返回结果与耗时（微秒）。
pub fn measure<T>(operation: &'static str, f: impl FnOnce() -> T) -> (T, u64) {
    let scope = TimingScope::new(operation);
    let value = f();
    let elapsed = scope.finish();
    (value, elapsed)
}

/// 音频回调可用的只读原子探针：零分配、零阻塞、零锁。
#[derive(Default)]
pub struct AudioTimingProbe {
    blocks: AtomicU64,
    last_block_us: AtomicU64,
    max_gap_us: AtomicU64,
}

impl AudioTimingProbe {
    /// 音频回调入口调用一次；只做原子读改写。
    pub fn record_block(&self) {
        let now = mono_us();
        let previous = self.last_block_us.swap(now, Ordering::Relaxed);
        if previous != 0 {
            let gap = now.saturating_sub(previous);
            let mut current = self.max_gap_us.load(Ordering::Relaxed);
            while gap > current {
                match self.max_gap_us.compare_exchange_weak(
                    current,
                    gap,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => current = actual,
                }
            }
        }
        self.blocks.fetch_add(1, Ordering::Relaxed);
    }

    /// 后台线程读取 `(块数, 最近块时刻, 最大块间隔)`；不阻塞音频回调。
    #[must_use]
    pub fn snapshot(&self) -> (u64, u64, u64) {
        (
            self.blocks.load(Ordering::Relaxed),
            self.last_block_us.load(Ordering::Relaxed),
            self.max_gap_us.load(Ordering::Relaxed),
        )
    }
}

static AUDIO_PROBE: AudioTimingProbe = AudioTimingProbe {
    blocks: AtomicU64::new(0),
    last_block_us: AtomicU64::new(0),
    max_gap_us: AtomicU64::new(0),
};

/// 进程级音频探针。
#[must_use]
pub fn audio_probe() -> &'static AudioTimingProbe {
    &AUDIO_PROBE
}

fn mono_us() -> u64 {
    monotonic_us()
}

/// 帧探针：只持有一个 `Instant` 与上一帧时刻，不分配。
#[derive(Default)]
struct FrameProbe {
    paint_started: Option<Instant>,
    last_present: Option<Instant>,
    frame_index: u64,
    on_first_frame: Option<Box<dyn FnOnce()>>,
}

impl FrameProbe {
    fn observe(&mut self, state: slint::RenderingState) {
        match state {
            slint::RenderingState::BeforeRendering => {
                self.paint_started = Some(Instant::now());
            }
            slint::RenderingState::AfterRendering => {
                let started = some_or_return!(self.paint_started.take());
                self.frame_index = self.frame_index.wrapping_add(1);
                let paint_us = duration_us(started);
                let now = Instant::now();
                let interval_us = self.last_present.map(duration_us);
                let timestamp_us = mono_us();
                let core = global();
                let overhead_start = Instant::now();
                core.record_frame(paint_us, timestamp_us, interval_us, self.frame_index);
                let overhead_us = duration_us(overhead_start);
                core.note_sampling_overhead(overhead_us);
                if self.frame_index == 1
                    && let Some(callback) = self.on_first_frame.take()
                {
                    callback();
                }
                self.last_present = Some(now);
            }
            _ => {}
        }
    }
}

/// 在窗口上装 Slint 渲染通知器，采集绘制回调耗时与呈现时刻。
/// 软件渲染器不支持通知器（`set_rendering_notifier` 返回 `Unsupported`）：
/// 此时返回 `Err`，调用方须另记一条 `frame.probe_unavailable` 样本（见
/// [`TimingCore::record_frame_probe_unavailable`]），不要静默接受零 `frame` 样本。
pub fn install_frame_probe(
    window: &slint::Window,
    on_first_frame: Box<dyn FnOnce()>,
) -> Result<(), String> {
    let probe = Rc::new(RefCell::new(FrameProbe {
        on_first_frame: Some(on_first_frame),
        ..FrameProbe::default()
    }));
    window
        .set_rendering_notifier(move |state, _graphics_api| {
            if let Ok(mut probe) = probe.try_borrow_mut() {
                probe.observe(state);
            }
        })
        .map_err(|error| error.to_string())
}

/// 降级帧间隔采样器守卫（`T-FIX-2019560`）：持有 Slint Timer，drop 即停。
/// 调用方须在事件循环存活期间持有它（main.rs 在 run_gui 作用域持有）。
pub struct FrameIntervalFallback {
    _timer: slint::Timer,
}

/// 帧探针不可用（软件渲染/Xvfb）时的降级采样：16 ms 事件循环定时器
/// 记录相邻两拍间隔进 `ui-latency.log`（kind=`frame_interval_fallback`）。
/// 主线程被长任务堵住时 tick 间隔同步拉长，掉帧从此可测；首拍无间隔
/// 不记样本。探针失败 marker 由调用方照旧记录，不得静默。
#[must_use]
pub fn install_frame_interval_fallback() -> FrameIntervalFallback {
    let timer = slint::Timer::default();
    let last_tick: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_micros(FRAME_BUDGET_US),
        move || {
            let now = Instant::now();
            let previous = last_tick.borrow_mut().replace(now);
            if let Some(previous) = previous {
                let interval_us =
                    u64::try_from(now.duration_since(previous).as_micros()).unwrap_or(u64::MAX);
                global().record_frame_interval_fallback(interval_us, mono_us());
            }
        },
    );
    FrameIntervalFallback { _timer: timer }
}

#[cfg(test)]
mod ui_timing_tests {
    use super::*;
    use crate::ui_latency::BUDGET_INPUT_P95_US;

    #[test]
    fn long_task_boundaries_match_8_50_200_ms() {
        assert_eq!(classify_long_task(7_999), LongTaskLevel::None);
        assert_eq!(classify_long_task(8_000), LongTaskLevel::Event);
        assert_eq!(classify_long_task(49_999), LongTaskLevel::Event);
        assert_eq!(classify_long_task(50_000), LongTaskLevel::Jank);
        assert_eq!(classify_long_task(199_999), LongTaskLevel::Jank);
        assert_eq!(classify_long_task(200_000), LongTaskLevel::Defect);
    }

    #[test]
    fn ring_push_drain_roundtrip_keeps_order() {
        let ring = SampleRing::new(8);
        for index in 0..3_u64 {
            ring.push(Sample {
                operation: 1,
                kind: SampleKind::Heartbeat as u8,
                timestamp_us: 10 + index,
                duration_us: 100 + index,
                budget_us: HEARTBEAT_BUDGET_US,
                over_budget: false,
                defect: 0,
                detail_op: 0,
                detail_us: 0,
            });
        }
        let mut out = Vec::new();
        ring.drain_into(&mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].duration_us, 100);
        assert_eq!(out[1].duration_us, 101);
        assert_eq!(out[2].duration_us, 102);
        out.clear();
        ring.drain_into(&mut out);
        assert!(out.is_empty(), "second drain must be empty");
    }

    #[test]
    fn emit_record_forwards_input_response_with_budget_flag() {
        // T-FIX-2015988 回归：只超 p95、不带缺陷码的输入响应记录，超预算标记不得在入环时丢掉。
        let core = TimingCore::new();
        let record = LatencyLogRecord {
            schema: LATENCY_LOG_SCHEMA,
            kind: LatencyRecordKind::InputResponse,
            operation: "transport-play".to_owned(),
            timestamp_us: 1_000_000,
            duration_us: 68_426,
            budget_us: Some(BUDGET_INPUT_P95_US),
            over_budget: true,
            defect: None,
            detail: "arrival=931574us rendered=1000000us".to_owned(),
        };
        core.emit_record(&record);
        let mut samples = Vec::new();
        core.ring.drain_into(&mut samples);
        assert_eq!(samples.len(), 1, "exactly one sample must be pushed");
        let sample = samples[0];
        assert_eq!(
            SampleKind::from_code(sample.kind),
            Some(SampleKind::InputResponse)
        );
        assert_eq!(sample.duration_us, 68_426);
        assert_eq!(sample.timestamp_us, 1_000_000);
        assert!(sample.over_budget, "over-budget flag must survive the ring");
        assert_eq!(operation_name(sample.operation), "transport-play");
    }

    #[test]
    fn emit_record_forwards_defect_kind() {
        let core = TimingCore::new();
        let record = LatencyLogRecord {
            schema: LATENCY_LOG_SCHEMA,
            kind: LatencyRecordKind::Defect,
            operation: "transport-play".to_owned(),
            timestamp_us: 2_000_000,
            duration_us: 120_000,
            budget_us: Some(BUDGET_INPUT_P95_US),
            over_budget: true,
            defect: Some(LatencyDefectKind::InputResponseOverP99Budget),
            detail: "input-to-response 120000us exceeded p99 budget".to_owned(),
        };
        core.emit_record(&record);
        let mut samples = Vec::new();
        core.ring.drain_into(&mut samples);
        assert_eq!(samples.len(), 1);
        assert_eq!(
            SampleKind::from_code(samples[0].kind),
            Some(SampleKind::Defect)
        );
        assert_eq!(
            DefectCode::from_u8(samples[0].defect).and_then(DefectCode::to_kind),
            Some(LatencyDefectKind::InputResponseOverP99Budget)
        );
    }

    #[test]
    fn session_header_line_carries_session_and_start() {
        let core = TimingCore::new();
        let line = core.session_header_line();
        assert!(
            line.contains("\"schema\":\"yeban.ui.latency.session.v1\""),
            "{line}"
        );
        assert!(line.contains(&core.session_id), "{line}");
        assert!(line.contains("\"pid\":"), "{line}");
        assert!(line.contains("\"started_unix_ms\":"), "{line}");
    }

    #[test]
    fn frame_probe_unavailable_leaves_a_marker_sample() {
        let core = TimingCore::new();
        core.record_frame_probe_unavailable();
        let mut samples = Vec::new();
        core.ring.drain_into(&mut samples);
        assert_eq!(samples.len(), 1);
        assert_eq!(
            operation_name(samples[0].operation),
            "frame.probe_unavailable"
        );
        assert_eq!(
            SampleKind::from_code(samples[0].kind),
            Some(SampleKind::MainTask)
        );
    }

    #[test]
    fn frame_interval_fallback_sample_is_distinct_kind() {
        // T-FIX-2019560：降级间隔样本 kind/operation 与真探针可区分；
        // 两帧内不算缺陷，超过两帧才记 FrameBudgetExceeded。
        let core = TimingCore::new();
        core.record_frame_interval_fallback(20_000, 1_000_000);
        core.record_frame_interval_fallback(40_000, 1_040_000);
        let mut samples = Vec::new();
        core.ring.drain_into(&mut samples);
        assert_eq!(samples.len(), 2);
        for sample in &samples {
            assert_eq!(
                SampleKind::from_code(sample.kind),
                Some(SampleKind::FrameIntervalFallback)
            );
            assert_eq!(operation_name(sample.operation), "frame.interval_fallback");
            assert_eq!(sample.budget_us, FRAME_BUDGET_US * 2);
        }
        assert_eq!(samples[0].defect, DefectCode::None as u8);
        assert_eq!(
            DefectCode::from_u8(samples[1].defect).and_then(DefectCode::to_kind),
            Some(LatencyDefectKind::FrameBudgetExceeded)
        );
    }

    #[test]
    fn scope_stack_attributes_longest_child_self_time() {
        // T-FIX-2019560：父 scope 总时长更长但 self-time 短，归因须落到
        // 叶子（view-refresh 240 ms），不是父（production-tick self 20 ms）。
        scope_push("heartbeat");
        scope_push("heartbeat-production-tick");
        scope_push("heartbeat-view-refresh");
        assert_eq!(
            scope_pop("heartbeat-view-refresh", 240_000),
            (240_000, 0, None)
        );
        assert_eq!(
            scope_pop("heartbeat-production-tick", 260_000),
            (260_000, 0, None)
        );
        assert_eq!(
            scope_pop("heartbeat", 270_000),
            (270_000, 0, Some(("heartbeat-view-refresh", 240_000)))
        );
    }

    #[test]
    fn user_wait_segment_is_not_a_long_task() {
        // T-FIX-2019602：dou-win-133 实机日志——「新建工程」在系统另存
        // 对话框等用户约 317 s，整段墙钟此前被记成 defect。模拟同一量级：
        // 嵌套的 input/action 两帧各扣同一等待段，有效耗时回到事件线下。
        scope_push("input.key_action");
        scope_push("action.new_project");
        note_user_wait(317_060_000);
        let (action_us, action_wait, _) = scope_pop("action.new_project", 317_066_537);
        assert_eq!(action_us, 6_537);
        assert_eq!(action_wait, 317_060_000);
        assert_eq!(classify_long_task(action_us), LongTaskLevel::None);
        let (input_us, input_wait, _) = scope_pop("input.key_action", 317_066_792);
        assert_eq!(input_us, 6_792);
        assert_eq!(input_wait, 317_060_000);
        assert_eq!(classify_long_task(input_us), LongTaskLevel::None);
    }

    #[test]
    fn real_block_still_grades_after_wait_deduction() {
        // T-FIX-2019602：扣等待不掩盖真实阻塞——等待段外仍有 250 ms
        // 主线程活时照样 defect，60 ms 照样 jank，10 ms 照样 event。
        for (block_us, level) in [
            (10_000, LongTaskLevel::Event),
            (60_000, LongTaskLevel::Jank),
            (250_000, LongTaskLevel::Defect),
        ] {
            scope_push("action.save_project_as");
            note_user_wait(5_000_000);
            let (effective_us, wait_us, _) =
                scope_pop("action.save_project_as", 5_000_000 + block_us);
            assert_eq!(effective_us, block_us);
            assert_eq!(wait_us, 5_000_000);
            assert_eq!(classify_long_task(effective_us), level);
        }
    }

    #[test]
    fn main_task_sample_carries_user_wait_detail() {
        // T-FIX-2019602：被扣除的等待量进样本 detail 可见，不是静默丢弃；
        // 有效耗时 6.5 ms 不带缺陷码。
        let core = TimingCore::new();
        core.record_main_task("action.new_project", 6_537, 317_060_000);
        let mut samples = Vec::new();
        core.ring.drain_into(&mut samples);
        assert_eq!(samples.len(), 1);
        let sample = samples[0];
        assert_eq!(sample.duration_us, 6_537);
        assert_eq!(sample.defect, DefectCode::None as u8);
        assert_eq!(operation_name(sample.detail_op), USER_WAIT_DETAIL);
        assert_eq!(sample.detail_us, 317_060_000);
        let detail = sample_detail(&sample, SampleKind::MainTask, 1, None);
        assert!(detail.contains("user_wait_us=317060000"), "{detail}");
    }

    #[test]
    fn heartbeat_sample_carries_longest_op_attribution() {
        // T-FIX-2019560：>200 ms heartbeat 样本带 longest_op 归因进环，
        // 落盘 detail 能直接定位同期长任务。
        let core = TimingCore::new();
        core.record_heartbeat_attributed(270_000, Some(("heartbeat-view-refresh", 240_000)), 0);
        let mut samples = Vec::new();
        core.ring.drain_into(&mut samples);
        assert_eq!(samples.len(), 1);
        let sample = samples[0];
        assert_eq!(
            SampleKind::from_code(sample.kind),
            Some(SampleKind::Heartbeat)
        );
        assert_eq!(operation_name(sample.detail_op), "heartbeat-view-refresh");
        assert_eq!(sample.detail_us, 240_000);
        assert_eq!(
            DefectCode::from_u8(sample.defect).and_then(DefectCode::to_kind),
            Some(LatencyDefectKind::LongTaskDefect)
        );
        let detail = sample_detail(&sample, SampleKind::Heartbeat, 1, None);
        assert!(
            detail.contains("longest_op=heartbeat-view-refresh"),
            "{detail}"
        );
        assert!(detail.contains("longest_op_self_us=240000"), "{detail}");
    }

    #[test]
    fn timing_scope_drop_records_main_task() {
        let operation = "test.scope.drop";
        {
            let _scope = TimingScope::new(operation);
        }
        let mut samples = Vec::new();
        global().ring.drain_into(&mut samples);
        assert!(
            samples
                .iter()
                .any(|sample| operation_name(sample.operation) == operation
                    && SampleKind::from_code(sample.kind) == Some(SampleKind::MainTask)),
            "dropping a TimingScope must record one main_task sample"
        );
    }
    fn rotation_test_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yeban-ui-timing-rotation-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create rotation test dir");
        dir
    }

    #[test]
    fn log_rotation_bounds_file_count_and_total_bytes() {
        // T-FIX-2019671：超限后文件数与总字节有界，活跃文件以会话头开头，
        // 最新样本仍在活跃文件。
        let dir = rotation_test_dir("cap");
        let path = dir.join("ui-latency.log");
        let header = "{\"schema\":\"yeban.ui.latency.session.v1\"}".to_owned();
        let mut log = RotatingLog::open(&path, header.clone(), 1_024, 2);
        assert!(log.is_open());
        let line = "x".repeat(100);
        for index in 0..200 {
            log.write_line(&format!("{line}-{index}"));
        }
        log.flush();
        drop(log);
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .expect("read rotation test dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["ui-latency.log", "ui-latency.log.1", "ui-latency.log.2"],
            "file count must stay bounded at active + max_archives"
        );
        let total: u64 = names
            .iter()
            .map(|name| std::fs::metadata(dir.join(name)).expect("metadata").len())
            .sum();
        assert!(
            total <= 3 * (1_024 + 128),
            "total bytes {total} must stay bounded near (archives + 1) x rotate_bytes"
        );
        let active = std::fs::read_to_string(&path).expect("read active log");
        assert!(
            active.starts_with(&header),
            "active file after rotation starts with the session header: {active}"
        );
        assert!(
            active.contains("-199"),
            "latest sample stays in the active file: {active}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_existing_log_rotates_on_open() {
        // T-FIX-2019671：存量超限文件打开时先轮转进 .1，不再继续增长。
        let dir = rotation_test_dir("oversized");
        let path = dir.join("ui-latency.log");
        std::fs::write(&path, "y".repeat(5_000)).expect("seed oversized log");
        let header = "{\"schema\":\"yeban.ui.latency.session.v1\"}".to_owned();
        let mut log = RotatingLog::open(&path, header.clone(), 1_024, 2);
        assert!(log.is_open());
        log.write_line("fresh-sample");
        log.flush();
        drop(log);
        let archive = std::fs::read_to_string(dir.join("ui-latency.log.1"))
            .expect("oversized file rotated to .1");
        assert_eq!(archive.len(), 5_000);
        let active = std::fs::read_to_string(&path).expect("read active log");
        assert!(active.starts_with(&header), "{active}");
        assert!(active.contains("fresh-sample"), "{active}");
        assert!(
            active.len() < 1_024,
            "active file restarts small: {}",
            active.len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_failure_keeps_appending_samples() {
        // T-FIX-2019671：轮转失败响亮告警（eprintln）且样本不丢——
        // .1 被非空目录占住时 rename 必失败，写入仍落活跃文件。
        let dir = rotation_test_dir("failure");
        let path = dir.join("ui-latency.log");
        let blocker = dir.join("ui-latency.log.1");
        std::fs::create_dir_all(&blocker).expect("create blocker dir");
        std::fs::write(blocker.join("occupant"), "x").expect("occupy blocker dir");
        let header = "{\"schema\":\"yeban.ui.latency.session.v1\"}".to_owned();
        let mut log = RotatingLog::open(&path, header, 256, 1);
        assert!(log.is_open());
        assert!(
            log.try_rotate().is_err(),
            "rotation onto a non-empty directory must fail loudly"
        );
        for index in 0..50 {
            log.write_line(&format!("sample-{index}-{}", "z".repeat(64)));
        }
        log.flush();
        drop(log);
        let active = std::fs::read_to_string(&path).expect("read active log");
        assert!(
            active.contains("sample-49-"),
            "samples keep appending after rotation failure: {active}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod heartbeat_budget_tests {
    use super::*;

    #[test]
    fn fresh_tick_allows_heavy_steps() {
        assert!(!heartbeat_heavy_step_over_budget(Instant::now()));
    }

    #[test]
    fn tick_just_under_budget_allows_heavy_steps() {
        let started = Instant::now() - Duration::from_millis(2);
        assert!(!heartbeat_heavy_step_over_budget(started));
    }

    #[test]
    fn tick_over_budget_defers_heavy_steps() {
        let started = Instant::now() - Duration::from_millis(10);
        assert!(heartbeat_heavy_step_over_budget(started));
    }
}
