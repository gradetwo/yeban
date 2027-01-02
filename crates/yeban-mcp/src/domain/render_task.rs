//! 异步母带渲染的**任务身份与可续查状态**（`yeban_render_master_start` /

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use serde_json::{Map, Value, json};
use yeban_model::YebanProjectV1;

use crate::domain::error::Fault;
use crate::domain::render::RenderRequest;
use crate::domain::store::normalized_output_path_key;
use crate::locale::{Locale, Msg};

/// 当前任务阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// 已登记、等待渲染队列放行（尚未占用渲染线程）。
    Queued,
    /// 主母带渲染（含解码、混音、编码）。
    Master,
    /// `contributions:true` 的逐轨额外渲染。
    Contributions,
    /// 原子落盘。
    Writing,
    /// 已完成。
    Done,
    /// 已失败。
    Failed,
    /// 已取消（排队中或运行中；未发布输出文件）。
    Cancelled,
}

impl Phase {
    /// 对外字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Master => "master",
            Self::Contributions => "contributions",
            Self::Writing => "writing",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// 逐轨贡献的**成本预告**（启动时就算好，状态查询一直可见）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContributionsPlan {
    enabled: bool,
    extra_renders: usize,
    tracks_total: usize,
}

impl ContributionsPlan {
    /// 从工程与已校验请求算出成本。
    #[must_use]
    pub fn for_project(project: &YebanProjectV1, request: &RenderRequest) -> Self {
        let master = project.master_bus_track_id;
        let tracks_total = project
            .tracks
            .keys()
            .filter(|track_id| **track_id != master)
            .count();
        let unmuted = project
            .tracks
            .iter()
            .filter(|(track_id, track)| **track_id != master && !track.mute)
            .count();
        let extra_renders = if request.contributions {
            1 + unmuted
        } else {
            0
        };
        Self {
            enabled: request.contributions,
            extra_renders,
            tracks_total,
        }
    }

    /// 本次是否开启逐轨贡献。
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    /// 额外渲染次数（基线 ＋ 逐轨）。
    #[must_use]
    pub const fn extra_renders(&self) -> usize {
        self.extra_renders
    }

    /// 非 master 轨总数。
    #[must_use]
    pub const fn tracks_total(&self) -> usize {
        self.tracks_total
    }

    fn cost_note(&self, locale: Locale) -> String {
        let msg = if self.enabled {
            Msg::RenderContributionsCostEnabled
        } else {
            Msg::RenderContributionsCostDisabled
        };
        locale.render(msg, &[])
    }

    /// 状态里的 `contributions` 对象。
    #[must_use]
    pub fn to_value(
        &self,
        completed: usize,
        tracks_completed: usize,
        current_track: Option<&str>,
        locale: Locale,
    ) -> Value {
        json!({
            "enabled": self.enabled,
            "mode": if self.enabled { "perTrackRerender" } else { "masterOnly" },
            "extraRenders": self.extra_renders,
            "extraRendersCompleted": completed,
            "tracksTotal": self.tracks_total,
            "tracksCompleted": tracks_completed,
            "currentTrack": current_track,
            "costNote": self.cost_note(locale),
        })
    }
}

#[derive(Clone, Debug)]
struct PhaseStep {
    phase: &'static str,
    at_ms: u64,
}

/// 一个渲染任务的**可查询状态**。
#[derive(Debug)]
pub struct TaskState {
    render_id: String,
    state: &'static str,
    phase: Phase,
    started_at_ms: u64,
    updated_at_ms: u64,
    contributions: ContributionsPlan,
    extra_renders_completed: usize,
    tracks_completed: usize,
    current_track: Option<String>,
    progress_done_frames: u64,
    progress_total_frames: u64,
    started_instant: std::time::Instant,
    estimated_poll_ms: u64,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 后台 worker 已通过发布前守卫、正在执行最终原子发布（轮转备份 + rename）；
    /// 这个极短窗口内不再受理取消（避免「已报 cancelled 却已落盘」）。
    committing: bool,
    /// Project was closed while this task was still rendering (orphaned across close/reopen).
    orphaned: bool,
    phase_history: Vec<PhaseStep>,
    result: Option<Value>,
    reason: Option<Value>,
    /// 启动时捕获的未合并提案披露附件（与同步 render 同形）；渲染只含
    /// 主分支，status 全程带同一份，不随提案后续合并而消失。
    pending_attachment: Option<Value>,
    /// 启动时捕获的工程内容摘要（快照语义披露：渲染期间工程被改时
    /// status 以此与当前摘要对比，报 `projectChangedDuringRender`）。
    snapshot_project_digest: Option<String>,
    /// 启动时的工程路径与输出路径（保存/关闭/重开披露 pending 时点名，
    /// 避免只报 renderId 却不知道哪个文件不会生成）。
    project_path: Option<String>,
    output_path: Option<String>,
    /// `output_path` 的归一化比较键（ISS-MYCGP87O-D0DB02）：登记时由
    /// `normalized_output_path_key` 算好，准入比较对候选路径用同一
    /// 函数归一化后比键——`./`、词面 `..` 与符号链接目录别名都命中
    /// 同一预留。终态即释放预留（`is_rendering` 为假不再占路径）。
    output_path_key: Option<std::path::PathBuf>,
    /// 启动时捕获的 solo 状态披露（与同步 render 回执同形）：
    /// start/status 全程带同一份，done 瘦身 result 也不丢。
    solo_track_ids: Vec<String>,
    solo_clip_ids: Vec<String>,
    solo_warning: Option<Value>,
    /// 启动时捕获的会话语言：status/cancel 快照与终态 reason 同语言。
    locale: Locale,
}

impl TaskState {
    /// 新建一个 `rendering` 任务。
    #[must_use]
    pub fn new(render_id: String, now_ms: u64, contributions: ContributionsPlan) -> Self {
        Self::new_with_poll(render_id, now_ms, contributions, 150)
    }

    /// 新建一个带自适应初始轮询建议（`estimated_poll_ms`）的 `rendering` 任务。
    #[must_use]
    pub fn new_with_poll(
        render_id: String,
        now_ms: u64,
        contributions: ContributionsPlan,
        estimated_poll_ms: u64,
    ) -> Self {
        Self {
            render_id,
            state: "rendering",
            phase: Phase::Queued,
            started_at_ms: now_ms,
            updated_at_ms: now_ms,
            contributions,
            extra_renders_completed: 0,
            tracks_completed: 0,
            current_track: None,
            progress_done_frames: 0,
            progress_total_frames: 0,
            started_instant: std::time::Instant::now(),
            estimated_poll_ms: estimated_poll_ms.clamp(50, 1000),
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            committing: false,
            orphaned: false,
            phase_history: vec![PhaseStep {
                phase: Phase::Queued.as_str(),
                at_ms: now_ms,
            }],
            result: None,
            reason: None,
            pending_attachment: None,
            snapshot_project_digest: None,
            project_path: None,
            output_path: None,
            output_path_key: None,
            solo_track_ids: Vec::new(),
            solo_clip_ids: Vec::new(),
            solo_warning: None,
            locale: Locale::default(),
        }
    }

    /// 设置任务快照/终态文本使用的会话语言。
    pub fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// 当前是否仍处于 `rendering`（可取消/可继续轮询）。
    #[must_use]
    pub fn is_rendering(&self) -> bool {
        self.state == "rendering"
    }

    /// 对外状态字符串（`rendering` / `done` / `failed` / `cancelled`）。
    #[must_use]
    pub const fn state_label(&self) -> &'static str {
        self.state
    }

    /// 对外阶段字符串。
    #[must_use]
    pub const fn phase_label(&self) -> &'static str {
        self.phase.as_str()
    }

    /// Cooperative cancellation flag passed into the background render worker.
    #[must_use]
    pub fn cancel_token(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.cancel)
    }

    /// Signal cooperative cancellation for this render task.
    pub fn request_cancel(&self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// 取消令牌是否已置位。
    #[must_use]
    pub fn cancel_requested(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 后台 worker 在最终发布前调用：仍在 `rendering`、未取消、未进入发布时才放行。
    /// 成功后 `committing=true`，后续取消请求会被响亮拒绝而不是假称已取消。
    pub fn begin_commit(&mut self) -> bool {
        if self.state != "rendering" || self.committing || self.cancel_requested() {
            return false;
        }
        self.committing = true;
        true
    }

    /// 是否已进入最终发布窗口。
    #[must_use]
    pub const fn is_committing(&self) -> bool {
        self.committing
    }

    /// 自适应轮询间隔（ms）：短渲染 / 接近完成返回 50 ms，长渲染按 ETA 收敛到 50..=1000 ms。
    #[must_use]
    pub fn adaptive_poll_after_ms(&self) -> u64 {
        if self.state != "rendering" {
            return 0;
        }
        if self.phase == Phase::Writing {
            return 50;
        }
        if self.progress_total_frames > 0 && self.progress_done_frames > 0 {
            let ratio = self.progress_done_frames as f64 / self.progress_total_frames as f64;
            if ratio >= 0.85 {
                return 50;
            }
            let elapsed_ms = self.started_instant.elapsed().as_millis() as f64;
            if elapsed_ms > 0.0 {
                let remaining =
                    self.progress_total_frames
                        .saturating_sub(self.progress_done_frames) as f64;
                let eta_ms = elapsed_ms * (remaining / self.progress_done_frames as f64);
                return ((eta_ms * 0.5).round() as u64).clamp(50, 1000);
            }
        }
        self.estimated_poll_ms.clamp(50, 1000)
    }

    /// 用真实单调墙钟刷新 `updated_at_ms`（含排队等待时间）。
    fn refresh_updated_at_ms(&mut self) {
        let elapsed_ms =
            u64::try_from(self.started_instant.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.updated_at_ms = self
            .started_at_ms
            .saturating_add(elapsed_ms)
            .max(self.updated_at_ms);
    }

    /// 切换到新阶段（同阶段重复调用不追加历史）。
    pub fn set_phase(&mut self, phase: Phase) {
        if self.phase == phase {
            return;
        }
        // 取消终态不可被迟到 worker 的阶段切换覆盖（Cancelled 自身除外）。
        if self.state == "cancelled" && phase != Phase::Cancelled {
            return;
        }
        self.phase = phase;
        self.refresh_updated_at_ms();
        self.phase_history.push(PhaseStep {
            phase: phase.as_str(),
            at_ms: self.updated_at_ms,
        });
    }

    /// 逐轨贡献进度：`tracks_completed` 是已处理轨数，`current_track` 是当前轨名。
    pub fn set_contribution_progress(
        &mut self,
        extra_renders_completed: usize,
        tracks_completed: usize,
        current_track: &str,
    ) {
        self.extra_renders_completed =
            extra_renders_completed.min(self.contributions.extra_renders);
        self.tracks_completed = tracks_completed.min(self.contributions.tracks_total);
        self.current_track = Some(current_track.to_owned());
        self.refresh_updated_at_ms();
    }

    /// 登记启动时已知的预期总帧数（显式 frames/durationSeconds）：
    /// 排队取消/早期失败等终态在逐块回调前发生时，progress 报
    /// 0/预期总帧数，不得报 0/0 与 done 回执口径不一致
    /// (T-FIX-2020813)。逐块回调的真实总帧数仍可覆盖（取大）。
    pub fn set_expected_total_frames(&mut self, total_frames: u64) {
        if total_frames > self.progress_total_frames {
            self.progress_total_frames = total_frames;
        }
    }

    /// 逐块渲染进度（真实已渲染帧数 / 总帧数）。
    pub fn set_progress(&mut self, done_frames: u64, total_frames: u64) {
        let total = total_frames.max(self.progress_total_frames);
        let done = if total > 0 {
            done_frames.min(total)
        } else {
            done_frames
        };
        if done != self.progress_done_frames || total != self.progress_total_frames {
            self.progress_done_frames = done;
            self.progress_total_frames = total;
            self.refresh_updated_at_ms();
        }
    }

    /// 标记完成，保存与同步渲染同形的 `data`。
    pub fn mark_done(&mut self, result: Value) {
        if self.state == "cancelled" {
            return;
        }
        // 快速/缓存路径可能从未收到逐块进度回调（progress 仍为 0/0），
        // 或只收到与最终输出不一致的过期进度；完成回执的帧数以
        // result.frames 为准，不得报 doneFrames=0/totalFrames=0 或与
        // 文件事实矛盾 (ISS-MY9NG16A-E87A4A)。
        if let Some(frames) = result.get("frames").and_then(Value::as_u64)
            && (frames > 0 || self.progress_total_frames == 0)
        {
            self.progress_total_frames = frames;
        }
        self.result = Some(result);
        self.state = "done";
        self.extra_renders_completed = self.contributions.extra_renders;
        self.tracks_completed = self.contributions.tracks_total;
        self.current_track = None;
        if self.progress_total_frames > 0 {
            self.progress_done_frames = self.progress_total_frames;
        }
        self.set_phase(Phase::Done);
    }

    /// 标记失败，保存可修正的 reason。
    pub fn mark_failed(&mut self, reason: Value) {
        if self.state == "cancelled" {
            return;
        }
        self.reason = Some(reason);
        self.state = "failed";
        self.current_track = None;
        self.set_phase(Phase::Failed);
    }

    /// 标记取消（排队中或运行中，由 `yeban_render_master_cancel` 调用）。
    ///
    /// 进入 `cancelled` 终态：不发布输出文件（运行中的 worker 收到协作取消令牌后
    /// 停止并清理临时文件）；后续 worker 即使返回也不会覆盖这个终态
    /// （`mark_done`/`mark_failed` 对 cancelled 是 no-op）。
    pub fn mark_cancelled(&mut self) {
        if self.state != "rendering" {
            return;
        }
        let phase_before = self.phase.as_str();
        let was_queued = self.phase == Phase::Queued;
        self.request_cancel();
        self.state = "cancelled";
        self.current_track = None;
        let msg = if was_queued {
            Msg::RenderCancelQueuedReason
        } else {
            Msg::RenderCancelRunningReason
        };
        self.reason = Some(json!({
            // 用户主动取消不是渲染失败：reason.code 与 state=cancelled
            // 同口径，监控不得把取消误报为失败 (ISS-MY9X1PK1-4DFF84)。
            "code": "RENDER_CANCELLED",
            "message": self.locale.render(msg, &[]),
            "data": {
                "reason": "renderCancelled",
                "phaseBefore": phase_before,
                "fileWritten": false,
                "wasQueued": was_queued,
            },
            "correctiveHint": self.locale.render(Msg::RenderCancelCorrectiveHint, &[]),
        }));
        self.set_phase(Phase::Cancelled);
    }

    /// 登记启动时捕获的 solo 状态披露（轨/摆放 id + 警告）。
    pub fn set_solo_disclosure(
        &mut self,
        solo_track_ids: Vec<String>,
        solo_clip_ids: Vec<String>,
        solo_warning: Option<Value>,
    ) {
        self.solo_track_ids = solo_track_ids;
        self.solo_clip_ids = solo_clip_ids;
        self.solo_warning = solo_warning;
    }

    /// 登记启动时捕获的未合并提案披露附件（无提案时为 `None`）。
    pub fn set_pending_attachment(&mut self, attachment: Option<Value>) {
        self.pending_attachment = attachment;
    }

    /// 启动时捕获的未合并提案披露附件（status 顶层披露用）。
    #[must_use]
    pub fn pending_attachment(&self) -> Option<Value> {
        self.pending_attachment.clone()
    }

    /// 登记启动时捕获的工程内容摘要。
    pub fn set_snapshot_project_digest(&mut self, digest: Option<String>) {
        self.snapshot_project_digest = digest;
    }

    /// 启动时捕获的工程内容摘要。
    #[must_use]
    pub fn snapshot_project_digest(&self) -> Option<String> {
        self.snapshot_project_digest.clone()
    }

    /// 登记启动时的工程/输出路径（pending 披露用）。
    pub fn set_paths(&mut self, project_path: String, output_path: String) {
        self.output_path_key = Some(normalized_output_path_key(std::path::Path::new(
            &output_path,
        )));
        self.project_path = Some(project_path);
        self.output_path = Some(output_path);
    }

    /// pending（仍在 rendering）时的披露条目；终态返回 `None`。
    #[must_use]
    pub fn pending_entry(&self) -> Option<Value> {
        if !self.is_rendering() {
            return None;
        }
        Some(json!({
            "renderId": self.render_id,
            "state": self.state,
            "phase": self.phase.as_str(),
            "projectPath": self.project_path,
            "outputPath": self.output_path,
            "startedAtMs": self.started_at_ms,
            "statusTool": "yeban_render_master_status",
            "cancelTool": "yeban_render_master_cancel",
        }))
    }

    /// 对外快照。
    #[must_use]
    pub fn snapshot(&self) -> Value {
        let mut data = Map::new();
        data.insert("renderId".to_owned(), Value::from(self.render_id.clone()));
        data.insert("state".to_owned(), Value::from(self.state));
        data.insert("phase".to_owned(), Value::from(self.phase.as_str()));
        data.insert("startedAtMs".to_owned(), Value::from(self.started_at_ms));
        data.insert("updatedAtMs".to_owned(), Value::from(self.updated_at_ms));
        data.insert(
            "contributions".to_owned(),
            self.contributions.to_value(
                self.extra_renders_completed,
                self.tracks_completed,
                self.current_track.as_deref(),
                self.locale,
            ),
        );
        // 帧已渲满但仍在 finalize/写盘时不得提前报 100%
        // (ISS-MY9VRIRY-9624B8)：非 done 期间 ratio 封顶 0.99，
        // 并以 finalizing 明示剩余阶段；只有 done 才报 1.0。
        // failed/cancelled 终态同口径 (ISS-MYCV03BA-42F93C、
        // ISS-MYC4IXLT-917A3B)：写盘失败时帧数虽已渲满、无产物，
        // progress 不得与 done 同形报 100%，否则按 percent 判断的
        // 客户端会把失败/取消显示为完成；doneFrames 仍报真实帧数，
        // reason 原样保留。
        // ratio/percent 反映**总工作量**（master + contributions 额外
        // 渲染，ISS-MYA9EVT1-BC0EEE）：只按 master 帧数计时会在
        // contributions 阶段长期钉在 99%，而输出文件尚不存在。每次
        // 额外渲染与 master 同长，按一个渲染单位计；doneFrames/
        // totalFrames 仍是 master 帧读数，scope 明示口径。
        let finalizing = self.state == "rendering"
            && self.progress_total_frames > 0
            && self.progress_done_frames >= self.progress_total_frames;
        let total_renders = 1 + self.contributions.extra_renders;
        let master_fraction = if self.progress_total_frames > 0 {
            (self.progress_done_frames as f64 / self.progress_total_frames as f64).clamp(0.0, 1.0)
        } else if matches!(
            self.phase,
            Phase::Contributions | Phase::Writing | Phase::Done
        ) {
            // 无逐块回调也已越过 master 阶段：master 单位计满。
            1.0
        } else {
            0.0
        };
        let progress_ratio = if self.state == "done" {
            1.0
        } else {
            ((master_fraction + self.extra_renders_completed as f64) / total_renders as f64)
                .clamp(0.0, 1.0)
                .min(0.99)
        };
        data.insert(
            "progress".to_owned(),
            json!({
                "doneFrames": self.progress_done_frames,
                "totalFrames": self.progress_total_frames,
                "ratio": progress_ratio,
                "percent": progress_ratio * 100.0,
                "finalizing": finalizing,
                "scope": if self.contributions.enabled {
                    "masterPlusContributions"
                } else {
                    "masterOnly"
                },
                "totalRenders": total_renders,
            }),
        );
        data.insert(
            "phaseHistory".to_owned(),
            Value::Array(
                self.phase_history
                    .iter()
                    .map(|step| json!({"phase": step.phase, "atMs": step.at_ms}))
                    .collect(),
            ),
        );
        if let Some(result) = &self.result {
            data.insert("result".to_owned(), result.clone());
        }
        if let Some(reason) = &self.reason {
            data.insert("reason".to_owned(), reason.clone());
        }
        data.insert(
            "soloTrackIds".to_owned(),
            Value::Array(
                self.solo_track_ids
                    .iter()
                    .cloned()
                    .map(Value::from)
                    .collect(),
            ),
        );
        data.insert(
            "soloClipIds".to_owned(),
            Value::Array(
                self.solo_clip_ids
                    .iter()
                    .cloned()
                    .map(Value::from)
                    .collect(),
            ),
        );
        if let Some(warning) = &self.solo_warning {
            data.insert("warnings".to_owned(), Value::Array(vec![warning.clone()]));
        }
        data.insert(
            "statusTool".to_owned(),
            Value::from("yeban_render_master_status"),
        );
        if self.state == "rendering" {
            data.insert(
                "pollAfterMs".to_owned(),
                Value::from(self.adaptive_poll_after_ms()),
            );
        }
        Value::Object(data)
    }
}

/// 队列读数（`start` / `status` 响应里的 `queue` 对象同源）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueInfo {
    /// 同时渲染上限。
    pub limit: usize,
    /// 正在渲染的任务数。
    pub running: usize,
    /// 等待放行的任务数（含本任务，若在队）。
    pub queued: usize,
    /// 本任务在等待队列中的位置（0 = 下一个放行）；不在队（运行中/已结束）为 `None`。
    pub position: Option<usize>,
}

impl QueueInfo {
    /// `start` 回执口径：本任务在队首且有空位时回执 phase 已报
    /// `master`，queue 读数必须同口径（running 计入本任务、queued
    /// 不含本任务、position=null），不得报 queued=1/running=0 与
    /// phase 自相矛盾 (ISS-MY9VRJI7-84A508)。
    #[must_use]
    pub fn as_running_receipt(self) -> Self {
        if self.position == Some(0) && self.running < self.limit {
            Self {
                limit: self.limit,
                running: self.running + 1,
                queued: self.queued.saturating_sub(1),
                position: None,
            }
        } else {
            self
        }
    }

    /// 对外 `queue` 对象。
    #[must_use]
    pub fn to_value(self) -> Value {
        json!({
            "limit": self.limit,
            "running": self.running,
            "queued": self.queued,
            "position": self.position,
        })
    }
}

#[derive(Debug)]
struct GateInner {
    limit: usize,
    running: usize,
    /// 当前真正占用运行位的任务 id（release 按 id 归还，取消可等待指定任务释放）。
    running_ids: BTreeSet<String>,
    waiting: VecDeque<String>,
}

/// 有界渲染队列门：同时渲染的任务数有上限，超出者 FIFO 等待。
///
/// 无界起线程时，几十个渲染（每个默认还按可用并行度开渲染线程）会把
/// MCP 主线程饿死，`start` / `status` 出现 60–90ms 级尖峰
/// （ISS-MY884Z5K-A00AC2）。上限留一个核给主线程做 O(1) 簿记。
#[derive(Debug)]
pub struct RenderGate {
    inner: Mutex<GateInner>,
    released: Condvar,
}

impl RenderGate {
    /// 指定上限（至少 1）。
    #[must_use]
    pub fn new(limit: usize) -> Self {
        Self {
            inner: Mutex::new(GateInner {
                limit: limit.max(1),
                running: 0,
                running_ids: BTreeSet::new(),
                waiting: VecDeque::new(),
            }),
            released: Condvar::new(),
        }
    }

    /// 默认上限：1（FIFO 串行等价）。
    ///
    /// 单条母带渲染内部已经用满可用并行度（Rayon 默认线程数 = 可用并行度）；
    /// 若允许多条同时运行，它们会各自起满线程互相争核，总墙钟反而劣于串行
    /// （ISS-MY8FBE52-2E897C 实测异步批量 1.5–3.4x 慢于串行）。这里让默认并发
    /// = 1：start 只登记排队并立即返回，排到的任务独占全部并行度，批量总墙钟
    /// 与串行等价；需要实验性并发时单测/内部可显式 `RenderGate::new(n)`。
    #[must_use]
    pub fn default_limit() -> usize {
        std::env::var("YEBAN_RENDER_MAX_CONCURRENCY")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .map_or(1, |n| n.clamp(1, 8))
    }

    fn lock_inner(&self) -> MutexGuard<'_, GateInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn info(inner: &GateInner, render_id: &str) -> QueueInfo {
        QueueInfo {
            limit: inner.limit,
            running: inner.running,
            queued: inner.waiting.len(),
            position: inner.waiting.iter().position(|id| id == render_id),
        }
    }

    /// 登记排队票并返回当下读数（`start` 响应直接带出，不等工作线程）。
    pub fn enqueue(&self, render_id: &str) -> QueueInfo {
        let mut inner = self.lock_inner();
        if !inner.waiting.iter().any(|id| id == render_id) {
            inner.waiting.push_back(render_id.to_owned());
        }
        Self::info(&inner, render_id)
    }

    /// 工作线程阻塞等待放行：队首且有空位才进入运行。
    ///
    /// 返回 `true` = 已拿到运行位（结束必须调用 [`Self::release`]）；
    /// 返回 `false` = 票被撤销（启动失败回滚或排队中取消），**不占用运行位**，
    /// 调用方必须直接退出，不能渲染、不能落盘、也不能调用 `release`。
    pub fn wait_turn(&self, render_id: &str) -> bool {
        let mut inner = self.lock_inner();
        loop {
            let at_front = inner.waiting.front().is_some_and(|id| id == render_id);
            if at_front && inner.running < inner.limit {
                inner.waiting.pop_front();
                inner.running += 1;
                inner.running_ids.insert(render_id.to_owned());
                return true;
            }
            if !inner.waiting.iter().any(|id| id == render_id) {
                return false;
            }
            inner = self
                .released
                .wait(inner)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// 渲染结束释放运行位并唤醒等待者（按任务 id 幂等归还）。
    pub fn release(&self, render_id: &str) {
        let mut inner = self.lock_inner();
        if inner.running_ids.remove(render_id) {
            inner.running = inner.running.saturating_sub(1);
        }
        self.released.notify_all();
    }

    /// 阻塞到指定任务真正归还运行位（取消返回前保证槽位已释放，queue.running 一致）。
    pub fn wait_released(&self, render_id: &str) {
        let mut inner = self.lock_inner();
        while inner.running_ids.contains(render_id) {
            inner = self
                .released
                .wait(inner)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// 撤销排队票（启动线程失败回滚 / 排队中取消）。
    ///
    /// 返回 `true` 表示该票原先确实在等待队列中（尚未取得运行位）；`false` 表示
    /// 已在运行或已不在队。
    pub fn cancel_ticket(&self, render_id: &str) -> bool {
        let mut inner = self.lock_inner();
        let before = inner.waiting.len();
        inner.waiting.retain(|id| id != render_id);
        let removed = inner.waiting.len() != before;
        if removed {
            self.released.notify_all();
        }
        removed
    }

    /// 某任务当下的队列读数。
    #[must_use]
    pub fn info_for(&self, render_id: &str) -> QueueInfo {
        Self::info(&self.lock_inner(), render_id)
    }
}

impl Default for RenderGate {
    fn default() -> Self {
        Self::new(Self::default_limit())
    }
}

/// 会话内的渲染任务表（键 = `renderId`）。
#[derive(Debug, Default)]
pub struct TaskRegistry {
    tasks: BTreeMap<String, Arc<Mutex<TaskState>>>,
    gate: Arc<RenderGate>,
}

impl TaskRegistry {
    /// 登记一个新任务并返回后台线程共享的句柄。
    pub fn insert(&mut self, state: TaskState) -> Arc<Mutex<TaskState>> {
        let handle = Arc::new(Mutex::new(state));
        self.tasks.insert(
            handle
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .render_id
                .clone(),
            Arc::clone(&handle),
        );
        handle
    }

    /// 按 `renderId` 取任务。
    #[must_use]
    pub fn get(&self, render_id: &str) -> Option<Arc<Mutex<TaskState>>> {
        self.tasks.get(render_id).cloned()
    }

    /// 已知 `renderId`（升序；未知 id 的报错载荷用它给出可自纠的候选）。
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        self.tasks.keys().cloned().collect()
    }

    /// 取走一个任务（仅用于启动线程失败时回滚登记）。
    pub fn remove(&mut self, render_id: &str) -> Option<Arc<Mutex<TaskState>>> {
        self.tasks.remove(render_id)
    }

    /// 渲染队列门（工作线程共享）。
    #[must_use]
    pub fn gate(&self) -> Arc<RenderGate> {
        Arc::clone(&self.gate)
    }

    /// Mark all currently-rendering tasks as orphaned (called on `close_project`).
    pub fn mark_all_orphaned(&self) {
        for task in self.tasks.values() {
            let mut state = lock(task);
            if state.is_rendering() {
                state.orphaned = true;
            }
        }
    }

    /// Like [`Self::rendering_output_conflict`], but ignores tasks orphaned across a
    /// prior `close_project` (preserving `t20261231_async_render_progress_orphan` while
    /// blocking same-session sync/async path races, `ISS-MYBYIXIT-503A9C`).
    #[must_use]
    pub fn rendering_session_output_conflict(&self, output_path: &str) -> Option<String> {
        let candidate = std::path::Path::new(output_path);
        self.tasks.values().find_map(|task| {
            let state = lock(task);
            let existing = state.output_path.as_deref()?;
            if state.is_rendering()
                && !state.orphaned
                && (existing == output_path
                    || crate::domain::store::paths_refer_to_same_target(
                        std::path::Path::new(existing),
                        candidate,
                    ))
            {
                Some(state.render_id.clone())
            } else {
                None
            }
        })
    }

    /// 仍在 rendering 且输出路径相同的任务 id（同路径并发 async
    /// 渲染的预留检查，ISS-MY9ZCRDH-4963DE）：第二个 start 必须在
    /// 启动时响亮拒绝，不得两 job 都 accepted 后竞态落盘、回执
    /// sha 与文件不符。终态任务不占路径，可重新渲染同路径。
    #[must_use]
    pub fn rendering_output_conflict(&self, output_path: &str) -> Option<String> {
        // ISS-MYCGP87O-D0DB02：候选路径与登记键用同一归一化函数，
        // `./`/`..`/符号链接目录别名与原路径同键，不得绕过预留。
        let candidate = std::path::Path::new(output_path);
        let candidate_key = normalized_output_path_key(candidate);
        self.tasks.values().find_map(|task| {
            let state = lock(task);
            if state.is_rendering()
                && (state.output_path_key.as_ref() == Some(&candidate_key)
                    || state.output_path.as_deref().is_some_and(|existing| {
                        existing == output_path
                            || crate::domain::store::paths_refer_to_same_target(
                                std::path::Path::new(existing),
                                candidate,
                            )
                    }))
            {
                Some(state.render_id.clone())
            } else {
                None
            }
        })
    }

    /// 全部仍在 rendering 的任务披露条目（renderId 升序）。
    #[must_use]
    pub fn pending_entries(&self) -> Vec<Value> {
        self.tasks
            .values()
            .filter_map(|task| lock(task).pending_entry())
            .collect()
    }

    /// 任务数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// 是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }
}

/// 取任务锁；中毒时取回内部值。
pub fn lock(state: &Arc<Mutex<TaskState>>) -> MutexGuard<'_, TaskState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// 把领域失败变成状态里的 `reason`。
#[must_use]
pub fn failure_from_fault(fault: &Fault) -> Value {
    match fault {
        Fault::Domain {
            code,
            message,
            data,
        } => json!({
            "code": code.as_str(),
            "message": message,
            "data": data,
            "correctiveHint": "修正 reason 指向的条件后重新调用 yeban_render_master_start；\
                               这个 renderId 已终止，不能续用。",
        }),
        Fault::Impl { error } => json!({
            "code": "IMPLEMENTATION_ERROR",
            "rpcCode": error.code,
            "message": error.message,
            "data": error.data,
            "correctiveHint": "这是实现级错误；修正后重新调用 yeban_render_master_start。",
        }),
    }
}

/// 后台线程 panic 时的 reason（不允许任务永远停在 `rendering`）。
#[must_use]
pub fn panic_reason() -> Value {
    json!({
        "code": "RENDER_FAILED",
        "message": "render worker panicked before reporting a result",
        "data": {"reason": "renderTaskWorkerPanicked"},
        "correctiveHint": "检查服务端日志后重新调用 yeban_render_master_start；\
                           这个 renderId 已终止，不能续用。",
    })
}

/// 启动线程失败的 reason（登记已回滚，不会留下永远 `rendering` 的假任务）。
#[must_use]
pub fn spawn_failure_reason(message: &str) -> Value {
    json!({
        "code": "RENDER_FAILED",
        "message": message,
        "data": {"reason": "renderTaskSpawnFailed"},
        "correctiveHint": "检查服务端资源后重新调用 yeban_render_master_start。",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_gate_is_fifo_limit_one() {
        let gate = RenderGate::default();
        let info = gate.enqueue("first");
        assert_eq!(info.limit, 1);
        assert_eq!(info.position, Some(0));
        assert!(gate.wait_turn("first"));
        let queued = gate.enqueue("second");
        assert_eq!(queued.limit, 1);
        assert_eq!(queued.running, 1);
        assert_eq!(queued.queued, 1);
        assert_eq!(queued.position, Some(0));
        assert!(gate.cancel_ticket("second"), "queued ticket must cancel");
        assert!(
            !gate.cancel_ticket("second"),
            "already revoked ticket reports false"
        );
        assert_eq!(gate.info_for("second").running, 1);
    }

    #[test]
    fn queued_cancel_is_terminal_and_blocks_late_worker_results() {
        let plan = ContributionsPlan {
            enabled: false,
            extra_renders: 0,
            tracks_total: 0,
        };
        let mut state = TaskState::new("r-cancel".to_owned(), 10, plan);
        state.mark_cancelled();
        assert_eq!(state.state_label(), "cancelled");
        assert_eq!(state.phase_label(), "cancelled");
        let snap = state.snapshot();
        assert_eq!(snap["state"], "cancelled");
        assert_eq!(snap["phase"], "cancelled");
        assert_eq!(snap["reason"]["data"]["reason"], "renderCancelled");
        assert_eq!(snap["reason"]["data"]["fileWritten"], false);
        // late worker callbacks must not overwrite the cancelled terminal state
        state.mark_done(json!({"path": "/must/not/appear"}));
        state.mark_failed(json!({"code": "RENDER_FAILED"}));
        assert_eq!(state.snapshot()["state"], "cancelled");
        assert!(state.snapshot().get("result").is_none());
    }

    #[test]
    fn running_cancel_sets_token_and_late_worker_cannot_revive_or_commit() {
        let plan = ContributionsPlan {
            enabled: false,
            extra_renders: 0,
            tracks_total: 0,
        };
        let mut state = TaskState::new("r-running-cancel".to_owned(), 10, plan);
        state.set_phase(Phase::Master);
        assert!(state.is_rendering());
        state.mark_cancelled();
        assert!(state.cancel_requested());
        assert_eq!(state.state_label(), "cancelled");
        assert_eq!(state.phase_label(), "cancelled");
        let snap = state.snapshot();
        assert_eq!(snap["reason"]["data"]["wasQueued"], false);
        assert_eq!(snap["reason"]["data"]["phaseBefore"], "master");
        assert_eq!(snap["reason"]["data"]["fileWritten"], false);
        // 迟到 worker 的阶段切换/发布守卫/终态回调都不能把 cancelled 翻回去。
        state.set_phase(Phase::Writing);
        assert_eq!(state.phase_label(), "cancelled");
        assert!(!state.begin_commit());
        assert!(!state.is_committing());
        state.mark_done(json!({"path": "/must/not/appear"}));
        state.mark_failed(json!({"code": "RENDER_FAILED"}));
        assert_eq!(state.snapshot()["state"], "cancelled");
        assert!(state.snapshot().get("result").is_none());
    }

    #[test]
    fn begin_commit_is_exclusive_and_refused_after_cancel_request() {
        let plan = ContributionsPlan {
            enabled: false,
            extra_renders: 0,
            tracks_total: 0,
        };
        let mut state = TaskState::new("r-commit-guard".to_owned(), 10, plan.clone());
        state.set_phase(Phase::Writing);
        assert!(state.begin_commit());
        assert!(state.is_committing());
        assert!(!state.begin_commit(), "second commit entry must be refused");

        let mut cancelled = TaskState::new("r-commit-cancel".to_owned(), 10, plan.clone());
        cancelled.set_phase(Phase::Writing);
        cancelled.request_cancel();
        assert!(!cancelled.begin_commit());
        assert!(!cancelled.is_committing());
    }

    #[test]
    fn snapshot_exposes_real_render_progress() {
        let plan = ContributionsPlan {
            enabled: false,
            extra_renders: 0,
            tracks_total: 0,
        };
        let mut state = TaskState::new("r1".to_owned(), 10, plan);
        state.set_progress(40, 100);
        let snapshot = state.snapshot();
        assert_eq!(snapshot["progress"]["doneFrames"], 40);
        assert_eq!(snapshot["progress"]["totalFrames"], 100);
        assert!((snapshot["progress"]["ratio"].as_f64().unwrap() - 0.4).abs() < 1e-9);
        state.mark_done(json!({"ok": true}));
        let done = state.snapshot();
        assert_eq!(done["progress"]["doneFrames"], 100);
        assert_eq!(done["progress"]["ratio"], 1.0);
    }

    #[test]
    fn gate_bounds_concurrency_fifo_and_reports_depth() {
        let gate = Arc::new(RenderGate::new(2));
        // 三张票：前两张可放行，第三张位置 2、队列深度 3。
        assert_eq!(gate.enqueue("a").position, Some(0));
        assert_eq!(gate.enqueue("b").position, Some(1));
        let third = gate.enqueue("c");
        assert_eq!(third.position, Some(2));
        assert_eq!(third.queued, 3);
        assert_eq!(third.limit, 2);
        assert_eq!(third.running, 0);

        // a、b 放行后 running=2，c 仍在队首等待。
        gate.wait_turn("a");
        gate.wait_turn("b");
        let info = gate.info_for("c");
        assert_eq!(info.running, 2);
        assert_eq!(info.queued, 1);
        assert_eq!(info.position, Some(0));
        // 运行中的任务不在队，position 为 None。
        assert_eq!(gate.info_for("a").position, None);

        // c 的工作线程阻塞到有人 release 才放行。
        let (tx, rx) = std::sync::mpsc::channel();
        let worker_gate = Arc::clone(&gate);
        let worker = std::thread::spawn(move || {
            worker_gate.wait_turn("c");
            tx.send(()).unwrap();
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(100))
                .is_err(),
            "c must stay queued while both slots are busy"
        );
        gate.release("a");
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("c admitted after release");
        worker.join().unwrap();
        assert_eq!(gate.info_for("c").running, 2);
        assert_eq!(gate.info_for("c").queued, 0);
    }

    #[test]
    fn gate_cancel_ticket_unblocks_waiter_without_taking_slot() {
        let gate = Arc::new(RenderGate::new(1));
        gate.enqueue("a");
        gate.wait_turn("a");
        gate.enqueue("b");
        let worker_gate = Arc::clone(&gate);
        let worker = std::thread::spawn(move || worker_gate.wait_turn("b"));
        assert!(gate.cancel_ticket("b"));
        assert!(
            !worker.join().unwrap(),
            "revoked waiter must not take a slot"
        );
        // b 被撤销不占位；a 仍是唯一运行者。
        assert_eq!(gate.info_for("b").running, 1);
        assert_eq!(gate.info_for("b").queued, 0);
    }

    #[test]
    fn t2020566_progress_cap_done_frames_and_cancel_code() {
        // ISS-MY9VRIRY-9624B8: frames complete but still rendering must
        // not report 100%.
        let mut state = TaskState::new(
            "r1".to_owned(),
            0,
            ContributionsPlan {
                enabled: false,
                extra_renders: 0,
                tracks_total: 0,
            },
        );
        state.set_phase(Phase::Master);
        state.set_progress(100, 100);
        let snap = state.snapshot();
        assert_eq!(snap["progress"]["finalizing"], json!(true));
        assert!(
            snap["progress"]["percent"].as_f64().unwrap() < 100.0,
            "{snap}"
        );
        // ISS-MY9X1QCN-1A0AD4: done without progress callbacks derives
        // frames from result.
        let mut state2 = TaskState::new(
            "r2".to_owned(),
            0,
            ContributionsPlan {
                enabled: false,
                extra_renders: 0,
                tracks_total: 0,
            },
        );
        state2.mark_done(json!({"frames": 192000}));
        let snap2 = state2.snapshot();
        assert_eq!(snap2["progress"]["doneFrames"], json!(192000));
        assert_eq!(snap2["progress"]["totalFrames"], json!(192000));
        assert_eq!(snap2["progress"]["ratio"], json!(1.0));
        // ISS-MY9X1PK1-4DFF84: cancelled reason code is not RENDER_FAILED.
        let mut state3 = TaskState::new(
            "r3".to_owned(),
            0,
            ContributionsPlan {
                enabled: false,
                extra_renders: 0,
                tracks_total: 0,
            },
        );
        state3.mark_cancelled();
        assert_eq!(
            state3.snapshot()["reason"]["code"],
            json!("RENDER_CANCELLED")
        );
        // ISS-MY9VRJI7-84A508: start queue receipt agrees with master.
        let gate = RenderGate::new(1);
        let receipt = gate.enqueue("only").as_running_receipt();
        assert_eq!(receipt.running, 1);
        assert_eq!(receipt.queued, 0);
        assert_eq!(receipt.position, None);
    }

    #[test]
    fn t2020582_progress_timestamps_track_wall_clock() {
        let plan = ContributionsPlan {
            enabled: false,
            extra_renders: 0,
            tracks_total: 0,
        };
        let started_ms = 1_700_000_000_000;
        let mut state = TaskState::new("r-clock".to_owned(), started_ms, plan);
        state.set_progress(1, 100);
        std::thread::sleep(std::time::Duration::from_millis(35));
        state.set_progress(20, 100);
        let snap = state.snapshot();
        let updated = snap["updatedAtMs"].as_u64().unwrap();
        assert!(
            updated - started_ms >= 25,
            "progress update timestamp must track wall clock, got {}ms: {snap}",
            updated - started_ms
        );
        std::thread::sleep(std::time::Duration::from_millis(35));
        state.mark_done(json!({"frames": 480000}));
        let done = state.snapshot();
        let updated_done = done["updatedAtMs"].as_u64().unwrap();
        assert!(
            updated_done - started_ms >= 55,
            "done timestamp must track wall clock, got {}ms: {done}",
            updated_done - started_ms
        );
        let history = done["phaseHistory"].as_array().unwrap();
        assert!(history.len() >= 2, "{done}");
        let at_ms: Vec<u64> = history
            .iter()
            .map(|step| step["atMs"].as_u64().unwrap())
            .collect();
        assert!(at_ms.windows(2).all(|pair| pair[0] <= pair[1]), "{done}");
        assert!(
            at_ms.last().unwrap() - started_ms >= 55,
            "phaseHistory must use wall clock: {done}"
        );
    }

    #[test]
    fn t2020582_done_frames_are_authoritative_for_fast_cache_path() {
        let plan = ContributionsPlan {
            enabled: false,
            extra_renders: 0,
            tracks_total: 0,
        };
        let mut state = TaskState::new("r-cache".to_owned(), 0, plan);
        // Fast/cache path: stale/partial progress must not win over result.frames.
        state.set_progress(10, 100);
        state.mark_done(json!({"frames": 480000}));
        let snap = state.snapshot();
        assert_eq!(snap["progress"]["doneFrames"], json!(480000));
        assert_eq!(snap["progress"]["totalFrames"], json!(480000));
        assert_eq!(snap["progress"]["ratio"], json!(1.0));
        assert_eq!(snap["progress"]["percent"], json!(100.0));
    }

    #[test]
    fn non_success_terminal_progress_never_reports_completion() {
        // ISS-MYCV03BA-42F93C: write failure after every frame rendered
        // (state=failed, no artifact) must not report the done shape
        // 100%/1.0; cancelled shares the same cap (ISS-MYC4IXLT-917A3B).
        let plan = ContributionsPlan {
            enabled: false,
            extra_renders: 0,
            tracks_total: 0,
        };
        let mut failed = TaskState::new("r-write-failed".to_owned(), 0, plan.clone());
        failed.set_phase(Phase::Writing);
        failed.set_progress(100, 100);
        failed.mark_failed(json!({"code": "IO_ERROR", "message": "read-only directory"}));
        let snap = failed.snapshot();
        assert_eq!(snap["state"], "failed");
        assert_eq!(snap["phase"], "failed");
        // Real rendered frames stay truthful; only completion is withheld.
        assert_eq!(snap["progress"]["doneFrames"], json!(100));
        assert_eq!(snap["progress"]["totalFrames"], json!(100));
        assert_eq!(snap["progress"]["ratio"], json!(0.99));
        assert_eq!(snap["progress"]["percent"], json!(99.0));
        assert_eq!(snap["progress"]["finalizing"], json!(false));
        assert_eq!(snap["reason"]["code"], json!("IO_ERROR"));
        assert!(snap.get("result").is_none());

        let mut cancelled = TaskState::new("r-cancelled-full".to_owned(), 0, plan.clone());
        cancelled.set_phase(Phase::Writing);
        cancelled.set_progress(100, 100);
        cancelled.mark_cancelled();
        let snap = cancelled.snapshot();
        assert_eq!(snap["state"], "cancelled");
        assert_eq!(snap["progress"]["ratio"], json!(0.99));
        assert_eq!(snap["progress"]["percent"], json!(99.0));

        // An early failure keeps its real partial progress, not the cap.
        let mut early = TaskState::new("r-failed-early".to_owned(), 0, plan.clone());
        early.set_progress(40, 100);
        early.mark_failed(json!({"code": "IO_ERROR"}));
        assert_eq!(early.snapshot()["progress"]["percent"], json!(40.0));

        // Contrast: only done reports 100%/1.0.
        let mut done = TaskState::new("r-done-full".to_owned(), 0, plan);
        done.set_progress(100, 100);
        done.mark_done(json!({"frames": 100}));
        let snap = done.snapshot();
        assert_eq!(snap["progress"]["ratio"], json!(1.0));
        assert_eq!(snap["progress"]["percent"], json!(100.0));
    }
}
