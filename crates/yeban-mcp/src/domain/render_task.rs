//! 异步母带渲染的**任务身份与可续查状态**（`yeban_render_master_start` /

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Map, Value, json};
use yeban_model::YebanProjectV1;

use crate::domain::error::Fault;
use crate::domain::render::RenderRequest;

/// 当前任务阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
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
}

impl Phase {
    /// 对外字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Contributions => "contributions",
            Self::Writing => "writing",
            Self::Done => "done",
            Self::Failed => "failed",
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

    fn cost_note(&self) -> &'static str {
        if self.enabled {
            "contributions=true adds one baseline render plus one mute-one-track render per \
             unmuted non-master track; the master render itself is unchanged. Cost grows with \
             the track count and can exceed a client's request timeout."
        } else {
            "contributions=false: one master render; no per-track contribution renders."
        }
    }

    /// 状态里的 `contributions` 对象。
    #[must_use]
    pub fn to_value(
        &self,
        completed: usize,
        tracks_completed: usize,
        current_track: Option<&str>,
    ) -> Value {
        json!({
            "enabled": self.enabled,
            "mode": if self.enabled { "perTrackRerender" } else { "masterOnly" },
            "extraRenders": self.extra_renders,
            "extraRendersCompleted": completed,
            "tracksTotal": self.tracks_total,
            "tracksCompleted": tracks_completed,
            "currentTrack": current_track,
            "costNote": self.cost_note(),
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
    phase_history: Vec<PhaseStep>,
    result: Option<Value>,
    reason: Option<Value>,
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
            phase: Phase::Master,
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
            phase_history: vec![PhaseStep {
                phase: Phase::Master.as_str(),
                at_ms: now_ms,
            }],
            result: None,
            reason: None,
        }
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

    /// 切换到新阶段（同阶段重复调用不追加历史）。
    pub fn set_phase(&mut self, phase: Phase) {
        if self.phase == phase {
            return;
        }
        self.phase = phase;
        self.updated_at_ms = self.updated_at_ms.saturating_add(1);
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
        self.updated_at_ms = self.updated_at_ms.saturating_add(1);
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
            self.updated_at_ms = self.updated_at_ms.saturating_add(1);
        }
    }

    /// 标记完成，保存与同步渲染同形的 `data`。
    pub fn mark_done(&mut self, result: Value) {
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
        self.reason = Some(reason);
        self.state = "failed";
        self.current_track = None;
        self.set_phase(Phase::Failed);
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
            ),
        );
        let progress_ratio = if self.state == "done" {
            1.0
        } else if self.progress_total_frames > 0 {
            (self.progress_done_frames as f64 / self.progress_total_frames as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        data.insert(
            "progress".to_owned(),
            json!({
                "doneFrames": self.progress_done_frames,
                "totalFrames": self.progress_total_frames,
                "ratio": progress_ratio,
                "percent": progress_ratio * 100.0,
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

/// 会话内的渲染任务表（键 = `renderId`）。
#[derive(Debug, Default)]
pub struct TaskRegistry {
    tasks: BTreeMap<String, Arc<Mutex<TaskState>>>,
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
}
