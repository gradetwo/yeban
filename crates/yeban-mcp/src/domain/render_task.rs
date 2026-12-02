//! 异步母带渲染的**任务身份与可续查状态**（`yeban_render_master_start` /
//! `yeban_render_master_status`）。
//!
//! 这不是第二套渲染：后台线程执行的就是 `render::build` ＋ `track_contributions`
//! ＋ 同一次 [`crate::domain::store::write_project_atomic`]。这里只保存**进度与结果**，
//! 因此 `done.result` 与同步 `yeban_render_master` 的 `data` 同形（同路径、同
//! `sha256`、同 `masterDigest`）。
//!
//! ## 为什么存在
//!
//! `contributions:true` 的成本是 `1 + 未静音轨数` 次额外整曲渲染。大型工程会
//! 超过客户端 120 s 超时，而同步工具在超时后**无法判定**服务端仍在跑、已完成
//! 或失败。任务身份让调用方在超时后继续查，而不是整段重渲。
//!
//! ## 状态口径
//!
//! - `state`：`rendering` / `done` / `failed`（任务生命周期）。
//! - `phase`：`master` / `contributions` / `writing` / `done` / `failed`（当前阶段）。
//! - `phaseHistory`：每次阶段切换追加一条 `{phase, atMs}`，因此即使任务很快完成，
//!   调用方仍能看到它经过了哪些阶段。
//! - `contributions.extraRenders`：本次开启了逐轨贡献时**额外**的渲染次数
//!   （1 次基线 ＋ 每条未静音非 master 轨 1 次）；`masterOnly` 时为 0。
//! - `result`：只在该任务 `done` 时出现，与同步 `yeban_render_master` 的 `data` 同形。
//! - `reason`：只在该任务 `failed` 时出现，带 `code` / `message` / `data` /
//!   `correctiveHint`。失败任务**不会**被静默当成成功。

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
            // 1 次基线（所有轨、未静音任意轨都不动）＋ 每条未静音非 master 轨 1 次。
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
///
/// 只在后台线程写入；控制面通过 [`TaskRegistry`] 读取快照。`Mutex` 中毒时
/// [`lock`] 取回内部值（状态字段都是 `Clone` 的普通数据，没有必须放弃的不变量），
/// 不让一次 panic 把任务永久锁死。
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
    phase_history: Vec<PhaseStep>,
    result: Option<Value>,
    reason: Option<Value>,
}

impl TaskState {
    /// 新建一个 `rendering` 任务。
    #[must_use]
    pub fn new(render_id: String, now_ms: u64, contributions: ContributionsPlan) -> Self {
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
            phase_history: vec![PhaseStep {
                phase: Phase::Master.as_str(),
                at_ms: now_ms,
            }],
            result: None,
            reason: None,
        }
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

    /// 标记完成，保存与同步渲染同形的 `data`。
    pub fn mark_done(&mut self, result: Value) {
        self.result = Some(result);
        self.state = "done";
        self.extra_renders_completed = self.contributions.extra_renders;
        self.tracks_completed = self.contributions.tracks_total;
        self.current_track = None;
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
        Value::Object(data)
    }
}

/// 会话内的渲染任务表（键 = `renderId`）。
///
/// 这是**会话运行态**（不是工程文档）：不进 `project.json` / `history.dag`。
/// 打开 / 关闭工程**不清空**它 —— 后台任务可能仍在写盘，清掉会让调用方永远
/// 查不到自己的任务；终态记录保留给超时后的续查。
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
