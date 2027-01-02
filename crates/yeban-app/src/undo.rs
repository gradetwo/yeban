//! 撤销的**界面侧**入口 —— ADR-0001 **D45** 的"人按 `Cmd+Z` 真的能撤销"这一半。

#![allow(clippy::module_inception)]

#[path = "../../yeban-mcp/src/undo_session.rs"]
pub mod undo_session;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use yeban_model::{AssetHash, CommitGraph, EntityId, Op, OpOrigin, YebanProjectV1};

#[cfg(feature = "in-process-mcp")]
use yeban_mcp::domain::error::Fault;
#[cfg(feature = "in-process-mcp")]
use yeban_mcp::domain::{HostAction, HostOutcome};

#[cfg(feature = "in-process-mcp")]
use crate::mcp_mount::ProjectAuthorityHandle;

pub use undo_session::{
    CommitRequest, SharedProject, UndoDisplay, UndoRefusal, UndoSession, UndoState,
    project_fingerprint,
};

/// 打开一个撤销会话（GUI 装配与服务端测试装配共用这一条，`ADR-0057` A）。
pub fn open_undo_session(
    source: &str,
    loaded: &mut cli::Loaded,
    now_ms: u64,
) -> Result<UndoSession, cli::CliError> {
    let project = SharedProject::new(std::mem::take(&mut loaded.archive.project));
    session_from_archive(source, project, &loaded.archive.history_dag, now_ms)
        .map_err(|detail| cli::CliError::Ui { detail })
}

use crate::cli;
use crate::input::{Action, InputContext, LogicalKey, Modifiers, PhysicalKey, Resolution};

/// 界面上的撤销类动作（**全部**撤销入口都归到这里）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAction {
    /// `[D56]` 人工导出诊断包（把调试信息与相关文件打包, 供复现排查）。
    ExportDiagnostics {
        /// 用户显式选择是否把工程文档 JSON 放进 `project/`（默认 `false`）。
        include_project: bool,
    },
    /// `[UI-NOTE-003]` 切到某个卷帘工具（**视图状态**；由键盘路径派发，界面侧应用）。
    SelectTool(crate::input::Tool),
    /// `Cmd+Z` / 时光机里的"撤销一步"按钮。
    Undo,
    /// `Cmd+Shift+Z`。
    Redo,
    /// 多步撤销（时光机点击某个节点：回到那个版本）。
    UndoMany(usize),
    /// 多步重做（时光机点击**比当前撤销位置更新**的节点时走到这里）。
    RedoMany(usize),
    /// 打开 / 关闭 / 切换时光机弹窗（只改界面运行态，不动工程）。
    OpenUndoTree,
    /// 关闭时光机弹窗。
    CloseUndoTree,
    /// 切换时光机弹窗。
    ToggleUndoTree,
}

impl UiAction {
    /// 动作名（进动作日志；判据据它断言"点了哪一个"）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::UndoMany(_) => "undo-many",
            Self::RedoMany(_) => "redo-many",
            Self::OpenUndoTree => "open-undo-tree",
            Self::CloseUndoTree => "close-undo-tree",
            Self::ToggleUndoTree => "toggle-undo-tree",
            Self::ExportDiagnostics { .. } => "export-diagnostics",
            Self::SelectTool(_) => "select-tool",
        }
    }
}

/// 键盘策略表 → 界面动作的**唯一**映射。
#[must_use]
pub const fn dispatch_key(action: Action) -> Option<UiAction> {
    match action {
        Action::Undo => Some(UiAction::Undo),
        Action::Redo => Some(UiAction::Redo),
        Action::OpenTimeMachine => Some(UiAction::OpenUndoTree),
        Action::SelectTool(tool) => Some(UiAction::SelectTool(tool)),
        _ => None,
    }
}

/// 键盘事件（**物理码入口**）→ 会话动作：**整条链的唯一落点**。
pub fn perform_key(
    port: &UndoPort,
    context: &InputContext,
    key: PhysicalKey,
    modifiers: Modifiers,
) -> Option<ActionOutcome> {
    perform_logical_key(port, context, key.logical(), modifiers)
}

/// 同 [`perform_key`]，但收的是 **GUI 路径的逻辑键**（`N2` 裁决 (1)）。
pub fn perform_logical_key(
    port: &UndoPort,
    context: &InputContext,
    key: LogicalKey,
    modifiers: Modifiers,
) -> Option<ActionOutcome> {
    match context.resolve_logical(key, modifiers) {
        Resolution::Action(action) => dispatch_key(action).map(|ui_action| port.perform(ui_action)),
        Resolution::PassThrough | Resolution::ConsumedByIme => None,
    }
}

/// 一次动作的后果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionOutcome {
    /// 工程**真的**改动了若干步。
    Changed {
        /// 实际步数。
        steps: usize,
        /// 执行后已撤销的总步数。
        undone_total: usize,
        /// 被处理的 op 变体名。
        op_kinds: Vec<String>,
    },
    /// 被拒绝（工程与游标一位不动）。
    Refused {
        /// 人话原因（来自 [`UndoRefusal`]）。
        detail: String,
    },
    /// 只改了界面运行态（工程与游标都没动）。
    DisplayOnly,
}

/// 最近一次 UI 诊断包导出的**可见回执**（宿主用它上屏，测试用它断言路径与选择一致）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsExport {
    /// `true` = zip 真的落盘。
    pub ok: bool,
    /// 成功时的完整路径（失败时 `None`）。
    pub path: Option<std::path::PathBuf>,
    /// 人话回执：成功含完整路径、字节数与“含/不含工程”，失败含原因。
    pub detail: String,
    /// 用户显式选择是否带工程。
    pub include_project: bool,
    /// 包内是否**真的**出现了 `project/` 条目（由导出结果读回，不信口开河）。
    pub project_included: bool,
}

/// 诊断包导出完成时把终态回执送回 UI 的接收器（LAT-U16）。
#[derive(Clone)]
pub struct DiagnosticsExportSink(Arc<dyn Fn(DiagnosticsExport) + Send + Sync>);

impl DiagnosticsExportSink {
    /// 用一个回调构造接收器（宿主接线用）。
    #[must_use]
    pub fn new(sink: Arc<dyn Fn(DiagnosticsExport) + Send + Sync>) -> Self {
        Self(sink)
    }

    /// 把一条终态回执交给宿主。
    fn call(&self, export: DiagnosticsExport) {
        (self.0)(export);
    }
}

impl std::fmt::Debug for DiagnosticsExportSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DiagnosticsExportSink")
            .finish_non_exhaustive()
    }
}

impl ActionOutcome {
    /// `true` = 工程真的被改动了（判据的"真的回退了一版"就是这一条）。
    #[must_use]
    pub const fn changed(&self) -> bool {
        matches!(self, Self::Changed { .. })
    }
}

/// 一次界面动作的**记录**（动作日志的一行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiActionRecord {
    /// 动作名（[`UiAction::name`]）。
    pub action: &'static str,
    /// 后果。
    pub outcome: ActionOutcome,
    /// 动作前的提交身份（活跃分支头；T-FIX-2014084：指纹改提交 id + 修订号判定，
    pub head_before: Option<EntityId>,
    /// 动作后的提交身份。
    pub head_after: Option<EntityId>,
    /// 动作前已撤销步数。
    pub undone_before: usize,
    /// 动作后已撤销步数。
    pub undone_after: usize,
    /// 动作后还能撤销几步（模型读数）。
    pub undoable_after: usize,
    /// 动作前提交数。
    pub commits_before: usize,
    /// 动作后提交数。
    pub commits_after: usize,
    /// 动作后时光机弹窗是否打开。
    pub undo_tree_open: bool,
}

impl UiActionRecord {
    /// `true` = 这一次动作**真的**改了工程（逐字节可验证）。
    #[must_use]
    pub fn changed_project(&self) -> bool {
        self.outcome.changed()
            && (self.head_before, self.commits_before, self.undone_before)
                != (self.head_after, self.commits_after, self.undone_after)
    }
}

/// 从**已读出的归档**开一份撤销会话（`src/main.rs` 的 `run_gui` 与 `src/ui_mcp_serve.rs`
pub fn session_from_archive(
    source: &str,
    project: SharedProject,
    history_dag: &[u8],
    now_ms: u64,
) -> Result<UndoSession, String> {
    let graph = match yeban_model::decode_history_dag(history_dag) {
        Ok(graph) => graph,
        Err(error) => {
            eprintln!(
                "[yeban-app] historyCorruptReset: `{source}` 的 `history.dag` 无法恢复（{error}），已按完好的工程重建空撤销栈"
            );
            None
        }
    };
    match graph {
        Some(graph) => {
            let legacy_no_cursor = graph.saved_undone.is_none();
            match UndoSession::open_with_graph_from_shared(
                source,
                "yeban-app",
                project.clone(),
                graph,
                now_ms,
            ) {
                Ok(session) => Ok(session),
                Err(UndoRefusal::StateMismatch { hint, .. }) if legacy_no_cursor => {
                    // 旧版未持久化撤销游标的工程含值回环时，不阻断打开：降级为新工程的空撤销栈并写日志。
                    eprintln!(
                        "[yeban-app] `{source}` 的旧版 history.dag 游标不可判定，已重置为空撤销栈: {hint}"
                    );
                    UndoSession::open_from_shared(source, "yeban-app", project, now_ms)
                }
                Err(error) => Err(error),
            }
        }
        None => UndoSession::open_from_shared(source, "yeban-app", project, now_ms),
    }
    .map_err(|error| format!("撤销会话无法初始化: {error}"))
}

/// 撤销端口的**后端** —— 决定"这一份工程 / 图谱 / 游标的权威是谁"。
#[derive(Debug)]
enum UndoBackend {
    /// GUI 自己打开的会话（**没有**控制面时的唯一一份）。
    Local(Box<UndoSession>),
    /// 控制面正在服务的那一个 `Domain`（挂载了控制面时的**唯一可变权威**）。
    #[cfg(feature = "in-process-mcp")]
    Authority(ProjectAuthorityHandle),
}

/// 界面动作日志的固定容量。
pub const ACTION_LOG_CAPACITY: usize = 512;

/// `UndoPort::fingerprint` 的修订缓存键：`(保存代际, 分支, 头节点, 撤销步数,
/// 提案段摘要)`。提案段必须进键（T-FIX-2020616）：新建/处置提案不推进头节点，
/// 不进键会命中旧指纹，纯 pending 工程被误判干净、关闭静默丢提案。
type FingerprintCacheKey = (u64, String, Option<EntityId>, usize, String);

/// 提案段摘要：有段为段字节 SHA-256，无段为空字节 SHA-256（与 MCP 领域
/// `proposals_segment_digest` 同口径）。
#[must_use]
pub fn proposals_segment_digest(proposals: Option<&[u8]>) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(proposals.unwrap_or(&[]));
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 文档指纹（T-FIX-2020616）：工程指纹与提案段摘要的合成。未保存保护的
/// 保存点与当前值都必须用这一口径，纯 pending 改动才会被判脏。
#[must_use]
pub fn document_fingerprint(project_fingerprint: &str, proposals: Option<&[u8]>) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(project_fingerprint.as_bytes());
    hasher.update([0u8]);
    hasher.update(proposals_segment_digest(proposals).as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 界面 → 会话的**唯一**入口。
#[derive(Debug)]
pub struct UndoPort {
    session: RefCell<UndoBackend>,
    /// 最近 [`ACTION_LOG_CAPACITY`] 条界面动作（`VecDeque` 充当环形缓冲）。
    actions: RefCell<VecDeque<UiActionRecord>>,
    open: Cell<bool>,
    /// **最近一次提交的来源标记**（`OpOrigin`）。
    last_origin: RefCell<Option<OpOrigin>>,
    /// ⭐ **会话的 CAS 资产池**（容器里 `assets/{sha256}` 的字节；任务单 `#132`）。
    assets: RefCell<Vec<(AssetHash, Arc<Vec<u8>>)>>,
    /// 清理未引用资产移出的字节暂存（2016847）：撤销恢复索引时对账移回池。
    retired_assets: RefCell<Vec<(AssetHash, Arc<Vec<u8>>)>>,
    /// 曾被清理移出的哈希（重做清理时据此把字节再次移出池）。
    retired_hashes: RefCell<std::collections::BTreeSet<AssetHash>>,
    /// ⭐ 工程包内嵌用户预制（T-FIX-806）：打开工程时随归档一起换入，供运行期
    embedded_presets: RefCell<Vec<(String, Vec<u8>)>>,
    /// ⭐ 工程容器里的未合并提案段（`proposals.json` 原始字节，T-FIX-2004527）：
    proposals: RefCell<Option<Vec<u8>>>,
    /// T-FIX-2021002：本次会话是否从一个缺少 `proposals.json` 成员的恢复草稿打开；
    /// 为真时保存前必须在后台核对目标文件是否仍有 open 提案，命中则拒绝覆盖。
    /// 用共享原子标记：保存成功后可清掉，后续保存不再重复扫目标文件。
    recovery_missing_proposals: Arc<AtomicBool>,
    /// 最近一次诊断包导出的可见回执（LAT-U16：工作线程完成时写，UI 线程与判据读）。
    last_diagnostics_export: Arc<Mutex<Option<DiagnosticsExport>>>,
    /// 诊断包导出完成时把终态回执送回 UI 的接收器（LAT-U16；宿主在 `wire_undo`
    diagnostics_export_sink: Mutex<Option<DiagnosticsExportSink>>,
    /// 最近一次诊断包导出工作线程的句柄（LAT-U16；判据用
    diagnostics_export_worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// 最近一次工程指纹缓存（`(保存代际, 分支, 头节点, 撤销步数) -> SHA-256`，命中 O(1) 免整工程序列化）。
    fingerprint_cache: RefCell<Option<(FingerprintCacheKey, String)>>,
    /// ⭐ 判据注入开关（T-FIX-303）：非零 ⇒ 下一次 `commit_ops*` 无条件返回
    #[cfg(feature = "test-support")]
    refuse_next_commit: Cell<bool>,
}

impl UndoPort {
    /// 从一个已打开的会话构造端口（**没有**控制面时的形态）。
    #[must_use]
    pub fn new(session: UndoSession) -> Self {
        Self {
            session: RefCell::new(UndoBackend::Local(Box::new(session))),
            actions: RefCell::new(VecDeque::with_capacity(ACTION_LOG_CAPACITY)),
            open: Cell::new(false),
            last_origin: RefCell::new(None),
            assets: RefCell::new(Vec::new()),
            retired_assets: RefCell::new(Vec::new()),
            retired_hashes: RefCell::new(std::collections::BTreeSet::new()),
            embedded_presets: RefCell::new(Vec::new()),
            proposals: RefCell::new(None),
            recovery_missing_proposals: Arc::new(AtomicBool::new(false)),
            last_diagnostics_export: Arc::new(Mutex::new(None)),
            diagnostics_export_sink: Mutex::new(None),
            diagnostics_export_worker: Mutex::new(None),
            fingerprint_cache: RefCell::new(None),
            #[cfg(feature = "test-support")]
            refuse_next_commit: Cell::new(false),
        }
    }

    /// 以**控制面正在服务的那一个 `Domain`** 为唯一可变权威构造端口
    #[cfg(feature = "in-process-mcp")]
    #[must_use]
    pub fn from_authority(authority: ProjectAuthorityHandle) -> Self {
        Self {
            session: RefCell::new(UndoBackend::Authority(authority)),
            actions: RefCell::new(VecDeque::with_capacity(ACTION_LOG_CAPACITY)),
            open: Cell::new(false),
            last_origin: RefCell::new(None),
            assets: RefCell::new(Vec::new()),
            retired_assets: RefCell::new(Vec::new()),
            retired_hashes: RefCell::new(std::collections::BTreeSet::new()),
            embedded_presets: RefCell::new(Vec::new()),
            proposals: RefCell::new(None),
            recovery_missing_proposals: Arc::new(AtomicBool::new(false)),
            last_diagnostics_export: Arc::new(Mutex::new(None)),
            diagnostics_export_sink: Mutex::new(None),
            diagnostics_export_worker: Mutex::new(None),
            fingerprint_cache: RefCell::new(None),
            #[cfg(feature = "test-support")]
            refuse_next_commit: Cell::new(false),
        }
    }

    /// ⭐ **判据注入**（T-FIX-303）：让**下一次** `commit_ops` / `commit_ops_with_origin`
    #[cfg(feature = "test-support")]
    pub fn refuse_next_commit_for_test(&self) {
        self.refuse_next_commit.set(true);
    }

    /// 用一份归档资产池**替换**会话的池（打开工程 = 新会话 ⇒ 换一池）。
    pub fn replace_assets(&self, assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>) {
        let mut pool: Vec<(AssetHash, Arc<Vec<u8>>)> = assets
            .into_iter()
            .map(|(hash, bytes)| (hash, Arc::new(bytes)))
            .collect();
        pool.sort_by(|left, right| left.0.cmp(&right.0));
        pool.dedup_by(|left, right| left.0 == right.0);
        *self.assets.borrow_mut() = pool;
        self.retired_assets.borrow_mut().clear();
        self.retired_hashes.borrow_mut().clear();
    }

    /// 未引用资产清单（2016847；判定单一定义在 `yeban_model::asset_audit`）。
    #[must_use]
    pub fn unreferenced_assets(&self) -> Vec<yeban_model::asset_audit::UnreferencedAsset> {
        let pool = self.assets.borrow();
        if pool.is_empty() {
            return Vec::new();
        }
        let graph = self.graph_arc();
        self.with_project(|project| {
            yeban_model::asset_audit::unreferenced_assets(
                project,
                Some(&graph),
                pool.iter()
                    .map(|(hash, bytes)| (hash, u64::try_from(bytes.len()).unwrap_or(u64::MAX))),
            )
        })
        .unwrap_or_default()
    }

    /// 清理未引用资产（2016847）：提交 `RemoveAsset`（一步撤销）并把池字节
    /// 移入 retired 暂存；无未引用资产 ⇒ 空操作返回空清单。
    pub fn cleanup_unused_assets(
        &self,
        now_ms: u64,
    ) -> Result<Vec<yeban_model::asset_audit::UnreferencedAsset>, UndoRefusal> {
        let items = self.unreferenced_assets();
        if items.is_empty() {
            return Ok(items);
        }
        let ops: Vec<Op> = self
            .with_project(|project| {
                items
                    .iter()
                    .filter(|item| item.indexed)
                    .filter_map(|item| {
                        project
                            .assets
                            .get(&item.hash)
                            .map(|previous| Op::RemoveAsset {
                                asset_hash: item.hash.clone(),
                                previous_asset: previous.clone(),
                            })
                    })
                    .collect()
            })
            .expect("撤销端口必须有一份工程（权威会话此刻没有活跃工程）");
        if !ops.is_empty() {
            self.commit_ops(now_ms, "cleanup_unused_assets", ops)?;
        }
        let mut pool = self.assets.borrow_mut();
        let mut retired = self.retired_assets.borrow_mut();
        for item in &items {
            if let Some(index) = pool.iter().position(|(hash, _)| hash == &item.hash) {
                let entry = pool.remove(index);
                self.retired_hashes.borrow_mut().insert(item.hash.clone());
                retired.push(entry);
            }
        }
        Ok(items)
    }

    /// 对账 retired 暂存：索引恢复 ⇒ 字节回池；池已有 ⇒ 丢弃暂存副本。
    fn reconcile_retired_assets(&self) {
        if self.retired_assets.borrow().is_empty() && self.retired_hashes.borrow().is_empty() {
            return;
        }
        let _ = self.with_project(|project| {
            let mut pool = self.assets.borrow_mut();
            let mut retired = self.retired_assets.borrow_mut();
            retired.retain(|(hash, _)| !pool.iter().any(|(pool_hash, _)| pool_hash == hash));
            let mut index = 0;
            while index < retired.len() {
                if project.assets.contains_key(&retired[index].0) {
                    let entry = retired.remove(index);
                    pool.push(entry);
                } else {
                    index += 1;
                }
            }
            // 重做清理：索引再次消失且哈希曾被清理 ⇒ 字节再次移出池。
            let retired_hashes = self.retired_hashes.borrow();
            let mut index = 0;
            while index < pool.len() {
                if retired_hashes.contains(&pool[index].0)
                    && !project.assets.contains_key(&pool[index].0)
                {
                    let entry = pool.remove(index);
                    retired.push(entry);
                } else {
                    index += 1;
                }
            }
            pool.sort_by(|left, right| left.0.cmp(&right.0));
        });
    }

    /// 内容寻址登记一份资产字节：同哈希已在池里 ⇒ 不重复登记，返回 `Ok(false)`。
    /// 若进程内权威会话 `put_asset` 失败，直接返回 `Err` 且不写入本地池（避免 150 ms 同步后静默丢失）。
    pub fn try_insert_asset(&self, asset: AssetHash, bytes: Vec<u8>) -> Result<bool, String> {
        #[cfg(feature = "in-process-mcp")]
        if let UndoBackend::Authority(authority) = &*self.session.borrow() {
            authority.put_asset(bytes.clone()).map_err(|error| {
                crate::trf!("权威会话登记资产 {} 失败：{}", asset, format!("{error:?}"))
            })?;
        }
        let mut pool = self.assets.borrow_mut();
        match pool.binary_search_by(|(hash, _)| hash.cmp(&asset)) {
            Ok(_) => Ok(false),
            Err(index) => {
                pool.insert(index, (asset, Arc::new(bytes)));
                Ok(true)
            }
        }
    }

    /// 内容寻址登记一份资产字节：同哈希已在池里或权威写入失败 ⇒ 返回 `false`（失败原因写入 stderr）。
    pub fn insert_asset(&self, asset: AssetHash, bytes: Vec<u8>) -> bool {
        match self.try_insert_asset(asset, bytes) {
            Ok(inserted) => inserted,
            Err(message) => {
                eprintln!("yeban-app: {message}");
                false
            }
        }
    }

    /// 若当前处于进程内 MCP `Authority` 模式，返回权威会话活跃工程路径并同步释放过期启动锁。
    #[cfg(feature = "in-process-mcp")]
    #[must_use]
    pub fn authority_active_path(&self) -> Option<std::path::PathBuf> {
        let backend = self.session.borrow();
        let UndoBackend::Authority(authority) = &*backend else {
            return None;
        };
        let path = authority.active_path();
        authority.release_startup_lock_if_path_changed(path.as_deref());
        path
    }

    /// 池的一份拷贝（保存时交给 [`yeban_model::container::ProjectArchive::assets`]）。
    #[must_use]
    pub fn assets(&self) -> Vec<(AssetHash, Vec<u8>)> {
        self.assets
            .borrow()
            .iter()
            .map(|(hash, bytes)| (hash.clone(), (**bytes).clone()))
            .collect()
    }

    /// 用一份归档的**内嵌用户预制**替换运行期副本（打开工程 = 新会话 ⇒ 换一表）。
    pub fn replace_embedded_presets(&self, entries: impl IntoIterator<Item = (String, Vec<u8>)>) {
        let mut presets: Vec<(String, Vec<u8>)> = entries.into_iter().collect();
        presets.sort_by(|left, right| left.0.cmp(&right.0));
        presets.dedup_by(|left, right| left.0 == right.0);
        *self.embedded_presets.borrow_mut() = presets;
    }

    /// 运行期内嵌用户预制的一份拷贝（面板解析 / 保存打包用）。
    #[must_use]
    pub fn embedded_presets(&self) -> Vec<(String, Vec<u8>)> {
        self.embedded_presets.borrow().clone()
    }

    /// 用一份归档的提案段（`proposals.json` 原始字节）替换运行期副本（T-FIX-2004527）。
    pub fn replace_proposals(&self, proposals: Option<Vec<u8>>) {
        *self.proposals.borrow_mut() = proposals;
    }

    /// 标记/清除「本次会话来自缺少 `proposals.json` 的恢复草稿」保存守卫
    /// （T-FIX-2021002）。只在恢复打开路径设置；普通打开/新建一律清除。
    pub fn set_recovery_missing_proposals_guard(&self, enabled: bool) {
        self.recovery_missing_proposals
            .store(enabled, Ordering::Relaxed);
    }

    /// 保存请求共享同一枚守卫标记：首次放行并成功写盘后由保存线程清掉，
    /// 避免无提案工程每次保存都重扫目标容器（T-FIX-2021002）。
    #[must_use]
    pub fn recovery_missing_proposals_guard_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.recovery_missing_proposals)
    }

    /// 当前会话是否带有旧草稿缺提案保存守卫（保存入口把它转成 `SaveRequest` 字段）。
    #[must_use]
    pub fn recovery_missing_proposals_guard(&self) -> bool {
        self.recovery_missing_proposals.load(Ordering::Relaxed)
    }

    /// 当前未合并提案段原始字节（保存 / 另存回写 / 未保存保护用）。
    ///
    /// T-FIX-2020616：挂了控制面时读**权威活段**——进程内 MCP 新建的提案
    /// 只活在权威里，打开时捕获的旧段会让保存回写与判脏都看不见它。
    /// 无控制面时用打开时换入的段。
    #[must_use]
    pub fn proposals(&self) -> Option<Vec<u8>> {
        match &*self.session.borrow() {
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority
                .proposals_segment()
                .unwrap_or_else(|_| self.proposals.borrow().clone()),
            UndoBackend::Local(_) => self.proposals.borrow().clone(),
        }
    }

    /// 当前提案段摘要（未保存保护的提案账本用，见 `dirty_guard`）。
    #[must_use]
    pub fn proposals_digest(&self) -> String {
        proposals_segment_digest(self.proposals().as_deref())
    }

    /// 池里某个哈希的零拷贝共享引用（UI 线程只读探测 / 交给后台线程分析或导出，避免大音频 `memcpy`）。
    #[must_use]
    pub fn asset_bytes_shared(&self, asset: &AssetHash) -> Option<Arc<Vec<u8>>> {
        self.assets
            .borrow()
            .iter()
            .find(|(hash, _)| hash == asset)
            .map(|(_, bytes)| Arc::clone(bytes))
    }

    /// 池里某个哈希的字节（判据 / 渲染读回用；不在池里 ⇒ `None`）。
    #[must_use]
    pub fn asset_bytes(&self, asset: &AssetHash) -> Option<Vec<u8>> {
        self.asset_bytes_shared(asset).map(|bytes| (*bytes).clone())
    }

    /// ⭐ **零拷贝共享版保存资产池**：仅拷贝 `Arc` 指针，把真正的字节物化留给后台保存/自动保存线程，
    /// 避免 UI 线程在包含大音频素材时因数十至数百 MB `memcpy` 出现卡顿。
    #[must_use]
    pub fn assets_for_save_shared(&self) -> Vec<(AssetHash, Arc<Vec<u8>>)> {
        let Some(referenced) = self.with_project(|project| {
            let mut referenced: std::collections::BTreeSet<AssetHash> =
                project.assets.keys().cloned().collect();
            for entry in project.clip_pool.values() {
                if let yeban_model::project::ClipContent::Audio { asset, .. } = &entry.content {
                    referenced.insert(asset.clone());
                }
            }
            for hash in project.embedded_samples.values() {
                if let Ok(parsed) = AssetHash::parse(hash.clone()) {
                    referenced.insert(parsed);
                }
            }
            referenced
        }) else {
            return Vec::new();
        };
        self.assets
            .borrow()
            .iter()
            .filter(|(hash, _)| referenced.contains(hash))
            .map(|(hash, bytes)| (hash.clone(), Arc::clone(bytes)))
            .collect()
    }

    /// ⭐ **保存用的资产池**（T-FIX-1135）：只带回**当前工程文档仍引用**的那些字节，
    #[must_use]
    pub fn assets_for_save(&self) -> Vec<(AssetHash, Vec<u8>)> {
        self.assets_for_save_shared()
            .into_iter()
            .map(|(hash, bytes)| (hash, (*bytes).clone()))
            .collect()
    }

    /// ⭐ **打开一个工程 = 新会话**（任务单 `#93`）—— 把端口里的**本地**会话整体换掉。
    #[allow(clippy::too_many_arguments)]
    pub fn open_project_session(
        &self,
        label: impl Into<String>,
        save_target: Option<&std::path::Path>,
        project: YebanProjectV1,
        assets: Vec<(AssetHash, Vec<u8>)>,
        history_dag: &[u8],
        proposals: Option<&[u8]>,
        now_ms: u64,
    ) -> Result<(), String> {
        let label = label.into();
        #[cfg(feature = "in-process-mcp")]
        {
            let backend = self.session.borrow();
            if let UndoBackend::Authority(authority) = &*backend {
                // T-FIX-2021001：权威会话的落点必须与 GUI 同口径。草稿/恢复路径
                // 不能绑成保存目标本身；能还原原工程时绑定回原路径（从而复用/
                // 校验原工程会话锁），否则以未命名副本打开、首次保存走另存。
                let authority_target = save_target.and_then(|path| {
                    if crate::autosave::is_recovery_session_path(path) {
                        crate::autosave::recovery_original_project_path(path)
                    } else {
                        Some(path.to_path_buf())
                    }
                });
                authority.replace_session(
                    &label,
                    authority_target.as_deref(),
                    project,
                    assets.clone(),
                    proposals,
                )?;
                drop(backend);
                self.clear_actions();
                *self.last_origin.borrow_mut() = None;
                *self.fingerprint_cache.borrow_mut() = None;
                self.open.set(false);
                self.recovery_missing_proposals
                    .store(false, Ordering::Relaxed);
                self.replace_assets(assets);
                return Ok(());
            }
        }
        let shared = SharedProject::new(project);
        let session = session_from_archive(&label, shared, history_dag, now_ms)?;
        let mut backend = self.session.borrow_mut();
        *backend = UndoBackend::Local(Box::new(session));
        drop(backend);
        self.clear_actions();
        *self.last_origin.borrow_mut() = None;
        *self.fingerprint_cache.borrow_mut() = None;
        self.open.set(false);
        self.recovery_missing_proposals
            .store(false, Ordering::Relaxed);
        self.replace_assets(assets);
        Ok(())
    }

    /// 显示态（**模型读数**：能不能撤 / 还能撤几步 / 已撤几步 / 提交数 / 分支）。
    #[must_use]
    pub fn display(&self) -> UndoDisplay {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => session.display(),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => display_from_authority(authority.undo_display()),
        }
    }

    /// 权威工程的**一份快照**（界面重投影用）。
    #[must_use]
    pub fn try_project(&self) -> Option<YebanProjectV1> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => Some((*session.project()).clone()),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.project(),
        }
    }

    /// 当前工程的共享快照（T-FIX-2019839）：本地后端只搬 Arc 计数，
    /// 权威后端把已取到的所有权工程装箱成 Arc；都不在调用线程深拷贝
    /// 之外再复制一份。无活跃工程时 `None`。
    #[must_use]
    pub fn project_snapshot_arc(&self) -> Option<Arc<YebanProjectV1>> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => Some(session.project_shared().snapshot()),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.project().map(Arc::new),
        }
    }

    /// 与会话共享的那一份工程句柄（句柄计数 +1，⛔ 不复制文档）。
    #[must_use]
    pub fn project_shared(&self) -> Option<SharedProject> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => Some(session.project_shared()),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(_) => None,
        }
    }

    /// **借用式读**：`Local` 后端下直接借用工程（⛔ 不 clone），供高频只读路径。
    ///
    /// ⚠ 权威后端下闭包全程持有 `Mutex<Dispatcher>`（非重入）：闭包内**禁止**
    /// 再调用本端口任何会取该锁的方法（`revision_key` / `display` /
    /// `graph_arc` / `try_project` / `with_project` / 提交类方法等），否则
    /// 同线程永久死锁（T-FIX-2020961：框选/toggle 选区回调即由此挂死）。
    /// 需要的修订键等读数必须在进入闭包前算好传入。
    pub fn with_project<R>(&self, f: impl FnOnce(&YebanProjectV1) -> R) -> Option<R> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => Some(f(&session.project())),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.with_project(f),
        }
    }

    /// **非阻塞快照读**（P0-2）：短临界区克隆工程并立即释放 `Dispatcher` 锁；
    /// 若 MCP 正在持锁执行长任务则返回 `None`，调用方可跳过本跳重活而不冻结 UI。
    #[must_use]
    pub fn try_project_nonblocking(&self) -> Option<Option<YebanProjectV1>> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => Some(Some(session.project().clone())),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.try_project_nonblocking(),
        }
    }

    /// 当前会话是否存在活跃工程（`Local` 与 `Authority` 后端均零克隆）。
    #[must_use]
    pub fn has_project(&self) -> bool {
        match &*self.session.borrow() {
            UndoBackend::Local(_) => true,
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.has_project(),
        }
    }

    /// 权威工程的一份拷贝（界面重投影用）。
    #[must_use]
    pub fn project(&self) -> YebanProjectV1 {
        self.try_project()
            .expect("撤销端口必须有一份工程（权威会话此刻没有活跃工程）")
    }

    /// 单调**修订键**（L-02 / T-FIX-2012209）：`<保存代际>:<头节点身份>`。
    #[must_use]
    pub fn revision_key(&self) -> Option<String> {
        let graph = self.graph_arc();
        let branch = graph.active_branch.clone()?;
        let head = graph.branch_head(&branch).ok()?.head;
        Some(format!(
            "{}:{}",
            crate::autosave::save_generation(),
            head.to_canonical_string()
        ))
    }

    /// Shared history snapshot for read-only consumers such as save and recovery.
    #[must_use]
    pub fn graph_arc(&self) -> Arc<CommitGraph> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => session.graph_arc(),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.graph_arc(),
        }
    }

    /// Owned history for callers that need an independent copy.
    #[must_use]
    pub fn graph(&self) -> CommitGraph {
        (*self.graph_arc()).clone()
    }

    /// Reads the cursor and its graph version together.
    pub(crate) fn display_and_graph(&self) -> (UndoDisplay, Arc<CommitGraph>) {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => (session.display(), session.graph_arc()),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => {
                let (display, graph) = authority.undo_display_and_graph();
                (display_from_authority(display), graph)
            }
        }
    }

    /// 当前**文档**指纹（T-FIX-2020616：工程容器 SHA-256 与提案段摘要的
    /// 合成，见 [`document_fingerprint`]；按修订游标 + 提案摘要缓存）。
    /// 纯 pending 改动不推进头节点，但会改变本指纹，未保存保护据此判脏。
    #[must_use]
    pub fn fingerprint(&self) -> Option<String> {
        let display = self.display();
        let proposals = self.proposals();
        let cache_key = (
            crate::autosave::save_generation(),
            display.branch,
            display.head,
            display.undone,
            proposals_segment_digest(proposals.as_deref()),
        );
        if let Some((cached_key, cached_fp)) = self.fingerprint_cache.borrow().as_ref()
            && *cached_key == cache_key
        {
            return Some(cached_fp.clone());
        }
        let project_fp = match &*self.session.borrow() {
            UndoBackend::Local(session) => session.fingerprint().ok(),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority
                .with_project(|project| project_fingerprint(project).ok())
                .flatten(),
        };
        let computed = project_fp.map(|fp| document_fingerprint(&fp, proposals.as_deref()));
        if let Some(ref fp) = computed {
            *self.fingerprint_cache.borrow_mut() = Some((cache_key, fp.clone()));
        }
        computed
    }

    /// 时光机弹窗是否打开（**界面运行态**，不是模型读数）。
    #[must_use]
    pub const fn undo_tree_open(&self) -> bool {
        self.open.get()
    }

    /// 最近一次诊断包导出的可见回执（`None` = 本次进程还没导出过）。
    #[must_use]
    pub fn last_diagnostics_export(&self) -> Option<DiagnosticsExport> {
        self.last_diagnostics_export
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    /// 安装诊断包导出的终态回执接收器（LAT-U16；宿主在 `wire_undo` 里装一次）。
    pub fn set_diagnostics_export_sink(&self, sink: Option<DiagnosticsExportSink>) {
        if let Ok(mut slot) = self.diagnostics_export_sink.lock() {
            *slot = sink;
        }
    }

    /// join 最近一次诊断包导出工作线程；返回 `true` = 这一次确实等到一个刚结束的导出。
    pub fn wait_for_pending_diagnostics_export(&self) -> bool {
        let handle = some_or_return!(
            self.diagnostics_export_worker
                .lock()
                .ok()
                .and_then(|mut slot| slot.take()),
            false
        );
        handle.join().is_ok()
    }

    /// 把一次诊断包导出派到工作线程（LAT-U16）。
    fn spawn_diagnostics_export(&self, project: Option<YebanProjectV1>, include_project: bool) {
        let project = project.map(Arc::new);
        let slot = Arc::clone(&self.last_diagnostics_export);
        let sink = self
            .diagnostics_export_sink
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        let finish = Arc::new(move |export: DiagnosticsExport| {
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(export.clone());
            }
            if let Some(sink) = &sink {
                sink.call(export);
            }
        });
        let finish_for_worker = Arc::clone(&finish);
        let project_for_worker = project.clone();
        let spawn = std::thread::Builder::new()
            .name("diagnostics-export".to_owned())
            .spawn(move || {
                let export =
                    run_diagnostics_export_guarded(project_for_worker.as_deref(), include_project);
                finish_for_worker(export);
            });
        match spawn {
            Ok(handle) => {
                if let Ok(mut worker) = self.diagnostics_export_worker.lock() {
                    *worker = Some(handle);
                }
            }
            Err(error) => {
                eprintln!("[yeban-app] 诊断包导出工作线程启动失败（{error}），本线程内联执行");
                let export = run_diagnostics_export_guarded(project.as_deref(), include_project);
                finish(export);
            }
        }
    }

    /// 动作日志（按发生顺序，最多 [`ACTION_LOG_CAPACITY`] 条）。
    #[must_use]
    pub fn records(&self) -> Vec<UiActionRecord> {
        self.actions.borrow().iter().cloned().collect()
    }

    /// 显式清空动作日志（会话运行态；不影响撤销历史/工程）。
    pub fn clear_actions(&self) {
        self.actions.borrow_mut().clear();
    }

    /// 最近一次动作。
    #[must_use]
    pub fn last_record(&self) -> Option<UiActionRecord> {
        self.actions.borrow().back().cloned()
    }

    /// 未来的**编辑入口**（本线只接线撤销；编辑侧见台账的未实现项）。
    pub fn commit_ops(
        &self,
        now_ms: u64,
        message: &str,
        ops: Vec<Op>,
    ) -> Result<EntityId, UndoRefusal> {
        self.commit_ops_with_origin(now_ms, OpOrigin::UserUi, message, ops)
    }

    /// **最近一次提交的来源标记**（`None` = 本端口还没提交过）。
    #[must_use]
    pub fn last_commit_origin(&self) -> Option<OpOrigin> {
        self.last_origin.borrow().clone()
    }

    /// 与 [`Self::commit_ops`] 相同, 但**显式指定来源标记**（`OpOrigin`）。
    pub fn commit_ops_with_origin(
        &self,
        now_ms: u64,
        origin: OpOrigin,
        message: &str,
        ops: Vec<Op>,
    ) -> Result<EntityId, UndoRefusal> {
        #[cfg(feature = "test-support")]
        if self.refuse_next_commit.replace(false) {
            return Err(UndoRefusal::Model {
                detail: "injected refusal for criteria (test-support)".to_owned(),
            });
        }
        *self.last_origin.borrow_mut() = Some(origin.clone());
        let mut backend = self.session.borrow_mut();
        match &mut *backend {
            UndoBackend::Local(session) => session.commit(CommitRequest {
                now_ms,
                origin,
                message: message.to_owned(),
                ops,
            }),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority
                .apply_host(HostAction::Commit {
                    now_ms,
                    origin,
                    message: message.to_owned(),
                    ops,
                })
                .map_err(refusal_from_fault)
                .and_then(|outcome| {
                    outcome.commit.ok_or_else(|| UndoRefusal::Model {
                        detail: "权威提交成功但没有返回提交身份".to_owned(),
                    })
                }),
        }
    }

    /// 执行一个界面动作，并把结果记进动作日志。
    pub fn perform(&self, action: UiAction) -> ActionOutcome {
        let display_before = self.display();
        let head_before = display_before.head;
        let undone_before = display_before.undone;
        let commits_before = display_before.commit_count;

        let outcome = match action {
            UiAction::SelectTool(_) => ActionOutcome::DisplayOnly,
            UiAction::ExportDiagnostics { include_project } => {
                let project = if include_project {
                    Some(self.project())
                } else {
                    None
                };
                self.spawn_diagnostics_export(project, include_project);
                ActionOutcome::DisplayOnly
            }
            UiAction::Undo => self.undo_steps(1),
            UiAction::UndoMany(steps) => self.undo_steps(steps),
            UiAction::RedoMany(steps) => self.redo_steps(steps),
            UiAction::Redo => self.redo_steps(1),
            UiAction::OpenUndoTree => {
                self.open.set(true);
                ActionOutcome::DisplayOnly
            }
            UiAction::CloseUndoTree => {
                self.open.set(false);
                ActionOutcome::DisplayOnly
            }
            UiAction::ToggleUndoTree => {
                self.open.set(!self.open.get());
                ActionOutcome::DisplayOnly
            }
        };

        self.reconcile_retired_assets();
        let display_after =
            if !outcome.changed() && matches!(&*self.session.borrow(), UndoBackend::Local(_)) {
                display_before
            } else {
                self.display()
            };
        let head_after = display_after.head;
        let mut actions = self.actions.borrow_mut();
        if actions.len() == ACTION_LOG_CAPACITY {
            actions.pop_front();
        }
        actions.push_back(UiActionRecord {
            action: action.name(),
            outcome: outcome.clone(),
            head_before,
            head_after,
            undone_before,
            undone_after: display_after.undone,
            undoable_after: display_after.undoable,
            commits_before,
            commits_after: display_after.commit_count,
            undo_tree_open: self.open.get(),
        });
        drop(actions);
        outcome
    }

    fn undo_steps(&self, steps: usize) -> ActionOutcome {
        if steps == 0 {
            return ActionOutcome::DisplayOnly;
        }
        let mut backend = self.session.borrow_mut();
        match &mut *backend {
            UndoBackend::Local(session) => match session.undo_steps(steps) {
                Ok(outcome) => local_outcome(&outcome),
                Err(refusal) => ActionOutcome::Refused {
                    detail: refusal.to_string(),
                },
            },
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => {
                match authority.apply_host(HostAction::Undo { steps }) {
                    Ok(outcome) => host_outcome(outcome),
                    Err(fault) => ActionOutcome::Refused {
                        detail: refusal_from_fault(fault).to_string(),
                    },
                }
            }
        }
    }

    fn redo_steps(&self, steps: usize) -> ActionOutcome {
        if steps == 0 {
            return ActionOutcome::DisplayOnly;
        }
        let mut backend = self.session.borrow_mut();
        match &mut *backend {
            UndoBackend::Local(session) => match session.redo_steps(steps) {
                Ok(outcome) => local_outcome(&outcome),
                Err(refusal) => ActionOutcome::Refused {
                    detail: refusal.to_string(),
                },
            },
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => {
                match authority.apply_host(HostAction::Redo { steps }) {
                    Ok(outcome) => host_outcome(outcome),
                    Err(fault) => ActionOutcome::Refused {
                        detail: refusal_from_fault(fault).to_string(),
                    },
                }
            }
        }
    }
}

/// 一次诊断包导出的全部重活（LAT-U16：只在工作线程上跑，⛔ 不在 UI 线程上调）。
fn run_diagnostics_export(
    project: Option<&YebanProjectV1>,
    include_project: bool,
) -> DiagnosticsExport {
    let dir = std::env::temp_dir();
    let collected =
        yeban_diagnostics::collect_local_bundle(crate::debug_out::recent_log_entries(), Vec::new());
    let project_files: Vec<(String, Vec<u8>)> = match project {
        Some(project) => match serde_json::to_vec(project) {
            Ok(bytes) => vec![("project.json".to_owned(), bytes)],
            Err(error) => {
                let detail =
                    format!("诊断包导出失败：工程文档序列化失败（{error}）；未写出任何文件");
                eprintln!("{detail}");
                return DiagnosticsExport {
                    ok: false,
                    path: None,
                    detail,
                    include_project,
                    project_included: false,
                };
            }
        },
        None => Vec::new(),
    };
    let inputs = yeban_diagnostics::BundleInputs {
        config_json: Some(&collected.config_json),
        logs: &collected.logs,
        crashes: &collected.crashes,
        project: &project_files,
        ..Default::default()
    };
    match yeban_diagnostics::export_diagnostics(
        &dir,
        inputs,
        yeban_diagnostics::ExportPolicy { overwrite: true },
    ) {
        Ok(report) => {
            let project_included = report
                .entries
                .iter()
                .any(|entry| entry.name.starts_with("project/"));
            let detail = format!(
                "诊断包已写出：{}（{} 字节；{}）",
                report.path.display(),
                report.bytes,
                if project_included {
                    "包含工程文档 JSON"
                } else {
                    "不含工程文件（默认隐私口径）"
                }
            );
            eprintln!("{detail}");
            DiagnosticsExport {
                ok: true,
                path: Some(report.path),
                detail,
                include_project,
                project_included,
            }
        }
        Err(error) => {
            let detail = format!("诊断包导出失败：{error}");
            eprintln!("{detail}");
            DiagnosticsExport {
                ok: false,
                path: None,
                detail,
                include_project,
                project_included: false,
            }
        }
    }
}

/// [`run_diagnostics_export`] 的防 panic 外壳：工作线程里 panic 也要变成一条
fn run_diagnostics_export_guarded(
    project: Option<&YebanProjectV1>,
    include_project: bool,
) -> DiagnosticsExport {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_diagnostics_export(project, include_project)
    }))
    .unwrap_or_else(|_| DiagnosticsExport {
        ok: false,
        path: None,
        detail: "诊断包导出失败：导出工作线程异常中止；未写出任何文件".to_owned(),
        include_project,
        project_included: false,
    })
}

/// 本地会话的一次撤销 / 重做结果 → 界面动作后果。
fn local_outcome(outcome: &undo_session::UndoOutcome) -> ActionOutcome {
    ActionOutcome::Changed {
        steps: outcome.steps,
        undone_total: outcome.undone_total,
        op_kinds: outcome
            .op_kinds
            .iter()
            .map(|kind| (*kind).to_owned())
            .collect(),
    }
}

/// 权威会话的一次撤销 / 重做 / 提交结果 → 界面动作后果。
#[cfg(feature = "in-process-mcp")]
fn host_outcome(outcome: HostOutcome) -> ActionOutcome {
    ActionOutcome::Changed {
        steps: outcome.steps,
        undone_total: outcome.undone_total,
        op_kinds: outcome.op_kinds,
    }
}

/// 权威的显示态（`yeban_mcp` 侧类型）→ 界面侧的同名字段。
#[cfg(feature = "in-process-mcp")]
fn display_from_authority(display: yeban_mcp::undo_session::UndoDisplay) -> UndoDisplay {
    UndoDisplay {
        branch: display.branch,
        branch_present: display.branch_present,
        head: display.head,
        commit_count: display.commit_count,
        first_parent_commits: display.first_parent_commits,
        branch_count: display.branch_count,
        undone: display.undone,
        undoable: display.undoable,
        can_undo: display.can_undo,
        can_redo: display.can_redo,
        history_ops: display.history_ops,
        history_estimated_bytes: display.history_estimated_bytes,
        history_max_commits: display.history_max_commits,
        history_pruned_total: display.history_pruned_total,
    }
}

/// 权威的拒绝（`Fault`）→ 界面侧的 [`UndoRefusal`]（一句人话，原文照传）。
#[cfg(feature = "in-process-mcp")]
fn refusal_from_fault(fault: Fault) -> UndoRefusal {
    match fault {
        Fault::Domain { message, .. } => UndoRefusal::Model { detail: message },
        Fault::Impl { error } => UndoRefusal::Model {
            detail: format!("{error:?}"),
        },
    }
}

#[cfg(test)]
mod document_fingerprint_tests {
    use super::{document_fingerprint, proposals_segment_digest};

    /// T-FIX-2020616：纯 pending 改动（工程指纹不变、提案段变化）必须
    /// 改变文档指纹；提案段回到保存态则指纹复原。
    #[test]
    fn document_fingerprint_tracks_proposals_segment() {
        let project = "a".repeat(64);
        let clean = document_fingerprint(&project, None);
        let pending = document_fingerprint(&project, Some(br#"{"version":1,"proposals":[]}"#));
        assert_ne!(clean, pending);
        assert_eq!(clean, document_fingerprint(&project, None));
        assert_ne!(
            proposals_segment_digest(None),
            proposals_segment_digest(Some(b"segment"))
        );
        assert_eq!(
            proposals_segment_digest(None),
            proposals_segment_digest(Some(&[]))
        );
    }
}
