//! **生产窗口的运行期重投影钩子** —— `ROAD-M4-008` 选项 (a) 的**第 (b) 项**。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::host;
use crate::mcp_mount::{InProcessMcp, ProjectAuthorityHandle, WeakProjectAuthorityHandle};
use crate::ui::MainWindow;
use yeban_mcp::transport::http::ProjectRevisionSink;

/// 一次重投影尝试的读数（判据与日志共用；**不是** `bool`，因为三种结局必须能分开）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionOutcome {
    /// 权威的修订号没有前进 ⇒ 一位没动（常态：只读调用 / 已经投影过这一版）。
    Unchanged,
    /// 权威有新的工程，已经重新投影并注入**这个**活窗口。
    Reprojected {
        /// 投影完之后权威的施加修订号。
        revision: u64,
    },
    /// 权威只有会话状态变化（pending 提案 / 保存落盘等，工程内容未变）：
    /// 已刷新状态栏 dirty/pending 披露与保存回执。
    StateRefreshed {
        /// 权威当前会话状态修订号。
        revision: u64,
    },
    /// 权威的会话没有活跃工程（例如控制面 `yeban_close_project`）⇒ 投影不动。
    NoActiveProject {
        /// 权威当前的施加修订号。
        revision: u64,
    },
    /// 权威服务已经停机（弱句柄升级不到）⇒ **放弃**，并如实报告。
    AuthorityGone,
    /// 窗口已经销毁 ⇒ 放弃。
    WindowGone,
    /// 权威有新版，但**这一帧投影失败** ⇒ 界面仍是旧画面；下一次通知会重试。
    ProjectionFailed {
        /// 失败时权威的施加修订号（失败不推进 `projected`，因此下次会重试）。
        revision: u64,
    },
}

/// **生产窗口**与唯一可变权威之间的投影镜子。
pub struct AuthorityMirror {
    /// 活窗口（弱引用）。
    window: slint::Weak<MainWindow>,
    /// 唯一可变权威（弱引用）。
    authority: WeakProjectAuthorityHandle,
    /// 已经投影过的那一版权威修订号。
    projected: AtomicU64,
    /// 已经刷新过的那一版权威会话状态修订号。
    state_seen: AtomicU64,
    /// 已经展示过的那一版权威 MCP 保存修订号。
    save_seen: AtomicU64,
    /// 判据缝：下一次 `sync_now` 强制走投影失败分支（生产路径永不置位）。
    fail_next_projection: AtomicBool,
    /// `invoke_from_event_loop` 失败时记下的可见回执；下一次 `sync_now` 在 UI 线程展示。
    pending_dispatch_notice: Mutex<Option<String>>,
    /// 调度失败计数（判据读；生产只在日志里看得到，不参与投影决策）。
    dispatch_failures: AtomicU64,
    /// 事件循环合批标记：确保并发/突发 MCP 修改最多只排队 1 个待执行的 UI 重投影闭包。
    dispatch_queued: AtomicBool,
}

impl AuthorityMirror {
    /// 以"当前窗口已经画着权威当前这一版工程"为起点建镜子。
    #[must_use]
    pub fn new(ui: &MainWindow, authority: &ProjectAuthorityHandle) -> Self {
        Self {
            window: slint::ComponentHandle::as_weak(ui),
            authority: authority.downgrade(),
            projected: AtomicU64::new(authority.apply_revision()),
            state_seen: AtomicU64::new(authority.state_revision()),
            save_seen: AtomicU64::new(authority.save_revision()),
            fail_next_projection: AtomicBool::new(false),
            pending_dispatch_notice: Mutex::new(None),
            dispatch_failures: AtomicU64::new(0),
            dispatch_queued: AtomicBool::new(false),
        }
    }

    /// 判据缝：让**下一次** `sync_now` 的投影返回 `Err`（只置位一次，不改生产语义）。
    #[doc(hidden)]
    pub fn fail_next_projection_for_test(&self) {
        self.fail_next_projection.store(true, Ordering::SeqCst);
    }

    /// 判据读：`invoke_from_event_loop` 失败的累计次数。
    #[doc(hidden)]
    #[must_use]
    pub fn dispatch_failures(&self) -> u64 {
        self.dispatch_failures.load(Ordering::SeqCst)
    }

    /// 取走“调度失败”的待展示回执（下一次 `sync_now` 在 UI 线程展示）。
    fn take_pending_dispatch_notice(&self) -> Option<String> {
        self.pending_dispatch_notice
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// 已经投影过的权威修订号（判据用）。
    #[must_use]
    pub fn projected_revision(&self) -> u64 {
        self.projected.load(Ordering::SeqCst)
    }

    /// **重投影钩子的本体**：读权威 → 投影 → 注入**这个**活窗口。
    pub fn sync_now(&self, ui: &MainWindow) -> ProjectionOutcome {
        if let Some(notice) = self.take_pending_dispatch_notice() {
            host::report_notice(ui, &notice, true);
        }
        let authority = some_or_return!(self.authority.upgrade(), ProjectionOutcome::AuthorityGone);
        let revision = authority.apply_revision();
        let state_revision = authority.state_revision();
        let needs_projection = self.projected.load(Ordering::SeqCst) < revision;
        let needs_state = self.state_seen.load(Ordering::SeqCst) < state_revision;
        if !needs_projection && !needs_state {
            return ProjectionOutcome::Unchanged;
        }
        if !needs_projection {
            if !authority.has_project() {
                return ProjectionOutcome::NoActiveProject { revision };
            }
            host::apply_proposal_drawer(
                ui,
                &crate::proposals::ProposalSource::from_authority(&authority),
                host::DrawerIntent::default(),
            );
            self.refresh_authority_save_status(ui, &authority);
            self.state_seen.store(state_revision, Ordering::SeqCst);
            return ProjectionOutcome::StateRefreshed {
                revision: state_revision,
            };
        }
        let fail_next = self.fail_next_projection.swap(false, Ordering::SeqCst);
        let projection = if fail_next {
            if !authority.has_project() {
                return ProjectionOutcome::NoActiveProject { revision };
            }
            Err(crate::bridge::BridgeError::ZeroTicksPerPixel)
        } else {
            some_or_return!(
                authority.with_project(|project| host::project_with_view_state(project, ui)),
                ProjectionOutcome::NoActiveProject { revision }
            )
        };
        match projection {
            Ok(view) => {
                let scroll_x = ui.get_roll_scroll_x();
                host::apply_view(
                    ui,
                    &view,
                    slint::ComponentHandle::window(ui).size().width as f32,
                    scroll_x,
                );
                host::apply_proposal_drawer(
                    ui,
                    &crate::proposals::ProposalSource::from_authority(&authority),
                    host::DrawerIntent::default(),
                );
                self.refresh_authority_save_status(ui, &authority);
                self.projected.store(revision, Ordering::SeqCst);
                self.state_seen.store(state_revision, Ordering::SeqCst);
                ProjectionOutcome::Reprojected { revision }
            }
            Err(error) => {
                let notice = format!(
                    "[重投影] 会话侧已改工程（修订 {revision}），但这一帧没能画出来：{error}。\
                     界面仍停在旧画面；可手动刷新或稍后重试。"
                );
                eprintln!("[yeban-app] {notice}");
                host::report_notice(ui, &notice, true);
                ProjectionOutcome::ProjectionFailed { revision }
            }
        }
    }

    /// 权威状态变化后刷新保存状态栏：MCP 保存落盘则记账保存点并显示保存回执，
    /// 其余（编辑 / pending 提案 / 合并 / 拒绝）按当前文档与提案账本判脏。
    fn refresh_authority_save_status(&self, ui: &MainWindow, authority: &ProjectAuthorityHandle) {
        let save_revision = authority.save_revision();
        let saved_now = save_revision > self.save_seen.load(Ordering::SeqCst);
        let port = crate::undo::UndoPort::from_authority(authority.clone());
        if saved_now {
            self.save_seen.store(save_revision, Ordering::SeqCst);
            // 保存之后又发生过其它变更（合批送达）⇒ 不能把当前状态记成保存点。
            if authority.is_dirty() {
                host::refresh_save_status_from_authority(ui, &port, true);
                return;
            }
            let (display, graph) = port.display_and_graph();
            let effective =
                crate::dirty_guard::effective_undo_position(&graph, display.head, display.undone);
            crate::dirty_guard::mark_saved_at(display.head, effective);
            crate::dirty_guard::mark_saved_fingerprint(port.fingerprint());
            crate::dirty_guard::mark_saved_proposals_digest(Some(port.proposals_digest()));
            if let Some(snapshot) = port.project_snapshot_arc() {
                host::remember_saved_project(snapshot);
            }
            if let Some(path) = authority.active_path() {
                crate::autosave::set_current_target(Some(path.clone()));
                let outcome = crate::save_action::SaveOutcome::Saved {
                    path,
                    bytes: authority.last_saved_bytes().unwrap_or(0),
                    by_authority: true,
                    missing: Vec::new(),
                    warning: None,
                };
                host::apply_save_outcome(ui, &outcome);
            } else {
                host::refresh_save_status_after_edit(ui, &port);
            }
            return;
        }
        host::refresh_save_status_from_authority(ui, &port, authority.is_dirty());
    }

    /// 同一件事的**弱**形态（给已经 marshal 到 UI 线程的闭包用）。
    #[must_use]
    pub fn sync_weak(&self) -> ProjectionOutcome {
        match self.window.upgrade() {
            Some(ui) => self.sync_now(&ui),
            None => ProjectionOutcome::WindowGone,
        }
    }

    /// **生产驱动**：造出装到控制面上的那个修订号观察者（突发修改自动合批为单次 UI 帧重投影）。
    #[must_use]
    pub fn event_loop_sink(mirror: &Arc<Self>) -> ProjectRevisionSink {
        let mirror = Arc::clone(mirror);
        Arc::new(move |revision: u64| {
            // 通知可能只推进了 state_revision（pending 提案 / 保存），此时 apply 修订号
            // 不变，不能按 projected 提前返回；真实是否需要刷新由 sync_now 读权威判定。
            if mirror
                .dispatch_queued
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return;
            }
            let queued = Arc::clone(&mirror);
            if let Err(error) = slint::invoke_from_event_loop(move || {
                queued.dispatch_queued.store(false, Ordering::Release);
                if let ProjectionOutcome::ProjectionFailed { revision } = queued.sync_weak() {
                    eprintln!(
                        "[yeban-app] 会话侧改工程后重投影失败（修订 {revision}），\
                         错误级回执已写进窗口"
                    );
                }
            }) {
                mirror.dispatch_queued.store(false, Ordering::Release);
                let notice = format!(
                    "[重投影] 会话侧已改工程（修订 {revision}），但无法把这次刷新送到 UI 线程：\
                     {error}。界面可能仍停在旧画面；可手动刷新或稍后重试。"
                );
                eprintln!("[yeban-app] {notice}");
                mirror.dispatch_failures.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut slot) = mirror.pending_dispatch_notice.lock() {
                    *slot = Some(notice);
                }
            }
        })
    }

    /// **生产路径的安装点**：建镜子 + 把它的观察者装到控制面上。
    #[must_use]
    pub fn install(ui: &MainWindow, mount: &InProcessMcp) -> Option<Arc<Self>> {
        let authority = mount.project_authority();
        let mirror = Arc::new(Self::new(ui, &authority));
        if mount.set_project_revision_sink(Some(Self::event_loop_sink(&mirror))) {
            Some(mirror)
        } else {
            None
        }
    }
}

impl std::fmt::Debug for AuthorityMirror {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuthorityMirror")
            .field("projected", &self.projected.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}
