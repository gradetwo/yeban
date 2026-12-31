//! 撤销会话 —— **UI 与 MCP 共用的唯一实现** [ADR-0001 **D45**, `ARCH-OPS-001/002`, `MODEL-ISO-001`]。

use std::cell::{OnceCell, Ref, RefCell, RefMut};
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use yeban_model::{
    CommitDraft, CommitGraph, EntityId, HistoryStats, Op, OpOrigin, StampedOp, UndoCursor,
    YebanProjectV1, container,
};

/// 与活会话共享的那一份工程（T-FIX-2019839）。
///
/// 内层是 `Arc<YebanProjectV1>`：保存入口在 UI 线程只做一次 Arc 计数
/// 搬运拿到快照，整份深拷贝（115MB 工程实测 240ms 级）改到保存
/// worker 里发生；快照存活期间的编辑走 `Arc::make_mut` 写时复制，
/// 不会改到正在保存的那一份。
#[derive(Clone, Debug)]
pub struct SharedProject(Rc<RefCell<Arc<YebanProjectV1>>>);

/// [`SharedProject::borrow`] 的只读守卫（解引用到工程本身）。
pub struct SharedProjectRef<'a>(Ref<'a, Arc<YebanProjectV1>>);

impl Deref for SharedProjectRef<'_> {
    type Target = YebanProjectV1;

    fn deref(&self) -> &YebanProjectV1 {
        &self.0
    }
}

/// [`SharedProject::borrow_mut`] 的可变守卫（解引用到工程本身；
/// 有快照在外时首次可变解引用触发写时复制）。
pub struct SharedProjectRefMut<'a>(RefMut<'a, Arc<YebanProjectV1>>);

impl Deref for SharedProjectRefMut<'_> {
    type Target = YebanProjectV1;

    fn deref(&self) -> &YebanProjectV1 {
        &self.0
    }
}

impl DerefMut for SharedProjectRefMut<'_> {
    fn deref_mut(&mut self) -> &mut YebanProjectV1 {
        Arc::make_mut(&mut self.0)
    }
}

impl SharedProject {
    /// 把一份工程装进共享句柄（不复制文档）。
    #[must_use]
    pub fn new(project: YebanProjectV1) -> Self {
        Self(Rc::new(RefCell::new(Arc::new(project))))
    }

    /// 只读借用当前工程。
    #[must_use]
    pub fn borrow(&self) -> SharedProjectRef<'_> {
        SharedProjectRef(self.0.borrow())
    }

    /// 可变借用当前工程（写时复制见类型说明）。
    #[must_use]
    pub fn borrow_mut(&self) -> SharedProjectRefMut<'_> {
        SharedProjectRefMut(self.0.borrow_mut())
    }

    /// 当前工程的共享快照：只搬 Arc 计数，不深拷贝文档。
    /// 快照可跨线程交给保存 worker；此后编辑不影响快照内容。
    #[must_use]
    pub fn snapshot(&self) -> Arc<YebanProjectV1> {
        Arc::clone(&self.0.borrow())
    }

    /// 两个句柄是否指向同一份共享工程（判据用）。
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// 主分支名（与 `yeban-model` / `domain::MAIN_BRANCH` 同一个字面量，只此一处）。
pub const MAIN_BRANCH: &str = "main";

/// 修复旧存档：早期版本创建提案时把 `CommitGraph::active_branch` 切到了
/// `ai/proposal-*`。提案分支不在撤销栈里，重开时若不纠正，`undo` 会沿提案
/// 分支重放 `MoveNote` 并永久 `CONFLICT`。仅在 `main` 存在时归位，不触碰分支表。
pub(crate) fn repair_active_branch(graph: &mut CommitGraph) {
    if graph
        .active_branch
        .as_deref()
        .is_some_and(|branch| branch.starts_with("ai/proposal-"))
        && graph.branches.contains_key(MAIN_BRANCH)
    {
        graph.active_branch = Some(MAIN_BRANCH.to_owned());
    }
}

/// **无分支**哨兵（T-FIX-2016692 F-02）：空串表示无分支，展示层按当前
/// 语言渲染「无分支」，不再用中文硬编码覆盖 Slint @tr 默认值。
pub const NO_BRANCH_LABEL: &str = "";

/// 撤销类操作最多一次撤多少步（防止 `steps: u32::MAX` 把会话拖死）。
pub const MAX_STEPS: usize = 10_000;

/// 一次撤销 / 重做 / 提交**被拒绝**的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoRefusal {
    /// 活跃分支在提交图谱里不存在（图谱未初始化 / 被外部改坏）。
    NoBranch {
        /// 找不到的分支名。
        branch: String,
    },
    /// 没有可撤销的历史（一次都没提交过，或已经撤到底）。
    NoHistory {
        /// 当前**可撤销**的步数（恒为 0；带上它是为了让人看清"确实撤到底了"）。
        undoable: usize,
    },
    /// T-FIX-2020329：提交历史被上限裁剪后撤到底（或一次请求超过剩余深度）。
    /// 明确报深度耗尽，绝不因裁剪遗留的父断链/侧父混淆报成 `CONFLICT`。
    HistoryDepthExhausted {
        /// 当前还剩多少步可撤销。
        undoable: usize,
        /// 本次请求撤销的步数。
        requested: usize,
        /// 图谱累计裁剪掉的提交数（说明为什么到底）。
        pruned_total: usize,
    },
    /// 没有可重做的步骤（游标已经在头上）。
    NoRedo,
    /// 撤销位置**不在**提交边界上 —— 本实现保证每次提交恰好一条 op，因此这是
    NotAtCommitBoundary {
        /// 已撤销的步数（= 撤销位置）。
        undone: usize,
    },
    /// 模型层拒绝：逆操作前置条件不成立、图谱损坏等。**工程保持原样**。
    Model {
        /// 模型错误的原文（`ModelError` 的 `Display`）。
        detail: String,
    },
    /// T-FIX-2002224：多步撤销 / 重做在第 `failed_at` 步失败 ⇒ **整批回滚**。
    RolledBack {
        /// `撤销` / `重做`（用于人话）。
        action: &'static str,
        /// 失败前已经成功施加、随后被回滚的步数。
        applied: usize,
        /// 失败发生在第几步（1 起算）。
        failed_at: usize,
        /// 失败原因（模型错误的原文）。
        detail: String,
    },
    /// T-FIX-865：重做栈与当前工程**不一致**（典型：保存已撤销的工程后重开，
    StateMismatch {
        /// 不一致的 op 变体名。
        op: String,
        /// 给调用方的人话建议。
        hint: String,
    },
    /// 容器写出失败（只有 [`canonical_project_bytes`] / [`UndoSession::project_bytes`] 会产出）。
    Serialization {
        /// 容器错误的原文。
        detail: String,
    },
    /// 一次提交的子 op 数超过 [`MAX_COMMIT_OPS`]（T-FIX-2003171）：响亮拒绝，
    BatchTooLarge {
        /// 调用方给的子 op 数。
        ops: usize,
        /// 允许的上限。
        max: usize,
    },
}

impl fmt::Display for UndoRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBranch { branch } => {
                write!(f, "提交图谱里没有分支 `{branch}`（尚未初始化）")
            }
            Self::NoHistory { undoable } => {
                write!(f, "没有可撤销的历史（可撤销步数 = {undoable}）")
            }
            Self::HistoryDepthExhausted {
                undoable,
                requested,
                pruned_total,
            } => write!(
                f,
                "撤销历史深度耗尽：历史已按提交上限裁剪（累计裁剪 {pruned_total} 条提交），当前可撤销 {undoable} 步，本次请求 {requested} 步"
            ),
            Self::NoRedo => f.write_str("没有可重做的步骤"),
            Self::NotAtCommitBoundary { undone } => write!(
                f,
                "撤销位置 {undone} 不落在提交边界上 —— 图谱不是本会话写出来的（每条提交恰好一条 op）"
            ),
            Self::Model { detail } => write!(f, "模型层拒绝: {detail}"),
            Self::RolledBack {
                action,
                applied,
                failed_at,
                detail,
            } => write!(
                f,
                "{action}第 {failed_at} 步失败，已回滚整批（此前 {applied} 步已还原；工程与游标回到批前）: {detail}"
            ),
            Self::StateMismatch { op, hint } => {
                write!(f, "重做栈与当前工程不一致（`{op}`）: {hint}")
            }
            Self::Serialization { detail } => write!(f, "工程容器写出失败: {detail}"),
            Self::BatchTooLarge { ops, max } => write!(
                f,
                "一次提交 {ops} 条子操作，超过上限 {max}；请分批提交（每批仍是一步撤销）或缩小选区"
            ),
        }
    }
}

impl std::error::Error for UndoRefusal {}

/// 撤销会话的**运行态**：一条游标 + 一个活跃分支名 [MODEL-ISO-001]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoState {
    cursor: UndoCursor,
    branch: String,
    author: String,
}

impl UndoState {
    /// 全新会话（游标在头上，活跃分支 `main`）。
    #[must_use]
    pub fn new(author: impl Into<String>) -> Self {
        Self {
            cursor: UndoCursor::new(),
            branch: MAIN_BRANCH.to_owned(),
            author: author.into(),
        }
    }

    /// 当前活跃分支名。
    #[must_use]
    pub fn branch(&self) -> &str {
        &self.branch
    }

    /// 已撤销的步数（= 可重做的步数）。
    #[must_use]
    pub const fn undone(&self) -> usize {
        self.cursor.undone()
    }

    /// 模型游标（只读）。
    #[must_use]
    pub const fn cursor(&self) -> UndoCursor {
        self.cursor
    }

    /// 提交作者（写进 [`CommitDraft::author`]）。
    #[must_use]
    pub fn author(&self) -> &str {
        &self.author
    }

    /// 活跃分支头。**模型读数**：查的是提交图谱的分支表。
    pub fn head(&self, graph: &CommitGraph) -> Result<EntityId, UndoRefusal> {
        graph
            .branch_head(&self.branch)
            .map(|branch| branch.head)
            .map_err(|_| UndoRefusal::NoBranch {
                branch: self.branch.clone(),
            })
    }

    /// 从（**文档**, **图谱**）**推导**游标：头上已经有几步是"没被应用"的。
    ///
    /// 先按旧启发式取首个「已应用」边界为候选游标，再做**候选重放**
    /// 复核（T-FIX-2020093）：若更老的游标位置同样与当前文档相容
    /// （典型：SetParam 值回环，改值→改回→连撤两步后文档与「从未
    /// 撤销」同形），游标不可判定，响亮拒绝，绝不静默选一个位置
    /// 让下一次撤销/重做错改工程。不可判定 op（无锚点旧 MoveNote）
    /// 维持既有登记口径按未应用计，不参与候选边界。
    pub fn align_with(
        &mut self,
        graph: &CommitGraph,
        project: &YebanProjectV1,
    ) -> Result<usize, UndoRefusal> {
        // 修复 ISS-MXVQY2EE-769595：重开带匿名 fork 分支的 history.dag 时恢复活跃分支，
        // 与 `UndoSession::open_with_graph_from_shared` 同口径，消除 cursorProjectMismatch。
        if let Some(branch) = graph.active_branch.as_ref()
            && graph.branches.contains_key(branch)
        {
            self.branch.clone_from(branch);
        }
        // 沿第一父链收集 op（最新在前），与游标 skip 同序。
        let mut ops: Vec<&Op> = Vec::new();
        let mut cursor = Some(self.head(graph)?);
        let mut guard = graph.commit_count() + 1;
        while let Some(id) = cursor {
            if guard == 0 {
                return Err(UndoRefusal::Model {
                    detail: format!("分支 `{}` 的父链出现环", self.branch),
                });
            }
            guard -= 1;
            let commit = graph.commit(&id).map_err(model_refusal)?;
            commit
                .ops
                .iter()
                .rev()
                .for_each(|stamped| ops.push(&stamped.op));
            cursor = commit.first_parent();
        }
        // 已持久化保存瞬间的精确撤销游标：O(1) 直接恢复，彻底避免值回环误判与整工程重放克隆。
        if let Some(saved_undone) = graph.saved_undone
            && saved_undone <= ops.len()
        {
            self.cursor.reset_to(saved_undone);
            return Ok(saved_undone);
        }
        let determinate_applied =
            |op: &Op| !op_applied_state_is_indeterminate(op) && op_is_applied(op, project);
        let skip = ops
            .iter()
            .position(|op| determinate_applied(op))
            .unwrap_or(ops.len());
        // 候选重放：更老位置 k（skip < k <= ops.len()）若边界 op 已
        // 应用（或 k 为全撤位置），且把头上 k 步按正序重放到当前
        // 文档副本上全部成功，则 k 与当前文档同样相容 ⇒ 不可判定。
        // 重放前先用廉价过滤：候选的下一步重做 op 若已呈应用态，
        // 其前置条件必然不成立（无操作型 op 除外，位置歧义无害），
        // 不必为它克隆整份文档。
        for candidate in (skip + 1)..=ops.len() {
            if candidate < ops.len() && !determinate_applied(ops[candidate]) {
                continue;
            }
            let next_redo = ops[candidate - 1];
            if determinate_applied(next_redo) {
                continue;
            }
            let mut replay = project.clone();
            let compatible = ops[..candidate]
                .iter()
                .rev()
                .all(|op| op.apply(&mut replay).is_ok());
            if compatible {
                return Err(UndoRefusal::StateMismatch {
                    op: next_redo.name().to_owned(),
                    hint: format!(
                        "历史中存在值回环：当前工程与已撤销 {skip} 步、\
                         已撤销 {candidate} 步两种位置都相容，游标不可判定。\
                         为避免撤销/重做错改工程，已拒绝按推导游标打开；\
                         请改用在未撤销状态下保存的工程副本打开。"
                    ),
                });
            }
        }
        self.cursor.reset_to(skip);
        Ok(skip)
    }

    /// 活跃分支上**全部**可回退的 op 数（模型读数：沿 `first_parent` 走到根）。
    pub fn reachable_ops(&self, graph: &CommitGraph) -> Result<usize, UndoRefusal> {
        Ok(scan_first_parent(graph, self.head(graph)?, &self.branch)?.ops)
    }

    /// 还能撤销多少步（**模型读数**减去已撤销步数）。
    pub fn undoable(&self, graph: &CommitGraph) -> Result<usize, UndoRefusal> {
        Ok(self.reachable_ops(graph)?.saturating_sub(self.cursor.skip))
    }

    /// `true` = 现在按 `Cmd+Z` 会真的改动工程。
    #[must_use]
    pub fn can_undo(&self, graph: &CommitGraph) -> bool {
        self.undoable(graph).is_ok_and(|steps| steps > 0)
    }

    /// `true` = 现在按 `Cmd+Shift+Z` 会真的改动工程。
    #[must_use]
    pub const fn can_redo(&self) -> bool {
        self.cursor.skip > 0
    }

    /// 界面 / 工具响应共用的**显示态**（全部字段来自模型读数 + 游标）。
    #[must_use]
    pub fn display(&self, graph: &CommitGraph) -> UndoDisplay {
        let head = self.head(graph).ok();
        let chain = head
            .and_then(|head| scan_first_parent(graph, head, &self.branch).ok())
            .unwrap_or_default();
        self.display_from(head, chain, &graph.history_stats())
    }

    fn display_from(
        &self,
        head: Option<EntityId>,
        chain: FirstParentStats,
        stats: &HistoryStats,
    ) -> UndoDisplay {
        let undoable = chain.ops.saturating_sub(self.cursor.skip);
        UndoDisplay {
            branch: self.branch.clone(),
            branch_present: head.is_some(),
            head,
            commit_count: stats.commits,
            first_parent_commits: chain.commits,
            branch_count: stats.branches,
            undone: self.cursor.skip,
            undoable,
            can_undo: undoable > 0,
            can_redo: self.can_redo(),
            history_ops: stats.ops,
            history_estimated_bytes: stats.estimated_bytes,
            history_max_commits: stats.max_commits,
            history_pruned_total: stats.pruned_total,
        }
    }
}

impl Default for UndoState {
    fn default() -> Self {
        Self::new("yeban")
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FirstParentStats {
    commits: usize,
    pub(crate) ops: usize,
}

fn scan_first_parent(
    graph: &CommitGraph,
    head: EntityId,
    branch: &str,
) -> Result<FirstParentStats, UndoRefusal> {
    record_first_parent_scan();

    let mut stats = FirstParentStats::default();
    let mut cursor = Some(head);
    let mut guard = graph.commit_count() + 1;
    while let Some(id) = cursor {
        if guard == 0 {
            return Err(UndoRefusal::Model {
                detail: format!("分支 `{branch}` 的父链出现环"),
            });
        }
        guard -= 1;
        let commit = graph.commit(&id).map_err(model_refusal)?;
        stats.commits += 1;
        stats.ops += commit.ops.len();
        cursor = commit.first_parent();
    }
    Ok(stats)
}

/// Holds the session's graph and readouts for the current graph version.
#[derive(Clone, Debug, Default)]
pub(crate) struct UndoGraph {
    graph: Arc<CommitGraph>,
    stats: OnceCell<HistoryStats>,
    first_parent: RefCell<Option<(EntityId, FirstParentStats)>>,
}

impl From<CommitGraph> for UndoGraph {
    fn from(graph: CommitGraph) -> Self {
        Self {
            graph: Arc::new(graph),
            stats: OnceCell::new(),
            first_parent: RefCell::new(None),
        }
    }
}

impl Deref for UndoGraph {
    type Target = CommitGraph;

    fn deref(&self) -> &Self::Target {
        &self.graph
    }
}

impl UndoGraph {
    pub(crate) fn snapshot(&self) -> Arc<CommitGraph> {
        Arc::clone(&self.graph)
    }

    pub(crate) fn make_mut(&mut self) -> &mut CommitGraph {
        self.stats.take();
        self.first_parent.get_mut().take();
        Arc::make_mut(&mut self.graph)
    }

    pub(crate) fn first_parent_stats(
        &self,
        head: EntityId,
        branch: &str,
    ) -> Result<FirstParentStats, UndoRefusal> {
        let mut cached = self.first_parent.borrow_mut();
        if let Some((cached_head, stats)) = *cached
            && cached_head == head
        {
            return Ok(stats);
        }
        let stats = scan_first_parent(self, head, branch)?;
        *cached = Some((head, stats));
        Ok(stats)
    }

    fn history_stats(&self) -> &HistoryStats {
        self.stats.get_or_init(|| {
            record_history_stats_scan();
            self.graph.history_stats()
        })
    }

    pub(crate) fn display(&self, state: &UndoState) -> UndoDisplay {
        let head = state.head(self).ok();
        let chain = head
            .and_then(|head| self.first_parent_stats(head, state.branch()).ok())
            .unwrap_or_default();
        state.display_from(head, chain, self.history_stats())
    }
}

/// 撤销能力的**显示态**：界面与工具响应都从这里取数，谁都不许自己算。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoDisplay {
    /// 活跃分支名（会话请求的活跃分支；图谱里有没有它见 [`Self::branch_present`]）。
    pub branch: String,
    /// 活跃分支是否**真的在图谱里**。
    pub branch_present: bool,
    /// 活跃分支头（图谱未初始化时为 `None`）。
    pub head: Option<EntityId>,
    /// 提交总数（模型读数）。
    pub commit_count: usize,
    /// 从活跃分支头沿第一父走到根的提交数（含头与根）。
    pub first_parent_commits: usize,
    /// 分支总数（含匿名分支与提案分支）。
    pub branch_count: usize,
    /// 已撤销的步数（= 可重做步数）。
    pub undone: usize,
    /// 还能撤销的步数。
    pub undoable: usize,
    /// 现在按 `Cmd+Z` 是否有效。
    pub can_undo: bool,
    /// 现在按 `Cmd+Shift+Z` 是否有效。
    pub can_redo: bool,
    /// 历史里全部提交的 op 总数（模型读数；诊断用）。
    pub history_ops: usize,
    /// 历史的内存浅层估计（字节；只计图谱自身结构与字符串，不含引用到的
    pub history_estimated_bytes: usize,
    /// 历史上限（提交数；`0` = 不设上限；诊断用）。
    pub history_max_commits: usize,
    /// 本图谱累计被裁剪的提交数（诊断用）。
    pub history_pruned_total: usize,
}

impl UndoDisplay {
    /// 顶栏 / 工具响应里的分支名；无分支时为空哨兵（展示层本地化）。
    #[must_use]
    pub fn branch_label(&self) -> &str {
        if self.branch_present {
            &self.branch
        } else {
            NO_BRANCH_LABEL
        }
    }
}

/// 一次撤销 / 重做的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoOutcome {
    /// **实际**执行的步数（可能小于请求值：撤到底就停）。
    pub steps: usize,
    /// 执行后已撤销的总步数。
    pub undone_total: usize,
    /// 被处理的 op 变体名（`Op::name()`，顺序 = 处理顺序）。
    pub op_kinds: Vec<&'static str>,
}

impl UndoOutcome {
    /// `true` = 工程真的被改动了。
    #[must_use]
    pub const fn changed(&self) -> bool {
        self.steps > 0
    }
}

/// 一次提交的请求（把 6 个参数收成一个结构体：参数一多就是"提交这件事有太多形态"的信号）。
#[derive(Clone, Debug)]
pub struct CommitRequest {
    /// Unix 毫秒（模型不自取时钟，由调用方注入）。
    pub now_ms: u64,
    /// 操作来源（UI = `OpOrigin::UserUi`，MCP 合并 = `OpOrigin::McpProposal{..}`）。
    pub origin: OpOrigin,
    /// 提交信息（同时作为 `Op::Batch` 的 `description`）。
    pub message: String,
    /// 本次提交携带的 op（**整批算一步**）。
    pub ops: Vec<Op>,
}

/// 模型错误 → 拒绝（`Display` 原文保留，便于判据与人类读）。
fn model_refusal(error: yeban_model::ModelError) -> UndoRefusal {
    UndoRefusal::Model {
        detail: error.to_string(),
    }
}

/// 这条 op **是否已经作用在** `doc` 上（只读判定）。
fn op_is_applied(op: &Op, doc: &YebanProjectV1) -> bool {
    match op {
        Op::Batch { ops, .. } => ops.iter().all(|inner| op_is_applied(inner, doc)),
        // 这几条的 `invert` 返回 Batch，而 Batch 在 `invert` 里跳过前置条件 ⇒
        // 不能靠 `invert(doc).is_ok()` 判定，否则永远误判为“已应用”并拒绝重做。
        Op::RemoveTrack { track_id, .. } => !doc.tracks.contains_key(track_id),
        // 带 cue 的 RemoveClipPlacement 逆操作是 Batch（同样跳过前置条件），
        // 按摆放是否已不在轨上判定已应用。
        Op::RemoveClipPlacement {
            track_id,
            placement_id,
            ..
        } => doc
            .tracks
            .get(track_id)
            .is_none_or(|track| !track.clips.contains_key(placement_id)),
        Op::MergeClipPlacements {
            track_id,
            old_placements,
            new_placement,
            new_clip,
            ..
        } => doc.tracks.get(track_id).is_some_and(|track| {
            track.clips.contains_key(&new_placement.id)
                && doc.clip_pool.contains_key(&new_clip.id)
                && old_placements
                    .iter()
                    .all(|placement| !track.clips.contains_key(&placement.id))
        }),
        other => other.invert(doc).is_ok(),
    }
}

/// ⭐ T-FIX-969：`invert(doc).is_ok()` 对**无锚点的相对位移**op 不能判
/// "是否已经应用"——相对位移在任何位置都可逆，逆操作前置条件恒成立。
/// T-FIX-2019976 起新写的 `MoveNote` 自带移动前锚点
/// （`from_start_tick` / `from_pitch`），逆操作前置条件只在音符位于
/// 落点时成立 ⇒ 可判定；只有锚点缺失的旧历史 op 仍不可判定，
/// 推导时一律按"未应用"计（登记口径见九语手册 ch02 撤销节）。
fn op_applied_state_is_indeterminate(op: &Op) -> bool {
    match op {
        // 空 Batch（提案目标已被主线达成、合并无 op 施加）应用态不可判定：
        // 判为已应用会让 undo 后的 redo 恒 cursorProjectMismatch。
        Op::Batch { ops, .. } => {
            ops.is_empty() || ops.iter().any(op_applied_state_is_indeterminate)
        }
        Op::MoveNote {
            from_start_tick,
            from_pitch,
            ..
        } => from_start_tick.is_none() && from_pitch.is_none(),
        // 整片段平移同理：带 min 锚点且非零增量可判定；无锚点或
        // 零增量（恒等）不可判定（T-FIX-2020313）。
        Op::ShiftClipNotes {
            delta_tick,
            delta_pitch,
            from_min_start_tick,
            from_min_pitch,
            ..
        } => {
            (*delta_tick == 0 && *delta_pitch == 0)
                || (from_min_start_tick.is_none() && from_min_pitch.is_none())
        }
        Op::MoveDevice { .. } | Op::MoveTrack { .. } => true,
        Op::SetTrackName {
            old_name, new_name, ..
        } => old_name == new_name,
        Op::SetTrackColor {
            old_color,
            new_color,
            ..
        } => old_color == new_color,
        Op::SetTrackMute {
            old_mute, new_mute, ..
        } => old_mute == new_mute,
        Op::SetTrackSolo {
            old_solo, new_solo, ..
        } => old_solo == new_solo,
        Op::SetTrackDelay {
            old_delay_samples,
            new_delay_samples,
            ..
        } => old_delay_samples == new_delay_samples,
        Op::SetTrackPolarity {
            old_invert,
            new_invert,
            ..
        } => old_invert == new_invert,
        Op::SetTrackTune {
            old_tune_cents,
            new_tune_cents,
            ..
        } => old_tune_cents.to_bits() == new_tune_cents.to_bits(),
        Op::SetClipPlacementMuted {
            old_muted,
            new_muted,
            ..
        } => old_muted == new_muted,
        Op::SetClipPlacementDuration {
            old_duration_ticks,
            new_duration_ticks,
            ..
        } => old_duration_ticks == new_duration_ticks,
        Op::SetClipPlacementOffset {
            old_offset_samples,
            new_offset_samples,
            ..
        } => old_offset_samples == new_offset_samples,
        Op::SetRoutingGain {
            old_gain_db,
            new_gain_db,
            ..
        } => old_gain_db.map(f32::to_bits) == new_gain_db.map(f32::to_bits),
        Op::SetTempo {
            old_bpm, new_bpm, ..
        } => old_bpm == new_bpm,
        Op::SetDeviceBypassed {
            old_bypassed,
            new_bypassed,
            ..
        } => old_bypassed == new_bypassed,
        Op::SetDeviceName {
            old_name, new_name, ..
        } => old_name == new_name,
        Op::SetParam {
            old_val, new_val, ..
        } => old_val.to_bits() == new_val.to_bits(),
        _ => false,
    }
}

/// 用一条根提交**开启**一个会话（图谱必须为空）。
pub fn genesis(
    graph: &mut CommitGraph,
    state: &mut UndoState,
    now_ms: u64,
    message: &str,
) -> Result<EntityId, UndoRefusal> {
    let draft = CommitDraft::new(
        EntityId::new(),
        MAIN_BRANCH,
        state.author.clone(),
        message.to_owned(),
    )
    .with_created_at(now_ms);
    let id = graph.genesis(draft).map_err(model_refusal)?;
    state.cursor = UndoCursor::new();
    state.branch = MAIN_BRANCH.to_owned();
    Ok(id)
}

/// 提交一批 op：**一次提交 = 一条 `StampedOp`（`Op::Batch`）= 一步撤销**。
pub fn commit(
    graph: &mut CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    request: CommitRequest,
) -> Result<EntityId, UndoRefusal> {
    commit_with(graph, project, state, request, &[], false)
}

/// 同 [`commit`]，但把这次提交写成**多父合并提交**（`merge_parents` 是额外的父提交）。
pub fn commit_merge(
    graph: &mut CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    request: CommitRequest,
    merge_parents: &[EntityId],
) -> Result<EntityId, UndoRefusal> {
    commit_with(graph, project, state, request, merge_parents, false)
}

/// 同 [`commit_merge`]，但 op **已经施加**在 `project` 上（手势预览
/// 期间逐步施加、结束时一次记账，T-FIX-2020313）：只写提交图谱、
/// 推进游标，不重放 op。图谱写失败时以逆操作回滚工程。
pub fn commit_merge_recorded(
    graph: &mut CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    request: CommitRequest,
    merge_parents: &[EntityId],
) -> Result<EntityId, UndoRefusal> {
    commit_with(graph, project, state, request, merge_parents, true)
}

/// 一次提交允许携带的**子 op 数上限**（T-FIX-2003171）。
pub const MAX_COMMIT_OPS: usize = 250_000;

/// 单批容量守卫：超限**响亮拒绝**，绝不静默截断。
pub fn check_batch_size(ops: usize) -> Result<(), UndoRefusal> {
    if ops > MAX_COMMIT_OPS {
        return Err(UndoRefusal::BatchTooLarge {
            ops,
            max: MAX_COMMIT_OPS,
        });
    }
    Ok(())
}

/// [`commit`] 与 [`commit_merge`] 的**唯一**实现体（两者只在"额外父集合"上不同）。
fn commit_with(
    graph: &mut CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    request: CommitRequest,
    merge_parents: &[EntityId],
    already_applied: bool,
) -> Result<EntityId, UndoRefusal> {
    check_batch_size(request.ops.len())?;
    let batch = Op::Batch {
        ops: request.ops,
        description: request.message.clone(),
    };
    let rollback = batch.invert(project).map_err(model_refusal)?;
    let fork_from = if state.cursor.skip > 0 {
        match fork_point(graph, state)? {
            Some(from) => Some(from),
            None => {
                return Err(UndoRefusal::NotAtCommitBoundary {
                    undone: state.cursor.skip,
                });
            }
        }
    } else {
        None
    };
    let next_depth = match &fork_from {
        Some(from) => graph.depth_of(from).map_err(model_refusal)? + 1,
        None if graph.commit_count() == 0 => 1,
        None => {
            let head = state.head(graph)?;
            graph.depth_of(&head).map_err(model_refusal)? + 1
        }
    };
    // 合并父去重：与第一父（分支头 / fork 点）相同、重复、或不在图谱中
    // （旧存档恢复的提案头被裁剪）的父提交会让 append_merge 恒
    // OpStateMismatch（ISS-MY86IEG4-D75BAD）；剔除后无有效合并父时
    // 退化为普通 append，提案内容仍按 op 施加。
    let first_parent = match &fork_from {
        Some(from) => Some(*from),
        None => state.head(graph).ok(),
    };
    let mut effective_parents: Vec<EntityId> = Vec::new();
    for parent in merge_parents {
        if Some(*parent) != first_parent
            && !effective_parents.contains(parent)
            && graph.commit(parent).is_ok()
        {
            effective_parents.push(*parent);
        }
    }
    if !already_applied {
        batch.apply(project).map_err(model_refusal)?;
    }
    let stamped = vec![StampedOp::new(request.origin, request.now_ms, batch)];
    let mut draft = CommitDraft::new(
        EntityId::new(),
        state.branch.clone(),
        state.author.clone(),
        request.message,
    )
    .with_created_at(request.now_ms)
    .with_ops(stamped);
    if yeban_model::commit::snapshot_due_at_depth(next_depth) {
        draft = draft.with_project_snapshot(project.clone());
    }
    let written = match fork_from {
        // T-FIX-2019976：撤销后合并提案时 fork 与 merge 同时发生，
        // 合并父必须一并落图谱，不得在 fork 路径上静默丢弃。
        Some(from) => graph
            .fork_anonymous(&from, draft, &effective_parents)
            .map(|(branch, id)| (Some(branch), id)),
        None if graph.commit_count() == 0 => graph.genesis(draft).map(|id| (None, id)),
        None if !effective_parents.is_empty() => graph
            .append_merge(draft, &effective_parents)
            .map(|id| (None, id)),
        None => graph.append(draft).map(|id| (None, id)),
    };
    let (new_branch, id) = match written {
        Ok(pair) => pair,
        Err(error) => {
            rollback
                .apply(project)
                .map_err(|rollback_error| UndoRefusal::Serialization {
                    detail: format!(
                        "提交失败后回滚工程也失败: {rollback_error}（原错误: {error}）"
                    ),
                })?;
            return Err(model_refusal(error));
        }
    };
    if let Some(branch) = new_branch {
        state.branch = branch;
    }
    state.cursor = UndoCursor::new();
    Ok(id)
}

/// 计算"这次撤销会撤哪些 op"：游标定位 + 步数夹取，真做与预览共用。
fn plan_undo_ops(
    graph: &CommitGraph,
    state: &UndoState,
    steps: usize,
) -> Result<(EntityId, Vec<StampedOp>), UndoRefusal> {
    let head = state.head(graph)?;
    let steps = steps.clamp(1, MAX_STEPS);
    let ops = graph
        .ops_backwards_with_cursor(&head, &state.cursor, steps)
        .map_err(model_refusal)?;
    if ops.is_empty() {
        if graph.pruned_total() > 0 {
            return Err(UndoRefusal::HistoryDepthExhausted {
                undoable: 0,
                requested: steps,
                pruned_total: graph.pruned_total(),
            });
        }
        return Err(UndoRefusal::NoHistory { undoable: 0 });
    }
    if ops.len() < steps && graph.pruned_total() > 0 {
        let available = graph
            .ops_backwards_with_cursor(&head, &state.cursor, MAX_STEPS)
            .map_err(model_refusal)?
            .len();
        return Err(UndoRefusal::HistoryDepthExhausted {
            undoable: available,
            requested: steps,
            pruned_total: graph.pruned_total(),
        });
    }
    Ok((head, ops))
}

/// "这次重做到底会做几步"的**唯一**口径。
fn plan_redo(
    graph: &CommitGraph,
    state: &UndoState,
    steps: usize,
) -> Result<(EntityId, usize), UndoRefusal> {
    let head = state.head(graph)?;
    let steps = steps.clamp(1, MAX_STEPS).min(state.cursor.skip);
    if steps == 0 {
        return Err(UndoRefusal::NoRedo);
    }
    Ok((head, steps))
}

/// 把一个 op 的叶子变体名展开进 `out`：`Batch` 递归拆包，`ISS-MXW74QI9-72D866`
/// 要求 undo/redo 回执能辨识实际被撤销/重做的操作而不是恒报 `Batch`。
fn flatten_op_kinds(op: &Op, out: &mut Vec<&'static str>) {
    match op {
        Op::Batch { ops, .. } => {
            for inner in ops {
                flatten_op_kinds(inner, out);
            }
        }
        other => out.push(other.name()),
    }
}

fn flatten_stamped_op_kinds(ops: &[StampedOp]) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    for stamped in ops {
        flatten_op_kinds(&stamped.op, &mut kinds);
    }
    kinds
}

/// 将要被撤销的 op 变体名（**只读**；顺序 = 处理顺序；`Batch` 已拆包）。
pub fn undo_op_kinds(
    graph: &CommitGraph,
    state: &UndoState,
    steps: usize,
) -> Result<Vec<&'static str>, UndoRefusal> {
    let (_, ops) = plan_undo_ops(graph, state, steps)?;
    Ok(flatten_stamped_op_kinds(&ops))
}

/// 将要被重做的 op 变体名（**只读**；顺序 = 处理顺序；`Batch` 已拆包）。
pub fn redo_op_kinds(
    graph: &CommitGraph,
    state: &UndoState,
    steps: usize,
) -> Result<Vec<&'static str>, UndoRefusal> {
    let (head, steps) = plan_redo(graph, state, steps)?;
    let start_index = state.cursor.skip - steps;
    let found = graph
        .ops_backwards_from(&head, start_index, steps)
        .map_err(model_refusal)?;
    if found.len() < steps {
        return Err(UndoRefusal::NoRedo);
    }
    let mut kinds: Vec<&'static str> = Vec::with_capacity(steps);
    for stamped in found.iter().rev() {
        flatten_op_kinds(&stamped.op, &mut kinds);
    }
    Ok(kinds)
}

/// `dryRun` 预览：在**克隆体**上算出"撤销 `steps` 步之后的工程"（真状态一位不动）。
pub fn simulate_undo(
    graph: &CommitGraph,
    project: &YebanProjectV1,
    state: &UndoState,
    steps: usize,
) -> Result<YebanProjectV1, UndoRefusal> {
    let mut simulated = project.clone();
    let mut state = state.clone();
    undo(graph, &mut simulated, &mut state, steps)?;
    Ok(simulated)
}

/// `dryRun` 预览：在**克隆体**上算出"重做 `steps` 步之后的工程"。
pub fn simulate_redo(
    graph: &CommitGraph,
    project: &YebanProjectV1,
    state: &UndoState,
    steps: usize,
) -> Result<YebanProjectV1, UndoRefusal> {
    let mut simulated = project.clone();
    let mut state = state.clone();
    redo(graph, &mut simulated, &mut state, steps)?;
    Ok(simulated)
}

/// 撤销 `steps` 步（一次 `Cmd+Z` 传 1）。
pub fn undo(
    graph: &CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    steps: usize,
) -> Result<UndoOutcome, UndoRefusal> {
    let (head, preview) = plan_undo_ops(graph, state, steps)?;
    let op_kinds: Vec<&'static str> = flatten_stamped_op_kinds(&preview);
    let planned = preview.len();
    let snapshot_project = (planned >= 1).then(|| project.clone());
    let snapshot_state = state.clone();
    match graph.undo_with(project, &head, &mut state.cursor, planned) {
        Ok(applied) => Ok(UndoOutcome {
            steps: applied,
            undone_total: state.cursor.skip,
            op_kinds,
        }),
        Err(error) => {
            let applied = state.cursor.skip.saturating_sub(snapshot_state.cursor.skip);
            let rolled_back = snapshot_project.is_some();
            *state = snapshot_state;
            if let Some(snapshot) = snapshot_project {
                *project = snapshot;
            }
            if !rolled_back {
                return Err(model_refusal(error));
            }
            Err(UndoRefusal::RolledBack {
                action: "撤销",
                applied,
                failed_at: applied + 1,
                detail: error.to_string(),
            })
        }
    }
}

/// 重做 `steps` 步（一次 `Cmd+Shift+Z` 传 1；单次链遍历 `O(skip)`）。
pub fn redo(
    graph: &CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    steps: usize,
) -> Result<UndoOutcome, UndoRefusal> {
    let (head, steps) = plan_redo(graph, state, steps)?;
    let start_index = state.cursor.skip - steps;
    let found = graph
        .ops_backwards_from(&head, start_index, steps)
        .map_err(model_refusal)?;
    if found.len() < steps {
        return Err(UndoRefusal::NoRedo);
    }
    let mut op_kinds: Vec<&'static str> = Vec::with_capacity(steps);
    for stamped in found.iter().rev() {
        flatten_op_kinds(&stamped.op, &mut op_kinds);
    }
    let snapshot_project = (steps >= 1).then(|| project.clone());
    let snapshot_state = state.clone();
    let attempt: Result<(), UndoRefusal> = (|| {
        for stamped in found.iter().rev() {
            if !op_applied_state_is_indeterminate(&stamped.op)
                && op_is_applied(&stamped.op, project)
            {
                return Err(UndoRefusal::StateMismatch {
                    op: stamped.op.name().to_owned(),
                    hint: "目标 op 已作用在当前工程上；本会话无法安全重做。\
                           请在撤销前保存，或重新打开未撤销的工程后重试。"
                        .to_owned(),
                });
            }
            stamped
                .op
                .apply(project)
                .map_err(|error| UndoRefusal::StateMismatch {
                    op: stamped.op.name().to_owned(),
                    hint: format!(
                        "模型拒绝 `{error}`；当前工程与重做栈不一致，本会话不能安全重做。\
                         请在撤销前保存，或重新打开未撤销的工程后重试。"
                    ),
                })?;
            state.cursor.skip -= 1;
        }
        state.cursor.forget_position();
        Ok(())
    })();
    if let Err(error) = attempt {
        let applied = snapshot_state.cursor.skip.saturating_sub(state.cursor.skip);
        let rolled_back = snapshot_project.is_some();
        *state = snapshot_state;
        if let Some(snapshot) = snapshot_project {
            *project = snapshot;
        }
        if !rolled_back {
            return Err(error);
        }
        return Err(UndoRefusal::RolledBack {
            action: "重做",
            applied,
            failed_at: applied + 1,
            detail: error.to_string(),
        });
    }
    Ok(UndoOutcome {
        steps,
        undone_total: state.cursor.skip,
        op_kinds,
    })
}

/// 撤销位置对应的**提交**（`None` = 位置落在某条提交内部）。
fn fork_point(graph: &CommitGraph, state: &UndoState) -> Result<Option<EntityId>, UndoRefusal> {
    let target = state.cursor.skip;
    if target == 0 {
        return Ok(None);
    }
    let mut newer = 0_usize;
    let mut cursor = Some(state.head(graph)?);
    let mut guard = graph.commit_count() + 1;
    while let Some(id) = cursor {
        if guard == 0 {
            return Err(UndoRefusal::Model {
                detail: format!("分支 `{}` 的父链出现环", state.branch),
            });
        }
        guard -= 1;
        if newer == target {
            return Ok(Some(id));
        }
        let commit = graph.commit(&id).map_err(model_refusal)?;
        newer += commit.ops.len();
        if newer > target {
            return Ok(None);
        }
        cursor = commit.first_parent();
    }
    Ok(None)
}

/// **界面侧**用的完整会话：工程 + 提交图谱 + 会话态 + 打开来源。
#[derive(Clone, Debug)]
pub struct UndoSession {
    project: SharedProject,
    graph: UndoGraph,
    state: UndoState,
    label: String,
}

impl UndoSession {
    /// 打开一个工程（**新会话**：撤销不跨越打开边界）。图谱从一条根提交开始。
    pub fn open(
        label: impl Into<String>,
        author: &str,
        project: YebanProjectV1,
        now_ms: u64,
    ) -> Result<Self, UndoRefusal> {
        Self::open_from_shared(label, author, SharedProject::new(project), now_ms)
    }

    /// 打开一个工程，但**共享调用方已经持有的那一份工程文档**（⛔ 不复制）。
    ///
    /// `label` 是**裸来源**（如工程路径），不得预加动词：根提交的
    /// `open <label>` 只在这里组装一次（T-FIX-2016755）。
    pub fn open_from_shared(
        label: impl Into<String>,
        author: &str,
        project: SharedProject,
        now_ms: u64,
    ) -> Result<Self, UndoRefusal> {
        let label = label.into();
        let mut graph = CommitGraph::new();
        let mut state = UndoState::new(author);
        genesis(&mut graph, &mut state, now_ms, &format!("open {label}"))?;
        Ok(Self {
            project,
            graph: graph.into(),
            state,
            label,
        })
    }

    /// 打开一个工程并**采用**容器里恢复出来的提交图谱（`history.dag`）。
    pub fn open_with_graph(
        label: impl Into<String>,
        author: &str,
        project: YebanProjectV1,
        graph: CommitGraph,
        now_ms: u64,
    ) -> Result<Self, UndoRefusal> {
        Self::open_with_graph_from_shared(label, author, SharedProject::new(project), graph, now_ms)
    }

    /// 与 [`Self::open_with_graph`] 相同，但**共享调用方已经持有的那一份工程文档**
    pub fn open_with_graph_from_shared(
        label: impl Into<String>,
        author: &str,
        project: SharedProject,
        graph: CommitGraph,
        now_ms: u64,
    ) -> Result<Self, UndoRefusal> {
        if graph.commit_count() == 0 {
            return Self::open_from_shared(label, author, project, now_ms);
        }
        let mut graph = graph;
        repair_active_branch(&mut graph);
        let mut session = Self {
            project,
            graph: graph.into(),
            state: UndoState::new(author),
            label: label.into(),
        };
        if let Some(branch) = session.graph.active_branch.clone()
            && session.graph.branches.contains_key(&branch)
        {
            session.state.branch = branch;
        }
        session
            .state
            .align_with(&session.graph, &session.project.borrow())?;
        Ok(session)
    }

    /// 权威工程（只读借用）。
    #[must_use]
    pub fn project(&self) -> SharedProjectRef<'_> {
        self.project.borrow()
    }

    /// 与打开者共享的那一份工程句柄（`Rc` 计数 +1，⛔ 不复制文档）。
    #[must_use]
    pub fn project_shared(&self) -> SharedProject {
        self.project.clone()
    }

    /// 提交图谱（只读）。
    #[must_use]
    pub fn graph(&self) -> &CommitGraph {
        &self.graph
    }

    /// Shared read snapshot of the current graph. Writes preserve outstanding snapshots.
    #[must_use]
    pub fn graph_arc(&self) -> Arc<CommitGraph> {
        self.graph.snapshot()
    }

    /// 会话态（只读）。
    #[must_use]
    pub const fn state(&self) -> &UndoState {
        &self.state
    }

    /// 打开来源（路径 / 样本名）。
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// 显示态（模型读数）。
    #[must_use]
    pub fn display(&self) -> UndoDisplay {
        self.graph.display(&self.state)
    }

    /// 提交一批 op（见自由函数 [`commit`]）。
    pub fn commit(&mut self, request: CommitRequest) -> Result<EntityId, UndoRefusal> {
        check_batch_size(request.ops.len())?;
        commit(
            self.graph.make_mut(),
            &mut self.project.borrow_mut(),
            &mut self.state,
            request,
        )
    }

    /// 撤销（见自由函数 [`undo`]）。
    pub fn undo_steps(&mut self, steps: usize) -> Result<UndoOutcome, UndoRefusal> {
        undo(
            &self.graph,
            &mut self.project.borrow_mut(),
            &mut self.state,
            steps,
        )
    }

    /// 重做（见自由函数 [`redo`]）。
    pub fn redo_steps(&mut self, steps: usize) -> Result<UndoOutcome, UndoRefusal> {
        redo(
            &self.graph,
            &mut self.project.borrow_mut(),
            &mut self.state,
            steps,
        )
    }

    /// 工程内容的**确定性容器字节**（判据的逐字节指纹）。
    pub fn project_bytes(&self) -> Result<Vec<u8>, UndoRefusal> {
        canonical_project_bytes(&self.project.borrow())
    }

    /// 工程内容的 SHA-256（十六进制小写）——比整段字节更好放进日志与断言。
    pub fn fingerprint(&self) -> Result<String, UndoRefusal> {
        project_fingerprint(&self.project.borrow())
    }

    /// **判据专用**的可变工程入口：模拟"有人绕开 Ops Log 直接改了工程"，
    #[cfg(test)]
    pub fn project_mut_for_tests(&mut self) -> SharedProjectRefMut<'_> {
        self.project.borrow_mut()
    }
}

/// 工程 → **确定性**容器字节（`project.json` + 空 `history.dag` + 空资产池）。
pub fn canonical_project_bytes(project: &YebanProjectV1) -> Result<Vec<u8>, UndoRefusal> {
    container::write_project_container(project, &[], &std::collections::BTreeMap::new()).map_err(
        |error| UndoRefusal::Serialization {
            detail: error.to_string(),
        },
    )
}

/// 工程内容的 SHA-256（十六进制小写，流式计算免分配整包 ZIP）。
pub fn project_fingerprint(project: &YebanProjectV1) -> Result<String, UndoRefusal> {
    container::project_container_sha256(project)
        .map(|hash| hash.to_string())
        .map_err(|error| UndoRefusal::Serialization {
            detail: error.to_string(),
        })
}

/// 一次"改一个音符力度"的确定性编辑脚本（两侧接线判据共用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WiringFixture {
    /// 承载该片段的音轨。
    pub track_id: EntityId,
    /// 片段池条目身份。
    pub clip_id: EntityId,
    /// 音符身份。
    pub note_id: EntityId,
    /// 修改前力度（来自工程本身）。
    pub old_velocity: u8,
    /// 修改后力度（判据固定值，避开边界值 0/127）。
    pub new_velocity: u8,
}

impl WiringFixture {
    /// 判据固定的目标力度。
    pub const TARGET_VELOCITY: u8 = 42;

    /// 脚本对应的 op（与 `yeban_edit_notes` 的 `velocity` 编译结果同形）。
    #[must_use]
    pub fn op(&self) -> Op {
        Op::ModifyNoteVelocity {
            track_id: self.track_id,
            clip_id: self.clip_id,
            note_id: self.note_id,
            old_vel: self.old_velocity,
            new_vel: self.new_velocity,
        }
    }
}

/// 从一份工程里挑出"有一个 MIDI 音符的音轨 / 片段 / 音符"，构造编辑脚本。
#[must_use]
pub fn wiring_fixture(project: &YebanProjectV1) -> Option<WiringFixture> {
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let Some(notes) = entry.content.notes() else {
                continue;
            };
            let Some(note) = notes.values().next() else {
                continue;
            };
            return Some(WiringFixture {
                track_id: track.id,
                clip_id: entry.id,
                note_id: note.id,
                old_velocity: note.velocity,
                new_velocity: WiringFixture::TARGET_VELOCITY,
            });
        }
    }
    None
}

/// 一份待扫描的源码（路径 + 内容）。
pub type SourceFile = (String, String);

/// 这个路径是不是**本共享实现自己**（两个 crate、两个平台下都成立）。
#[must_use]
pub fn is_the_shared_session(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized.ends_with("crates/yeban-mcp/src/undo_session.rs")
        || std::path::Path::new(path).ends_with(
            std::path::Path::new("crates")
                .join("yeban-mcp")
                .join("src")
                .join("undo_session.rs"),
        )
}

/// 取一份源码的**生产区**（`#[cfg(test)]` 属性**行**之前的全部内容）。
pub fn production_region(text: &str) -> String {
    text.lines()
        .take_while(|line| !line.trim_start().starts_with("#[cfg(test)]"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 扫描生产源码里是否出现**第二份撤销实现**（纯函数，返回违规清单，空 = 干净）。
#[must_use]
pub fn scan_second_undo_implementations(sources: &[SourceFile]) -> Vec<String> {
    let mut violations = Vec::new();
    for (path, text) in sources {
        if is_the_shared_session(path) {
            continue;
        }
        let production = production_region(text);
        for (lineno, line) in production.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            for needle in ["apply_inverse", "structural_inverse", "invert("] {
                if line.contains(needle) {
                    violations.push(format!(
                        "{path}:{} 出现 `{needle}` —— 生产代码里不许有第二份反向应用实现",
                        lineno + 1
                    ));
                }
            }
            for needle in [".undo_with(", ".undo("] {
                if line.contains(needle) {
                    violations.push(format!(
                        "{path}:{} 出现 `{needle}` —— 生产代码只允许调用 undo_session 的入口",
                        lineno + 1
                    ));
                }
            }
        }
    }
    violations
}

/// 本仓库里"生产源码"的根（两个 crate 的 `src/`）。
#[must_use]
pub fn production_source_roots() -> Vec<PathBuf> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    vec![
        repo.join("crates").join("yeban-mcp").join("src"),
        repo.join("crates").join("yeban-app").join("src"),
    ]
}

/// 读出一批 `.rs` 源文件（递归）。
#[must_use]
pub fn read_rust_sources(roots: &[PathBuf]) -> Vec<SourceFile> {
    let mut files = Vec::new();
    let mut stack: Vec<PathBuf> = roots.to_vec();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(std::ffi::OsStr::to_str) != Some("rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            files.push((path.display().to_string(), text));
        }
    }
    files
}

fn record_first_parent_scan() {
    #[cfg(test)]
    FIRST_PARENT_SCANS.with(|count| count.set(count.get() + 1));
}

fn record_history_stats_scan() {
    #[cfg(test)]
    HISTORY_STATS_SCANS.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
thread_local! {
    static FIRST_PARENT_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static HISTORY_STATS_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::{CommitRequest, SharedProject, UndoSession, commit_merge, wiring_fixture};
    use yeban_model::{Op, OpOrigin, YebanProjectV1};

    fn move_op(session: &UndoSession, anchored: bool) -> Op {
        let project = session.project();
        let fixture = wiring_fixture(&project).expect("fixture note");
        let note = project
            .note(&fixture.clip_id, &fixture.note_id)
            .expect("fixture note readable");
        Op::MoveNote {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note_id: fixture.note_id,
            delta_tick: 240,
            delta_pitch: 2,
            from_start_tick: anchored.then_some(note.start_tick),
            from_pitch: anchored.then_some(note.pitch),
        }
    }

    fn request(message: &str, ops: Vec<Op>) -> CommitRequest {
        CommitRequest {
            now_ms: 1_700_000_000_000,
            origin: OpOrigin::UserUi,
            message: message.to_owned(),
            ops,
        }
    }

    /// T-FIX-2019976 F1：分支头最近提交是已应用的带锚点 MoveNote 时，
    /// 重开推导不得误报可重做、不得少计可撤销；撤销后保存重开则
    /// 仍如实推导出已撤销一步且可重做。
    #[test]
    fn reopen_cursor_derivation_reads_anchored_move_note() {
        let mut session = UndoSession::open(
            "move-note",
            "yeban-app",
            yeban_model::samples::project_with_notes(4),
            1_700_000_000_000,
        )
        .expect("open session");
        let op = move_op(&session, true);
        session
            .commit(request("move note", vec![op]))
            .expect("commit anchored move");

        let reopened = UndoSession::open_with_graph(
            "move-note",
            "yeban-app",
            (*session.project()).clone(),
            session.graph().clone(),
            1_700_000_000_001,
        )
        .expect("reopen applied move");
        assert_eq!(
            reopened.state().undone(),
            0,
            "已应用的 MoveNote 不得计入已撤销"
        );
        assert!(
            !reopened.display().can_redo,
            "已应用的 MoveNote 不得误报可重做"
        );
        assert_eq!(reopened.display().undoable, 1);

        session.undo_steps(1).expect("undo move");
        let reopened = UndoSession::open_with_graph(
            "move-note",
            "yeban-app",
            (*session.project()).clone(),
            session.graph().clone(),
            1_700_000_000_002,
        )
        .expect("reopen undone move");
        assert_eq!(reopened.state().undone(), 1);
        assert!(reopened.display().can_redo);
    }

    #[test]
    fn remove_track_can_be_undone_and_redone() {
        let project = yeban_model::samples::project_with_notes(4);
        let mut session = UndoSession::open(
            "remove-track-redo",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("open session");
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != project.master_bus_track_id)
            .expect("non-master track");
        let previous_track = project.tracks[&track_id].clone();
        let previous_index = project
            .display_track_ids()
            .iter()
            .position(|id| *id == track_id);
        let previous_routing_node = project.routing_graph.nodes.contains(&track_id);
        let previous_routing_edges: Vec<_> = project
            .routing_graph
            .edges
            .values()
            .filter(|edge| edge.source_node == track_id || edge.destination_node == track_id)
            .copied()
            .collect();
        let previous_child_track_ids = project.child_track_ids(&track_id);
        session
            .commit(request(
                "remove track",
                vec![Op::RemoveTrack {
                    track_id,
                    previous_track,
                    previous_index,
                    previous_routing_node,
                    previous_routing_edges,
                    previous_child_track_ids,
                    previous_cues: project.placement_cues_on_track(&track_id),
                    previous_send_gain_lanes: project
                        .send_gain_lanes_orphaned_by_track_removal(&track_id),
                }],
            ))
            .expect("commit remove track");
        session.undo_steps(1).expect("undo remove track");
        assert!(
            session.project().tracks.contains_key(&track_id),
            "undo 必须恢复被删音轨"
        );
        session.redo_steps(1).expect("redo remove track after undo");
        assert!(
            !session.project().tracks.contains_key(&track_id),
            "redo 必须再次删除该音轨"
        );
    }

    /// T-FIX-2019976 F1 登记例外：锚点缺失的旧历史 MoveNote 仍不可
    /// 判定，推导一律按未应用计（九语手册 ch02 已明示此后果）。
    #[test]
    fn reopen_cursor_derivation_keeps_anchorless_move_note_indeterminate() {
        let mut session = UndoSession::open(
            "legacy-move-note",
            "yeban-app",
            yeban_model::samples::project_with_notes(4),
            1_700_000_000_000,
        )
        .expect("open session");
        let op = move_op(&session, false);
        session
            .commit(request("legacy move note", vec![op]))
            .expect("commit anchorless move");
        let reopened = UndoSession::open_with_graph(
            "legacy-move-note",
            "yeban-app",
            (*session.project()).clone(),
            session.graph().clone(),
            1_700_000_000_001,
        )
        .expect("reopen legacy move");
        assert_eq!(reopened.state().undone(), 1, "无锚点旧 op 按未应用计");
    }

    /// T-FIX-2019976 F2a：撤销后合并（fork 与 merge 同时发生）时
    /// 合并父必须落图谱，不得在 fork 路径上静默丢弃。
    #[test]
    fn merge_after_undo_keeps_merge_parents_on_the_fork() {
        let mut session = UndoSession::open(
            "merge-after-undo",
            "yeban-app",
            yeban_model::samples::project_with_notes(4),
            1_700_000_000_000,
        )
        .expect("open session");
        let fixture = wiring_fixture(&session.project()).expect("fixture note");
        let head_before_undo = session
            .commit(request("edit", vec![fixture.op()]))
            .expect("commit edit");
        session.undo_steps(1).expect("undo edit");

        let merge_id = {
            let mut project = session.project.borrow_mut();
            commit_merge(
                session.graph.make_mut(),
                &mut project,
                &mut session.state,
                request("merge proposal", vec![fixture.op()]),
                &[head_before_undo],
            )
            .expect("merge after undo")
        };
        let merge = session.graph().commit(&merge_id).expect("merge commit");
        assert!(merge.is_merge(), "撤销后合并仍须是多父提交");
        assert_eq!(merge.parents.len(), 2);
        assert!(
            merge.parents.contains(&head_before_undo),
            "提案头必须作为合并父落图谱"
        );
    }

    /// T-FIX-2020093 F2：SetParam 值回环（改值→改回→撤销→撤销→保存
    /// →重开）时文档状态与「从未撤销」同形，游标推导不可判定：
    /// 必须响亮拒绝（StateMismatch），不得静默判成 undone=0 后
    /// 把下一次撤销错做成重做方向的改动。非回环对照仍如实推导。
    #[test]
    fn reopen_cursor_derivation_rejects_set_param_value_loop() {
        use yeban_model::AutomationTarget;

        let mut session = UndoSession::open(
            "set-param-loop",
            "yeban-app",
            yeban_model::samples::project_with_notes(4),
            1_700_000_000_000,
        )
        .expect("open session");
        let (track_id, old_val) = {
            let project = session.project();
            let track = project.tracks.values().next().expect("a track");
            (track.id, track.volume_db)
        };
        let set_param = |from: f32, to: f32| Op::SetParam {
            target: AutomationTarget::TrackVolume { track_id },
            old_val: from,
            new_val: to,
        };
        // 非回环对照：单改一步后撤销，重开应推导出 undone=1。
        session
            .commit(request(
                "volume down",
                vec![set_param(old_val, old_val - 6.0)],
            ))
            .expect("commit volume down");
        session.undo_steps(1).expect("undo volume down");
        let reopened = UndoSession::open_with_graph(
            "set-param-loop",
            "yeban-app",
            (*session.project()).clone(),
            session.graph().clone(),
            1_700_000_000_001,
        )
        .expect("reopen non-loop undone");
        assert_eq!(reopened.state().undone(), 1, "非回环撤销须如实推导");

        // 回环：重做回 -6，再改回原值，再连撤两步回到原值后重开。
        session.redo_steps(1).expect("redo volume down");
        session
            .commit(request(
                "volume back",
                vec![set_param(old_val - 6.0, old_val)],
            ))
            .expect("commit volume back");
        session.undo_steps(2).expect("undo both loop steps");
        let reopened = UndoSession::open_with_graph(
            "set-param-loop",
            "yeban-app",
            (*session.project()).clone(),
            session.graph().clone(),
            1_700_000_000_002,
        );
        assert!(
            matches!(reopened, Err(super::UndoRefusal::StateMismatch { .. })),
            "值回环不可判定必须响亮拒绝，不得静默误判游标"
        );
    }

    /// T-FIX-2019839：保存入口拿快照只搬 Arc 计数（与会话同一份
    /// 分配，`Arc::ptr_eq`），不整份深拷贝；快照之后的编辑走写时
    /// 复制，不改到正在保存的那一份。
    #[test]
    fn shared_project_snapshot_is_arc_move_not_deep_clone() {
        let project = YebanProjectV1 {
            title: "before".to_owned(),
            ..YebanProjectV1::default()
        };
        let shared = SharedProject::new(project);
        let snapshot = shared.snapshot();
        assert!(
            std::sync::Arc::ptr_eq(&snapshot, &shared.snapshot()),
            "快照必须是同一份 Arc 分配，保存入口不得整份克隆工程"
        );
        shared.borrow_mut().title = "after".to_owned();
        assert_eq!(snapshot.title, "before", "快照后的编辑不得改到保存中的工程");
        assert_eq!(shared.borrow().title, "after");
        assert!(
            !std::sync::Arc::ptr_eq(&snapshot, &shared.snapshot()),
            "写时复制后会话应持有新分配"
        );
    }

    /// T-FIX-2016755：裸 label 打开时根提交只带一个动词 `open`。
    /// 调用方（应用内打开 / 启动直开 / CLI）一律传裸来源，
    /// 动词只在 `open_from_shared` 组装一次，不得预加前缀。
    #[test]
    fn open_root_message_has_single_open_verb() {
        let label = r"C:\music\time-machine-test.yeban";
        let session = UndoSession::open(
            label,
            "yeban-app",
            YebanProjectV1::default(),
            1_700_000_000_000,
        )
        .expect("open session");
        assert_eq!(session.label(), label);
        let head = session.display().head.expect("genesis head");
        let root = session.graph().commit(&head).expect("root commit");
        assert_eq!(root.message, format!("open {label}"));
    }

    #[test]
    fn redo_move_device_and_noop_succeed_without_state_mismatch() {
        use yeban_model::project::{DeviceDefinition, DeviceKind};
        let mut project = YebanProjectV1::default();
        let track_id = yeban_model::EntityId::new();
        let mut track = yeban_model::TrackV3 {
            id: track_id,
            name: "Synth".to_owned(),
            kind: yeban_model::TrackKind::Midi,
            ..yeban_model::TrackV3::default()
        };
        track.devices.push(DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "A".to_owned(),
            kind: DeviceKind::InternalInstrument,
            ..DeviceDefinition::default()
        });
        track.devices.push(DeviceDefinition {
            id: yeban_model::EntityId::new(),
            name: "B".to_owned(),
            kind: DeviceKind::InternalEffect,
            ..DeviceDefinition::default()
        });
        project.tracks.insert(track_id, track);

        let mut session = UndoSession::open("t.yeban", "test", project, 1).expect("open");
        session
            .commit(CommitRequest {
                now_ms: 1,
                origin: OpOrigin::UserUi,
                message: "move device".to_owned(),
                ops: vec![Op::MoveDevice {
                    track_id,
                    from_slot: 0,
                    to_slot: 1,
                }],
            })
            .expect("commit move");
        session
            .commit(CommitRequest {
                now_ms: 2,
                origin: OpOrigin::UserUi,
                message: "noop rename".to_owned(),
                ops: vec![Op::SetTrackName {
                    track_id,
                    old_name: "Synth".to_owned(),
                    new_name: "Synth".to_owned(),
                }],
            })
            .expect("commit noop");

        session.undo_steps(2).expect("undo 2");
        session.redo_steps(1).expect("redo moveDevice");
        session.redo_steps(1).expect("redo noop");
    }

    #[test]
    fn history_dag_saved_undone_restores_exact_cursor_on_reopen() {
        let project = YebanProjectV1::default();
        let mut session = UndoSession::open("r.yeban", "test", project, 1).expect("open");
        let track = yeban_model::TrackV3 {
            id: yeban_model::EntityId::new(),
            name: "T1".to_owned(),
            kind: yeban_model::TrackKind::Midi,
            ..yeban_model::TrackV3::default()
        };
        session
            .commit(CommitRequest {
                now_ms: 1,
                origin: OpOrigin::UserUi,
                message: "add track".to_owned(),
                ops: vec![Op::AddTrack {
                    track,
                    index: Some(0),
                }],
            })
            .expect("add");
        session.undo_steps(1).expect("undo");
        assert_eq!(session.state().undone(), 1);

        let raw = yeban_model::commit::encode_history_dag_with_undone(
            session.graph(),
            Some(session.state().undone()),
        );
        let restored_graph = yeban_model::commit::decode_history_dag(&raw)
            .expect("decode")
            .expect("non-empty graph");
        let mut reopened = UndoSession::open_with_graph(
            "r.yeban",
            "test",
            session.project().clone(),
            restored_graph,
            2,
        )
        .expect("reopen");
        assert_eq!(reopened.state().undone(), 1);
        reopened.redo_steps(1).expect("redo after reopen");
        assert_eq!(reopened.state().undone(), 0);
    }
}

#[cfg(test)]
mod active_branch_repair_tests {
    use super::*;

    #[test]
    fn repair_active_branch_restores_main_from_legacy_proposal_branch() {
        let mut graph = CommitGraph::default();
        let mut state = UndoState::new("test");
        genesis(&mut graph, &mut state, 1, "open").expect("genesis");
        let main_head = graph.branch_head(MAIN_BRANCH).expect("main branch").head;
        let proposal_branch = "ai/proposal-legacy".to_owned();
        graph
            .create_branch(proposal_branch.clone(), &main_head)
            .expect("create proposal branch");
        graph
            .append(CommitDraft::new(
                EntityId::new(),
                proposal_branch.clone(),
                "test",
                "legacy proposal",
            ))
            .expect("append proposal commit");
        assert_eq!(
            graph.active_branch.as_deref(),
            Some(proposal_branch.as_str()),
            "fixture must reproduce legacy active proposal branch"
        );
        repair_active_branch(&mut graph);
        assert_eq!(graph.active_branch.as_deref(), Some(MAIN_BRANCH));
        assert!(graph.branches.contains_key(&proposal_branch));
    }
}

#[cfg(test)]
mod flattened_op_kinds_tests {
    use super::*;
    use yeban_model::Op;

    #[test]
    fn undo_and_redo_op_kinds_flatten_nested_batches() {
        let op = Op::Batch {
            ops: vec![
                Op::SetTempo {
                    old_bpm: 120.0,
                    new_bpm: 90.0,
                },
                Op::Batch {
                    ops: vec![Op::SetTitle {
                        old_title: String::new(),
                        new_title: "T".to_owned(),
                    }],
                    description: "nested".to_owned(),
                },
            ],
            description: "outer".to_owned(),
        };
        let mut kinds = Vec::new();
        flatten_op_kinds(&op, &mut kinds);
        assert_eq!(kinds, vec!["SetTempo", "SetTitle"]);
    }

    #[test]
    fn commit_session_attaches_full_project_snapshot_at_snapshot_interval() {
        let mut graph = CommitGraph::new();
        let mut project = YebanProjectV1 {
            title: "snap-0".to_owned(),
            ..YebanProjectV1::default()
        };
        let mut state = UndoState::new("tester");
        genesis(&mut graph, &mut state, 1, "init").expect("genesis");

        // Advance through SNAPSHOT_INTERVAL (256) commits so depth 257 triggers a full snapshot.
        let mut snap_commit_id = None;
        for step in 1..=yeban_model::commit::SNAPSHOT_INTERVAL {
            let old_title = project.title.clone();
            let new_title = format!("snap-{step}");
            let id = commit(
                &mut graph,
                &mut project,
                &mut state,
                CommitRequest {
                    ops: vec![Op::SetTitle {
                        old_title,
                        new_title,
                    }],
                    message: format!("title {step}"),
                    origin: OpOrigin::UserUi,
                    now_ms: step + 1,
                },
            )
            .expect("commit");
            if step == yeban_model::commit::SNAPSHOT_INTERVAL {
                snap_commit_id = Some(id);
            }
        }
        let snap_id = snap_commit_id.expect("depth 257 commit");
        let stored = graph
            .snapshot_for(&snap_id)
            .expect("depth 257 should archive a full YebanProjectV1 snapshot");
        assert_eq!(stored.title, "snap-256");

        // One more commit at depth 258: restore_commit replays only 1 op after the snapshot.
        let tip_id = commit(
            &mut graph,
            &mut project,
            &mut state,
            CommitRequest {
                ops: vec![Op::SetTitle {
                    old_title: "snap-256".into(),
                    new_title: "snap-257".into(),
                }],
                message: "title 257".into(),
                origin: OpOrigin::UserUi,
                now_ms: 999,
            },
        )
        .expect("tip commit");
        let (restored, replayed) = graph
            .restore_commit(&tip_id)
            .expect("restore_commit ok")
            .expect("snapshot ancestor present");
        assert_eq!(replayed, 1);
        assert_eq!(restored.title, "snap-257");
    }
}
