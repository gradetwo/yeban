//! 草稿写盘的**单通道后台线程**（L-02 / T-FIX-2012209）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use yeban_model::container::ProjectArchive;

/// 草稿写盘负载：支持把 `history.dag` 编码与音频资产字节物化延后到后台线程，消除 UI 线程卡顿。
pub enum DraftPayload {
    /// 已经打包好的归档。
    Archive(ProjectArchive),
    /// UI 线程仅递交轻量工程快照、`Arc<CommitGraph>` 与 `Arc<Vec<u8>>` 资产引用，
    /// 在后台写盘线程完成 `encode_history_dag` 与字节物化。
    Deferred {
        /// 工程快照。
        project: yeban_model::YebanProjectV1,
        /// 活会话提交图共享引用。
        graph: Arc<yeban_model::CommitGraph>,
        /// 当前撤销步数游标（写入 `history.dag` 的 `saved_undone`）。
        undone: Option<usize>,
        /// 过滤后的音频资产共享引用。
        assets: Vec<(yeban_model::AssetHash, Arc<Vec<u8>>)>,
        /// 当前未合并提案段（`proposals.json` 原始字节；`None` = 本会话无 open 提案）。
        proposals: Option<Vec<u8>>,
    },
}

/// 一次草稿写盘作业（UI 线程提交的快照）。
pub struct DraftJob {
    /// 草稿落点（`<工程>.yeban.autosave`）。
    pub path: PathBuf,
    /// 单调修订键（见 `UndoPort::revision_key`）：写成功后写回 `last_written`。
    pub revision: String,
    /// 待落盘负载（预打包归档或延迟到后台组装的零拷贝引用）。
    pub payload: DraftPayload,
    /// 提交时刻的恢复候选快照（让路门在**工作线程**上再判一次）。
    pub pending_recovery: Vec<PathBuf>,
    /// 提交时刻的保存代际（见 `autosave::save_generation`）。
    pub generation: u64,
    /// 提交时刻的落点代际（见 `autosave::target_epoch`，T-FIX-2019873）：
    /// 写盘前与当前代际比对，切换/恢复后旧工程名下的在途写整份丢弃。
    pub target_epoch: u64,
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
    /// 落点已切换（T-FIX-2019873）：在途写属于旧会话，整份丢弃、
    /// 没碰旧工程名下的任何文件（⛔ 不是失败，也不抬基线）。
    DroppedStaleTarget {
        /// 被丢弃的旧落点。
        path: PathBuf,
        /// 被丢弃快照的修订键。
        revision: String,
        /// 提交时的保存代际。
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
    /// 落点切换后丢弃的在途写次数（T-FIX-2019873）。
    pub dropped_stale_target: u64,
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
        let mut state = lock(&slot.state);
        let job = state.pending.take();
        state.stats.worker_unavailable += 1;
        state.busy = true;
        drop(state);
        if let Some(job) = job {
            let event = run_job(job);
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
        let event = run_job(job);
        {
            let mut state = lock(&slot.state);
            match &event {
                DraftEvent::Written { .. } => state.stats.written += 1,
                DraftEvent::Deferred { .. } => state.stats.deferred += 1,
                DraftEvent::DroppedStaleTarget { .. } => state.stats.dropped_stale_target += 1,
                DraftEvent::Failed { .. } => state.stats.failed += 1,
            }
            state.busy = false;
        }
        record(&event);
    }
}

fn run_job(job: DraftJob) -> DraftEvent {
    // T-FIX-2019873：草稿写绑定提交时的会话落点。切换工程/恢复草稿后
    // 落点代际已抬，旧工程名下的在途写不得落盘（跨工程残留的写出路径
    // 正是这里：作业路径在提交时捕获，写盘在切换之后才发生）。
    if job.target_epoch != crate::autosave::target_epoch() {
        eprintln!(
            "[autosave] 落点已切换，丢弃旧会话在途草稿写: {}",
            job.path.display()
        );
        return DraftEvent::DroppedStaleTarget {
            path: job.path.clone(),
            revision: job.revision.clone(),
            generation: job.generation,
        };
    }
    let outcome = match job.payload {
        DraftPayload::Archive(archive) => crate::autosave::save_draft_unless_recovery_pending(
            &archive,
            &job.path,
            &job.pending_recovery,
        ),
        DraftPayload::Deferred {
            project,
            graph,
            undone,
            assets,
            proposals,
        } => {
            let history_dag = yeban_model::commit::encode_history_dag_with_undone(&graph, undone);
            crate::autosave::save_draft_parts_unless_recovery_pending(
                &project,
                &history_dag,
                &assets,
                proposals.as_deref(),
                &job.path,
                &job.pending_recovery,
            )
        }
    };
    match outcome {
        Ok(crate::autosave::DraftSaveOutcome::Written(report))
            if job.target_epoch != crate::autosave::target_epoch() =>
        {
            // 写盘期间落点切换：刚写出的旧名草稿立即清掉，不留残留。
            let _ = crate::autosave::discard(&report.path);
            eprintln!(
                "[autosave] 写盘期间落点已切换，清掉旧会话草稿: {}",
                report.path.display()
            );
            DraftEvent::DroppedStaleTarget {
                path: report.path,
                revision: job.revision.clone(),
                generation: job.generation,
            }
        }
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

#[cfg(test)]
mod stale_target_tests {
    use super::*;

    /// T-FIX-2019873 判据二（在途写面）：切换落点后，旧工程名下提交的
    /// 在途作业整份丢弃、不产生草稿文件；当前落点的作业照常写出。
    #[test]
    fn in_flight_write_for_previous_target_is_dropped_after_switch() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-stale-target-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let project_a = dir.join("a.yeban");
        let project_b = dir.join("b.yeban");
        let archive = || yeban_model::container::ProjectArchive {
            project: yeban_model::YebanProjectV1::default(),
            history_dag: Vec::new(),
            assets: Vec::new(),
            embedded_presets: Vec::new(),
            proposals: None,
            load_notes: Vec::new(),
        };
        // 会话在 A 时提交作业，随后切换到 B（落点代际抬升）。
        crate::autosave::set_current_target(Some(project_a.clone()));
        let stale_job = DraftJob {
            path: crate::autosave::draft_path(&project_a),
            revision: "rev-a".to_owned(),
            payload: DraftPayload::Archive(archive()),
            pending_recovery: Vec::new(),
            generation: crate::autosave::save_generation(),
            target_epoch: crate::autosave::target_epoch(),
        };
        crate::autosave::set_current_target(Some(project_b.clone()));
        let event = run_job(stale_job);
        assert!(
            matches!(event, DraftEvent::DroppedStaleTarget { .. }),
            "{event:?}"
        );
        assert!(
            !crate::autosave::draft_path(&project_a).exists(),
            "switching must not leave a new draft under the previous project"
        );
        // 当前落点 B 的作业照常写出。
        let live_job = DraftJob {
            path: crate::autosave::draft_path(&project_b),
            revision: "rev-b".to_owned(),
            payload: DraftPayload::Archive(archive()),
            pending_recovery: Vec::new(),
            generation: crate::autosave::save_generation(),
            target_epoch: crate::autosave::target_epoch(),
        };
        let event = run_job(live_job);
        assert!(matches!(event, DraftEvent::Written { .. }), "{event:?}");
        assert!(crate::autosave::draft_path(&project_b).exists());
        crate::autosave::set_current_target(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
