//! T-FIX-2006631：UI 输入延迟与进展/取消四时刻测量设施（延迟治理第一期）。

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// 延迟日志结构化版本号（与 UI 计时核心对接的统一格式）。
pub const LATENCY_LOG_SCHEMA: &str = "yeban.ui.latency.v1";

/// 输入到响应 p95 预算：50 ms（微秒）。
pub const BUDGET_INPUT_P95_US: u64 = 50_000;
/// 输入到响应 p99 预算：100 ms（微秒）。
pub const BUDGET_INPUT_P99_US: u64 = 100_000;
/// 首次反馈延迟预算：50 ms（微秒）。
pub const BUDGET_FIRST_FEEDBACK_US: u64 = 50_000;
/// 进展刷新最大间隔预算：100 ms（微秒）；超限记缺陷。
pub const BUDGET_PROGRESS_MAX_GAP_US: u64 = 100_000;
/// 阶段变化显示延迟预算：50 ms（微秒）。
pub const BUDGET_PHASE_CHANGE_US: u64 = 50_000;
/// 取消确认延迟预算：50 ms（微秒）。
pub const BUDGET_CANCEL_CONFIRM_US: u64 = 50_000;
/// 取消后工作线程停止新工作预算：200 ms（微秒）。
pub const BUDGET_CANCEL_WORKER_STOP_US: u64 = 200_000;
/// 取消后收尾完成预算：1000 ms（微秒）；超限且未持续刷新正在取消态记缺陷。
pub const BUDGET_CANCEL_CLEANUP_US: u64 = 1_000_000;

static CLOCK_EPOCH: OnceLock<Instant> = OnceLock::new();
static GLOBAL_COLLECTOR: OnceLock<Mutex<UiLatencyCollector>> = OnceLock::new();

/// 最小单调时钟辅助（微秒）：UI 计时核心合入前作为统一采样时基。
#[must_use]
pub fn monotonic_us() -> u64 {
    let epoch = CLOCK_EPOCH.get_or_init(Instant::now);
    u64::try_from(epoch.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// 进程级全局延迟采集器（供宿主非侵入式钩子写入，不改变业务逻辑）。
#[must_use]
pub fn global_latency_collector() -> &'static Mutex<UiLatencyCollector> {
    GLOBAL_COLLECTOR.get_or_init(|| Mutex::new(UiLatencyCollector::new()))
}

/// 后续 UI 计时核心接入点：任何实现本 trait 的计时核心均可无侵入承接本模块日志记录。
pub trait TimingCoreSink: Send + Sync {
    /// 写入一条与计时核心同格式的延迟日志记录。
    fn emit(&self, record: &LatencyLogRecord);
}

/// 延迟日志事件种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LatencyRecordKind {
    /// 输入到达至视觉绘制完成的单次采样。
    InputResponse,
    /// 进展显示的一次带时间戳刷新。
    ProgressRefresh,
    /// 阶段变化的显示延迟记录。
    PhaseChange,
    /// 取消四时刻汇总记录。
    CancelFourPoint,
    /// 帧绘制 / 呈现间隔样本。
    Frame,
    /// 16 ms 主线程心跳样本。
    Heartbeat,
    /// 主线程长任务样本（含 8 / 50 / 200 ms 分级）。
    MainTask,
    /// 音频回调的只读原子计数样本。
    AudioBlock,
    /// 超预算或时钟异常触发的缺陷事件（绝不静默丢弃）。
    Defect,
}

impl LatencyRecordKind {
    /// 结构化日志中的固定短名。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InputResponse => "input_response",
            Self::ProgressRefresh => "progress_refresh",
            Self::PhaseChange => "phase_change",
            Self::CancelFourPoint => "cancel_four_point",
            Self::Frame => "frame",
            Self::Heartbeat => "heartbeat",
            Self::MainTask => "main_task",
            Self::AudioBlock => "audio_block",
            Self::Defect => "defect",
        }
    }
}

/// 超预算或非法时序产生的缺陷类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LatencyDefectKind {
    /// 单次输入到响应超过 p95 预算（50 ms）。
    InputResponseOverP95Budget,
    /// 单次输入到响应超过 p99 预算（100 ms）。
    InputResponseOverP99Budget,
    /// 首次反馈延迟超过 50 ms。
    FirstFeedbackExceeded,
    /// 进展刷新间隔超过 100 ms 无刷新。
    ProgressRefreshGapExceeded,
    /// 进展流程结束前从未产生任何反馈刷新。
    MissingFirstFeedback,
    /// 阶段变化未在 50 ms 内显示。
    PhaseChangeDisplayExceeded,
    /// 取消确认超过 50 ms。
    CancelConfirmExceeded,
    /// 取消后工作线程停止新工作超过 200 ms。
    CancelWorkerStopExceeded,
    /// 取消后收尾超过 1000 ms 且未保持正在取消态持续刷新。
    CancelCleanupExceeded,
    /// 取消四时刻不完整。
    CancelIncompleteTimestamp,
    /// 采样时间戳倒挂（后时刻早于前时刻）。
    ClockInversion,
    /// 一帧绘制或呈现间隔超过 16 ms。
    FrameBudgetExceeded,
    /// 16 ms 心跳自身超过 4 ms。
    HeartbeatBudgetExceeded,
    /// 计时采样自身开销连续超预算，已降采样率。
    SamplingOverheadExceeded,
    /// 主线程任务超过 8 ms。
    LongTaskEvent,
    /// 主线程任务超过 50 ms。
    LongTaskJank,
    /// 主线程任务超过 200 ms。
    LongTaskDefect,
}

impl LatencyDefectKind {
    /// 结构化日志中的稳定缺陷码。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InputResponseOverP95Budget => "input_response_over_p95_budget",
            Self::InputResponseOverP99Budget => "input_response_over_p99_budget",
            Self::FirstFeedbackExceeded => "first_feedback_exceeded",
            Self::ProgressRefreshGapExceeded => "progress_refresh_gap_exceeded",
            Self::MissingFirstFeedback => "missing_first_feedback",
            Self::PhaseChangeDisplayExceeded => "phase_change_display_exceeded",
            Self::CancelConfirmExceeded => "cancel_confirm_exceeded",
            Self::CancelWorkerStopExceeded => "cancel_worker_stop_exceeded",
            Self::CancelCleanupExceeded => "cancel_cleanup_exceeded",
            Self::CancelIncompleteTimestamp => "cancel_incomplete_timestamp",
            Self::ClockInversion => "clock_inversion",
            Self::FrameBudgetExceeded => "frame_budget_exceeded",
            Self::HeartbeatBudgetExceeded => "heartbeat_budget_exceeded",
            Self::SamplingOverheadExceeded => "sampling_overhead_exceeded",
            Self::LongTaskEvent => "long_task_event",
            Self::LongTaskJank => "long_task_jank",
            Self::LongTaskDefect => "long_task_defect",
        }
    }
}

/// 与 UI 计时核心共用的单条结构化延迟日志记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatencyLogRecord {
    /// 格式版本（固定 [`LATENCY_LOG_SCHEMA`]）。
    pub schema: &'static str,
    /// 记录种类。
    pub kind: LatencyRecordKind,
    /// 操作名（如 `transport-play`、`export-wav`、`export-stems`）。
    pub operation: String,
    /// 记录产生时刻（微秒，单调时钟）。
    pub timestamp_us: u64,
    /// 本次测得的时长或间隔（微秒）。
    pub duration_us: u64,
    /// 对应预算上限（微秒；无硬预算时为 `None`）。
    pub budget_us: Option<u64>,
    /// 是否超过预算或触发异常。
    pub over_budget: bool,
    /// 若为缺陷事件，携带精确缺陷码。
    pub defect: Option<LatencyDefectKind>,
    /// 人类可读上下文细节。
    pub detail: String,
}

impl LatencyLogRecord {
    /// 序列化为单行 JSONL（与 UI 计时核心延迟日志格式一致）。
    #[must_use]
    pub fn to_jsonl(&self) -> String {
        let budget = match self.budget_us {
            Some(v) => v.to_string(),
            None => "null".to_owned(),
        };
        let defect = match self.defect {
            Some(d) => format!("\"{}\"", d.as_str()),
            None => "null".to_owned(),
        };
        format!(
            "{{\"schema\":\"{}\",\"kind\":\"{}\",\"operation\":\"{}\",\"timestamp_us\":{},\"duration_us\":{},\"budget_us\":{},\"over_budget\":{},\"defect\":{},\"detail\":\"{}\"}}",
            self.schema,
            self.kind.as_str(),
            escape_json(&self.operation),
            self.timestamp_us,
            self.duration_us,
            budget,
            self.over_budget,
            defect,
            escape_json(&self.detail),
        )
    }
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

/// 单次输入到响应的聚合读数（按操作名统计）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputLatencyStats {
    /// 操作名。
    pub operation: String,
    /// 样本总数（含超预算样本，绝不丢弃）。
    pub count: usize,
    /// p50（微秒，nearest-rank）。
    pub p50_us: u64,
    /// p95（微秒，nearest-rank）。
    pub p95_us: u64,
    /// p99（微秒，nearest-rank）。
    pub p99_us: u64,
    /// 最大值（微秒）。
    pub max_us: u64,
    /// p95 是否超出 50 ms 预算。
    pub p95_over_budget: bool,
    /// p99 是否超出 100 ms 预算。
    pub p99_over_budget: bool,
    /// 单次超预算样本条数（> 50 ms）。
    pub over_budget_samples: usize,
}

/// 按 nearest-rank 计算百分位数（`pct` 取 `1..=100`）；空切片返回 `0`。
#[must_use]
pub fn percentile_nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let clamped = pct.clamp(1, 100);
    let rank = (sorted.len() * clamped).div_ceil(100);
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

/// 单次阶段变化采样。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhaseChangeSample {
    /// 变更前阶段名。
    pub from_phase: String,
    /// 变更后阶段名。
    pub to_phase: String,
    /// 阶段变化发生时刻（微秒）。
    pub requested_us: u64,
    /// 界面完成显示时刻（微秒）。
    pub displayed_us: u64,
    /// 阶段显示延迟（微秒）。
    pub display_latency_us: u64,
    /// 是否超过 50 ms 预算。
    pub over_budget: bool,
}

/// 进展刷新与阶段变化汇总。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgressSummary {
    /// 操作名。
    pub operation: String,
    /// 操作发起时刻（微秒）。
    pub started_us: u64,
    /// 首次反馈延迟（微秒；若无任何刷新则为 `None`）。
    pub first_feedback_us: Option<u64>,
    /// 进展刷新最大相邻间隔（微秒；少于 2 次刷新则为 `0`）。
    pub max_refresh_gap_us: u64,
    /// 总刷新次数。
    pub refresh_count: usize,
    /// 阶段变化明细列表。
    pub phase_changes: Vec<PhaseChangeSample>,
    /// 本次流程检出的全部缺陷事件。
    pub defects: Vec<LatencyDefectKind>,
}

/// 进展刷新与阶段变化追踪器。
#[derive(Clone, Debug)]
pub struct ProgressTracker {
    operation: String,
    started_us: u64,
    refreshes: Vec<(u64, String)>,
    phase_changes: Vec<PhaseChangeSample>,
    defects: Vec<LatencyDefectKind>,
}

impl ProgressTracker {
    /// 在操作发起时刻创建追踪器。
    #[must_use]
    pub fn start(operation: impl Into<String>, started_us: u64) -> Self {
        Self {
            operation: operation.into(),
            started_us,
            refreshes: Vec::new(),
            phase_changes: Vec::new(),
            defects: Vec::new(),
        }
    }

    /// 记录一次带时间戳的进展显示，并同步向采集器写入结构化日志。
    pub fn record_refresh(
        &mut self,
        at_us: u64,
        label: impl Into<String>,
        collector: &mut UiLatencyCollector,
    ) {
        let label = label.into();
        if let Some(prev_us) = self.refreshes.last().map(|(t, _)| *t) {
            if at_us < prev_us {
                self.defects.push(LatencyDefectKind::ClockInversion);
                collector.push_defect(
                    &self.operation,
                    at_us,
                    prev_us - at_us,
                    None,
                    LatencyDefectKind::ClockInversion,
                    format!("progress refresh clock inversion: prev={prev_us}us > at={at_us}us"),
                );
            } else {
                let gap_us = at_us - prev_us;
                let over = gap_us > BUDGET_PROGRESS_MAX_GAP_US;
                collector.push_record(LatencyLogRecord {
                    schema: LATENCY_LOG_SCHEMA,
                    kind: LatencyRecordKind::ProgressRefresh,
                    operation: self.operation.clone(),
                    timestamp_us: at_us,
                    duration_us: gap_us,
                    budget_us: Some(BUDGET_PROGRESS_MAX_GAP_US),
                    over_budget: over,
                    defect: None,
                    detail: format!("refresh_gap label={label}"),
                });
                if over {
                    self.defects
                        .push(LatencyDefectKind::ProgressRefreshGapExceeded);
                    collector.push_defect(
                        &self.operation,
                        at_us,
                        gap_us,
                        Some(BUDGET_PROGRESS_MAX_GAP_US),
                        LatencyDefectKind::ProgressRefreshGapExceeded,
                        format!(
                            "progress refresh gap {gap_us}us exceeded budget {BUDGET_PROGRESS_MAX_GAP_US}us (label={label})"
                        ),
                    );
                }
            }
        } else if at_us < self.started_us {
            self.defects.push(LatencyDefectKind::ClockInversion);
            collector.push_defect(
                &self.operation,
                at_us,
                self.started_us - at_us,
                None,
                LatencyDefectKind::ClockInversion,
                format!(
                    "first feedback clock inversion: started={}us > at={at_us}us",
                    self.started_us
                ),
            );
        } else {
            let first_us = at_us - self.started_us;
            let over = first_us > BUDGET_FIRST_FEEDBACK_US;
            collector.push_record(LatencyLogRecord {
                schema: LATENCY_LOG_SCHEMA,
                kind: LatencyRecordKind::ProgressRefresh,
                operation: self.operation.clone(),
                timestamp_us: at_us,
                duration_us: first_us,
                budget_us: Some(BUDGET_FIRST_FEEDBACK_US),
                over_budget: over,
                defect: None,
                detail: format!("first_feedback label={label}"),
            });
            if over {
                self.defects.push(LatencyDefectKind::FirstFeedbackExceeded);
                collector.push_defect(
                    &self.operation,
                    at_us,
                    first_us,
                    Some(BUDGET_FIRST_FEEDBACK_US),
                    LatencyDefectKind::FirstFeedbackExceeded,
                    format!(
                        "first feedback {first_us}us exceeded budget {BUDGET_FIRST_FEEDBACK_US}us (label={label})"
                    ),
                );
            }
        }
        self.refreshes.push((at_us, label));
    }

    /// 单独记录一次阶段变化时刻及其显示延迟（预算 50 ms）。
    pub fn record_phase_change(
        &mut self,
        from_phase: impl Into<String>,
        to_phase: impl Into<String>,
        requested_us: u64,
        displayed_us: u64,
        collector: &mut UiLatencyCollector,
    ) {
        let from_phase = from_phase.into();
        let to_phase = to_phase.into();
        if displayed_us < requested_us {
            self.defects.push(LatencyDefectKind::ClockInversion);
            collector.push_defect(
                &self.operation,
                displayed_us,
                requested_us - displayed_us,
                None,
                LatencyDefectKind::ClockInversion,
                format!(
                    "phase change clock inversion: {from_phase}->{to_phase} requested={requested_us}us > displayed={displayed_us}us"
                ),
            );
        }
        let latency_us = displayed_us.saturating_sub(requested_us);
        let over = latency_us > BUDGET_PHASE_CHANGE_US;
        collector.push_record(LatencyLogRecord {
            schema: LATENCY_LOG_SCHEMA,
            kind: LatencyRecordKind::PhaseChange,
            operation: self.operation.clone(),
            timestamp_us: displayed_us,
            duration_us: latency_us,
            budget_us: Some(BUDGET_PHASE_CHANGE_US),
            over_budget: over,
            defect: None,
            detail: format!("phase={from_phase}->{to_phase}"),
        });
        if over {
            self.defects
                .push(LatencyDefectKind::PhaseChangeDisplayExceeded);
            collector.push_defect(
                &self.operation,
                displayed_us,
                latency_us,
                Some(BUDGET_PHASE_CHANGE_US),
                LatencyDefectKind::PhaseChangeDisplayExceeded,
                format!(
                    "phase change {from_phase}->{to_phase} took {latency_us}us > budget {BUDGET_PHASE_CHANGE_US}us"
                ),
            );
        }
        self.phase_changes.push(PhaseChangeSample {
            from_phase,
            to_phase,
            requested_us,
            displayed_us,
            display_latency_us: latency_us,
            over_budget: over,
        });
    }

    /// 结算本次进展流程，返回首次反馈延迟、最大刷新间隔与缺陷列表。
    #[must_use]
    pub fn finish(&mut self, collector: &mut UiLatencyCollector) -> ProgressSummary {
        if self.refreshes.is_empty() {
            self.defects.push(LatencyDefectKind::MissingFirstFeedback);
            collector.push_defect(
                &self.operation,
                self.started_us,
                0,
                Some(BUDGET_FIRST_FEEDBACK_US),
                LatencyDefectKind::MissingFirstFeedback,
                "progress finished without any feedback refresh".to_owned(),
            );
        }
        let first_feedback_us = self
            .refreshes
            .first()
            .map(|(t, _)| t.saturating_sub(self.started_us));
        let mut max_gap_us = 0u64;
        for pair in self.refreshes.windows(2) {
            let gap = pair[1].0.saturating_sub(pair[0].0);
            if gap > max_gap_us {
                max_gap_us = gap;
            }
        }
        ProgressSummary {
            operation: self.operation.clone(),
            started_us: self.started_us,
            first_feedback_us,
            max_refresh_gap_us: max_gap_us,
            refresh_count: self.refreshes.len(),
            phase_changes: self.phase_changes.clone(),
            defects: self.defects.clone(),
        }
    }
}

/// 取消四时刻原始记录（微秒）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CancelTimestamps {
    /// 时刻 1：用户点击取消。
    pub clicked_us: Option<u64>,
    /// 时刻 2：界面显示取消确认（「正在取消…」）。
    pub confirmed_us: Option<u64>,
    /// 时刻 3：工作线程停止接受/执行新工作。
    pub worker_stopped_us: Option<u64>,
    /// 时刻 4：收尾完成（临时文件清理、状态回位）。
    pub cleanup_finished_us: Option<u64>,
}

/// 取消四时刻差值与预算评估结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CancelSummary {
    /// 操作名。
    pub operation: String,
    /// 原始四时刻。
    pub timestamps: CancelTimestamps,
    /// 点击到确认（微秒；预算 ≤ 50 ms）。
    pub click_to_confirm_us: Option<u64>,
    /// 点击到工作线程停止（微秒；预算 ≤ 200 ms）。
    pub click_to_worker_stop_us: Option<u64>,
    /// 确认到工作线程停止（微秒）。
    pub confirm_to_worker_stop_us: Option<u64>,
    /// 点击到收尾完成（微秒；预算 ≤ 1000 ms，除非保持正在取消态持续刷新）。
    pub click_to_cleanup_us: Option<u64>,
    /// 工作线程停止到收尾完成（微秒）。
    pub worker_stop_to_cleanup_us: Option<u64>,
    /// 若收尾超过 1000 ms，是否持续刷新「正在取消」状态（间隔 ≤ 100 ms）。
    pub kept_cancelling_refresh: bool,
    /// 检出的全部缺陷事件。
    pub defects: Vec<LatencyDefectKind>,
}

/// 取消四时刻追踪器。
#[derive(Clone, Debug)]
pub struct CancelTracker {
    operation: String,
    timestamps: CancelTimestamps,
    cancelling_refreshes_us: Vec<u64>,
}

impl CancelTracker {
    /// 在用户点击取消时刻创建追踪器。
    #[must_use]
    pub fn on_click(operation: impl Into<String>, clicked_us: u64) -> Self {
        Self {
            operation: operation.into(),
            timestamps: CancelTimestamps {
                clicked_us: Some(clicked_us),
                ..CancelTimestamps::default()
            },
            cancelling_refreshes_us: Vec::new(),
        }
    }

    /// 记录时刻 2：取消确认显示。
    pub fn record_confirm(&mut self, confirmed_us: u64) {
        self.timestamps.confirmed_us = Some(confirmed_us);
    }

    /// 记录时刻 3：工作线程停止新工作。
    pub fn record_worker_stopped(&mut self, worker_stopped_us: u64) {
        self.timestamps.worker_stopped_us = Some(worker_stopped_us);
    }

    /// 记录收尾期间「正在取消」态的持续刷新时刻（用于超过 1000 ms 时的合规判定）。
    pub fn record_cancelling_refresh(&mut self, at_us: u64) {
        self.cancelling_refreshes_us.push(at_us);
    }

    /// 记录时刻 4：收尾完成。
    pub fn record_cleanup_finished(&mut self, cleanup_finished_us: u64) {
        self.timestamps.cleanup_finished_us = Some(cleanup_finished_us);
    }

    /// 结算四时刻差值并写入统一延迟日志；超预算或缺失时刻均记缺陷。
    #[must_use]
    pub fn finish(&self, collector: &mut UiLatencyCollector) -> CancelSummary {
        let mut defects = Vec::new();
        let ts = self.timestamps;

        let (Some(clicked), Some(confirmed), Some(stopped), Some(cleanup)) = (
            ts.clicked_us,
            ts.confirmed_us,
            ts.worker_stopped_us,
            ts.cleanup_finished_us,
        ) else {
            defects.push(LatencyDefectKind::CancelIncompleteTimestamp);
            collector.push_defect(
                &self.operation,
                ts.cleanup_finished_us
                    .or(ts.worker_stopped_us)
                    .or(ts.confirmed_us)
                    .or(ts.clicked_us)
                    .unwrap_or(0),
                0,
                None,
                LatencyDefectKind::CancelIncompleteTimestamp,
                format!("cancel four-point incomplete: {ts:?}"),
            );
            return CancelSummary {
                operation: self.operation.clone(),
                timestamps: ts,
                click_to_confirm_us: ts
                    .clicked_us
                    .zip(ts.confirmed_us)
                    .map(|(a, b)| b.saturating_sub(a)),
                click_to_worker_stop_us: ts
                    .clicked_us
                    .zip(ts.worker_stopped_us)
                    .map(|(a, b)| b.saturating_sub(a)),
                confirm_to_worker_stop_us: ts
                    .confirmed_us
                    .zip(ts.worker_stopped_us)
                    .map(|(a, b)| b.saturating_sub(a)),
                click_to_cleanup_us: ts
                    .clicked_us
                    .zip(ts.cleanup_finished_us)
                    .map(|(a, b)| b.saturating_sub(a)),
                worker_stop_to_cleanup_us: ts
                    .worker_stopped_us
                    .zip(ts.cleanup_finished_us)
                    .map(|(a, b)| b.saturating_sub(a)),
                kept_cancelling_refresh: false,
                defects,
            };
        };

        if confirmed < clicked || stopped < confirmed || cleanup < stopped {
            defects.push(LatencyDefectKind::ClockInversion);
            collector.push_defect(
                &self.operation,
                cleanup,
                0,
                None,
                LatencyDefectKind::ClockInversion,
                format!(
                    "cancel timestamps out of order: clicked={clicked} confirmed={confirmed} stopped={stopped} cleanup={cleanup}"
                ),
            );
        }

        let click_to_confirm = confirmed.saturating_sub(clicked);
        let click_to_worker_stop = stopped.saturating_sub(clicked);
        let confirm_to_worker_stop = stopped.saturating_sub(confirmed);
        let click_to_cleanup = cleanup.saturating_sub(clicked);
        let worker_stop_to_cleanup = cleanup.saturating_sub(stopped);

        if click_to_confirm > BUDGET_CANCEL_CONFIRM_US {
            defects.push(LatencyDefectKind::CancelConfirmExceeded);
            collector.push_defect(
                &self.operation,
                confirmed,
                click_to_confirm,
                Some(BUDGET_CANCEL_CONFIRM_US),
                LatencyDefectKind::CancelConfirmExceeded,
                format!(
                    "cancel confirm {click_to_confirm}us > budget {BUDGET_CANCEL_CONFIRM_US}us"
                ),
            );
        }
        if click_to_worker_stop > BUDGET_CANCEL_WORKER_STOP_US {
            defects.push(LatencyDefectKind::CancelWorkerStopExceeded);
            collector.push_defect(
                &self.operation,
                stopped,
                click_to_worker_stop,
                Some(BUDGET_CANCEL_WORKER_STOP_US),
                LatencyDefectKind::CancelWorkerStopExceeded,
                format!(
                    "cancel worker stop {click_to_worker_stop}us > budget {BUDGET_CANCEL_WORKER_STOP_US}us"
                ),
            );
        }

        let kept_cancelling_refresh = if click_to_cleanup > BUDGET_CANCEL_CLEANUP_US {
            let mut chain = Vec::with_capacity(self.cancelling_refreshes_us.len() + 2);
            chain.push(confirmed);
            chain.extend(self.cancelling_refreshes_us.iter().copied());
            chain.push(cleanup);
            !self.cancelling_refreshes_us.is_empty()
                && chain
                    .windows(2)
                    .all(|w| w[1] >= w[0] && w[1] - w[0] <= BUDGET_PROGRESS_MAX_GAP_US)
        } else {
            true
        };

        if click_to_cleanup > BUDGET_CANCEL_CLEANUP_US && !kept_cancelling_refresh {
            defects.push(LatencyDefectKind::CancelCleanupExceeded);
            collector.push_defect(
                &self.operation,
                cleanup,
                click_to_cleanup,
                Some(BUDGET_CANCEL_CLEANUP_US),
                LatencyDefectKind::CancelCleanupExceeded,
                format!(
                    "cancel cleanup {click_to_cleanup}us > budget {BUDGET_CANCEL_CLEANUP_US}us without continuous cancelling refresh"
                ),
            );
        }

        let over_any = !defects.is_empty();
        collector.push_record(LatencyLogRecord {
            schema: LATENCY_LOG_SCHEMA,
            kind: LatencyRecordKind::CancelFourPoint,
            operation: self.operation.clone(),
            timestamp_us: cleanup,
            duration_us: click_to_cleanup,
            budget_us: Some(BUDGET_CANCEL_CLEANUP_US),
            over_budget: over_any,
            defect: None,
            detail: format!(
                "confirm={click_to_confirm}us worker_stop={click_to_worker_stop}us cleanup={click_to_cleanup}us kept_refresh={kept_cancelling_refresh}"
            ),
        });

        CancelSummary {
            operation: self.operation.clone(),
            timestamps: ts,
            click_to_confirm_us: Some(click_to_confirm),
            click_to_worker_stop_us: Some(click_to_worker_stop),
            confirm_to_worker_stop_us: Some(confirm_to_worker_stop),
            click_to_cleanup_us: Some(click_to_cleanup),
            worker_stop_to_cleanup_us: Some(worker_stop_to_cleanup),
            kept_cancelling_refresh,
            defects,
        }
    }
}

/// UI 输入延迟与进展/取消统一采集器（确定性 `BTreeMap` 聚合）。
#[derive(Default)]
pub struct UiLatencyCollector {
    input_samples_by_op: BTreeMap<String, Vec<u64>>,
    records: Vec<LatencyLogRecord>,
    sink: Option<Box<dyn TimingCoreSink>>,
}

impl UiLatencyCollector {
    /// 创建空采集器。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 挂接外部 UI 计时核心接收器（后续计时核心合入时的唯一接合点）。
    pub fn attach_timing_core_sink(&mut self, sink: Box<dyn TimingCoreSink>) {
        self.sink = Some(sink);
    }

    /// 记录一次「输入到达 → 视觉绘制完成」样本，并按预算标缺陷（绝不丢弃超预算样本）。
    pub fn record_input_response(
        &mut self,
        operation: impl Into<String>,
        arrival_us: u64,
        rendered_us: u64,
    ) -> u64 {
        let operation = operation.into();
        if rendered_us < arrival_us {
            self.push_defect(
                &operation,
                rendered_us,
                arrival_us - rendered_us,
                None,
                LatencyDefectKind::ClockInversion,
                format!("input response clock inversion: arrival={arrival_us}us > rendered={rendered_us}us"),
            );
        }
        let delta_us = rendered_us.saturating_sub(arrival_us);
        self.input_samples_by_op
            .entry(operation.clone())
            .or_default()
            .push(delta_us);

        let over_p95 = delta_us > BUDGET_INPUT_P95_US;
        let over_p99 = delta_us > BUDGET_INPUT_P99_US;
        self.push_record(LatencyLogRecord {
            schema: LATENCY_LOG_SCHEMA,
            kind: LatencyRecordKind::InputResponse,
            operation: operation.clone(),
            timestamp_us: rendered_us,
            duration_us: delta_us,
            budget_us: Some(BUDGET_INPUT_P95_US),
            over_budget: over_p95,
            defect: None,
            detail: format!("arrival={arrival_us}us rendered={rendered_us}us"),
        });

        if over_p99 {
            self.push_defect(
                &operation,
                rendered_us,
                delta_us,
                Some(BUDGET_INPUT_P99_US),
                LatencyDefectKind::InputResponseOverP99Budget,
                format!(
                    "input-to-response {delta_us}us exceeded p99 budget {BUDGET_INPUT_P99_US}us"
                ),
            );
        } else if over_p95 {
            self.push_defect(
                &operation,
                rendered_us,
                delta_us,
                Some(BUDGET_INPUT_P95_US),
                LatencyDefectKind::InputResponseOverP95Budget,
                format!(
                    "input-to-response {delta_us}us exceeded p95 budget {BUDGET_INPUT_P95_US}us"
                ),
            );
        }
        delta_us
    }

    /// 按操作名聚合全部输入到响应样本的 `p50`/`p95`/`p99`/`max`（`BTreeMap` 确定性顺序）。
    #[must_use]
    pub fn summarize_inputs(&self) -> BTreeMap<String, InputLatencyStats> {
        let mut out = BTreeMap::new();
        for (op, samples) in &self.input_samples_by_op {
            let mut sorted = samples.clone();
            sorted.sort_unstable();
            let p50 = percentile_nearest_rank(&sorted, 50);
            let p95 = percentile_nearest_rank(&sorted, 95);
            let p99 = percentile_nearest_rank(&sorted, 99);
            let max = sorted.last().copied().unwrap_or(0);
            let over_budget_samples = sorted.iter().filter(|&&v| v > BUDGET_INPUT_P95_US).count();
            out.insert(
                op.clone(),
                InputLatencyStats {
                    operation: op.clone(),
                    count: sorted.len(),
                    p50_us: p50,
                    p95_us: p95,
                    p99_us: p99,
                    max_us: max,
                    p95_over_budget: p95 > BUDGET_INPUT_P95_US,
                    p99_over_budget: p99 > BUDGET_INPUT_P99_US,
                    over_budget_samples,
                },
            );
        }
        out
    }

    /// 全部结构化日志记录（含采样与缺陷事件）。
    #[must_use]
    pub fn records(&self) -> &[LatencyLogRecord] {
        &self.records
    }

    /// 全部缺陷事件。
    #[must_use]
    pub fn defect_records(&self) -> Vec<&LatencyLogRecord> {
        self.records
            .iter()
            .filter(|r| r.kind == LatencyRecordKind::Defect)
            .collect()
    }

    /// 导出统一格式的 JSONL 字符串（每条记录一行）。
    #[must_use]
    pub fn export_jsonl(&self) -> String {
        self.records
            .iter()
            .map(LatencyLogRecord::to_jsonl)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn push_record(&mut self, record: LatencyLogRecord) {
        if let Some(sink) = self.sink.as_deref() {
            sink.emit(&record);
        }
        self.records.push(record);
    }

    fn push_defect(
        &mut self,
        operation: &str,
        timestamp_us: u64,
        duration_us: u64,
        budget_us: Option<u64>,
        defect: LatencyDefectKind,
        detail: String,
    ) {
        self.push_record(LatencyLogRecord {
            schema: LATENCY_LOG_SCHEMA,
            kind: LatencyRecordKind::Defect,
            operation: operation.to_owned(),
            timestamp_us,
            duration_us,
            budget_us,
            over_budget: true,
            defect: Some(defect),
            detail,
        });
    }
}

/// 便捷全局记录：宿主输入到响应单次采样（非侵入、不改变控制流）。
pub fn record_global_input_response(operation: &str, arrival_us: u64, rendered_us: u64) {
    if let Ok(mut guard) = global_latency_collector().lock() {
        let _ = guard.record_input_response(operation, arrival_us, rendered_us);
    }
}

/// 非侵入式 RAII 计时守卫：构造时记输入到达时刻，Drop 时记响应完成时刻并写入全局采集器。
pub struct InputResponseGuard {
    operation: String,
    arrival_us: u64,
}

impl InputResponseGuard {
    /// 开始一次输入到响应采样。
    #[must_use]
    pub fn start(operation: impl Into<String>) -> Self {
        Self {
            operation: operation.into(),
            arrival_us: monotonic_us(),
        }
    }
}

impl Drop for InputResponseGuard {
    fn drop(&mut self) {
        record_global_input_response(&self.operation, self.arrival_us, monotonic_us());
    }
}

#[cfg(test)]
mod ui_latency_sink_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// 只录不落盘的测试接收器：验证采集器确实把记录递给挂接的 sink。
    struct RecordingSink {
        records: Arc<Mutex<Vec<LatencyLogRecord>>>,
    }

    impl TimingCoreSink for RecordingSink {
        fn emit(&self, record: &LatencyLogRecord) {
            self.records.lock().unwrap().push(record.clone());
        }
    }

    #[test]
    fn attached_sink_receives_input_response_records() {
        // T-FIX-2015988 回归：sink 挂接后，输入响应采样必须递到接收器；
        // 此前 `attach_timing_core_sink` 全仓零调用，采样只留在内存里。
        let seen: Arc<Mutex<Vec<LatencyLogRecord>>> = Arc::new(Mutex::new(Vec::new()));
        let mut collector = UiLatencyCollector::new();
        collector.attach_timing_core_sink(Box::new(RecordingSink {
            records: Arc::clone(&seen),
        }));
        let _ = collector.record_input_response("transport-play", 100, 1_100);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "sink must receive exactly one record");
        assert_eq!(seen[0].kind, LatencyRecordKind::InputResponse);
        assert_eq!(seen[0].operation, "transport-play");
        assert_eq!(seen[0].duration_us, 1_000);
        assert_eq!(seen[0].timestamp_us, 1_100);
    }

    #[test]
    fn unattached_collector_keeps_records_in_memory_only() {
        let mut collector = UiLatencyCollector::new();
        let _ = collector.record_input_response("transport-play", 100, 1_100);
        assert_eq!(collector.records().len(), 1);
        assert_eq!(
            collector.records()[0].kind,
            LatencyRecordKind::InputResponse
        );
    }
}
