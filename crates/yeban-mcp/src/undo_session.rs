//! 撤销会话 —— **UI 与 MCP 共用的唯一实现** [ADR-0001 **D45**, `ARCH-OPS-001/002`, `MODEL-ISO-001`]。
//!
//! ## 为什么是一个文件被两侧同时编译
//!
//! D45 的原文是"撤销入口 **UI+MCP 两侧同接，共用同一实现**"，并且明确
//! "**不允许** UI 与 MCP 各写一份撤销逻辑（那会立刻产生第二份语义）"。
//! 本仓库里"同一份实现被两个 crate 用"的既有手法是 `#[path]` 引入**同一份源码**
//! （先例：`crates/yeban-render/verify/pure_modules.rs`、`crates/yeban-mcp/verify/section_pure.rs`、
//! `crates/yeban-app/tests/real_ui_tier1.rs`）。本文件沿用同一手法：
//!
//! | 侧 | 引入方式 | 落点 |
//! | :--- | :--- | :--- |
//! | MCP | `crates/yeban-mcp/src/lib.rs` 的 `pub mod undo_session;` | `domain::plan/apply` 的 `yeban_undo` / `yeban_redo` |
//! | UI | `crates/yeban-app/src/undo.rs` 的 `#[path = "../../yeban-mcp/src/undo_session.rs"]` | `main.rs` 的 Cmd+Z / 时光机按钮 |
//!
//! 于是"只有一份撤销实现"是**文件级事实**，不是纪律：两处 `grep` 到的是同一个文件、
//! 同一个函数、同一串字节。判据 [`tests::no_second_undo_implementation_exists_in_the_workspace`]
//! 把这件事机械钉住（它扫描生产源码，任何自写的反向应用循环都变红）。
//!
//! ## 依赖面刻意只有 `std` + `yeban_model`
//!
//! 两侧都**直接**依赖 `yeban-model`（MCP 的 `Cargo.toml` 与 app 的 `Cargo.toml` 都写了它），
//! 因此本文件不需要任何新依赖边、不动根 `Cargo.toml` / `Cargo.lock`（零新增依赖）。
//! 这也是它**不**碰 `serde_json` 的原因：`yeban-app` 没有 `serde_json` 依赖，
//! 所以"工程字节"的取法只能是模型自己的确定性容器写出
//! （[`canonical_project_bytes`]，固定 DOS 时间戳 ⇒ 逐字节稳定）。
//!
//! ## 撤销的**唯一**执行者仍然是模型
//!
//! 本文件**不构造**任何逆操作，也**不写**任何反向应用循环：
//!
//! - 撤销：[`CommitGraph::undo_with`]（模型内 `op.apply_inverse(doc)`）；
//! - 重做：把 op 按**正向** [Op::apply] 再打一次（模型自己的正向应用，不是第二份撤销）。
//!
//! 本文件只负责**会话语义**——三件事，且三件事都在模型之外无法表达：
//!
//! 1. **游标**（[`UndoCursor`]）：`Cmd+Z` 一次撤一步、连按继续往前。游标由调用方保存
//!    （模型 `undo_with` 的签名就是这么定的）；
//! 2. **活跃分支**：撤销之后继续编辑时，按模型既有的 [`CommitGraph::fork_anonymous`]
//!    在**撤销位置**派生匿名分支 —— 原分支头作为只读孤岛保全，被撤销的那几条 op
//!    因此**不可能**被再撤一次（模型文档：`ARCH-OPS-002` 的"撤销后继续编辑"）；
//! 3. **拒绝**：没有历史可撤 / 没有步骤可重做 / 撤销位置不在提交边界上 ⇒ 明确拒绝，
//!    并且**一个字节都不改**。
//!
//! ## 会话运行态绝不落盘 [MODEL-ISO-001]
//!
//! [`UndoCursor`] 刻意**不实现** `Serialize`/`Deserialize`（模型的设计），
//! [`UndoState`] 因此也不可能被写进 `YebanProjectV1` 或 `project.json`。
//! 可机械验证的推论有两条（判据钉住）：
//!
//! - 撤销前后 `history.dag` 的**字节完全相同**（撤销不动图谱，只动文档与游标）；
//! - 撤销后的 `project.json` 里既没有"游标"，也没有任何新键 ——
//!   它的键集合与"历史上的那一版工程"逐键相同。
//!
//! ## 一次提交 = 一条 op = **一步**撤销
//!
//! [`commit`] 把一批 op 包成一个 [`Op::Batch`]，整个批**原子**地施加（模型 `Op::Batch::commit`
//! 在克隆体上试跑），并且只产生一条 [`StampedOp`] ⇒ `yeban_propose_section` 产出的那批
//! （章节 + 摆放 + 声部连接）算**一步**，不是 N 步。
//!
//! ## 多父合并提交：[`commit_merge`]
//!
//! [`commit_merge`] 与 [`commit`] 是**同一个实现体**（私有 [`commit_with`]），只差一个
//! "额外父集合"参数。它把 `yeban-model` 的 [`CommitGraph::append_merge`] 用于
//! "提案分支 → 主分支"的合并，因此**合并这件事写进图谱**，而不是只写在调用方的记录里。
//! 主干的形状不变：`append_merge` 的第一父恒为当前分支头，
//! [`CommitGraph::ancestry`] 与跨提交撤销仍然只走主干。
//!
//! ## 判据怎么用本文件
//!
//! 本文件的 `#[cfg(test)]` 会**在两个 crate 里各跑一遍**（这正是"同一份实现"的证据）。
//! 两侧入口各自的端到端判据住在：
//! `crates/yeban-mcp/tests/undo_wiring.rs`（工具面）与 `crates/yeban-app/src/undo.rs` 的判据
//! + `crates/yeban-app/tests/undo_wiring_ui.rs`（界面面）。

use std::cell::{OnceCell, Ref, RefCell};
use std::fmt;
use std::ops::Deref;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use yeban_model::{
    AssetHash, CommitDraft, CommitGraph, EntityId, HistoryStats, Op, OpOrigin, StampedOp,
    UndoCursor, YebanProjectV1, container,
};

/// 主分支名（与 `yeban-model` / `domain::MAIN_BRANCH` 同一个字面量，只此一处）。
pub const MAIN_BRANCH: &str = "main";

/// **无分支**的响亮显示值（T-FIX-2005299）。
///
/// 图谱里没有活跃分支时（全新会话、尚未 `genesis`），顶栏与工具响应必须显示它，
/// ⛔ 不许拿 [`MAIN_BRANCH`] 冒充 —— 那会让用户以为自己在 `main` 上提交。
/// 机器侧用 [`UndoDisplay::branch_present`] 区分（`false` ⇒ `branch` 只是被请求的
/// 名字，不是真实存在的分支）。
pub const NO_BRANCH_LABEL: &str = "无分支";

/// 撤销类操作最多一次撤多少步（防止 `steps: u32::MAX` 把会话拖死）。
pub const MAX_STEPS: usize = 10_000;

// ---------------------------------------------------------------------------
// 拒绝
// ---------------------------------------------------------------------------

/// 一次撤销 / 重做 / 提交**被拒绝**的原因。
///
/// 刻意**不**在这里写 "错误码"：错误码是 MCP 契约（`schemas/mcp-tools.schema.json`
/// 的 `ToolResponse.error.code`，ADR-0001 **D25** 的联集 20 值）的词汇，映射住在
/// [`crate::domain`]（契约侧）。界面侧只需要一句人话（[`fmt::Display`]）。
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
    /// 没有可重做的步骤（游标已经在头上）。
    NoRedo,
    /// 撤销位置**不在**提交边界上 —— 本实现保证每次提交恰好一条 op，因此这是
    /// 内部不变量被破坏（图谱不是本会话写出来的），按拒绝处理而不是造一个错的提交。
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
    ///
    /// 旧实现逐步施加、中途失败即返回，前面的步骤已经生效，工程停在"半撤销"状态。
    /// 现在一批只有在全部步骤都能成功时才提交；失败时工程与游标恢复到批前，
    /// 并如实报告"已回滚 `applied` 步、败在第 `failed_at` 步"。工程与游标都不动。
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
    /// 游标推导把某个 setter 误判成"已应用" ⇒ 下一步重做打在错误的文档位置上）。
    /// ⛔ 不把这种会话级不一致伪装成模型 `CONFLICT`：调用方需要知道"重做不可用"
    /// 以及下一步该做什么。工程与游标都不动。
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
    /// ⛔ 不复制整批 op、不复制整份工程，也不静默截断。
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

// ---------------------------------------------------------------------------
// 会话态
// ---------------------------------------------------------------------------

/// 撤销会话的**运行态**：一条游标 + 一个活跃分支名 [MODEL-ISO-001]。
///
/// 两者都**不进** `.yeban`：游标是模型刻意不实现 `Serialize` 的 [`UndoCursor`]，
/// 分支名在图谱里（`history.dag` 的 `branches`）本来就有一份权威记录 ——
/// 本结构记的只是"**当前活跃**的是哪一条"。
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
    ///
    /// # Errors
    ///
    /// 分支不存在 → [`UndoRefusal::NoBranch`]。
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
    /// ## 为什么需要它（而不是把游标写进工程）
    ///
    /// 游标是会话运行态，**不许**落盘 [MODEL-ISO-001]。但"撤销 → 保存 → 退出 →
    /// 重开"是真实用法：文档停在被撤销后的状态，而 `history.dag` 里那条提交还在。
    /// 不处理的话，重开之后按 `Cmd+Z` 会去撤销一条**本来就没应用**的 op ——
    /// 模型会如实拒绝（`OpStateMismatch`），用户看到的是"撤销坏了"。
    ///
    /// 处置不是把游标序列化，而是**推导**：从头上逐条试
    /// [`Op::invert`]（只读：构造逆操作 + 校验它在当前文档上前置条件成立），
    /// 第一个"已应用"的 op 之前就是被撤销的部分。这也顺带证明了一件事：
    /// 游标**可恢复**并不需要被持久化 —— 它是 (`文档`, `图谱`) 的纯函数。
    ///
    /// 返回推导出的已撤销步数。
    ///
    /// # Errors
    ///
    /// 分支不存在或图谱损坏 → 对应的 [`UndoRefusal`]。
    pub fn align_with(
        &mut self,
        graph: &CommitGraph,
        project: &YebanProjectV1,
    ) -> Result<usize, UndoRefusal> {
        let mut cursor = Some(self.head(graph)?);
        let mut skip = 0_usize;
        let mut guard = graph.commit_count() + 1;
        'chain: while let Some(id) = cursor {
            if guard == 0 {
                return Err(UndoRefusal::Model {
                    detail: format!("分支 `{}` 的父链出现环", self.branch),
                });
            }
            guard -= 1;
            let commit = graph.commit(&id).map_err(model_refusal)?;
            for stamped in commit.ops.iter().rev() {
                // ⭐ `T-FIX-2013503`：相对位移（`MoveNote`）的 `invert().is_ok()`
                // 撤销前后都合法，不能当"已应用"证据。与 `redo` 同一条口径：
                // 不可判定 ⇒ 不参与启发式判定（这里按"未应用"计一步，
                // 让撤销→保存→重开后的游标仍能继续 redo）。
                if !op_applied_state_is_indeterminate(&stamped.op)
                    && op_is_applied(&stamped.op, project)
                {
                    break 'chain;
                }
                skip += 1;
            }
            cursor = commit.first_parent();
        }
        self.cursor.reset_to(skip);
        Ok(skip)
    }

    /// 活跃分支上**全部**可回退的 op 数（模型读数：沿 `first_parent` 走到根）。
    ///
    /// 这是"撤销栈深度"的分母；分子是 [`Self::undone`]。
    ///
    /// # Errors
    ///
    /// 分支不存在或图谱损坏 → 对应的 [`UndoRefusal`]。
    pub fn reachable_ops(&self, graph: &CommitGraph) -> Result<usize, UndoRefusal> {
        Ok(scan_first_parent(graph, self.head(graph)?, &self.branch)?.ops)
    }

    /// 还能撤销多少步（**模型读数**减去已撤销步数）。
    ///
    /// # Errors
    ///
    /// 同 [`Self::reachable_ops`]。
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
            // `head` 为 `None` ⇔ `branch_head` 报错 ⇔ 图谱里没有这条分支。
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
    ///
    /// `false` = 图谱为空或该分支不存在 ⇒ `branch` 只是被请求的名字，⛔ 不是真实分支；
    /// 顶栏与工具响应此时必须用 [`Self::branch_label`]（响亮的"无分支"），不许直接显示 `branch`。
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
    /// 实体数据，诊断用 —— 见 [`yeban_model::HistoryStats`]）。
    pub history_estimated_bytes: usize,
    /// 历史上限（提交数；`0` = 不设上限；诊断用）。
    pub history_max_commits: usize,
    /// 本图谱累计被裁剪的提交数（诊断用）。
    pub history_pruned_total: usize,
}

impl UndoDisplay {
    /// 顶栏 / 工具响应里要显示的分支名（T-FIX-2005299）。
    ///
    /// 分支真实存在 ⇒ 真名；不存在 ⇒ 响亮的 [`NO_BRANCH_LABEL`]，⛔ 不返回占位 `main`。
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
///
/// 判据就是模型自己的口径：逆操作的**前置条件**成立 ⇔ 本操作已经生效
/// （见 [`Op::invert`] 的文档："`doc` 用于校验'本操作确实已经作用在这份文档上'"）。
///
/// ⚠ `Op::Batch` 必须**递归到子 op**：模型对批次刻意跳过了逆操作的前置条件检查
/// （批次整体施加是原子的，因此单看批次永远"可逆"）。不递归的话，
/// 撤销位置推导会把"整批被撤掉"误判成"整批已应用"。
fn op_is_applied(op: &Op, doc: &YebanProjectV1) -> bool {
    match op {
        Op::Batch { ops, .. } => ops.iter().all(|inner| op_is_applied(inner, doc)),
        other => other.invert(doc).is_ok(),
    }
}

/// ⭐ T-FIX-969：`invert(doc).is_ok()` 对**相对位移**op 不能判"是否已经应用"——
/// `Op::MoveNote` 的逆只用当前音符位置检查"再移回去是否合法"，撤销前后都为真，
/// 于是 `op_is_applied` 恒 true，正常重做被 `StateMismatch` 误拒（Ctrl+Z 能回退、
/// Ctrl+Shift+Z / 菜单 Redo 却什么都不做）。这类 op 的"已应用"不可由文档单值判定，
/// 重做时直接走 `Op::apply`（它自带前置条件，失败仍会升级为类型化拒绝），
/// ⛔ 不让启发式尺子冒充判决。
fn op_applied_state_is_indeterminate(op: &Op) -> bool {
    match op {
        // 一次提交 = 一条 `Op::Batch`；只要批内有不可判定的相对 op，整批就不参与
        // "已应用"启发式判定（否则批外层仍会被 `invert().is_ok()` 误判为已应用）。
        Op::Batch { ops, .. } => ops.iter().any(op_applied_state_is_indeterminate),
        Op::MoveNote { .. } => true,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// 会话动作：提交 / 撤销 / 重做
// ---------------------------------------------------------------------------

/// 用一条根提交**开启**一个会话（图谱必须为空）。
///
/// # Errors
///
/// 图谱非空、或模型拒绝这次根提交。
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
///
/// 顺序是刻意的，目的是让"工程里有 op、日志里没有"这种最危险的状态**不可能**出现：
///
/// 1. 先在**克隆体**上施加整批（`Op::Batch` 自己也是原子试跑）⇒ 失败时原工程一位不变，
///    而且本函数**不需要**回滚 ⇒ 全仓库的反向应用只剩 `yeban_model` 那一处；
/// 2. 再写提交（可能按 [`CommitGraph::fork_anonymous`] 派生匿名分支）；
/// 3. 写提交成功之后，才把克隆体换成权威工程。
///
/// 若当前有已撤销的步骤，则在**撤销位置**派生匿名分支
/// （原分支头保留为只读孤岛）⇒ 被撤销的 op 不可能被再撤一次。
///
/// # Errors
///
/// 分支不存在、撤销位置不在提交边界上、op 前置条件不成立、图谱写入失败。
pub fn commit(
    graph: &mut CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    request: CommitRequest,
) -> Result<EntityId, UndoRefusal> {
    commit_with(graph, project, state, request, &[])
}

/// 同 [`commit`]，但把这次提交写成**多父合并提交**（`merge_parents` 是额外的父提交）。
///
/// [`CommitGraph::append_merge`] 的语义照搬过来，一字不改：父集合 =
/// `[当前分支头] ++ merge_parents`，**第一父恒为当前分支头**。因此：
///
/// - `CommitGraph::ancestry` 与跨提交撤销走的仍是同一条主干（被合并那一侧的提交
///   **不**出现在主干的祖先链上）⇒ "一次 `Cmd+Z` 回退整套被合并的 op"不变；
/// - 合并关系由**图谱本身**承担，而不是只写在调用方（MCP 的 `Proposal` 记录）里。
///
/// ## `merge_parents` 什么时候**不**生效
///
/// 当前有已撤销的步骤时（`state.cursor.skip > 0`），提交必须落在**撤销位置**上并派生
/// 匿名分支（见 [`commit`] 的第 2 步）—— 那是 [`CommitGraph::fork_anonymous`]，它没有
/// "额外父"这个参数。此时 `merge_parents` 被**忽略**，写出的提交是**单父**的。
///
/// 这一点是刻意**不**静默的：调用方必须从图谱里**读回**这条提交的真实父集合再上报，
/// 而不是把自己请求的父集合当成事实（`crate::domain` 的 `yeban_merge_proposal` 就是这么做的）。
///
/// # Errors
///
/// 与 [`commit`] 相同，外加 [`CommitGraph::append_merge`] 的拒绝（父集合内有重复、
/// 某个父不是已知提交）。
pub fn commit_merge(
    graph: &mut CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    request: CommitRequest,
    merge_parents: &[EntityId],
) -> Result<EntityId, UndoRefusal> {
    commit_with(graph, project, state, request, merge_parents)
}

/// 一次提交允许携带的**子 op 数上限**（T-FIX-2003171）。
///
/// 与 [`MAX_STEPS`] 是两件事：`MAX_STEPS` 限制一次撤销/重做**撤多少步**，这里限制
/// 一批里有多少条子 op。`Op::Batch::ops` 本身没有长度字段，而 MIDI 导入、大选区删除/
/// 复制、量化/人性化都能一次产出与音符数成正比的 op 数（`crates/yeban-midi/src/import.rs`
/// 就是按音符数 `with_capacity`）—— 没有这道闸门时，一次提交的内存代价能随工程规模翻倍。
///
/// 取值 250_000：16 轨、每轨约 1 万音符的 MIDI 导入（≈ 10 万条 op）仍可**一次性**提交，
/// 同时把单批内存钉在 `ops × 单条载荷` 的量级（实测见交付回执与
/// `examples/batch_scale.rs`）。
pub const MAX_COMMIT_OPS: usize = 250_000;

/// 单批容量守卫：超限**响亮拒绝**，绝不静默截断。
///
/// 静默截断会改变用户语义（一次手势必须正好一步撤销），因此超限时只给出可行动的
/// 拒绝：调用方拿到 `ops` 与 `max`，可以按语义安全的方式自行分批，每批仍是一步撤销。
///
/// # Errors
///
/// 超过 [`MAX_COMMIT_OPS`] 时返回 [`UndoRefusal::BatchTooLarge`]。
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
) -> Result<EntityId, UndoRefusal> {
    // 0) 容量护栏必须在**任何** clone 之前：超大批次不该先复制整批 op，更不该复制整份工程。
    check_batch_size(request.ops.len())?;
    let batch = Op::Batch {
        ops: request.ops,
        description: request.message.clone(),
    };
    // 1) 原子性不再靠整份工程深拷贝（T-FIX-2003171）：先取这批 op 的**结构化逆操作**，
    //    再就地施加。逆批次只复制这批 op，拷贝量与 `ops` 数成正比、不随工程规模整份复制；
    //    模型层的 `Op::Batch` 提交路径同样逐条记录结构化逆操作并在失败时回滚
    //    （见 `crates/yeban-model/src/ops.rs` 的 `Batch` 分支注释）。
    let rollback = batch.invert(project).map_err(model_refusal)?;
    // 2) 写提交（可能派生匿名分支）所需的**只读**前置判断先做完，让"施加之后"没有
    //    会早退的 `?` —— 早退会把已施加的批次留在工程里。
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
    batch.apply(project).map_err(model_refusal)?;
    let stamped = vec![StampedOp::new(request.origin, request.now_ms, batch)];
    let draft = CommitDraft::new(
        EntityId::new(),
        state.branch.clone(),
        state.author.clone(),
        request.message,
    )
    .with_created_at(request.now_ms)
    .with_ops(stamped);
    // `fork_anonymous` 会用 `anon-<新提交 ULID>` 命名分支并**忽略**草稿里的分支名，
    // 因此这里把几种写法的返回值归一成"（可选的新分支名, 提交身份）"。
    //
    // ⚠ 分支顺序即语义：有已撤销的步骤时 `fork_from` 恒为 `Some`，此时多父合并**写不出来**
    // （`fork_anonymous` 没有额外父参数）⇒ `merge_parents` 被忽略，写出的是单父提交。
    // 调用方必须从图谱读回真实父集合，见 [`commit_merge`] 的文档。
    let written = match fork_from {
        Some(from) => graph
            .fork_anonymous(&from, draft)
            .map(|(branch, id)| (Some(branch), id)),
        None if graph.commit_count() == 0 => graph.genesis(draft).map(|id| (None, id)),
        None if !merge_parents.is_empty() => graph
            .append_merge(draft, merge_parents)
            .map(|id| (None, id)),
        None => graph.append(draft).map(|id| (None, id)),
    };
    // 3) 提交写成之后工程才算落定；写失败必须把工程**逐位**回到提交前。
    let (new_branch, id) = match written {
        Ok(pair) => pair,
        Err(error) => {
            // 就地回滚：按结构化逆操作重放，不换入另一份副本。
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
///
/// 与旧实现每次 `state.undoable(graph)` 从分支头重扫整条链不同，这里直接用
/// [`CommitGraph::ops_backwards_with_cursor`]：游标命中位置缓存时只读当前提交，
/// 连续单步撤销的总代价是 O(K) 而不是 O(K²)。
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
        return Err(UndoRefusal::NoHistory { undoable: 0 });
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

/// 将要被撤销的 op 变体名（**只读**；顺序 = 处理顺序）。
///
/// # Errors
///
/// 没有可撤销的历史 ⇒ [`UndoRefusal::NoHistory`]。
pub fn undo_op_kinds(
    graph: &CommitGraph,
    state: &UndoState,
    steps: usize,
) -> Result<Vec<&'static str>, UndoRefusal> {
    let (_, ops) = plan_undo_ops(graph, state, steps)?;
    Ok(ops.iter().map(|stamped| stamped.op.name()).collect())
}

/// 将要被重做的 op 变体名（**只读**；顺序 = 处理顺序）。
///
/// # Errors
///
/// 没有可重做的步骤 ⇒ [`UndoRefusal::NoRedo`]。
pub fn redo_op_kinds(
    graph: &CommitGraph,
    state: &UndoState,
    steps: usize,
) -> Result<Vec<&'static str>, UndoRefusal> {
    let (head, steps) = plan_redo(graph, state, steps)?;
    let mut kinds: Vec<&'static str> = Vec::with_capacity(steps);
    for offset in 0..steps {
        let index = state.cursor.skip - 1 - offset;
        let found = graph
            .ops_backwards_from(&head, index, 1)
            .map_err(model_refusal)?;
        match found.first() {
            Some(stamped) => kinds.push(stamped.op.name()),
            None => return Err(UndoRefusal::NoRedo),
        }
    }
    Ok(kinds)
}

/// `dryRun` 预览：在**克隆体**上算出"撤销 `steps` 步之后的工程"（真状态一位不动）。
///
/// 它调用的就是 [`undo`] 本身（同一个函数、同一串字节），因此"预览说的"与"真做的"
/// 不可能漂移 —— 判据 `dry_run_preview_matches_the_real_undo_byte_for_byte` 钉住这一点。
///
/// # Errors
///
/// 同 [`undo`]。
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
///
/// # Errors
///
/// 同 [`redo`]。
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
///
/// - 步数超过可撤销深度 ⇒ 撤到底并如实返回**实际**步数；
/// - 一步都撤不动 ⇒ [`UndoRefusal::NoHistory`]，**工程与游标都不动**；
/// - 逆操作由模型 [`CommitGraph::undo_with`] 施加，本函数不自己构造逆操作。
///
/// # Errors
///
/// 见 [`UndoRefusal`]。
pub fn undo(
    graph: &CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    steps: usize,
) -> Result<UndoOutcome, UndoRefusal> {
    let (head, preview) = plan_undo_ops(graph, state, steps)?;
    let op_kinds: Vec<&'static str> = preview.iter().map(|stamped| stamped.op.name()).collect();
    let planned = preview.len();
    // T-FIX-2002224：一批撤销必须**全成或全不成**。多步时先留一份批前快照；
    // `undo_with` 逐步施加，中途失败时前面的步骤已经生效 —— 没有快照就会停在
    // "半撤销"。单步失败不会先改变工程（只有那一步），但仍恢复游标缓存，保证
    // 拒绝后会话态逐字段等于批前。
    let snapshot_project = (planned > 1).then(|| project.clone());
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
            // 单步撤销没有"半撤销"可言，保持原有的模型拒绝语义（调用方按老方式处理）；
            // 只有整批事务才改成可定位的 `RolledBack`。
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

/// 重做 `steps` 步（一次 `Cmd+Shift+Z` 传 1）。
///
/// 重做 = 把**刚刚被撤销的那条 op** 按**正向** [`Op::apply`] 再打一次 ——
/// 正向应用是模型自己的入口，本函数依然不写逆操作。
///
/// 与 [`undo`] 同一条批语义（T-FIX-2002224）：多步重做整批成功才留下结果，
/// 中途失败则工程与游标回滚到批前，并响亮报告败在第几步。
///
/// # Errors
///
/// 没有可重做的步骤 ⇒ [`UndoRefusal::NoRedo`]；中途失败 ⇒ [`UndoRefusal::RolledBack`]。
pub fn redo(
    graph: &CommitGraph,
    project: &mut YebanProjectV1,
    state: &mut UndoState,
    steps: usize,
) -> Result<UndoOutcome, UndoRefusal> {
    let (head, steps) = plan_redo(graph, state, steps)?;
    let op_kinds = redo_op_kinds(graph, state, steps)?;
    let snapshot_project = (steps > 1).then(|| project.clone());
    let snapshot_state = state.clone();
    let attempt: Result<(), UndoRefusal> = (|| {
        for _ in 0..steps {
            let index = state.cursor.skip - 1;
            let found = graph
                .ops_backwards_from(&head, index, 1)
                .map_err(model_refusal)?;
            match found.first() {
                Some(stamped) => {
                    // T-FIX-865：保存已撤销的工程再打开时，游标是从 (文档, 图谱)
                    // 推导的；setter 的前置条件可能只查"实体在不在"，导致推导偏一步，
                    // 于是重做会把已经生效的 op 再打一次（裸模型 CONFLICT）。
                    // 施加前用同一把 `op_is_applied` 尺子校验：已应用 ⇒ 类型化拒绝。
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
                    // 即使前置条件尺子没抓到，施加失败也要如实升级为**类型化**拒绝：
                    // 重开后的游标是从 (文档, 图谱) 推导的，setter 的弱前置条件会让它偏一步。
                    // ⛔ 不把这种会话级不一致伪装成裸模型 CONFLICT（调用方无从下手）。
                    stamped
                        .op
                        .apply(project)
                        .map_err(|error| UndoRefusal::StateMismatch {
                            op: stamped.op.name().to_owned(),
                            hint: format!(
                                "模型拒绝 `{error}`；当前工程与重做栈不一致，本会话不能安全重做。\
                                 请在撤销前保存，或重新打开未撤销的工程后重试。"
                            ),
                        })?
                }
                None => return Err(UndoRefusal::NoRedo),
            }
            state.cursor.skip -= 1;
        }
        // 重做把 `skip` 减小；位置缓存里的 `skip` 仍是重做前的值，虽然当前
        // 失效判据能挡住它，但"恰好相等"的旧位置在逻辑上仍不可用。显式丢弃，
        // 下一次撤销从新头按 `skip` 重新定位，不依赖隐式条件。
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
        // 单步重做沿用原有的类型化拒绝；只有整批事务才报 `RolledBack`。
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
///
/// 记 `k = cursor.skip`（已撤销的步数）、`newer(c)` = **比 `c` 新**的提交携带的 op 总数。
/// 撤销 `k` 步之后，文档状态 = "所有 op 减去最新的 `k` 条" ⇒ 只有当 `newer(c) == k`
/// 时，文档状态才恰好等于"提交 `c` 的状态"（`c` 及其祖先的 op 全在、更新的全不在）。
/// 因此上溯时**先判后加**：命中 `newer == k` 的提交就是派生点。
///
/// 本实现保证每次提交恰好一条 op，因此正常路径上**必然**命中
/// （撤销到底时会命中那条 0 op 的根提交）。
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

// ---------------------------------------------------------------------------
// 会话（拥有工程 + 图谱 + 会话态）
// ---------------------------------------------------------------------------

/// **界面侧**用的完整会话：工程 + 提交图谱 + 会话态 + 打开来源。
///
/// MCP 侧的 `Domain` 不持有它（工程住在 `Active` 里、图谱住在 `Domain` 上，
/// 两者与锁/资产池的生命周期绑在一起），而是直接调用本模块的**自由函数**
/// （[`genesis`] / [`commit`] / [`undo`] / [`redo`]）——
/// 因此会话语义仍然只有一份，不存在"Domain 那一套"与"Session 那一套"。
///
/// ## 工程是共享的（`Rc<RefCell<…>>`，T-ISS-MWW4H8J6）
///
/// 会话**不拥有**工程文档的独一份：`project` 是与打开者共享的同一份
/// `Rc<RefCell<YebanProjectV1>>` —— 打开时从归档里**搬**进来（`std::mem::take`），
/// ⛔ 不再 `archive.project.clone()`（T-FIX-428 回执 §5 遗留的整工程克隆）。
/// `Clone` 一个会话于是共享同一份工程（`Rc` 计数 +1，⛔ 不复制文档）——
/// 会话的"拥有"只在图谱与会话态上，工程永远只有一份。调用方若需要一份
/// 独立的工程文档，必须显式 `(*session.project()).clone()`。
#[derive(Clone, Debug)]
pub struct UndoSession {
    project: Rc<RefCell<YebanProjectV1>>,
    graph: UndoGraph,
    state: UndoState,
    label: String,
}

impl UndoSession {
    /// 打开一个工程（**新会话**：撤销不跨越打开边界）。图谱从一条根提交开始。
    ///
    /// # Errors
    ///
    /// 根提交被模型拒绝。
    pub fn open(
        label: impl Into<String>,
        author: &str,
        project: YebanProjectV1,
        now_ms: u64,
    ) -> Result<Self, UndoRefusal> {
        Self::open_from_shared(label, author, Rc::new(RefCell::new(project)), now_ms)
    }

    /// 打开一个工程，但**共享调用方已经持有的那一份工程文档**（⛔ 不复制）。
    ///
    /// 与 [`Self::open`] 的唯一区别是工程的来源：这里不接手一份值、
    /// 而是接手一份 `Rc` 句柄 —— 调用方（`yeban_app::undo::open_undo_session`）
    /// 把归档里的工程**搬**进这份句柄之后，会话与打开者读到的是同一份文档。
    ///
    /// # Errors
    ///
    /// 根提交被模型拒绝。
    pub fn open_from_shared(
        label: impl Into<String>,
        author: &str,
        project: Rc<RefCell<YebanProjectV1>>,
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
    ///
    /// 空图谱等价于 [`Self::open`]。图谱必须带 `main` 分支，否则拒绝
    /// （宁可承认"读不懂"，也不假装有一条可撤销的历史）。
    ///
    /// 游标按 [`UndoState::align_with`] 从（文档, 图谱）**推导**：
    /// "撤销 → 保存 → 重开"之后，重做栈因此仍然是对的，而游标一个字节都没落盘。
    ///
    /// # Errors
    ///
    /// 图谱非空却没有 `main` 分支。
    pub fn open_with_graph(
        label: impl Into<String>,
        author: &str,
        project: YebanProjectV1,
        graph: CommitGraph,
        now_ms: u64,
    ) -> Result<Self, UndoRefusal> {
        Self::open_with_graph_from_shared(
            label,
            author,
            Rc::new(RefCell::new(project)),
            graph,
            now_ms,
        )
    }

    /// 与 [`Self::open_with_graph`] 相同，但**共享调用方已经持有的那一份工程文档**
    /// （⛔ 不复制）—— 见 [`Self::open_from_shared`]。
    ///
    /// # Errors
    ///
    /// 图谱非空却没有 `main` 分支。
    pub fn open_with_graph_from_shared(
        label: impl Into<String>,
        author: &str,
        project: Rc<RefCell<YebanProjectV1>>,
        graph: CommitGraph,
        now_ms: u64,
    ) -> Result<Self, UndoRefusal> {
        if graph.commit_count() == 0 {
            return Self::open_from_shared(label, author, project, now_ms);
        }
        let mut session = Self {
            project,
            graph: graph.into(),
            state: UndoState::new(author),
            label: label.into(),
        };
        // T-FIX-1484：会话按**保存时的活跃分支**初始化。撤销后继续提交会派生
        // 匿名分支，若这里无条件回到 main，工程内容与游标就对不上（undo 报
        // NoHistory、redo 报 StateMismatch）。旧文件没有该字段 ⇒ None ⇒ 仍是 main。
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
    ///
    /// ⚠ 返回的是**借用**（`Ref`），不是 `&YebanProjectV1`：工程住在共享的
    /// `Rc<RefCell<…>>` 里，调用方在借用期间不能再 `borrow_mut()` 它
    /// （`RefCell already borrowed` 会 panic —— 借用期只做读数）。
    /// 需要 `&YebanProjectV1` 时写 `&session.project()`。
    #[must_use]
    pub fn project(&self) -> Ref<'_, YebanProjectV1> {
        self.project.borrow()
    }

    /// 与打开者共享的那一份工程句柄（`Rc` 计数 +1，⛔ 不复制文档）。
    #[must_use]
    pub fn project_shared(&self) -> Rc<RefCell<YebanProjectV1>> {
        Rc::clone(&self.project)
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
    ///
    /// # Errors
    ///
    /// 见 [`commit`]。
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
    ///
    /// # Errors
    ///
    /// 见 [`undo`]。
    pub fn undo_steps(&mut self, steps: usize) -> Result<UndoOutcome, UndoRefusal> {
        undo(
            &self.graph,
            &mut self.project.borrow_mut(),
            &mut self.state,
            steps,
        )
    }

    /// 重做（见自由函数 [`redo`]）。
    ///
    /// # Errors
    ///
    /// 见 [`redo`]。
    pub fn redo_steps(&mut self, steps: usize) -> Result<UndoOutcome, UndoRefusal> {
        redo(
            &self.graph,
            &mut self.project.borrow_mut(),
            &mut self.state,
            steps,
        )
    }

    /// 工程内容的**确定性容器字节**（判据的逐字节指纹）。
    ///
    /// # Errors
    ///
    /// 容器写出失败。
    pub fn project_bytes(&self) -> Result<Vec<u8>, UndoRefusal> {
        canonical_project_bytes(&self.project.borrow())
    }

    /// 工程内容的 SHA-256（十六进制小写）——比整段字节更好放进日志与断言。
    ///
    /// # Errors
    ///
    /// 同 [`Self::project_bytes`]。
    pub fn fingerprint(&self) -> Result<String, UndoRefusal> {
        Ok(AssetHash::of_bytes(&self.project_bytes()?).to_string())
    }

    /// **判据专用**的可变工程入口：模拟"有人绕开 Ops Log 直接改了工程"，
    /// 用来证明逆操作前置条件不成立时撤销会**拒绝**并且不动工程。
    ///
    /// 只在测试构建里存在（`#[cfg(test)]`），生产二进制里没有这个口子。
    #[cfg(test)]
    pub fn project_mut_for_tests(&mut self) -> std::cell::RefMut<'_, YebanProjectV1> {
        self.project.borrow_mut()
    }
}

/// 工程 → **确定性**容器字节（`project.json` + 空 `history.dag` + 空资产池）。
///
/// 为什么用它当"逐字节"的标尺：容器写出用**固定 DOS 时间戳**（`1980-01-01`），
/// 因此同一份工程两次写出的字节完全相同 —— 它是 `serde_json::to_vec(工程)` 的一个
/// 确定性外壳，而且**不需要** `yeban-app` 引入 `serde_json`。
///
/// # Errors
///
/// 容器写出失败。
pub fn canonical_project_bytes(project: &YebanProjectV1) -> Result<Vec<u8>, UndoRefusal> {
    container::write_project_container(project, &[], &std::collections::BTreeMap::new()).map_err(
        |error| UndoRefusal::Serialization {
            detail: error.to_string(),
        },
    )
}

/// 工程内容的 SHA-256（十六进制小写）。
///
/// # Errors
///
/// 同 [`canonical_project_bytes`]。
pub fn project_fingerprint(project: &YebanProjectV1) -> Result<String, UndoRefusal> {
    Ok(AssetHash::of_bytes(&canonical_project_bytes(project)?).to_string())
}

// ---------------------------------------------------------------------------
// 判据夹具：两侧共用的**确定性编辑脚本**
// ---------------------------------------------------------------------------

/// 一次"改一个音符力度"的确定性编辑脚本（两侧接线判据共用）。
///
/// 为什么它住在**生产文件**里而不是某个 `tests/` 里：UI 路径与 MCP 路径必须撤
/// **同一串 op**，否则"两侧逐字节相同"就退化成"两个夹具恰好一致"。
/// 夹具放一处（本文件），MCP 侧用它构造 `yeban_edit_notes` 的实参，
/// 界面侧用它构造同一批 `Op` —— 于是两侧的起点、编辑、终点都同源。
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
///
/// 选法完全确定（`BTreeMap` 迭代序 + 取第一个有音符的片段），因此两侧拿到同一组身份。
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

// ---------------------------------------------------------------------------
// "只有一个撤销实现"的机械守卫
// ---------------------------------------------------------------------------

/// 一份待扫描的源码（路径 + 内容）。
pub type SourceFile = (String, String);

/// 这个路径是不是**本共享实现自己**（两个 crate、两个平台下都成立）。
///
/// ## 为什么必须平台无关（CI 抓出来的两个真红点）
///
/// Windows 的 `Path::display()` 用 `\` 作分隔符，Linux/macOS 用 `/`。任何
/// `path.ends_with("src/undo_session.rs")` 形态的判断在 Windows 上都会**漏判自己**：
/// 守卫于是把自己的两处生产命中（只读推导用的 `invert(`、唯一执行者 `.undo_with(`）
/// 当成"第二份撤销实现"（CI run 37268427827 的 windows 腿）。
///
/// ## 为什么只此一处口径
///
/// "这是不是共享实现"这个判断有三个调用点：扫描器自己、共享实现的判据、以及
/// `crates/yeban-mcp/tests/undo_wiring.rs` 的源码级判据。**三处都调本函数** ——
/// 第一版把它们各写了一遍，于是修好了一处、漏了另一处
/// （CI run 37268901708 的 windows 腿又红在同一条判据上）。
///
/// 判据：分隔符归一化之后，路径尾部恰好是 `crates/yeban-mcp/src/undo_session.rs`
/// （两个 crate 反推出来的路径都落在这一个尾部上），并且带一条**反向**回归 ——
/// 别的 crate 下的同名文件**不得**被当成自己（否则守卫会空转）。
#[must_use]
pub fn is_the_shared_session(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    // 归一化后仍可能是 `…/crates/yeban-mcp/../../crates/yeban-mcp/src/undo_session.rs`
    // （`production_source_roots` 会拼出 `../..`），`ends_with` 对此天然成立。
    normalized.ends_with("crates/yeban-mcp/src/undo_session.rs")
        || std::path::Path::new(path).ends_with(
            std::path::Path::new("crates")
                .join("yeban-mcp")
                .join("src")
                .join("undo_session.rs"),
        )
}

/// 取一份源码的**生产区**（`#[cfg(test)]` 属性**行**之前的全部内容）。
///
/// 判据必须只看生产代码：本仓库的判据都写在文件尾部的 `#[cfg(test)] mod tests` 里，
/// 而为了对账在测试里调一次 `apply_inverse` 是正当的。
/// ⚠ 用"整行以 `#[cfg(test)]` 开头"而不是 `find("#[cfg(test)]")`：后者会把**文档注释里
/// 提到这个词**的地方当成测试区起点（本文件与 `domain/mod.rs` 的文档都提到过）。
///
/// `pub`：`domain::automation_audit` / `domain::extension_audit` 各有一份**同口径**的
/// 拷贝（那两份要能被**裸 `rustc` 独立跑**，因此不能依赖 crate 内任何东西）；集成判据
/// `tests/extension_tools.rs::production_region_agrees_across_the_three_copies`
/// 断言三份实现在真实源码上逐字节相同 —— 于是"三份拷贝"不会变成三种口径。
/// （与 [`read_rust_sources`] / [`production_source_roots`] 一样，为判据而公开。）
pub fn production_region(text: &str) -> String {
    text.lines()
        .take_while(|line| !line.trim_start().starts_with("#[cfg(test)]"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 扫描生产源码里是否出现**第二份撤销实现**（纯函数，返回违规清单，空 = 干净）。
///
/// 判据是 grep 级 + 结构级：
///
/// 1. 除本文件外，任何**生产**代码里出现 `apply_inverse` / `structural_inverse` /
///    `invert(` ⇒ 有人在自写反向应用（那就是第二份撤销语义）；
/// 2. 除本文件外，任何生产代码里出现 `.undo_with(` / `.undo(` ⇒ 绕开共享实现直接调模型
///    （撤销的会话语义会分叉）。
///
/// `#[cfg(test)]` 之后的区域**不算生产代码**（本仓库的判据都写在文件尾部），
/// 因此测试里为了对账而调用 `apply_inverse` 不会被误伤。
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
///
/// 由 `CARGO_MANIFEST_DIR` 反推：本文件被 `crates/yeban-mcp` 与 `crates/yeban-app`
/// 两侧编译，两者的清单目录都在 `crates/<name>` ⇒ `../..` 恒为仓库根。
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

// ---------------------------------------------------------------------------
// 判据
// ---------------------------------------------------------------------------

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
    use super::*;
    use yeban_model::samples::filled_project;

    const NOW: u64 = 1_760_000_000_000;

    fn session() -> (UndoSession, WiringFixture) {
        let project = filled_project();
        let fixture = wiring_fixture(&project).expect("规范样本工程里有 MIDI 音符");
        let session = UndoSession::open("<fixture>", "yeban-app", project, NOW).expect("打开");
        (session, fixture)
    }

    #[test]
    fn a_hundred_thousand_commit_session_scans_once_across_undo_redo_and_save() {
        use std::time::Instant;
        use yeban_model::commit::encode_history_dag;

        const COMMITS: usize = 100_000;
        let mut graph = CommitGraph::new();
        graph.set_max_commits(0);
        genesis(&mut graph, &mut UndoState::new("fixture"), NOW, "root").unwrap();
        let mut project = filled_project();
        for index in 1..COMMITS {
            let title = format!("version {index}");
            let op = Op::SetTitle {
                old_title: std::mem::replace(&mut project.title, title.clone()),
                new_title: title,
            };
            graph
                .append(
                    CommitDraft::new(EntityId::new(), MAIN_BRANCH, "fixture", "rename")
                        .with_created_at(NOW)
                        .with_ops(vec![StampedOp::new(OpOrigin::UserUi, NOW, op)]),
                )
                .expect("append fixture commit");
        }
        let mut session =
            UndoSession::open_with_graph("<long history>", "fixture", project, graph, NOW).unwrap();
        FIRST_PARENT_SCANS.with(|count| count.set(0));
        HISTORY_STATS_SCANS.with(|count| count.set(0));

        let started = Instant::now();
        let display = session.display();
        let first = started.elapsed();
        let save_graph = session.graph_arc();
        assert_eq!(display.commit_count, COMMITS);
        assert_eq!(display.first_parent_commits, COMMITS);
        assert_eq!(display.undoable, COMMITS - 1);

        let started = Instant::now();
        assert_eq!(session.undo_steps(1).unwrap().steps, 1);
        assert_eq!(session.display().undoable, COMMITS - 2);
        assert_eq!(session.redo_steps(1).unwrap().steps, 1);
        assert_eq!(session.display(), display);
        let round_trip = started.elapsed();

        let time_machine_graph = session.graph_arc();
        assert!(Arc::ptr_eq(&save_graph, &time_machine_graph));
        assert!(std::ptr::eq(save_graph.as_ref(), session.graph()));
        let encoded = encode_history_dag(&save_graph);
        assert!(!encoded.is_empty());
        FIRST_PARENT_SCANS.with(|count| assert_eq!(count.get(), 1, "one first-parent scan"));
        HISTORY_STATS_SCANS.with(|count| assert_eq!(count.get(), 1, "one history totals scan"));
        eprintln!(
            "{COMMITS} commits; cold display {first:?}; undo + redo + displays {round_trip:?}; encoded {} bytes; one scan of each kind; zero full graph copies for readers",
            encoded.len()
        );
    }

    #[test]
    fn snapshot_and_readouts_refresh_on_writes_even_when_the_active_head_is_unchanged() {
        let (mut session, fixture) = session();
        commit_fixture(&mut session, &fixture);
        let initial = session.display();
        let snapshot = session.graph_arc();
        let head = initial.head.unwrap();

        session
            .graph
            .make_mut()
            .create_branch("proposal".to_owned(), &head)
            .unwrap();
        let with_proposal = session.display();
        assert_eq!(with_proposal.head, initial.head);
        assert_eq!(with_proposal.branch_count, initial.branch_count + 1);
        assert_eq!(snapshot.branch_count(), initial.branch_count);
        assert!(!Arc::ptr_eq(&snapshot, &session.graph_arc()));

        let graph = session.graph.make_mut();
        graph.branches.remove("proposal").expect("proposal branch");
        assert_eq!(graph.set_max_commits(1), initial.commit_count - 1);
        let pruned = session.display();
        assert_eq!(pruned.head, initial.head);
        assert_eq!(pruned.first_parent_commits, 1);
        assert_eq!(pruned.history_pruned_total, initial.commit_count - 1);
        assert_eq!(snapshot.commit_count(), initial.commit_count);
    }

    fn commit_fixture(session: &mut UndoSession, fixture: &WiringFixture) {
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 改力度".to_owned(),
                ops: vec![fixture.op()],
            })
            .expect("提交");
    }

    /// 当前音符力度（用来构造"前置条件成立"的下一条 op）。
    fn current_velocity(session: &UndoSession, fixture: &WiringFixture) -> u8 {
        session
            .project()
            .clip_pool
            .get(&fixture.clip_id)
            .and_then(|entry| entry.content.notes())
            .and_then(|notes| notes.get(&fixture.note_id))
            .expect("音符")
            .velocity
    }

    /// 构造一条"以当前力度为 old_vel"的力度修改 op。
    fn velocity_op(session: &UndoSession, fixture: &WiringFixture, new_vel: u8) -> Op {
        Op::ModifyNoteVelocity {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note_id: fixture.note_id,
            old_vel: current_velocity(session, fixture),
            new_vel,
        }
    }

    /// 判据 ①（模型侧）：单步撤销**逐字节**回到上一版。
    #[test]
    fn single_undo_returns_to_the_previous_bytes() {
        let (mut session, fixture) = session();
        let before = session.project_bytes().expect("字节");
        commit_fixture(&mut session, &fixture);
        let edited = session.project_bytes().expect("字节");
        assert_ne!(before, edited, "夹具必须真的改了工程");

        let outcome = session.undo_steps(1).expect("撤销");
        assert_eq!(outcome.steps, 1);
        assert_eq!(outcome.undone_total, 1);
        // 一次提交 = 一条 `Op::Batch`（整批算一步）⇒ 被撤销的 op 就是那个批次。
        assert_eq!(outcome.op_kinds, vec!["Batch"]);
        assert_eq!(
            session.project_bytes().expect("字节"),
            before,
            "逐字节回到上一版"
        );
        assert_eq!(
            session.project().tracks.len(),
            filled_project().tracks.len()
        );
    }

    /// 判据 ②：连续 N 步撤销**逐步**回退（每一步都逐字节可比）。
    #[test]
    fn consecutive_undos_step_back_byte_by_byte() {
        let (mut session, fixture) = session();
        let v0 = session.project_bytes().expect("字节");
        let mut states = vec![v0.clone()];
        for step in 0..3_u8 {
            let op = velocity_op(&session, &fixture, 30 + step);
            session
                .commit(CommitRequest {
                    now_ms: NOW + u64::from(step) + 1,
                    origin: OpOrigin::UserUi,
                    message: format!("判据夹具 #{step}"),
                    ops: vec![op],
                })
                .expect("提交");
            states.push(session.project_bytes().expect("字节"));
        }
        assert_eq!(session.state().undoable(&session.graph).expect("可撤销"), 3);
        for step in (0..3).rev() {
            session.undo_steps(1).expect("撤销");
            assert_eq!(
                session.project_bytes().expect("字节"),
                states[step],
                "第 {step} 步快照必须逐字节可回到"
            );
        }
        assert_eq!(
            session.undo_steps(1).unwrap_err(),
            UndoRefusal::NoHistory { undoable: 0 }
        );
    }

    /// 判据 ③：重做**逐字节**回到撤销前。
    #[test]
    fn redo_returns_to_the_bytes_before_the_undo() {
        let (mut session, fixture) = session();
        commit_fixture(&mut session, &fixture);
        let edited = session.project_bytes().expect("字节");
        let restored = session.undo_steps(1).expect("撤销");
        assert_eq!(restored.steps, 1);

        let redone = session.redo_steps(1).expect("重做");
        assert_eq!(redone.steps, 1);
        assert_eq!(redone.undone_total, 0);
        assert_eq!(session.project_bytes().expect("字节"), edited);
        assert_eq!(session.redo_steps(1).unwrap_err(), UndoRefusal::NoRedo);
    }

    /// 判据 ⑥（模型侧）：`dryRun` 式的**只读模拟**与真做逐字节一致，且模拟不改任何状态。
    #[test]
    fn the_read_only_simulation_matches_the_real_undo_and_redo() {
        let (mut session, fixture) = session();
        commit_fixture(&mut session, &fixture);
        let before = session.project_bytes().expect("字节");
        let state = session.state().clone();

        // 模拟撤销：只读，真状态一位不动。
        let simulated =
            simulate_undo(session.graph(), &session.project(), &state, 1).expect("模拟");
        assert_eq!(
            session.project_bytes().expect("字节"),
            before,
            "模拟不得改真状态"
        );
        assert_eq!(session.state(), &state, "模拟不得改会话态");
        assert_eq!(
            undo_op_kinds(session.graph(), &state, 1).expect("预览 op"),
            vec!["Batch"]
        );

        // 真做：与模拟逐字节相同。
        let outcome = session.undo_steps(1).expect("真做");
        assert_eq!(outcome.steps, 1);
        assert_eq!(
            canonical_project_bytes(&simulated).expect("模拟字节"),
            session.project_bytes().expect("真做字节"),
            "预览与真做必须逐字节相同"
        );

        // 模拟重做：同样只读、同样逐字节一致。
        let undone_state = session.state().clone();
        let undone_bytes = session.project_bytes().expect("字节");
        assert_eq!(
            redo_op_kinds(session.graph(), &undone_state, 1).expect("预览 op"),
            vec!["Batch"]
        );
        let simulated_redo =
            simulate_redo(session.graph(), &session.project(), &undone_state, 1).expect("模拟");
        assert_eq!(session.project_bytes().expect("字节"), undone_bytes);
        session.redo_steps(1).expect("真做");
        assert_eq!(
            canonical_project_bytes(&simulated_redo).expect("模拟字节"),
            session.project_bytes().expect("真做字节")
        );
        assert_eq!(session.project_bytes().expect("字节"), before);
    }

    /// 判据 ④（模型侧）：`Op::Batch` 的多条子 op 算**一步**，不是 N 步。
    #[test]
    fn a_batch_counts_as_exactly_one_step() {
        let (mut session, fixture) = session();
        let before = session.project_bytes().expect("字节");
        // 三条子 op（力度 42 → 99 → 回到原值），整批必须原子地一步回退。
        let old = current_velocity(&session, &fixture);
        let first = velocity_op(&session, &fixture, 42);
        let second = Op::ModifyNoteVelocity {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note_id: fixture.note_id,
            old_vel: 42,
            new_vel: 99,
        };
        let third = Op::ModifyNoteVelocity {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note_id: fixture.note_id,
            old_vel: 99,
            new_vel: old,
        };
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 批量".to_owned(),
                ops: vec![first, second, third],
            })
            .expect("提交");
        assert_eq!(
            session.state().undoable(&session.graph).expect("可撤销"),
            1,
            "三条子 op 的一条提交 = 一步"
        );
        assert_eq!(current_velocity(&session, &fixture), old);
        let outcome = session.undo_steps(1).expect("撤销");
        assert_eq!(outcome.steps, 1);
        assert_eq!(outcome.op_kinds, vec!["Batch"]);
        assert_eq!(session.project_bytes().expect("字节"), before);
    }

    /// 判据 ⑤：无历史可撤 ⇒ 明确拒绝 + **工程一位不变**。
    #[test]
    fn undo_without_history_refuses_and_leaves_the_project_untouched() {
        let (mut session, _fixture) = session();
        let before = session.project_bytes().expect("字节");
        let fingerprint = session.fingerprint().expect("指纹");
        let head = session.state().head(session.graph()).expect("头");
        assert_eq!(
            session.undo_steps(1).unwrap_err(),
            UndoRefusal::NoHistory { undoable: 0 }
        );
        assert_eq!(session.project_bytes().expect("字节"), before);
        assert_eq!(session.fingerprint().expect("指纹"), fingerprint);
        assert_eq!(session.state().undone(), 0);
        assert_eq!(session.state().head(session.graph()).expect("头"), head);
        assert!(!session.state().can_undo(session.graph()));
    }

    /// T-FIX-2006124：撤销到栈空后再撤销 ⇒ 明确拒绝 + **工程与游标逐字段不变**。
    ///
    /// 复现（ISS-MXA4N7V7-5E6559）：单 op 提交 → undo → redo → undo 到栈空
    /// （skip>0）→ 再 undo。边界那次必须返回 `NoHistory`，且工程字节、指纹、
    /// 游标（undone）、头提交、can_undo/can_redo 全部等于调用前；连续 5 次
    /// 边界撤销都必须如此（上报称约 2/5 次边界点击损坏会话）。
    #[test]
    fn undo_at_empty_stack_refuses_and_leaves_everything_untouched() {
        let (mut session, fixture) = session();
        commit_fixture(&mut session, &fixture);
        session.undo_steps(1).expect("撤销");
        session.redo_steps(1).expect("重做");
        session.undo_steps(1).expect("撤销到栈空");
        assert_eq!(session.state().undone(), 1);
        assert!(!session.state().can_undo(session.graph()));
        assert!(session.state().can_redo());
        let before = session.project_bytes().expect("字节");
        let fingerprint = session.fingerprint().expect("指纹");
        let head = session.state().head(session.graph()).expect("头");
        for _ in 0..5 {
            assert_eq!(
                session.undo_steps(1).unwrap_err(),
                UndoRefusal::NoHistory { undoable: 0 }
            );
            assert_eq!(session.project_bytes().expect("字节"), before);
            assert_eq!(session.fingerprint().expect("指纹"), fingerprint);
            assert_eq!(session.state().undone(), 1);
            assert_eq!(session.state().head(session.graph()).expect("头"), head);
            assert!(!session.state().can_undo(session.graph()));
            assert!(session.state().can_redo());
        }
    }

    /// T-FIX-2006124（静音变体）：同一边界序列，op 为 `SetTrackMute`
    /// （ISS-MXA4N7V7-5E6559 上报的正是静音翻转）。边界撤销同样必须
    /// `NoHistory` 且工程（含 mute 位）与游标逐字段不变，随后 redo
    /// 必须能正常恢复静音。
    #[test]
    fn undo_at_empty_stack_with_mute_op_refuses_and_redo_still_works() {
        let (mut session, fixture) = session();
        let old_mute = session.project().track(&fixture.track_id).expect("轨").mute;
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 静音".to_owned(),
                ops: vec![Op::SetTrackMute {
                    track_id: fixture.track_id,
                    old_mute,
                    new_mute: !old_mute,
                }],
            })
            .expect("提交静音");
        assert_eq!(
            session.project().track(&fixture.track_id).expect("轨").mute,
            !old_mute
        );
        session.undo_steps(1).expect("撤销");
        assert_eq!(
            session.project().track(&fixture.track_id).expect("轨").mute,
            old_mute
        );
        session.redo_steps(1).expect("重做");
        assert_eq!(
            session.project().track(&fixture.track_id).expect("轨").mute,
            !old_mute
        );
        session.undo_steps(1).expect("撤销到栈空");
        assert_eq!(
            session.project().track(&fixture.track_id).expect("轨").mute,
            old_mute
        );
        assert_eq!(session.state().undone(), 1);
        assert!(session.state().can_redo());
        let before = session.project_bytes().expect("字节");
        let fingerprint = session.fingerprint().expect("指纹");
        for _ in 0..5 {
            assert_eq!(
                session.undo_steps(1).unwrap_err(),
                UndoRefusal::NoHistory { undoable: 0 }
            );
            assert_eq!(session.project_bytes().expect("字节"), before);
            assert_eq!(session.fingerprint().expect("指纹"), fingerprint);
            assert_eq!(session.state().undone(), 1);
            assert!(session.state().can_redo());
            assert_eq!(
                session.project().track(&fixture.track_id).expect("轨").mute,
                old_mute
            );
        }
        // 随后 redo 必须正常恢复改动（静音翻转回来）。
        session.redo_steps(1).expect("边界拒绝后重做仍可恢复");
        assert_eq!(
            session.project().track(&fixture.track_id).expect("轨").mute,
            !old_mute
        );
        assert_eq!(session.state().undone(), 0);
    }

    /// T-FIX-2006124（多提交变体）：三条提交（改力度、静音、改名）→ 逐一撤销到
    /// 栈空 → 边界撤销必须 `NoHistory` 且工程与游标逐字段不变，随后 redo
    /// 必须能逐一恢复；再交错 undo/redo 后边界仍干净拒绝。
    #[test]
    fn undo_at_empty_stack_with_three_commits_refuses_cleanly() {
        let (mut session, fixture) = session();
        let old_mute = session.project().track(&fixture.track_id).expect("轨").mute;
        let old_name = session
            .project()
            .track(&fixture.track_id)
            .expect("轨")
            .name
            .clone();
        commit_fixture(&mut session, &fixture);
        session
            .commit(CommitRequest {
                now_ms: NOW + 2,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 静音".to_owned(),
                ops: vec![Op::SetTrackMute {
                    track_id: fixture.track_id,
                    old_mute,
                    new_mute: !old_mute,
                }],
            })
            .expect("提交静音");
        let renamed = format!("{old_name} (renamed)");
        session
            .commit(CommitRequest {
                now_ms: NOW + 3,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 改名".to_owned(),
                ops: vec![Op::SetTrackName {
                    track_id: fixture.track_id,
                    old_name: old_name.clone(),
                    new_name: renamed.clone(),
                }],
            })
            .expect("提交改名");
        // 撤销全部三步到栈空（skip=3），逐次经过位置缓存命中路径。
        session.undo_steps(1).expect("撤销改名");
        session.undo_steps(1).expect("撤销静音");
        session.undo_steps(1).expect("撤销力度");
        assert_eq!(session.state().undone(), 3);
        assert!(!session.state().can_undo(session.graph()));
        assert!(session.state().can_redo());
        let before = session.project_bytes().expect("字节");
        let fingerprint = session.fingerprint().expect("指纹");
        let head = session.state().head(session.graph()).expect("头");
        for _ in 0..5 {
            assert_eq!(
                session.undo_steps(1).unwrap_err(),
                UndoRefusal::NoHistory { undoable: 0 }
            );
            assert_eq!(session.project_bytes().expect("字节"), before);
            assert_eq!(session.fingerprint().expect("指纹"), fingerprint);
            assert_eq!(session.state().undone(), 3);
            assert_eq!(session.state().head(session.graph()).expect("头"), head);
            assert!(!session.state().can_undo(session.graph()));
            assert!(session.state().can_redo());
        }
        // 随后 redo 必须逐一恢复三条改动。
        session.redo_steps(1).expect("重做力度");
        session.redo_steps(1).expect("重做静音");
        session.redo_steps(1).expect("重做改名");
        assert_eq!(session.state().undone(), 0);
        assert_eq!(current_velocity(&session, &fixture), 42);
        assert_eq!(
            session.project().track(&fixture.track_id).expect("轨").mute,
            !old_mute
        );
        assert_eq!(
            session.project().track(&fixture.track_id).expect("轨").name,
            renamed
        );
        // 交错：撤销 2 步、重做 1 步、撤销 2 步到栈空，边界仍干净拒绝。
        session.undo_steps(1).expect("撤销改名");
        session.undo_steps(1).expect("撤销静音");
        session.redo_steps(1).expect("重做静音");
        session.undo_steps(1).expect("撤销静音");
        session.undo_steps(1).expect("撤销力度");
        assert_eq!(session.state().undone(), 3);
        let before = session.project_bytes().expect("字节");
        assert_eq!(
            session.undo_steps(1).unwrap_err(),
            UndoRefusal::NoHistory { undoable: 0 }
        );
        assert_eq!(session.project_bytes().expect("字节"), before);
        assert_eq!(session.state().undone(), 3);
        assert!(session.state().can_redo());
    }

    /// T-FIX-2006124（性质测试）：随机交错提交/撤销/重做/多步撤销/重做、
    /// 撤销后提交（派生匿名分支），每一步后校验不变量：
    /// (a) 任何拒绝（NoHistory/NoRedo/StateMismatch/RolledBack）都必须
    /// 工程与游标一位不变；(b) 工程字节恒等于影子工程；
    /// (c) can_undo/can_redo 与 undoable/undone 读数一致；
    /// (d) 栈空时的撤销必为 NoHistory 且不变。
    /// 若会话层在"任意动作次数/路径组合"下有缺口，本测试应以确定性种子抓到它。
    #[test]
    fn random_undo_redo_sequences_never_corrupt_the_session() {
        /// 确定性 LCG，避免引入 rand 依赖。
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                self.0 >> 33
            }
            fn below(&mut self, n: usize) -> usize {
                (self.next() as usize) % n
            }
        }
        for seed in [1u64, 7, 42, 1234, 20261206] {
            let mut rng = Rng(seed);
            let (mut session, fixture) = session();
            let mut shadow = session.project().clone();
            // 每条提交的 ops（影子按同一顺序施加/回退）。
            let mut history: Vec<Vec<Op>> = Vec::new();
            let mut applied: usize = 0;
            let mut counter: u64 = 0;
            for _step in 0..300 {
                let choice = rng.below(10);
                match choice {
                    // 0..=3: 提交一条新 op（力度 / 静音 / 独奏 / 改名 轮换，
                    // 偶尔两条子 op 一批；撤销后提交会走派生匿名分支路径）。
                    0..=3 => {
                        counter += 1;
                        let kind = rng.below(5);
                        let ops: Vec<Op> = match kind {
                            0 => {
                                let new_vel = [7u8, 42, 90, 120][rng.below(4)];
                                vec![velocity_op(&session, &fixture, new_vel)]
                            }
                            1 => {
                                let old_mute =
                                    session.project().track(&fixture.track_id).expect("轨").mute;
                                vec![Op::SetTrackMute {
                                    track_id: fixture.track_id,
                                    old_mute,
                                    new_mute: !old_mute,
                                }]
                            }
                            2 => {
                                let old_solo =
                                    session.project().track(&fixture.track_id).expect("轨").solo;
                                vec![Op::SetTrackSolo {
                                    track_id: fixture.track_id,
                                    old_solo,
                                    new_solo: !old_solo,
                                }]
                            }
                            3 => {
                                let old_name = session
                                    .project()
                                    .track(&fixture.track_id)
                                    .expect("轨")
                                    .name
                                    .clone();
                                vec![Op::SetTrackName {
                                    track_id: fixture.track_id,
                                    old_name,
                                    new_name: format!("t{counter}"),
                                }]
                            }
                            _ => {
                                let new_vel = [7u8, 42, 90, 120][rng.below(4)];
                                let vop = velocity_op(&session, &fixture, new_vel);
                                let old_mute =
                                    session.project().track(&fixture.track_id).expect("轨").mute;
                                vec![
                                    vop,
                                    Op::SetTrackMute {
                                        track_id: fixture.track_id,
                                        old_mute,
                                        new_mute: !old_mute,
                                    },
                                ]
                            }
                        };
                        let before = session.project_bytes().expect("字节");
                        let undone_before = session.state().undone();
                        let result = session.commit(CommitRequest {
                            now_ms: NOW + counter,
                            origin: OpOrigin::UserUi,
                            message: format!("性质夹具 {counter}"),
                            ops: ops.clone(),
                        });
                        match result {
                            Ok(_) => {
                                // 提交后游标归零、分支上只剩新提交之后的链：
                                // 影子把已撤销的尾巴截掉再追加本批。
                                history.truncate(applied);
                                for op in &ops {
                                    op.apply(&mut shadow).expect("影子施加");
                                }
                                history.push(ops);
                                applied = history.len();
                                assert_eq!(
                                    session.state().undone(),
                                    0,
                                    "seed {seed} 提交后游标归零"
                                );
                            }
                            Err(refusal) => {
                                // 拒绝的提交必须一位不动。
                                assert_eq!(
                                    session.project_bytes().expect("字节"),
                                    before,
                                    "seed {seed} 拒绝的提交改了工程: {refusal:?}"
                                );
                                assert_eq!(
                                    session.state().undone(),
                                    undone_before,
                                    "seed {seed} 拒绝的提交改了游标"
                                );
                            }
                        }
                    }
                    // 4..=6: 撤销 1 步（偶尔 2 步）。
                    4..=6 => {
                        let steps = if rng.below(4) == 0 { 2 } else { 1 };
                        let before = session.project_bytes().expect("字节");
                        let undone_before = session.state().undone();
                        let fingerprint = session.fingerprint().expect("指纹");
                        let result = session.undo_steps(steps);
                        match result {
                            Ok(outcome) => {
                                for _ in 0..outcome.steps {
                                    applied -= 1;
                                    for op in history[applied].iter().rev() {
                                        op.apply_inverse(&mut shadow).expect("影子逆操作");
                                    }
                                }
                                assert_eq!(session.state().undone(), undone_before + outcome.steps);
                            }
                            Err(refusal) => {
                                assert_eq!(
                                    session.project_bytes().expect("字节"),
                                    before,
                                    "seed {seed} 拒绝的撤销改了工程: {refusal:?}"
                                );
                                assert_eq!(
                                    session.fingerprint().expect("指纹"),
                                    fingerprint,
                                    "seed {seed} 拒绝的撤销改了指纹"
                                );
                                assert_eq!(
                                    session.state().undone(),
                                    undone_before,
                                    "seed {seed} 拒绝的撤销改了游标"
                                );
                            }
                        }
                    }
                    // 7..=8: 重做 1 步（偶尔 2 步）。
                    7 | 8 => {
                        let steps = if rng.below(4) == 0 { 2 } else { 1 };
                        let before = session.project_bytes().expect("字节");
                        let undone_before = session.state().undone();
                        let fingerprint = session.fingerprint().expect("指纹");
                        let result = session.redo_steps(steps);
                        match result {
                            Ok(outcome) => {
                                for _ in 0..outcome.steps {
                                    for op in &history[applied] {
                                        op.apply(&mut shadow).expect("影子重做");
                                    }
                                    applied += 1;
                                }
                                assert_eq!(session.state().undone(), undone_before - outcome.steps);
                            }
                            Err(refusal) => {
                                assert_eq!(
                                    session.project_bytes().expect("字节"),
                                    before,
                                    "seed {seed} 拒绝的重做改了工程: {refusal:?}"
                                );
                                assert_eq!(
                                    session.fingerprint().expect("指纹"),
                                    fingerprint,
                                    "seed {seed} 拒绝的重做改了指纹"
                                );
                                assert_eq!(
                                    session.state().undone(),
                                    undone_before,
                                    "seed {seed} 拒绝的重做改了游标"
                                );
                            }
                        }
                    }
                    // 9: 边界撤销——撤销到栈空再多撤一次，必须 NoHistory 且一位不动。
                    _ => {
                        while session.state().can_undo(session.graph()) {
                            let r = session.undo_steps(1);
                            assert!(r.is_ok(), "seed {seed} 栈空前撤销不应失败: {r:?}");
                            applied -= 1;
                            for op in history[applied].iter().rev() {
                                op.apply_inverse(&mut shadow).expect("影子逆操作");
                            }
                        }
                        assert!(!session.state().can_undo(session.graph()));
                        let before = session.project_bytes().expect("字节");
                        let undone_before = session.state().undone();
                        assert_eq!(
                            session.undo_steps(1).unwrap_err(),
                            UndoRefusal::NoHistory { undoable: 0 },
                            "seed {seed} 栈空撤销必须 NoHistory"
                        );
                        assert_eq!(
                            session.project_bytes().expect("字节"),
                            before,
                            "seed {seed} 边界撤销改了工程"
                        );
                        assert_eq!(
                            session.state().undone(),
                            undone_before,
                            "seed {seed} 边界撤销改了游标"
                        );
                    }
                }
                // 每步后：工程恒等于影子；读数自洽。
                let shadow_bytes = canonical_project_bytes(&shadow).expect("影子序列化");
                assert_eq!(
                    session.project_bytes().expect("字节"),
                    shadow_bytes,
                    "seed {seed} 工程与影子分叉"
                );
                let display = session.display();
                assert_eq!(
                    display.undone,
                    session.state().undone(),
                    "seed {seed} undone 读数不一致"
                );
                assert_eq!(
                    display.can_redo,
                    session.state().undone() > 0,
                    "seed {seed} can_redo 不一致"
                );
                assert_eq!(
                    display.can_undo,
                    display.undoable > 0,
                    "seed {seed} can_undo 不一致"
                );
                assert_eq!(
                    display.undone + display.undoable,
                    session
                        .state()
                        .reachable_ops(session.graph())
                        .expect("可达"),
                    "seed {seed} undone+undoable != 链上 op 数"
                );
            }
        }
    }

    /// T-FIX-2002224：多步撤销在第 2 步失败 ⇒ **整批回滚**，工程与游标回到批前。
    ///
    /// 构造：先提交"改名"，再提交"改力度"（最新）；随后绕开 Ops Log 把轨名改掉，
    /// 使改名的逆操作前置条件不成立。撤销 2 步时，力度那一步先成功、改名那一步失败 ——
    /// 旧实现会停在"力度已回、名字未回"的半撤销态；新实现必须把力度也还原。
    #[test]
    fn multi_step_undo_rolls_back_the_whole_batch_on_midway_failure() {
        let (mut session, fixture) = session();
        let old_name = session
            .project()
            .track(&fixture.track_id)
            .expect("轨")
            .name
            .clone();
        let renamed = format!("{old_name} (renamed)");
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 改名".to_owned(),
                ops: vec![Op::SetTrackName {
                    track_id: fixture.track_id,
                    old_name: old_name.clone(),
                    new_name: renamed,
                }],
            })
            .expect("提交改名");
        commit_fixture(&mut session, &fixture);
        session
            .project_mut_for_tests()
            .track_mut(&fixture.track_id)
            .expect("轨")
            .name = "外部改名".to_owned();
        let before = session.project_bytes().expect("字节");
        assert_eq!(current_velocity(&session, &fixture), 42);

        let refusal = session.undo_steps(2).expect_err("第 2 步必须失败");
        match refusal {
            UndoRefusal::RolledBack {
                action,
                applied,
                failed_at,
                ..
            } => {
                assert_eq!(action, "撤销");
                assert_eq!(applied, 1, "力度那一步已成功，随后必须被回滚");
                assert_eq!(failed_at, 2);
            }
            other => panic!("期望 RolledBack，实际 {other:?}"),
        }
        assert_eq!(
            session.project_bytes().expect("字节"),
            before,
            "工程必须逐字节回到批前（力度 42、名字为外部改名）"
        );
        assert_eq!(session.state().undone(), 0, "游标必须回到批前");
        assert_eq!(current_velocity(&session, &fixture), 42);
    }

    /// T-FIX-2002224（重做对称）：多步重做中途失败同样整批回滚。
    #[test]
    fn multi_step_redo_rolls_back_the_whole_batch_on_midway_failure() {
        let (mut session, fixture) = session();
        let old_name = session
            .project()
            .track(&fixture.track_id)
            .expect("轨")
            .name
            .clone();
        let renamed = format!("{old_name} (renamed)");
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 改名".to_owned(),
                ops: vec![Op::SetTrackName {
                    track_id: fixture.track_id,
                    old_name: old_name.clone(),
                    new_name: renamed,
                }],
            })
            .expect("提交改名");
        commit_fixture(&mut session, &fixture);
        assert_eq!(session.undo_steps(2).expect("撤销").steps, 2);
        // 绕开 Ops Log 把力度改成 77：重做第 1 步（改名）仍能成功，
        // 第 2 步（把力度 100→42）的前置条件则不成立。
        let external = Op::ModifyNoteVelocity {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note_id: fixture.note_id,
            old_vel: 100,
            new_vel: 77,
        };
        external
            .apply(&mut session.project_mut_for_tests())
            .expect("外部改力度");
        let before = session.project_bytes().expect("字节");
        assert_eq!(current_velocity(&session, &fixture), 77);

        let refusal = session.redo_steps(2).expect_err("第 2 步必须失败");
        match refusal {
            UndoRefusal::RolledBack {
                action,
                applied,
                failed_at,
                ..
            } => {
                assert_eq!(action, "重做");
                assert_eq!(applied, 1);
                assert_eq!(failed_at, 2);
            }
            other => panic!("期望 RolledBack，实际 {other:?}"),
        }
        assert_eq!(
            session.project_bytes().expect("字节"),
            before,
            "工程必须逐字节回到批前（力度 77、名字为撤销后的旧名）"
        );
        assert_eq!(session.state().undone(), 2, "游标必须回到批前");
        assert_eq!(current_velocity(&session, &fixture), 77);
    }

    /// 判据 ⑦：游标**不落盘** —— 撤销不改动提交图谱一个字段，
    /// 且工程字节里不含任何"游标"痕迹。
    ///
    /// ⚠ 这里刻意**不**用 `serde_json` 序列化图谱：本文件会被 `yeban-app` 一并编译，
    /// 而那个 crate 没有 `serde_json` 依赖（零新增依赖）。字节级的那一半
    /// （`history.dag` 逐字节不变）住在 `crates/yeban-mcp/tests/undo_wiring.rs`。
    #[test]
    fn the_cursor_is_never_persisted() {
        let (mut session, fixture) = session();
        commit_fixture(&mut session, &fixture);
        let graph_before = session.graph().clone();
        let bytes_before = session.project_bytes().expect("字节");
        session.undo_steps(1).expect("撤销");
        assert_eq!(
            session.graph(),
            &graph_before,
            "撤销不得改动提交图谱（游标不在图谱里）"
        );
        let bytes_after = session.project_bytes().expect("字节");
        assert_ne!(bytes_after, bytes_before);
        // 游标是**会话态**：类型上就没有 Serialize（模型刻意如此）。
        let text = String::from_utf8_lossy(&bytes_after).into_owned();
        for needle in ["cursor", "Cursor", "undone", "skip"] {
            assert!(
                !text.contains(needle),
                "工程字节里不该出现 `{needle}`：{text}"
            );
        }
    }

    /// 判据 ⑫：撤销**不越过**"工程打开"边界。
    #[test]
    fn undo_never_crosses_a_project_open_boundary() {
        let (mut first, fixture) = session();
        commit_fixture(&mut first, &fixture);
        assert_eq!(first.state().undoable(first.graph()).expect("可撤销"), 1);

        let second_project = filled_project();
        let mut second =
            UndoSession::open("另一个工程", "yeban-app", second_project, NOW).expect("打开");
        assert_eq!(second.state().undoable(second.graph()).expect("可撤销"), 0);
        assert_eq!(second.graph().commit_count(), 1, "新会话只有一条根提交");
        let before = second.project_bytes().expect("字节");
        assert_eq!(
            second.undo_steps(1).unwrap_err(),
            UndoRefusal::NoHistory { undoable: 0 },
            "打开新工程之后不能撤到上一个工程的状态"
        );
        assert_eq!(second.project_bytes().expect("字节"), before);
    }

    /// 判据 ⑬：幂等 / 边界 —— 撤到底之后再撤不改变任何一位；
    /// 撤销后再提交 ⇒ 按模型既有的 `fork_anonymous` 派生匿名分支，被撤销的 op 不可再撤。
    #[test]
    fn undo_then_commit_forks_so_discarded_ops_cannot_be_undone_again() {
        let (mut session, fixture) = session();
        let v0 = session.project_bytes().expect("字节");
        commit_fixture(&mut session, &fixture);
        let v1 = session.project_bytes().expect("字节");

        assert_eq!(session.undo_steps(1).expect("撤销").steps, 1);
        assert_eq!(session.project_bytes().expect("字节"), v0);
        assert_eq!(
            session.undo_steps(1).unwrap_err(),
            UndoRefusal::NoHistory { undoable: 0 }
        );

        // 撤销之后继续编辑：模型在**撤销位置**派生匿名分支（原头保留为孤岛）。
        let mut op = fixture.op();
        if let Op::ModifyNoteVelocity { new_vel, .. } = &mut op {
            *new_vel = 77;
        }
        session
            .commit(CommitRequest {
                now_ms: NOW + 2,
                origin: OpOrigin::UserUi,
                message: "撤销后继续编辑".to_owned(),
                ops: vec![op],
            })
            .expect("提交");
        assert!(
            session
                .state()
                .branch()
                .starts_with(yeban_model::ANONYMOUS_BRANCH_PREFIX),
            "撤销后继续编辑必须派生匿名分支: {}",
            session.state().branch()
        );
        assert_eq!(session.state().undone(), 0, "新头之上没有已撤销的步骤");
        assert_eq!(
            session.state().undoable(session.graph()).expect("可撤销"),
            1
        );
        let v2 = session.project_bytes().expect("字节");
        assert_ne!(v2, v1);
        // 再撤一步回到 v0（而不是回到被丢弃的 v1）。
        assert_eq!(session.undo_steps(1).expect("撤销").steps, 1);
        assert_eq!(session.project_bytes().expect("字节"), v0);
        assert_eq!(
            session.undo_steps(1).unwrap_err(),
            UndoRefusal::NoHistory { undoable: 0 },
            "被丢弃的那条 op 不可能被再撤一次"
        );
        assert_eq!(session.graph().branch_count(), 2, "孤岛 + 匿名分支");
    }

    /// 判据 ⑩：撤销**不破坏**既有不变量（`validate()` 仍通过）。
    #[test]
    fn the_project_still_validates_after_undo_and_redo() {
        let (mut session, fixture) = session();
        commit_fixture(&mut session, &fixture);
        session.project().validate().expect("提交后合法");
        session.undo_steps(1).expect("撤销");
        session.project().validate().expect("撤销后合法");
        session.redo_steps(1).expect("重做");
        session.project().validate().expect("重做后合法");
    }

    /// 判据 ⑪（模型侧）：撤销后再保存、再打开 ⇒ 与撤销后的内存态逐字节一致。
    ///
    /// 容器往返用**真实的**容器读写（唯一工程格式，ADR-0001 D43）；
    /// `history.dag` 的**字节**在这一条里是占位（图谱对象本身在内存里直接传回
    /// [`UndoSession::open_with_graph`]）—— 字节级的序列化往返（`serde_json`）
    /// 住在 `crates/yeban-mcp/tests/undo_wiring.rs`。
    #[test]
    fn save_and_reopen_after_an_undo_matches_the_in_memory_state() {
        let (mut session, fixture) = session();
        let v0 = session.project_bytes().expect("字节");
        commit_fixture(&mut session, &fixture);
        let edited_bytes = session.project_bytes().expect("字节");
        session.undo_steps(1).expect("撤销");
        assert_eq!(session.project_bytes().expect("字节"), v0);

        // "保存" = 模型的容器写出（`history.dag` 用容器要求的原始字节）。
        let bytes = container::write_project_container(
            &session.project(),
            b"fixture-history-dag",
            &std::collections::BTreeMap::new(),
        )
        .expect("容器写出");
        // "再打开" = 模型容器读回。
        let archive =
            container::read_project_container(&bytes, &container::ContainerLimits::default())
                .expect("容器读回");
        assert_eq!(archive.history_dag, b"fixture-history-dag");
        assert_eq!(
            container::write_project_container(
                &archive.project,
                &archive.history_dag,
                &std::collections::BTreeMap::new()
            )
            .expect("再写出"),
            bytes,
            "容器往返必须逐字节稳定"
        );
        let mut reopened = UndoSession::open_with_graph(
            "<reopen>",
            "yeban-app",
            archive.project,
            session.graph().clone(),
            NOW,
        )
        .expect("再打开");
        assert_eq!(
            reopened.project_bytes().expect("字节"),
            session.project_bytes().expect("字节"),
            "再打开之后的工程 = 撤销后的内存态"
        );
        assert_eq!(
            reopened.state().head(reopened.graph()).expect("头"),
            session.state().head(session.graph()).expect("头"),
            "图谱整份恢复（分支头一致）"
        );
        // 游标**没有被持久化**，但它可以从（文档, 图谱）**推导**出来：
        // 文档停在被撤销后的状态 ⇒ 推导出"已撤销 1 步"，于是重做栈仍然是对的。
        assert_eq!(reopened.state().undone(), 1, "游标是推导出来的");
        assert_eq!(
            reopened.state().undoable(reopened.graph()).expect("可撤销"),
            0
        );
        assert!(reopened.state().can_redo());
        reopened.redo_steps(1).expect("重做被撤销的那一步");
        assert_eq!(
            reopened.project_bytes().expect("字节"),
            edited_bytes,
            "重开之后重做 ⇒ 回到保存前编辑过的状态"
        );
    }

    /// T-FIX-2006124（相对 op 变体）：`MoveNote` 是增量 op，前置条件无法判定
    /// 重复施加（模型层文档）。同一边界序列下，边界撤销必须 `NoHistory`
    /// 且音符位置与游标一位不动；随后 redo 必须恰好恢复一次增量。
    #[test]
    fn undo_at_empty_stack_with_move_note_refuses_cleanly() {
        let (mut session, fixture) = session();
        let start_tick = session
            .project()
            .clip_pool
            .get(&fixture.clip_id)
            .and_then(|entry| entry.content.notes())
            .and_then(|notes| notes.get(&fixture.note_id))
            .expect("音符")
            .start_tick;
        let move_op = Op::MoveNote {
            track_id: fixture.track_id,
            clip_id: fixture.clip_id,
            note_id: fixture.note_id,
            delta_tick: 96,
            delta_pitch: 0,
        };
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 移音符".to_owned(),
                ops: vec![move_op],
            })
            .expect("提交移音符");
        let note_tick = |session: &UndoSession| {
            session
                .project()
                .clip_pool
                .get(&fixture.clip_id)
                .and_then(|entry| entry.content.notes())
                .and_then(|notes| notes.get(&fixture.note_id))
                .expect("音符")
                .start_tick
        };
        assert_eq!(note_tick(&session), start_tick + 96);
        session.undo_steps(1).expect("撤销");
        assert_eq!(note_tick(&session), start_tick);
        session.redo_steps(1).expect("重做");
        assert_eq!(note_tick(&session), start_tick + 96);
        session.undo_steps(1).expect("撤销到栈空");
        assert_eq!(note_tick(&session), start_tick);
        assert_eq!(session.state().undone(), 1);
        assert!(session.state().can_redo());
        let before = session.project_bytes().expect("字节");
        for _ in 0..5 {
            assert_eq!(
                session.undo_steps(1).unwrap_err(),
                UndoRefusal::NoHistory { undoable: 0 }
            );
            assert_eq!(session.project_bytes().expect("字节"), before);
            assert_eq!(note_tick(&session), start_tick);
            assert_eq!(session.state().undone(), 1);
            assert!(session.state().can_redo());
        }
        session.redo_steps(1).expect("边界拒绝后重做仍可恢复");
        assert_eq!(note_tick(&session), start_tick + 96);
        assert_eq!(session.state().undone(), 0);
    }

    /// T-FIX-2006124（重开变体）：静音提交 → 撤销（skip=1）→ 保存 → 重开。
    /// 重开后游标必须由 (文档, 图谱) 推导出 undone=1、can_redo=true；
    /// 随后 redo 恢复静音、undo 回到撤销态、边界撤销 NoHistory 且一位不动。
    /// 若 `align_with` 对 setter op 推导偏一步，重开后的 live 序列即复现上报症状。
    #[test]
    fn reopen_after_mute_undo_derives_cursor_and_boundary_still_refuses() {
        let (mut session, fixture) = session();
        let old_mute = session.project().track(&fixture.track_id).expect("轨").mute;
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "判据夹具: 静音".to_owned(),
                ops: vec![Op::SetTrackMute {
                    track_id: fixture.track_id,
                    old_mute,
                    new_mute: !old_mute,
                }],
            })
            .expect("提交静音");
        session.undo_steps(1).expect("撤销静音");
        assert_eq!(session.state().undone(), 1);
        assert_eq!(
            session.project().track(&fixture.track_id).expect("轨").mute,
            old_mute
        );
        // 保存 = 真实字节；重开 = 先 decode 再 open_with_graph。
        let dag = yeban_model::encode_history_dag(session.graph());
        let saved_project = session.project().clone();
        let graph = yeban_model::decode_history_dag(&dag)
            .expect("保存的 history.dag 必须能解码")
            .expect("非空图谱");
        let mut reopened =
            UndoSession::open_with_graph("<reopen>", "yeban-app", saved_project, graph, NOW + 10)
                .expect("必须能重开");
        assert_eq!(
            reopened.state().undone(),
            1,
            "重开后游标必须推导出 undone=1"
        );
        assert!(reopened.state().can_redo(), "重开后 can_redo 必须为 true");
        assert!(
            !reopened.state().can_undo(reopened.graph()),
            "重开后 can_undo 必须为 false"
        );
        // 重开后的 live 序列：redo → undo → 边界撤销。
        reopened.redo_steps(1).expect("重开后重做");
        assert_eq!(
            reopened
                .project()
                .track(&fixture.track_id)
                .expect("轨")
                .mute,
            !old_mute
        );
        reopened.undo_steps(1).expect("重开后撤销到栈空");
        assert_eq!(reopened.state().undone(), 1);
        let before = reopened.project_bytes().expect("字节");
        let fingerprint = reopened.fingerprint().expect("指纹");
        assert_eq!(
            reopened.undo_steps(1).unwrap_err(),
            UndoRefusal::NoHistory { undoable: 0 }
        );
        assert_eq!(reopened.project_bytes().expect("字节"), before);
        assert_eq!(reopened.fingerprint().expect("指纹"), fingerprint);
        assert_eq!(reopened.state().undone(), 1);
        assert!(reopened.state().can_redo());
        reopened.redo_steps(1).expect("边界拒绝后重做仍可恢复");
        assert_eq!(
            reopened
                .project()
                .track(&fixture.track_id)
                .expect("轨")
                .mute,
            !old_mute
        );
    }

    /// 判据（T-FIX-1484）：撤销一步 → 再提交（派生匿名分支）→ 保存 → 重开。
    ///
    /// 复现 issue ISS-MX0NNLRY-2F855F：bpm 120→100（A）、100→90（B）、撤销一步回到
    /// 100、再提交 100→80（C）。保存后用真实的 `history.dag` 字节重开，会话必须回到
    /// **保存时的活跃分支**（匿名分支 `anon-C`），工程是 80、can_undo，undo 一步回
    /// 100、redo 一步回 80；不得出现 undo=NoHistory / redo=StateMismatch。
    #[test]
    fn reopen_after_undo_then_commit_restores_the_saved_active_branch() {
        fn commit_bpm(session: &mut UndoSession, now: u64, old: f64, new: f64, message: &str) {
            session
                .commit(CommitRequest {
                    now_ms: now,
                    origin: OpOrigin::UserUi,
                    message: message.to_owned(),
                    ops: vec![Op::SetTempo {
                        old_bpm: old,
                        new_bpm: new,
                    }],
                })
                .expect("提交");
        }

        let (mut session, _fixture) = session();
        let start_bpm = session.project().bpm;
        commit_bpm(&mut session, NOW + 1, start_bpm, 100.0, "A");
        commit_bpm(&mut session, NOW + 2, 100.0, 90.0, "B");
        session.undo_steps(1).expect("撤销 B");
        assert_eq!(session.project().bpm, 100.0);
        commit_bpm(&mut session, NOW + 3, 100.0, 80.0, "C");
        assert_eq!(session.project().bpm, 80.0);
        assert_ne!(
            session.state().branch(),
            "main",
            "撤销后提交必须派生匿名分支（夹具前提）"
        );

        // 保存 = 真实字节；重开 = 先 decode 再 open_with_graph（与 app 的 session_from_archive 同路）。
        let dag = yeban_model::encode_history_dag(session.graph());
        let saved_project = session.project().clone();
        let graph = yeban_model::decode_history_dag(&dag)
            .expect("保存的 history.dag 必须能解码")
            .expect("非空图谱");
        let mut reopened =
            UndoSession::open_with_graph("<reopen>", "yeban-app", saved_project, graph, NOW + 10)
                .expect("必须能重开");

        assert_eq!(reopened.project().bpm, 80.0, "重开后工程内容不变");
        assert_eq!(
            reopened.state().branch(),
            session.state().branch(),
            "会话必须回到保存时的活跃分支，而不是 main"
        );
        assert_eq!(reopened.state().undone(), 0, "游标从活跃分支头推导");
        assert!(
            reopened.state().can_undo(reopened.graph()),
            "重开后撤销必须可用"
        );
        reopened.undo_steps(1).expect("undo C 不得报 NoHistory");
        assert_eq!(reopened.project().bpm, 100.0);
        reopened.redo_steps(1).expect("redo C 不得报 StateMismatch");
        assert_eq!(reopened.project().bpm, 80.0);
    }

    /// 判据（T-FIX-1484 旧格式）：没有 `active_branch` 的 `history.dag` 仍可打开，
    /// 会话按 `main` 初始化 —— 旧工程行为与过去逐字相同（不是静默猜历史）。
    #[test]
    fn history_dag_without_active_branch_still_opens_on_main() {
        let (mut session, _fixture) = session();
        let start_bpm = session.project().bpm;
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "只改 bpm".to_owned(),
                ops: vec![Op::SetTempo {
                    old_bpm: start_bpm,
                    new_bpm: 100.0,
                }],
            })
            .expect("提交");
        let mut graph = session.graph().clone();
        graph.active_branch = None;
        let dag = yeban_model::encode_history_dag(&graph);
        let reopened = UndoSession::open_with_graph(
            "<legacy>",
            "yeban-app",
            session.project().clone(),
            yeban_model::decode_history_dag(&dag)
                .expect("旧格式必须能解码")
                .expect("非空图谱"),
            NOW + 2,
        )
        .expect("旧格式必须能打开");
        assert_eq!(reopened.state().branch(), "main");
        assert_eq!(reopened.state().undone(), 0);
        assert!(reopened.state().can_undo(reopened.graph()));
    }

    /// T-FIX-2005299：空图谱的显示态必须如实报"没有分支"。
    ///
    /// 注入（实测红）：`branch_present` 不存在 / `branch_label()` 仍回 `main`
    /// ⇒ 第一条断言红。
    #[test]
    fn display_on_an_empty_graph_reports_no_branch_loudly() {
        let state = UndoState::new("yeban-app");
        let graph = CommitGraph::new();
        let display = state.display(&graph);
        assert_eq!(display.branch, MAIN_BRANCH, "被请求的名字仍是 main");
        assert!(!display.branch_present, "空图谱里没有 main 分支");
        assert_eq!(display.head, None);
        assert_eq!(display.branch_count, 0);
        assert_eq!(display.branch_label(), NO_BRANCH_LABEL);
        assert_eq!(display.branch_label(), "无分支");
    }

    /// T-FIX-2005299：`genesis` 之后分支真实存在，标签就是真名。
    #[test]
    fn display_after_genesis_reports_the_real_branch() {
        let (session, _fixture) = session();
        let display = session.state().display(session.graph());
        assert!(display.branch_present);
        assert_eq!(display.branch, MAIN_BRANCH);
        assert_eq!(display.branch_label(), MAIN_BRANCH);
        assert!(display.head.is_some());
    }

    /// T-FIX-2005299：撤销后提交派生的匿名分支，标签就是那条匿名分支名。
    #[test]
    fn display_on_an_anonymous_branch_reports_the_anonymous_name() {
        let (mut session, _fixture) = session();
        let start_bpm = session.project().bpm;
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "A".to_owned(),
                ops: vec![Op::SetTempo {
                    old_bpm: start_bpm,
                    new_bpm: 100.0,
                }],
            })
            .expect("提交 A");
        session.undo_steps(1).expect("撤销 A");
        session
            .commit(CommitRequest {
                now_ms: NOW + 2,
                origin: OpOrigin::UserUi,
                message: "B".to_owned(),
                ops: vec![Op::SetTempo {
                    old_bpm: start_bpm,
                    new_bpm: 90.0,
                }],
            })
            .expect("提交 B");
        let branch = session.state().branch().to_owned();
        assert_ne!(
            branch, MAIN_BRANCH,
            "撤销后提交必须派生匿名分支（夹具前提）"
        );
        let display = session.state().display(session.graph());
        assert!(display.branch_present);
        assert_eq!(display.branch_label(), branch);
    }

    /// 判据 ⑦ 的另一半：游标**可从（文档, 图谱）推导**，因此不需要持久化。
    ///
    /// 这是"撤销 → 保存 → 退出 → 重开"能继续工作的**机制性**保证：
    /// 推导出来的游标与真游标行为一致（再撤 / 再重做的字节都相同）。
    #[test]
    fn the_cursor_is_derivable_from_the_document_and_the_graph() {
        let (mut session, fixture) = session();
        for target in [30_u8, 40, 50] {
            let op = velocity_op(&session, &fixture, target);
            session
                .commit(CommitRequest {
                    now_ms: NOW + u64::from(target),
                    origin: OpOrigin::UserUi,
                    message: format!("判据夹具 {target}"),
                    ops: vec![op],
                })
                .expect("提交");
        }
        session.undo_steps(2).expect("撤两步");
        assert_eq!(session.state().undone(), 2);

        // —— 丢掉游标，仅凭（文档, 图谱）重新推导 ——
        let project = (*session.project()).clone();
        let graph = session.graph().clone();
        let mut derived = UndoState::new("yeban-app");
        assert_eq!(
            derived.align_with(&graph, &project).expect("推导"),
            2,
            "推导出的已撤销步数必须等于真游标"
        );

        // 推导出来的游标行为一致：再撤一步 / 再重做一步都落在同一个字节上。
        let mut from_derived_project = project.clone();
        let mut from_derived_state = derived.clone();
        undo(
            &graph,
            &mut from_derived_project,
            &mut from_derived_state,
            1,
        )
        .expect("推导态撤销");
        session.undo_steps(1).expect("真游标撤销");
        assert_eq!(
            canonical_project_bytes(&from_derived_project).expect("字节"),
            session.project_bytes().expect("字节"),
            "推导出的游标与真游标必须给出同一串字节"
        );

        // 已经全部撤掉时，推导出"撤到底"（而不是 0）。
        // 此刻 `session.project()` 就是三条 op 全不应用的那个文档状态。
        let mut derived_again = UndoState::new("yeban-app");
        assert_eq!(
            derived_again
                .align_with(&graph, &session.project())
                .expect("再推导"),
            3,
            "全部撤掉 ⇒ 推导出 3 步"
        );
        assert_eq!(
            derived_again.undoable(&graph).expect("可撤销"),
            0,
            "撤到底之后没有可撤销的步骤"
        );
    }

    /// 模型层拒绝时**不得**改动工程，也不得让游标与文档错位。
    #[test]
    fn a_model_refusal_leaves_the_project_and_the_cursor_alone() {
        let (mut session, fixture) = session();
        commit_fixture(&mut session, &fixture);
        // 绕过日志直接改工程（模拟"外部把状态写坏了"）。
        {
            let mut project = session.project_mut_for_tests();
            let entry = project.clip_pool.get_mut(&fixture.clip_id).expect("片段");
            let notes = entry.content.notes_mut().expect("MIDI 片段");
            notes.get_mut(&fixture.note_id).expect("音符").velocity = 5;
        }
        let tampered = session.project_bytes().expect("字节");
        let refusal = session.undo_steps(1).unwrap_err();
        assert!(
            matches!(refusal, UndoRefusal::Model { .. }),
            "逆操作前置条件不成立必须变成 Model 拒绝: {refusal:?}"
        );
        assert_eq!(
            session.project_bytes().expect("字节"),
            tampered,
            "拒绝路径不得改动工程"
        );
        assert_eq!(session.state().undone(), 0, "拒绝路径不得前移游标");
    }

    /// 判据：**生产代码里只有一个撤销实现**（grep 级 + 结构级）。
    #[test]
    fn no_second_undo_implementation_exists_in_the_workspace() {
        let roots = production_source_roots();
        if roots.iter().any(|root| !root.is_dir()) {
            eprintln!(
                "SKIP[no_second_undo_implementation_exists_in_the_workspace]: \
                 找不到 {roots:?}（本判据必须在仓库内跑）"
            );
            return;
        }
        let sources = read_rust_sources(&roots);
        assert!(
            sources.len() >= 10,
            "应当扫到两个 crate 的源码: {}",
            sources.len()
        );
        let violations = scan_second_undo_implementations(&sources);
        assert!(
            violations.is_empty(),
            "生产代码里出现了第二份撤销实现:\n{}",
            violations.join("\n")
        );
        // 反向确认"本文件确实调用了模型的那个 API"——否则上一条会空转。
        // 只看**生产区**（`#[cfg(test)]` 之前的文本）：判据自己的字符串字面量也在文件里。
        //
        // ⚠ 不能写 `CARGO_MANIFEST_DIR/src/undo_session.rs`：本文件被 `yeban-app` 用
        // `#[path]` 引入，那时清单目录是 `crates/yeban-app`（共享实现在隔壁）。因此从
        // **扫描结果**里找自己 —— 两个 crate 下都成立。
        let me = sources
            .iter()
            .find(|(path, _)| is_the_shared_session(path))
            .map(|(_, text)| text.clone())
            .expect("共享实现必须在扫描集合里");
        let production = production_region(&me);
        assert!(
            production.contains(".undo_with("),
            "本文件必须真的调用模型入口 `CommitGraph::undo_with`"
        );
        assert_eq!(
            production.matches(".undo_with(").count(),
            1,
            "撤销入口只能出现在一处（`undo` 函数里；文档里写的是 `::undo_with`）"
        );
        assert!(
            !production
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .any(|line| line.contains("apply_inverse")),
            "共享实现自己不得构造逆操作（文档里可以解释为什么）"
        );
    }

    /// 注入判据的**纯函数**面：把一份"看似等价的独立实现"喂给守卫 ⇒ 必须报违规。
    ///
    /// 这条判据让"注入 ⇒ 变红"可被**本机**复现（真注入的记录见台账 §判据）。
    #[test]
    fn the_guard_flags_a_look_alike_independent_implementation() {
        let fake = vec![(
            "crates/yeban-mcp/src/domain/undo_alt.rs".to_owned(),
            "pub fn undo_alt(doc: &mut YebanProjectV1, ops: &[StampedOp]) {\n    for op in ops.iter().rev() {\n        op.apply_inverse(doc).expect(\"x\");\n    }\n}\n".to_owned(),
        )];
        let violations = scan_second_undo_implementations(&fake);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].contains("apply_inverse"));

        // 反例 2: 绕开共享入口直接调模型撤销。
        let bypass = vec![(
            "crates/yeban-app/src/main.rs".to_owned(),
            "let n = graph.undo_with(&mut project, &head, &mut cursor, 1).unwrap();\n".to_owned(),
        )];
        assert_eq!(scan_second_undo_implementations(&bypass).len(), 1);

        // 反例 3: 测试区里的 `apply_inverse` **不算**生产代码（本仓库判据写在文件尾部）。
        let in_tests = vec![(
            "crates/yeban-mcp/src/domain/mod.rs".to_owned(),
            "pub fn ok() {}\n#[cfg(test)]\nmod tests {\n    fn t() { stamped.apply_inverse(&mut doc); }\n}\n".to_owned(),
        )];
        assert!(scan_second_undo_implementations(&in_tests).is_empty());

        // 反例 4（路径形态）：**两种平台的两种拼法**下都必须认出本文件自己。
        // 这是 CI 的 windows 腿两次抓到的真实缺陷
        // （run 37268427827 与 37268901708：`ends_with("src/undo_session.rs")` 在
        //  `…\\src\\undo_session.rs` 上为假）。
        for self_path in [
            "/repo/crates/yeban-mcp/src/undo_session.rs",
            "/repo/crates/yeban-mcp/../../crates/yeban-mcp/src/undo_session.rs",
            "D:\\a\\yeban\\yeban\\crates\\yeban-mcp\\src\\undo_session.rs",
            "D:\\a\\yeban\\yeban\\crates\\yeban-mcp\\..\\..\\crates\\yeban-mcp\\src\\undo_session.rs",
            "\\\\?\\D:\\a\\yeban\\yeban\\crates\\yeban-mcp\\src\\undo_session.rs",
        ] {
            assert!(
                is_the_shared_session(self_path),
                "必须认出本共享实现: {self_path}"
            );
            let sources: Vec<SourceFile> = vec![(
                self_path.to_owned(),
                "let n = graph.undo_with(&mut project, &head, &mut cursor, 1).unwrap();\n"
                    .to_owned(),
            )];
            assert!(
                scan_second_undo_implementations(&sources).is_empty(),
                "本共享实现不得被判成第二份实现: {self_path}"
            );
        }
        // 反向：别的 crate 下的同名文件**不得**被当成自己（否则守卫会空转）。
        for other in [
            "/repo/crates/yeban-model/src/undo_session.rs",
            "D:\\a\\yeban\\yeban\\crates\\yeban-model\\src\\undo_session.rs",
        ] {
            assert!(!is_the_shared_session(other), "不得误伤: {other}");
        }

        // 反例 5: 注释里提到这些词不算违规（文档要能解释为什么不许写）。
        let comments = vec![(
            "crates/yeban-app/src/undo.rs".to_owned(),
            "//! 本模块不写 apply_inverse，撤销一律走 undo_session\n".to_owned(),
        )];
        assert!(scan_second_undo_implementations(&comments).is_empty());
    }

    /// 判据：夹具必须在**两侧**都能构造出来（否则接线判据会空转）。
    #[test]
    fn the_wiring_fixture_exists_in_the_canonical_sample() {
        let project = filled_project();
        let fixture = wiring_fixture(&project).expect("夹具");
        assert_ne!(fixture.old_velocity, fixture.new_velocity);
        assert!(project.tracks.contains_key(&fixture.track_id));
        assert!(project.clip_pool.contains_key(&fixture.clip_id));
        assert_eq!(fixture.op().name(), "ModifyNoteVelocity");
    }

    /// 判据：打开一个带图谱的会话时，**没有活跃分支记录**的旧图谱必须仍有 `main`
    /// （否则拒绝而不是假装）；而**记录了活跃分支**的图谱按记录打开
    /// （T-FIX-1484：撤销后提交派生的匿名分支是保存时的真实活跃分支，不是猜测）。
    #[test]
    fn a_graph_without_main_is_refused_on_open() {
        let mut graph = CommitGraph::new();
        graph
            .genesis(CommitDraft::new(
                EntityId::new(),
                "not-main",
                "yeban-app",
                "nope",
            ))
            .expect("根提交");
        // 旧格式：没有活跃分支记录 ⇒ 会话只能回落到 main ⇒ 拒绝。
        let mut legacy = graph.clone();
        legacy.active_branch = None;
        let refusal =
            UndoSession::open_with_graph("<x>", "yeban-app", filled_project(), legacy, NOW)
                .unwrap_err();
        assert_eq!(
            refusal,
            UndoRefusal::NoBranch {
                branch: MAIN_BRANCH.to_owned()
            }
        );

        // 新格式：记录了活跃分支 ⇒ 按记录初始化（这是保存时的真相，不是猜）。
        let opened = UndoSession::open_with_graph("<x>", "yeban-app", filled_project(), graph, NOW)
            .expect("记录了活跃分支的图谱必须能打开");
        assert_eq!(opened.state().branch(), "not-main");
    }
    /// **撤/重做的步数上限是已发布的 10_000**，且"请求远超上限"不会改变行为。
    ///
    /// 为什么需要它：`MAX_STEPS` 是防"`steps: u32::MAX` 把会话拖死"的那道闸门，
    /// 但**没有任何判据提到它的取值** —— 第四批注入把 `10_000` 改成 `100` 时**全绿**。
    ///
    /// 注入（实测红）：`MAX_STEPS` 10_000 → 100 ⇒ 第一条断言红。
    #[test]
    fn the_undo_step_cap_is_the_published_ten_thousand() {
        // 字面值（不是常量自比）。
        assert_eq!(MAX_STEPS, 10_000);
        // 行为侧：请求远超上限时，实际施加的步数**不得超过可用步数**。
        let (mut session, fixture) = session();
        for step in 0..3_u8 {
            let op = velocity_op(&session, &fixture, 30 + step);
            session
                .commit(CommitRequest {
                    now_ms: NOW + u64::from(step) + 1,
                    origin: OpOrigin::UserUi,
                    message: format!("步数上限夹具 #{step}"),
                    ops: vec![op],
                })
                .expect("提交");
        }
        let applied = session.undo_steps(usize::MAX).expect("极大步数不是错误");
        assert_eq!(applied.steps, 3, "只能撤到历史起点");
        // ⚠ 登记边界：要观察"夹到 10_000 而不是 available"需要 >10_000 次提交，
        // 本机代价不可接受 ⇒ 那一半只由上面的**字面值**钉住。
    }

    /// **主干分支名是已发布的字面值 `"main"`**，而且第一条提交真的落在它上面。
    ///
    /// 为什么需要它：分支名是**跨工具**契约（别的 crate 与 GUI 按名字找主干），
    /// 而第四批注入把 `"main"` 改成 `"master"` 时**全绿**。
    ///
    /// 注入（实测红）：`MAIN_BRANCH` `"main"` → `"master"` ⇒ 第一条断言红。
    #[test]
    fn the_main_branch_name_is_the_published_literal() {
        assert_eq!(MAIN_BRANCH, "main");
        let (mut session, fixture) = session();
        assert_eq!(session.state().branch(), "main", "会话的活跃分支名");
        commit_fixture(&mut session, &fixture);
        assert!(
            session.graph().branch_head(MAIN_BRANCH).is_ok(),
            "开始提交之后主干必须存在"
        );
        assert_eq!(session.graph().branch_count(), 1);
    }

    /// **重做施加的步数恰好是请求的步数**（夹到剩余可重做数）。
    ///
    /// 为什么需要它：既有判据只有 `redo_steps(1)`（单步）与多步**撤销**；
    /// 第四批注入把 `plan_redo` 的 `clamp(1, MAX_STEPS)` 改成 `clamp(1, 1)`
    /// （即"每次重做最多一步"）时**全绿**。
    ///
    /// 注入（实测红）：`plan_redo` 的 `clamp(1, MAX_STEPS)` → `clamp(1, 1)` ⇒
    /// `redone.steps == 2` 那条断言红。
    #[test]
    fn redo_applies_exactly_the_requested_number_of_steps() {
        let (mut session, fixture) = session();
        let mut states = vec![session.project_bytes().expect("字节")];
        for step in 0..3_u8 {
            let op = velocity_op(&session, &fixture, 40 + step);
            session
                .commit(CommitRequest {
                    now_ms: NOW + u64::from(step) + 1,
                    origin: OpOrigin::UserUi,
                    message: format!("重做夹具 #{step}"),
                    ops: vec![op],
                })
                .expect("提交");
            states.push(session.project_bytes().expect("字节"));
        }
        let undone = session.undo_steps(3).expect("撤到起点");
        assert_eq!(undone.steps, 3);

        let redone = session.redo_steps(2).expect("两步重做");
        assert_eq!(redone.steps, 2, "请求两步就必须重做两步");
        assert_eq!(
            session.project_bytes().expect("字节"),
            states[2],
            "两步重做必须逐字节回到第二次提交之后"
        );
        let rest = session.redo_steps(100).expect("夹到剩余");
        assert_eq!(rest.steps, 1, "只剩一步可重做");
        assert_eq!(session.project_bytes().expect("字节"), states[3]);
        assert_eq!(session.redo_steps(1).unwrap_err(), UndoRefusal::NoRedo);
    }

    /// ⭐ T-FIX-969：相对位移的撤销→重做必须真的把音符位置搬回来。
    /// 红对照：恢复 `op_is_applied` 的 `invert().is_ok()` 判定（不排除 MoveNote）
    /// ⇒ `redo_steps(1)` 被 StateMismatch 误拒，本条在 `.expect("重做")` 处红。
    #[test]
    fn redo_restores_a_relative_note_move() {
        let (mut session, _fixture) = session();
        // 选一颗起始 tick ≥ 240 的音符：撤销后逆位移 -240 仍合法，
        // 才能暴露 `invert().is_ok()` 把"已应用"误判为 true 的缺陷。
        let (track_id, clip_id, note_id) = {
            let doc = session.project();
            doc.tracks
                .iter()
                .find_map(|(track_id, track)| {
                    track.clips.values().find_map(|placement| {
                        let entry = doc.clip_pool.get(&placement.clip_id)?;
                        let notes = entry.content.notes()?;
                        let (note_id, _) = notes.iter().find(|(_, note)| note.start_tick >= 240)?;
                        Some((*track_id, placement.clip_id, *note_id))
                    })
                })
                .expect("夹具必须有可右移一拍的音符")
        };
        let before = session.project_bytes().expect("字节");
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "移动音符".to_owned(),
                ops: vec![Op::MoveNote {
                    track_id,
                    clip_id,
                    note_id,
                    delta_tick: 240,
                    delta_pitch: 0,
                }],
            })
            .expect("提交");
        let moved = session.project_bytes().expect("字节");
        assert_ne!(moved, before, "提交必须真的改了工程");

        let undone = session.undo_steps(1).expect("撤销");
        assert_eq!(undone.steps, 1);
        assert_eq!(session.project_bytes().expect("字节"), before, "撤销回原位");

        let redone = session.redo_steps(1).expect("重做必须恢复移动");
        assert_eq!(redone.steps, 1);
        assert_eq!(
            session.project_bytes().expect("字节"),
            moved,
            "重做后必须逐字节回到撤销前"
        );
    }

    /// ⭐ `T-FIX-2013503`：撤销 `MoveNote` 后保存重开，`align_with` 不得把
    /// 不可判定的相对位移当成"已应用"证据。回归必须**先红后绿**：
    /// 旧实现 `invert().is_ok()` 在撤销前后都恒真 ⇒ 推导 skip = 0。
    #[test]
    fn align_after_reopen_does_not_count_an_undone_note_move_as_applied() {
        let (mut session, _fixture) = session();
        let (track_id, clip_id, note_id) = {
            let doc = session.project();
            doc.tracks
                .iter()
                .find_map(|(track_id, track)| {
                    track.clips.values().find_map(|placement| {
                        let entry = doc.clip_pool.get(&placement.clip_id)?;
                        let notes = entry.content.notes()?;
                        let (note_id, _) = notes.iter().find(|(_, note)| note.start_tick >= 240)?;
                        Some((*track_id, placement.clip_id, *note_id))
                    })
                })
                .expect("夹具必须有可右移一拍的音符")
        };
        let before = session.project_bytes().expect("字节");
        session
            .commit(CommitRequest {
                now_ms: NOW + 1,
                origin: OpOrigin::UserUi,
                message: "移动音符".to_owned(),
                ops: vec![Op::MoveNote {
                    track_id,
                    clip_id,
                    note_id,
                    delta_tick: 240,
                    delta_pitch: 0,
                }],
            })
            .expect("提交");
        let moved = session.project_bytes().expect("字节");
        session.undo_steps(1).expect("撤销");
        assert_eq!(session.project_bytes().expect("字节"), before, "撤销回原位");

        // —— 模拟"保存 → 重开"：只拿（文档, 图谱）重推游标 ——
        let project = (*session.project()).clone();
        let graph = session.graph().clone();
        let mut derived = UndoState::new("yeban-app");
        assert_eq!(
            derived.align_with(&graph, &project).expect("重开后推导"),
            1,
            "撤销掉的 MoveNote 必须计 1 步，不能被 invert().is_ok() 误判为已应用"
        );

        // 推导游标仍可重做，且逐字节回到移动后的工程。
        let mut redone_project = project;
        let outcome = redo(&graph, &mut redone_project, &mut derived, 1).expect("重做必须可执行");
        assert_eq!(outcome.steps, 1);
        assert_eq!(
            canonical_project_bytes(&redone_project).expect("字节"),
            moved,
            "推导游标的重做必须逐字节回到撤销前"
        );
    }
}
