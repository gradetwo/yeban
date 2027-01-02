//! **用户在界面上按的"保存工程"** —— 一个入口，两条落点（`ROAD-M4-008` 选项 (a)）。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yeban_model::ids::AssetHash;
use yeban_model::project::YebanProjectV1;

#[cfg(feature = "in-process-mcp")]
use crate::save::save_cancelled;
use crate::save::{
    SAVE_CANCELLED_ACTION, SaveError, save_archive_parts_file_cancellable_with_lock,
};
#[cfg(feature = "in-process-mcp")]
use crate::save::{SAVE_DONE_PERCENT, SAVE_PACK_START_PERCENT, report_save_progress};

#[cfg(feature = "in-process-mcp")]
use crate::mcp_mount::ProjectAuthorityHandle;
#[cfg(feature = "in-process-mcp")]
use yeban_mcp::domain::error::Fault;

/// 一个**永远不可能被构造**的类型：`in-process-mcp` 关着时"控制面权威"不存在
#[cfg(not(feature = "in-process-mcp"))]
#[derive(Debug, Clone, Copy)]
pub enum AuthorityHandle {}

/// `dispatch_save` 的权威参数类型：有 feature 时是那个句柄，没有时是上面的占位类型。
#[cfg(feature = "in-process-mcp")]
type AuthorityParam<'a> = Option<&'a ProjectAuthorityHandle>;
/// `dispatch_save` 的权威参数类型（默认构建：永远是 `None`）。
#[cfg(not(feature = "in-process-mcp"))]
type AuthorityParam<'a> = Option<&'a AuthorityHandle>;

/// 一次保存请求：**目标路径** + "若没有权威时写哪一份归档"。
#[derive(Debug, Clone)]
pub struct SaveRequest {
    /// 保存目标。`None` = 这个会话没有磁盘对应物。
    pub target: Option<PathBuf>,
    /// 要写出的工程 —— **只在没有权威时**使用（有权威时字节由权威自己产出）。
    project: ProjectSource,
    /// 提交图谱（`history.dag`）的字节；空 = "这份文档没有历史"。
    history_dag: Vec<u8>,
    /// 提案段（`proposals.json`）的原始字节；`None` = 容器里没有提案段。
    proposals: Option<Vec<u8>>,
    /// 会话资产池，`(AssetHash, 共享字节)` 的序列，按哈希升序（P1-B 零深拷贝直传）。
    assets: Vec<(AssetHash, std::sync::Arc<Vec<u8>>)>,
    /// 内嵌的用户预制，`(名, 字节)` 的序列，按名升序。
    embedded_presets: Vec<(String, Vec<u8>)>,
    /// T-FIX-2021002：会话来自缺少 `proposals.json` 成员的旧格式草稿 ⇒
    /// 覆盖仍有 open 提案的目标工程前必须在后台核对并响亮拒绝。
    /// `Some(flag)` 与 `UndoPort` 共享；成功保存后清 false 免重复扫描。
    recovery_missing_proposals_guard: Option<Arc<AtomicBool>>,
}

/// 要写出的工程从哪来（T-FIX-457）。
#[derive(Debug, Clone)]
enum ProjectSource {
    /// 调用方自有的一份工程（装箱：`YebanProjectV1` 很大，裸放会触发
    Owned(Box<YebanProjectV1>),
    /// 与活会话共享的一份工程（[`SaveRequest::new_shared`]）。
    Shared(crate::undo::SharedProject),
}

impl SaveRequest {
    /// 有目标路径的请求：图谱与资产池留空。
    #[must_use]
    pub fn new(target: PathBuf, project: YebanProjectV1) -> Self {
        Self::with_history_dag(target, project, Vec::new())
    }

    /// 有目标路径、**共享活会话那一份工程**的请求（T-FIX-457）。
    #[must_use]
    pub fn new_shared(target: PathBuf, project: crate::undo::SharedProject) -> Self {
        Self {
            target: Some(target),
            project: ProjectSource::Shared(project),
            history_dag: Vec::new(),
            proposals: None,
            assets: Vec::new(),
            embedded_presets: Vec::new(),
            recovery_missing_proposals_guard: None,
        }
    }

    /// 共享形态时拿回那一份句柄（判据用：`SharedProject::ptr_eq` 断言共享）。
    #[must_use]
    pub fn project_shared(&self) -> Option<crate::undo::SharedProject> {
        match &self.project {
            ProjectSource::Shared(shared) => Some(shared.clone()),
            ProjectSource::Owned(_) => None,
        }
    }

    /// 借用要写出的工程跑一次闭包（序列化只读这份借用）。
    fn with_project_borrowed<R>(&self, f: impl FnOnce(&YebanProjectV1) -> R) -> R {
        match &self.project {
            ProjectSource::Owned(project) => f(project),
            ProjectSource::Shared(shared) => f(&shared.borrow()),
        }
    }

    /// ⭐ T-FIX-287：**这次保存写出的那一份工程**（Logic Compare 的参考侧）。
    ///
    /// T-FIX-2019839：移动语义——自有形态直接把装箱工程转成 `Arc`
    /// （零拷贝），共享形态只搬快照计数；不再为保存点登记整份克隆。
    /// 调用后请求内的工程被取走，只能在落盘完成、请求不再使用时调用。
    #[must_use]
    pub fn into_saved_snapshot(self) -> std::sync::Arc<YebanProjectV1> {
        match self.project {
            ProjectSource::Owned(project) => std::sync::Arc::from(project),
            ProjectSource::Shared(shared) => shared.snapshot(),
        }
    }

    /// 有目标路径、且**带着提交图谱**（`history.dag` 的字节）的请求。
    #[must_use]
    pub fn with_history_dag(
        target: PathBuf,
        project: YebanProjectV1,
        history_dag: Vec<u8>,
    ) -> Self {
        Self {
            target: Some(target),
            project: ProjectSource::Owned(Box::new(project)),
            history_dag,
            proposals: None,
            assets: Vec::new(),
            embedded_presets: Vec::new(),
            recovery_missing_proposals_guard: None,
        }
    }

    /// ⭐ 有目标路径、**提交图谱**与**会话资产池**的请求（任务单 `#132`）。
    #[must_use]
    pub fn with_history_dag_and_assets(
        target: PathBuf,
        project: YebanProjectV1,
        history_dag: Vec<u8>,
        assets: Vec<(AssetHash, Vec<u8>)>,
    ) -> Self {
        Self::with_history_dag_and_shared_assets(
            target,
            project,
            history_dag,
            assets
                .into_iter()
                .map(|(hash, bytes)| (hash, std::sync::Arc::new(bytes)))
                .collect(),
        )
    }

    /// ⭐ P1-B 零深拷贝共享资产形态：直接借用 `Arc<Vec<u8>>` 写出，避免保存热路径克隆音频字节。
    #[must_use]
    pub fn with_history_dag_and_shared_assets(
        target: PathBuf,
        project: YebanProjectV1,
        history_dag: Vec<u8>,
        assets: Vec<(AssetHash, std::sync::Arc<Vec<u8>>)>,
    ) -> Self {
        Self {
            target: Some(target),
            project: ProjectSource::Owned(Box::new(project)),
            history_dag,
            proposals: None,
            assets,
            embedded_presets: Vec::new(),
            recovery_missing_proposals_guard: None,
        }
    }

    /// 显式接收保存时要内嵌的用户预制（T-FIX-808）。
    #[must_use]
    pub fn with_embedded_presets(mut self, embedded_presets: Vec<(String, Vec<u8>)>) -> Self {
        self.embedded_presets = embedded_presets;
        self
    }

    /// 标记本次保存来自缺少 `proposals.json` 的旧格式恢复草稿（T-FIX-2021002）：
    /// 写盘前在后台核对目标工程是否仍有 open 提案，命中则拒绝覆盖。
    #[must_use]
    pub fn with_recovery_missing_proposals_guard(mut self, enabled: bool) -> Self {
        self.recovery_missing_proposals_guard = Some(Arc::new(AtomicBool::new(enabled)));
        self
    }

    /// 同 [`Self::with_recovery_missing_proposals_guard`]，但共享会话语义上的
    /// 守卫标记（首次成功保存后由保存线程清掉，后续保存不再重扫目标）。
    #[must_use]
    pub fn with_recovery_missing_proposals_guard_flag(
        mut self,
        flag: Option<Arc<AtomicBool>>,
    ) -> Self {
        self.recovery_missing_proposals_guard = flag;
        self
    }

    /// 当前请求带的内嵌预制（判据读回；不在保存路径上使用）。
    #[must_use]
    pub fn embedded_presets(&self) -> &[(String, Vec<u8>)] {
        &self.embedded_presets
    }

    /// 显式接收保存时要保留的未合并提案段（`proposals.json` 原始字节，T-FIX-2004527）。
    #[must_use]
    pub fn with_proposals(mut self, proposals: Option<Vec<u8>>) -> Self {
        self.proposals = proposals;
        self
    }

    /// 当前请求带的提案段原始字节（判据读回）。
    #[must_use]
    pub fn proposals(&self) -> Option<&[u8]> {
        self.proposals.as_deref()
    }
}

/// 一次用户保存的结果（**界面拿它渲染状态文本**，不是内部日志）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    /// 真的落盘了：`bytes` 字节写到 `path`。
    Saved {
        /// 最终落点。
        path: PathBuf,
        /// 写出的容器字节数。
        bytes: usize,
        /// `true` = 走的是控制面会话（`ProjectAuthorityHandle::save_to`）；
        by_authority: bool,
        /// T-FIX-154：本次保存遇到的缺失样本（"reason: detail" 逐条），来自
        missing: Vec<String>,
        /// T-FIX-324：持久化警告（"已提交但目录项未确认持久化"）；完全落盘时为 [`Option::None`]。
        warning: Option<String>,
    },
    /// T-FIX-2019631：用户在保存 worker 期间点了取消，安全点停下，
    /// **什么都没写**（临时文件已删、目标一位不动）。不是失败：界面
    /// 响亮显示已取消，脏标记不得清。越过原子重命名提交点后取消
    /// 不再生效，结局如实是 [`SaveOutcome::Saved`]。
    Cancelled {
        /// 本来要写的目标（回执点名用）。
        path: PathBuf,
    },
    /// 拒绝了 / 失败了，且**什么都没写**。`stage` 是本模块自己的分类（判据与界面都读它）。
    Failed {
        /// 失败发生在哪一步（本地写 / 权威会话 / 没有目标）。
        stage: SaveStage,
        /// 失败种类（界面据此给专门的下一步指引，T-FIX-2019363）。
        kind: SaveFailureKind,
        /// 给用户看的完整原因。
        message: String,
    },
}

impl SaveOutcome {
    /// 这次保存真的落盘了吗。
    #[must_use]
    pub const fn succeeded(&self) -> bool {
        matches!(self, Self::Saved { .. })
    }
}

/// [`SaveOutcome::Failed`] 发生在哪一步。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveStage {
    /// 这个会话没有磁盘对应物（`.yeban` 内存样本）⇒ 不猜文件名。
    NoTarget,
    /// 权威会话拒绝了（只读形态 / 落盘失败）。
    Authority,
    /// 本地原子写拒绝了（`.yeban.lock` 被占 / 容器被拒 / I/O）。
    Local,
    /// 保存前收集被引用用户预制失败（缺副本 / 用户库没有 / 超限）。
    EmbeddedPresets,
}

/// [`SaveOutcome::Failed`] 的种类：界面下一步指引的唯一分流口径（T-FIX-2019363）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveFailureKind {
    /// 写盘被系统拒绝（`PermissionDenied`，目标目录只读/受保护）⇒
    /// 下一步指引查目录可写、换用户可写目录，绝不误导成文件占用。
    PermissionDenied,
    /// 其余失败（锁占用 / 容器被拒 / 无目标 / 权威拒绝…）⇒ 通用下一步指引。
    Other,
}

/// **用户按保存**的唯一下发点：按"谁是写者"把这次请求送到唯一正确的落点。
///
/// `progress`（T-FIX-2015927）：可选的保存进度钩子，收到打包/写盘阶段百分比
/// （0..=100，单调不降）；本地路径报打包/写盘阶段，权威会话路径至少报起止。
/// 钩子在保存 worker 线程上触发，须自行把 UI 更新发回 UI 线程。
#[must_use]
pub fn dispatch_save(
    request: &SaveRequest,
    authority: AuthorityParam<'_>,
    progress: Option<&(dyn Fn(u8) + Send)>,
) -> SaveOutcome {
    dispatch_save_impl(request, authority, progress, None)
}

/// T-FIX-2019631：带取消标志的保存下发（保存 worker 用）。本地路径
/// 取消在打包/写盘/重命名前的安全点生效；权威会话路径是单次同步
/// 调用，只能在开始前取消——开始后点了取消，保存照常完成并如实报
/// [`SaveOutcome::Saved`]，绝不冒充已取消。
#[must_use]
pub fn dispatch_save_cancellable(
    request: &SaveRequest,
    authority: AuthorityParam<'_>,
    progress: Option<&(dyn Fn(u8) + Send)>,
    cancel: &std::sync::atomic::AtomicBool,
) -> SaveOutcome {
    dispatch_save_impl(request, authority, progress, Some(cancel))
}

#[cfg_attr(not(feature = "in-process-mcp"), allow(unused_variables))]
fn dispatch_save_impl(
    request: &SaveRequest,
    authority: AuthorityParam<'_>,
    progress: Option<&(dyn Fn(u8) + Send)>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> SaveOutcome {
    let Some(target) = request.target.as_deref() else {
        return SaveOutcome::Failed {
            stage: SaveStage::NoTarget,
            kind: SaveFailureKind::Other,
            message: "未配置保存路径（这个会话没有磁盘对应物；`--save-as <path>` \
                      可以把当前工程另存为一个容器）"
                .to_owned(),
        };
    };
    // T-FIX-2021002：旧格式草稿缺 proposals.json 时，覆盖仍有 open 提案的
    // 目标工程前必须响亮拒绝（后台保存线程执行检查，绝不静默删提案）。
    let guard_active = request
        .recovery_missing_proposals_guard
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed));
    if guard_active
        && crate::open::pending_proposal_count(request.proposals.as_deref()) == 0
        && target.is_file()
    {
        let stage = if authority.is_some() {
            SaveStage::Authority
        } else {
            SaveStage::Local
        };
        match crate::open::project_file_pending_proposal_count(target) {
            Ok(count) if count > 0 => {
                return SaveOutcome::Failed {
                    stage,
                    kind: SaveFailureKind::Other,
                    message: crate::open::draft_missing_proposals_conflict_message(
                        count,
                        crate::host::current_language(),
                    ),
                };
            }
            Ok(_) => {}
            Err(error) => {
                return SaveOutcome::Failed {
                    stage,
                    kind: SaveFailureKind::Other,
                    message: format!(
                        "保存被拒：无法检查目标工程 {} 是否仍有未合并提案（{error}）；为防静默删除 proposals.json，本次一个字节都没写。",
                        target.display()
                    ),
                };
            }
        }
    }
    #[cfg(feature = "in-process-mcp")]
    if let Some(authority) = authority {
        let same_as_active = authority
            .active_path()
            .is_some_and(|active| active == target);
        if !authority.is_writable() && same_as_active {
            return SaveOutcome::Failed {
                stage: SaveStage::Authority,
                kind: SaveFailureKind::Other,
                message: format!(
                    "当前工程以只读方式打开，不能直接覆盖原文件；请使用「另存为」保存到新路径。目标 {}",
                    target.display()
                ),
            };
        }
        if save_cancelled(cancel) {
            return SaveOutcome::Cancelled {
                path: target.to_owned(),
            };
        }
        report_save_progress(progress, SAVE_PACK_START_PERCENT);
        return match authority.save_to(target) {
            Ok(saved) => {
                report_save_progress(progress, SAVE_DONE_PERCENT);
                if let Some(flag) = request.recovery_missing_proposals_guard.as_ref() {
                    flag.store(false, Ordering::Relaxed);
                }
                SaveOutcome::Saved {
                    path: saved.path,
                    bytes: saved.bytes,
                    by_authority: true,
                    missing: saved
                        .missing_samples
                        .iter()
                        .map(|item| format!("{}: {}", item.reason, item.detail))
                        .collect(),
                    warning: saved.durability_warning.clone(),
                }
            }
            Err(fault) => SaveOutcome::Failed {
                stage: SaveStage::Authority,
                kind: SaveFailureKind::Other,
                message: format!(
                    "保存被权威会话拒绝（目标 {}）: {}",
                    target.display(),
                    render_fault(&fault)
                ),
            },
        };
    }
    let outcome = request.with_project_borrowed(|project| {
        crate::project_lock::with_session_lock_for(target, |held_lock| {
            save_archive_parts_file_cancellable_with_lock(
                project,
                &request.history_dag,
                &request.assets,
                request.proposals.as_deref(),
                &request.embedded_presets,
                target,
                held_lock,
                progress,
                cancel,
            )
        })
    });
    match outcome {
        Ok(report) => {
            if let Some(flag) = request.recovery_missing_proposals_guard.as_ref() {
                flag.store(false, Ordering::Relaxed);
            }
            SaveOutcome::Saved {
                missing: Vec::new(),
                path: report.path,
                bytes: report.bytes,
                by_authority: false,
                warning: report.durability.warning().map(str::to_owned),
            }
        }
        Err(error)
            if matches!(
                &error,
                SaveError::Io { action, .. } if action.as_ref() == SAVE_CANCELLED_ACTION
            ) =>
        {
            SaveOutcome::Cancelled {
                path: target.to_owned(),
            }
        }
        Err(error) => SaveOutcome::Failed {
            stage: SaveStage::Local,
            kind: if matches!(error, SaveError::PermissionDenied { .. }) {
                SaveFailureKind::PermissionDenied
            } else {
                SaveFailureKind::Other
            },
            message: format!(
                "本地保存被拒（目标 {}）: {}",
                target.display(),
                render_local_error(&error)
            ),
        },
    }
}

/// 把 `.yeban.lock` 的拒绝原因原样转成人话；`PermissionDenied` 的九语
/// 目录可写人话在 [`SaveError`] 的 `Display` 里，此处原样带出不复述。
fn render_local_error(error: &SaveError) -> String {
    match error {
        SaveError::Locked(hold) => format!(
            "`{}` 被 `.yeban.lock` 建议锁占用 ⇒ 拒绝写入（锁文件 {}，持有者 {}，模式 {}）。\
             另一个 yeban 形态正开着这份工程时这是**正确**行为：请等它退出，\
             或从那个会话里保存（挂载了控制面的 GUI 保存会走那个会话）",
            hold.path.display(),
            hold.lock_file.display(),
            hold.holder,
            hold.holder_mode
                .clone()
                .unwrap_or_else(|| "未知（元数据读不到）".to_owned())
        ),
        other => other.to_string(),
    }
}

/// `Fault` 的两种出口各自如实转达（领域失败给人话 + 契约错误码；实现级状况原样带出）。
#[cfg(feature = "in-process-mcp")]
fn render_fault(fault: &Fault) -> String {
    match fault {
        Fault::Domain {
            code,
            message,
            data,
        } => match data {
            Some(data) => format!("[{code:?}] {message} ({data})"),
            None => format!("[{code:?}] {message}"),
        },
        Fault::Impl { error } => format!("实现级状况: {error:?}"),
    }
}
