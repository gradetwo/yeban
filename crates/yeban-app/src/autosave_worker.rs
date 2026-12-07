//! 草稿写盘的**单通道后台线程**（L-02 / T-FIX-2012209）。
//!
//! # 为什么
//!
//! 修前 `host::autosave_draft_tick` 在 UI 线程上同步做完"打包 + 压缩 + 落盘"：
//! 20 MB 资产工程的一次草稿写盘把当帧 UI 钉住几百毫秒（自动保存 ⇒ 掉帧）。
//! 本模块把**重活**（容器编码 / zstd 压缩 / 原子写）搬到一条常驻工作线程，
//! UI 线程只留"轻量门禁 + 指针克隆 + 投递"。
//!
//! # 单飞口径（single-flight，⛔ 不排队堆积）
//!
//! * 槽位容量 **1**：`pending` 里最多一份还没开工的作业；
//! * 同一时刻最多一份在写（`busy`）；写盘期间新来的快照**直接跳过**并如实记账
//!   （`SkippedInFlight`），⛔ 不排队、⛔ 不叠批；
//! * 还没开工的旧快照被新快照**覆盖**（`Replaced`）—— 最新内容永远优先。
//!
//! # 回传
//!
//! 工作线程只做两件事：写盘、把 [`DraftEvent`] 压进全局事件表。UI 线程用
//! **心跳轮询**（`host::poll_autosave_events`，250 ms）取走事件，更新
//! `last_written`、模块回执与状态行。轮询而非 `invoke_from_event_loop` 的原因：
//! 判据（无事件循环的平台）与产品路径走**同一条**回传，不需要第二套实现。
//!
//! # 边界
//!
//! 线程起不来（`std::thread::Builder::spawn` 失败）⇒ `submit` **本线程内联写**
//! 并把失败原因计入 [`Stats::worker_unavailable`]，⛔ 不把草稿悄悄丢掉。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use yeban_model::container::ProjectArchive;

/// 一次草稿写盘作业（UI 线程打包好的快照）。
pub struct DraftJob {
    /// 草稿落点（`<工程>.yeban.autosave`）。
    pub path: PathBuf,
    /// 单调修订键（见 `UndoPort::revision_key`）：写成功后写回 `last_written`。
    pub revision: String,
    /// 已经打包好的归档（资产字节已按当前引用过滤）。
    pub archive: ProjectArchive,
    /// 提交时刻的恢复候选快照（让路门在**工作线程**上再判一次）。
    pub pending_recovery: Vec<PathBuf>,
    /// 提交时刻的保存代际（见 `autosave::save_generation`）。
    ///
    /// 写盘期间用户可能**手动保存**（那会抬代际并删掉草稿）。工作线程写完回传时，
    /// 若代际已经前进，这份草稿就是"比磁盘工程更旧"的残留 ⇒ 必须丢弃，
    /// ⛔ 不许把它留在磁盘上等下次启动当恢复候选。
    pub generation: u64,
}

/// 写盘结果（工作线程 ⇒ UI 线程）。
#[derive(Debug, Clone)]
pub enum DraftEvent {
    /// 已按原子原语写盘。
    Written {
        /// 最终落点。
        path: PathBuf,
        /// 写成功的那份快照的修订键（写回 `last_written`）。
        revision: String,
        /// 容器字节数（回执用）。
        bytes: usize,
        /// 落盘时的保存代际（回传时与当前代际比对，见 [`DraftJob::generation`]）。
        generation: u64,
    },
    /// 恢复候选未处置 ⇒ 整跳让路（⛔ 没碰文件）。
    Deferred {
        /// 让路的落点。
        path: PathBuf,
        /// 让路的那份快照的修订键（⛔ 不抬基线）。
        revision: String,
        /// 让路时的保存代际。
        generation: u64,
    },
    /// 写盘失败（消息面向用户）。
    Failed {
        /// 目标落点。
        path: PathBuf,
        /// 失败时的保存代际。
        generation: u64,
        /// 失败的那份快照的修订键（⛔ 不抬基线，下一跳还能重试）。
        revision: String,
        /// 面向用户的失败原因。
        message: String,
    },
}

/// 投递结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// 进槽，等工作线程取。
    Accepted,
    /// 覆盖了一份还没开工的旧快照（最新内容优先）。
    Replaced,
    /// 上一份还在写 ⇒ 本跳跳过（⛔ 不排队）。
    SkippedInFlight,
}

/// 单通道后台写盘器的计数读数（回执 / 判据用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// 投递次数（含被跳过与被覆盖）。
    pub submitted: u64,
    /// 覆盖"还没开工"的旧快照次数。
    pub replaced: u64,
    /// 因上一份在写而跳过的次数。
    pub skipped_in_flight: u64,
    /// 写成功次数。
    pub written: u64,
    /// 让路次数。
    pub deferred: u64,
    /// 失败次数。
    pub failed: u64,
    /// 工作线程起不来、退回本线程内联写的次数（>0 即响亮）。
    pub worker_unavailable: u64,
}

struct SlotState {
    pending: Option<DraftJob>,
    busy: bool,
    stats: Stats,
}

struct Slot {
    state: Mutex<SlotState>,
    ready: Condvar,
}

fn slot() -> &'static Arc<Slot> {
    static SLOT: OnceLock<Arc<Slot>> = OnceLock::new();
    SLOT.get_or_init(|| {
        let slot = Arc::new(Slot {
            state: Mutex::new(SlotState {
                pending: None,
                busy: false,
                stats: Stats::default(),
            }),
            ready: Condvar::new(),
        });
        let worker_slot = Arc::clone(&slot);
        match std::thread::Builder::new()
            .name("yeban-draft-writer".to_owned())
            .spawn(move || worker_loop(&worker_slot))
        {
            Ok(_) => WORKER_UP.store(true, Ordering::Release),
            Err(_) => WORKER_UP.store(false, Ordering::Release),
        }
        slot
    })
}

static WORKER_UP: AtomicBool = AtomicBool::new(false);

fn events() -> &'static Mutex<Vec<DraftEvent>> {
    static EVENTS: OnceLock<Mutex<Vec<DraftEvent>>> = OnceLock::new();
    EVENTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // 工作线程 panic 不该让整个自动保存永久失灵：毒锁按值恢复。
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 投递一份快照。返回槽位此刻的处置（见 [`SubmitOutcome`]）。
pub fn submit(job: DraftJob) -> SubmitOutcome {
    let slot = slot();
    let in_flight;
    let outcome = {
        let mut state = lock(&slot.state);
        if state.busy {
            state.stats.submitted += 1;
            state.stats.skipped_in_flight += 1;
            in_flight = true;
            SubmitOutcome::SkippedInFlight
        } else {
            let outcome = if state.pending.is_some() {
                state.stats.replaced += 1;
                SubmitOutcome::Replaced
            } else {
                SubmitOutcome::Accepted
            };
            state.stats.submitted += 1;
            state.pending = Some(job);
            in_flight = false;
            outcome
        }
    };
    if in_flight {
        return outcome;
    }
    if !WORKER_UP.load(Ordering::Acquire) {
        // 线程缺席 ⇒ 本线程写（响亮记账，⛔ 不丢草稿）。
        let mut state = lock(&slot.state);
        let job = state.pending.take();
        state.stats.worker_unavailable += 1;
        state.busy = true;
        drop(state);
        if let Some(job) = job {
            let event = run_job(&job);
            record(&event);
        }
        let mut state = lock(&slot.state);
        state.busy = false;
        return outcome;
    }
    slot.ready.notify_one();
    outcome
}

/// 宿主侧"上一份在写 ⇒ 本跳跳过"的记账入口。
///
/// 宿主在**打包之前**就有 `is_in_flight()` 的轻量门（省掉 20 MiB 指针克隆），
/// 因此那一跳根本不会走到 [`submit`]；跳过次数仍必须如实计入
/// [`Stats::skipped_in_flight`]，否则"到底跳了多少次"在回执里看不见。
pub fn note_skipped_in_flight() {
    let slot = slot();
    let mut state = lock(&slot.state);
    state.stats.submitted += 1;
    state.stats.skipped_in_flight += 1;
}

/// 有没有一份正在写。
#[must_use]
pub fn is_in_flight() -> bool {
    lock(&slot().state).busy
}

/// 等到槽位彻底空（既没有在写、也没有待取）或超时；返回是否真的空。
///
/// 判据用它做**确定性排空**（⛔ 不靠 sleep 猜时长），产品路径不用。
#[must_use]
pub fn wait_until_idle(timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        {
            let state = lock(&slot().state);
            if !state.busy && state.pending.is_none() {
                return true;
            }
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// 槽位统计（回执 / 判据用）。
#[must_use]
pub fn stats() -> Stats {
    lock(&slot().state).stats
}

/// 取走全部已完成事件（UI 线程心跳轮询调用）。
pub fn drain_events() -> Vec<DraftEvent> {
    let mut queue = lock(events());
    std::mem::take(&mut *queue)
}

fn record(event: &DraftEvent) {
    lock(events()).push(event.clone());
}

fn worker_loop(slot: &Arc<Slot>) {
    loop {
        let job = {
            let mut state = lock(&slot.state);
            let job = loop {
                if let Some(job) = state.pending.take() {
                    break job;
                }
                state = slot
                    .ready
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            };
            state.busy = true;
            job
        };
        let event = run_job(&job);
        {
            let mut state = lock(&slot.state);
            match &event {
                DraftEvent::Written { .. } => state.stats.written += 1,
                DraftEvent::Deferred { .. } => state.stats.deferred += 1,
                DraftEvent::Failed { .. } => state.stats.failed += 1,
            }
            state.busy = false;
        }
        record(&event);
    }
}

fn run_job(job: &DraftJob) -> DraftEvent {
    match crate::autosave::save_draft_unless_recovery_pending(
        &job.archive,
        &job.path,
        &job.pending_recovery,
    ) {
        Ok(crate::autosave::DraftSaveOutcome::Written(report)) => DraftEvent::Written {
            path: report.path,
            revision: job.revision.clone(),
            bytes: report.bytes,
            generation: job.generation,
        },
        Ok(crate::autosave::DraftSaveOutcome::Deferred) => DraftEvent::Deferred {
            path: job.path.clone(),
            revision: job.revision.clone(),
            generation: job.generation,
        },
        Err(error) => DraftEvent::Failed {
            path: job.path.clone(),
            revision: job.revision.clone(),
            generation: job.generation,
            message: format!("{error:?}"),
        },
    }
}
