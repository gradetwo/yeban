//! 提交图谱 (Commit DAG) 与非线性历史分叉 [ARCH-OPS-002, ROAD-M1-003]。
//!
//! 本模块把"编曲时光机"落成可判定的数据结构：
//!
//! - [`Commit`] — 一次提交：父提交集合、分支、作者、消息、时间、`rng_seed`、
//!   该提交捕获的操作日志，以及**快照点占位引用**（不是快照载荷）。
//! - [`CommitGraph`] — 提交与分支的唯一事实源，全部集合都是 `BTreeMap`
//!   [MODEL-AST-003]。
//! - [`CommitGraph::undo`] — **跨 Commit 边界**的连续撤销：ops 用尽就自动回溯父提交，
//!   直到撤销步数用满（或到达根提交）。
//! - [`CommitGraph::fork_anonymous`] — 撤销数步后继续编辑时自动派生**匿名分支**，
//!   被撤销的操作 100% 永久保全（原分支头不动，成为只读孤岛）。
//! - [`CommitGraph::create_branch`] — 在**指定提交**上创建一条**命名**分支（不写提交）：
//!   "Musical PR" 那类隔离分支不再只能建成孤立根提交。
//! - [`CommitGraph::append_merge`] — **多父**合并提交：第一父仍是当前分支头，因此
//!   [`CommitGraph::ancestry`] 与撤销链的主干方向不变，被并进来的一侧留在
//!   [`Commit::parents`] 里，DAG 关系由本图谱自己承担。
//!
//! ## 快照点：只有占位引用，没有载荷
//!
//! 每 [`SNAPSHOT_INTERVAL`]（256）次提交会在深度 `1, 257, 513, …` 写一个
//! [`Commit::snapshot_ref`]。**它不是全量快照**：没有快照字节、没有容器
//! `snapshots/*` 条目、没有恢复消费者；该值是提交内 ops 的确定性占位摘要。
//! 深撤销仍沿 `first_parent` 逐条重放 ops。`SNAPSHOT_INTERVAL` **不是历史裁剪
//! 机制**，不能当作内存上限或恢复加速的替代。
//!
//! 真实快照载荷与"从最近快照恢复"是**未实现**能力（T-FIX-2003170 据实登记）。
//!
//! ## 历史上限（T-FIX-2002225）
//!
//! 图谱默认最多保留 [`DEFAULT_MAX_COMMITS`]（1024）个提交：每次写入超过上限时，
//! 最老、且不被其它分支头钉住的提交被裁剪（见 [`CommitGraph::prune_to_limit`]）。
//! 上限是**尽力目标**，不是硬不变式 —— 其它分支钉住大量旧历史时提交数可能仍高于上限，
//! 但任一分支头永不悬空。`0` = 不设上限（旧行为）。
//! 诊断读数见 [`CommitGraph::history_stats`]（提交数 / 分支数 / op 数 / 内存估计 / 已裁剪数）。
//!
//! ## 为什么提交身份由调用方提供
//!
//! 所有写入 API 都通过 [`CommitDraft`] 显式接收 `id`。这样图谱本身是**纯的**
//! （同输入恒同输出），测试可以用确定性 ULID 断言 DAG 形状与分支名；
//! 真实调用方用 [`EntityId::new`] 生成身份即可。
//! `CommitDraft` 同时把 8 个字段收成一个参数，避免超长参数列表
//! （`clippy::too_many_arguments` 是 `clippy::all` 的一部分）。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::ModelError;
use crate::ids::{ContentHash, EntityId};
use crate::ops::StampedOp;
use crate::project::YebanProjectV1;

// 判据专用的提交查找计数（线程局部，不影响生产路径）。
#[cfg(test)]
thread_local! {
    static COMMIT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 快照点占位引用的间隔（**不是**全量快照，**不是**历史裁剪）。
///
/// 到达该间隔的提交只带一个 ops 摘要引用；没有快照载荷，也没有恢复快路径。
pub const SNAPSHOT_INTERVAL: u64 = 256;

/// 撤销历史的**默认上限** [ARCH-OPS-002]：图谱最多保留的提交数。
///
/// 1024 的取法：快照间隔是 256（[`SNAPSHOT_INTERVAL`]），1024 恰好保留 4 个快照点；
/// 一次编辑提交 = 一步撤销，1024 步远超一轮连续编辑会回退的步数，
/// 同时把单份图谱的提交集合封顶在千量级，长会话不再无界增长。
/// `0` = 不设上限（见 [`CommitGraph::set_max_commits`]）。
pub const DEFAULT_MAX_COMMITS: usize = 1024;

/// `CommitGraph::max_commits` 的 serde 缺省值：旧的 `history.dag` 没有这个键时读作默认上限。
const fn default_max_commits() -> usize {
    DEFAULT_MAX_COMMITS
}

/// 撤销历史的规模读数（诊断用，见 [`CommitGraph::history_stats`]）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistoryStats {
    /// 提交总数。
    pub commits: usize,
    /// 分支总数（含匿名分支）。
    pub branches: usize,
    /// 全部提交携带的 op 总数。
    pub ops: usize,
    /// 图谱在内存里的**浅层估计字节数**：各集合与结构体的栈上尺寸，
    /// 加 `String` / `Vec` 堆载荷的长度 —— 不含其余堆分配，
    /// 用于看趋势，不作精确内存账本。
    pub estimated_bytes: usize,
    /// 当前上限（`0` = 不设上限）。
    pub max_commits: usize,
    /// 本图谱累计被裁剪的提交数。
    pub pruned_total: usize,
}

/// 匿名分支名的前缀（`anon-<提交 ULID>`）。
pub const ANONYMOUS_BRANCH_PREFIX: &str = "anon-";

/// 判定某个**深度**（根提交深度为 1）是否到达快照点 [ROAD-M1-003]。
///
/// 快照点为 `1, 257, 513, …`；这里只判定**占位引用**的写入位置，
/// 不表示该处存在可恢复的全量快照。
#[must_use]
pub const fn snapshot_due_at_depth(depth: u64) -> bool {
    depth >= 1 && (depth - 1).is_multiple_of(SNAPSHOT_INTERVAL)
}

/// 一次版本提交 [ARCH-OPS-002]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Commit {
    /// 提交身份。
    pub id: EntityId,
    /// 父提交（根提交为空；合并提交可以有多个）。
    pub parents: Vec<EntityId>,
    /// 所属分支名。
    pub branch_id: String,
    /// 作者。
    pub author: String,
    /// 提交消息。
    pub message: String,
    /// 创建时间 (Unix 毫秒)。
    pub created_at: u64,
    /// 本次提交使用的确定性随机种子 [MODEL-AST-005]。
    pub rng_seed: u64,
    /// 本次提交捕获的操作日志。
    pub ops: Vec<StampedOp>,
    /// 快照点**占位引用**；`None` 表示非快照点。
    ///
    /// 这是提交 ops 的确定性摘要，**不是**全量工程状态，也没有对应容器载荷。
    /// 深撤销不得把它当作可恢复基线；当前实现始终沿父链逐条重放 ops。
    pub snapshot_ref: Option<ContentHash>,
}

impl Commit {
    /// 本提交（位于给定深度时）是否应当携带快照点占位引用。
    #[must_use]
    pub const fn snapshot_due(&self, depth: u64) -> bool {
        snapshot_due_at_depth(depth)
    }

    /// 是否携带快照点占位引用（**不**代表有全量快照载荷）。
    #[must_use]
    pub const fn has_snapshot(&self) -> bool {
        self.snapshot_ref.is_some()
    }

    /// 第一个父提交（线性历史的主干方向）。
    #[must_use]
    pub fn first_parent(&self) -> Option<EntityId> {
        self.parents.first().copied()
    }

    /// 是否为**合并提交**（父提交多于一个）。
    #[must_use]
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
}

/// 分支头。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BranchHead {
    /// 分支名。
    pub name: String,
    /// 当前头提交。
    pub head: EntityId,
    /// 是否为**匿名分支**（由"撤销后继续编辑"自动派生）[ARCH-OPS-002]。
    pub anonymous: bool,
}

/// 待写入的提交草稿。
///
/// 所有字段都可以用链式方法覆盖，构造最小草稿只需 [`CommitDraft::new`]。
#[derive(Clone, Debug, PartialEq)]
pub struct CommitDraft {
    /// 提交身份（由调用方提供，保证图谱是纯函数）。
    pub id: EntityId,
    /// 所属分支名。
    pub branch_id: String,
    /// 作者。
    pub author: String,
    /// 提交消息。
    pub message: String,
    /// 创建时间 (Unix 毫秒)。
    pub created_at: u64,
    /// 确定性随机种子。
    pub rng_seed: u64,
    /// 本次提交捕获的操作日志。
    pub ops: Vec<StampedOp>,
    /// 调用方提供的**不透明**快照点引用（仅在快照点被采用）。
    ///
    /// 模型层不校验它对应任何快照载荷；落盘/恢复的真实快照是未实现能力。
    pub snapshot_ref: Option<ContentHash>,
}

impl CommitDraft {
    /// 用身份、分支、作者与消息构造草稿（时间与种子为 0，ops 为空，无快照引用）。
    #[must_use]
    pub fn new(
        id: EntityId,
        branch_id: impl Into<String>,
        author: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            id,
            branch_id: branch_id.into(),
            author: author.into(),
            message: message.into(),
            created_at: 0,
            rng_seed: 0,
            ops: Vec::new(),
            snapshot_ref: None,
        }
    }

    /// 设置创建时间。
    #[must_use]
    pub const fn with_created_at(mut self, created_at: u64) -> Self {
        self.created_at = created_at;
        self
    }

    /// 设置确定性随机种子。
    #[must_use]
    pub const fn with_rng_seed(mut self, rng_seed: u64) -> Self {
        self.rng_seed = rng_seed;
        self
    }

    /// 设置操作日志。
    #[must_use]
    pub fn with_ops(mut self, ops: Vec<StampedOp>) -> Self {
        self.ops = ops;
        self
    }

    /// 设置快照点占位引用（仅在快照点会被采用；不代表有载荷）。
    #[must_use]
    pub fn with_snapshot(mut self, snapshot_ref: ContentHash) -> Self {
        self.snapshot_ref = Some(snapshot_ref);
        self
    }
}

/// 连续撤销的游标：记录"已经从当前头往回撤销了多少步"。
///
/// **属于会话运行态，不是持久化文档层** [MODEL-ISO-001]：因此本类型刻意
/// **不实现** `Serialize`/`Deserialize`，从类型上杜绝它被写进工程文件。
///
/// 除步数外还缓存"下一条要撤销的 op 在图谱里的位置"（`position`）。它让连续
/// `Cmd+Z` 不必每次从分支头重新扫过已经撤销的部分：首次调用定位一次，之后每次
/// 单步撤销只读当前提交，长会话总代价由 O(K²) 降为 O(K)。缓存不是权威状态 ——
/// 只要 `skip` 被外部改写、头提交变了或提交被删除，位置立即失效并回退到从头扫描。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UndoCursor {
    /// 已撤销的步数（从分支头往前数）。
    pub skip: usize,
    /// 下一条要撤销的 op 的位置；`None` = 尚未建立缓存或已经撤到底。
    position: Option<UndoPosition>,
}

/// 游标里缓存的"下一条要撤销的 op"位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UndoPosition {
    /// 建立缓存时的已撤销步数（与 `UndoCursor::skip` 不等即失效）。
    skip: usize,
    /// 建立缓存时的头提交（换头即失效）。
    head: EntityId,
    /// 下一条 op 所在提交。
    commit: EntityId,
    /// 下一条 op 在该提交 `ops` 里的下标。
    op_index: usize,
}

impl UndoCursor {
    /// 全新的游标（一步都还没撤销）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            skip: 0,
            position: None,
        }
    }

    /// 已撤销步数。
    #[must_use]
    pub const fn undone(&self) -> usize {
        self.skip
    }

    /// 把游标**重置到**指定的已撤销步数，并丢弃位置缓存。
    ///
    /// 位置缓存只描述"在哪个头提交的哪条 op 上继续"；任何**不是由
    /// `CommitGraph::undo_with`** 改写 `skip` 的路径（从 (文档, 图谱) 重新对齐、
    /// 重做回退步数）都必须走这里：只改 `skip`、留下一个恰好 `skip` 相等的旧位置，
    /// 缓存会被误判为有效，下一次撤销就会从已经撤过的位置继续。
    pub fn reset_to(&mut self, skip: usize) {
        self.skip = skip;
        self.position = None;
    }

    /// 丢弃位置缓存，保留已撤销步数。
    ///
    /// 重做会减小 `skip`；本方法让下一次撤销显式地从头按 `skip` 重新定位，
    /// 不依赖"`skip` 不相等 ⇒ 缓存自动失效"这条隐式条件。
    pub fn forget_position(&mut self) {
        self.position = None;
    }
}

/// [`CommitGraph`] 的**结构自洽**错误 [ARCH-OPS-002, ARCH-SEC-003]。
///
/// 与 [`HistoryDagError`] 的分工：那个说的是"这串字节根本不是一份图谱"，
/// 这里说的是"这份图谱自己不自洽"（引用了不存在的提交、深度缓存与父集合矛盾等）。
/// 图谱有两个来源：本 crate 的四个写入 API（恒自洽），以及磁盘 / 第三方归档里的
/// `history.dag`（**不可信**）。因此自洽性必须在**解读的边界**上检查一次，
/// 见 [`decode_history_dag`]。
///
/// ## 为什么必须有这一层
///
/// `commits`、`branches`、`depths` 是**分开保存**的三个集合：写入 API 负责让它们同步，
/// 反序列化不做这件事。一份"JSON 合法、但集合互相矛盾"的 `history.dag` 带来两类故障，
/// 两者都不是"数据难看"，而是**行为错**：
///
/// 1. **深度缓存与父集合矛盾** ⇒ 快照点（深度 `1, 257, 513, …`）从此算错，且
///    [`CommitGraph::depth_of`] 会报一个并非"提交不存在"的假事实；
/// 2. **父集合成环** ⇒ [`CommitGraph::ancestry`] 与 [`CommitGraph::ops_backwards`] 沿
///    第一父无限前进（两者都没有 visited 集），表现为**进程挂死**而不是报错。
///
/// 校验通过的图谱，父链上的声明深度**严格递减**，因此它必然无环：每一次遍历都保证终止。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CommitGraphError {
    /// `commits` 的键与提交内嵌的 `id` 不一致。
    #[error("commit key `{key}` does not match the embedded id `{embedded}`")]
    CommitKeyMismatch {
        /// 集合键。
        key: EntityId,
        /// 提交内嵌的身份。
        embedded: EntityId,
    },
    /// 提交引用了不在 `commits` 里的父提交。
    #[error("commit `{commit}` references unknown parent `{parent}`")]
    ParentNotFound {
        /// 引用者。
        commit: EntityId,
        /// 不存在的父提交。
        parent: EntityId,
    },
    /// 提交在深度缓存里没有条目。
    #[error("commit `{commit}` has no entry in `depths`")]
    DepthMissing {
        /// 缺少深度条目的提交。
        commit: EntityId,
    },
    /// 深度缓存里有条目，但它不对应任何提交。
    #[error("`depths` has an entry for unknown commit `{commit}`")]
    DepthOrphan {
        /// 深度缓存里多出来的键。
        commit: EntityId,
    },
    /// 快照点占位引用与提交深度不一致：快照点缺失，或非快照点携带引用。
    #[error(
        "commit `{commit}` at depth {depth} has snapshot_ref={has_ref}, but snapshot_due_at_depth={due}"
    )]
    SnapshotRefInconsistent {
        /// 提交身份。
        commit: EntityId,
        /// 声明深度。
        depth: u64,
        /// 是否携带占位引用。
        has_ref: bool,
        /// 该深度是否应为快照点。
        due: bool,
    },
    /// 声明的深度与由父提交推导出的深度不一致。
    #[error("commit `{commit}` declares depth {declared} but its parents imply {derived}")]
    DepthInconsistent {
        /// 提交身份。
        commit: EntityId,
        /// 深度缓存里声明的值。
        declared: u64,
        /// 由父提交**声明的**深度推导出的值。
        derived: u64,
    },
    /// 某父提交声明的深度是 `u64::MAX`，因此本提交的深度无法用 `u64` 表示。
    #[error("commit `{commit}` cannot be assigned a depth: parent declares {parent_depth}")]
    DepthOverflow {
        /// 提交身份。
        commit: EntityId,
        /// 父提交声明的深度。
        parent_depth: u64,
    },
    /// 分支头指向不在 `commits` 里的提交。
    #[error("branch `{name}` points at unknown commit `{head}`")]
    BranchHeadNotFound {
        /// 分支名。
        name: String,
        /// 分支头指向的身份。
        head: EntityId,
    },
    /// `branches` 的键与分支内嵌的 `name` 不一致。
    #[error("branch key `{key}` does not match the embedded name `{embedded}`")]
    BranchKeyMismatch {
        /// 集合键。
        key: String,
        /// 分支内嵌的名字。
        embedded: String,
    },
    /// 声明的活跃分支不在 `branches` 里（T-FIX-1484：重开会话指到不存在的分支）。
    #[error("active branch `{name}` is not declared in `branches`")]
    ActiveBranchNotFound {
        /// 声明的活跃分支名。
        name: String,
    },
}

/// 提交图谱：提交、分支与深度缓存的唯一事实源 [ARCH-OPS-002]。
///
/// 三个集合全部是 `BTreeMap`（红线 4 / [MODEL-AST-003]），
/// 因此迭代顺序、序列化字节与跨进程行为都是确定的。
///
/// ## 三个集合全部**必需** [ADR-0001 D43]
///
/// `history.dag` 由本写入器整份写出，缺键不可能来自本写入器：它只意味着文件被截断。
/// 缺 `commits` / `branches` 会把"整条撤销历史"静默读成空图谱；缺 `depths`（深度缓存）
/// 虽然可以重新推导，但缺键会让 [`CommitGraph::depth_of`] 退化成误导性的
/// [`ModelError::CommitNotFound`] —— 要求显式写出才能得到**精确**的错误。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CommitGraph {
    /// 提交集合，键为提交身份。
    pub commits: BTreeMap<EntityId, Commit>,
    /// 分支集合，键为分支名。
    pub branches: BTreeMap<String, BranchHead>,
    /// 保存瞬间的**活跃分支**名（T-FIX-1484）。
    ///
    /// 撤销之后继续提交会按 `fork_anonymous` 派生匿名分支
    /// （`anon-<提交 ULID>`），原分支头作为只读孤岛保留。重开工程时如果
    /// 会话无条件回到 `main`，工程内容（新分支的 head）与游标所在历史就对不上：
    /// `align_with` 沿 main 扫一遍把全部 op 记成"已撤销"，undo 报 NoHistory、
    /// redo 报 StateMismatch。写入器在每次写提交之后把它更新成**本次写者分支**，
    /// 重开时据此初始化会话。
    ///
    /// `#[serde(default, skip_serializing_if = "Option::is_none")]` ⇒ 旧文件没有
    /// 该键时读作 `None`（会话按 `main` 初始化，与过去逐字相同），
    /// 也保证没有活跃分支信息的历史字节不变。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_branch: Option<String>,
    /// 深度缓存（根为 1），键为提交身份。
    ///
    /// 缓存的是 DAG 的**因果序号**，由 [`CommitGraph::genesis`] /
    /// [`CommitGraph::append`] / [`CommitGraph::fork_anonymous`] 在写入时维护，
    /// 避免每次撤销都遍历整条祖先链。
    ///
    /// **必需** [ADR-0001 D43]：本写入器总是写出它，缺键只意味着文件被截断。
    pub depths: BTreeMap<EntityId, u64>,
    /// 撤销历史的上限：提交数超过它时，最老的提交在下一次写入时被裁剪
    /// （见 [`CommitGraph::prune_to_limit`]）。`0` = 不设上限。
    /// 旧的 `history.dag` 没有这个键时读作 [`DEFAULT_MAX_COMMITS`]。
    #[serde(default = "default_max_commits")]
    pub max_commits: usize,
    /// 本图谱累计被裁剪的提交数（诊断用）。
    #[serde(default)]
    pub pruned_total: usize,
}

impl Default for CommitGraph {
    /// 空图谱，带默认历史上限（与 [`CommitGraph::new`] 相同）。
    fn default() -> Self {
        Self::new()
    }
}

impl CommitGraph {
    /// 空图谱，带默认历史上限（[`DEFAULT_MAX_COMMITS`]）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            commits: BTreeMap::new(),
            branches: BTreeMap::new(),
            active_branch: None,
            depths: BTreeMap::new(),
            max_commits: DEFAULT_MAX_COMMITS,
            pruned_total: 0,
        }
    }

    /// 检查三个集合互相自洽（**不可信输入的边界**，见 [`CommitGraphError`]）
    /// [ARCH-OPS-002, ARCH-SEC-003]。
    ///
    /// 逐条不变量（全部由四个写入 API 保证，因此它们产出的图谱恒通过）：
    ///
    /// 1. `commits` 的每个键等于该提交内嵌的 `id`；
    /// 2. 每个提交的 `parents` 都在 `commits` 里；
    /// 3. `commits` 与 `depths` 的键集合**完全相同**（不多不少 —— 深度缓存在写提交时
    ///    维护，缺条目会让 [`CommitGraph::depth_of`] 退化成误导性的
    ///    [`ModelError::CommitNotFound`]）；
    /// 4. 每个提交声明的深度 = `max(父提交声明的深度) + 1`（根提交恒为 1）。
    ///    沿父边声明深度**严格递减**，因此这一条本身就排除了环；
    /// 5. 每个分支头的 `head` 在 `commits` 里，且 `branches` 的键等于该分支的 `name`；
    /// 6. 快照点占位引用只出现在快照深度：`snapshot_ref.is_some()` 必须等于
    ///    [`snapshot_due_at_depth`] 对该提交深度（`depths` 声明值）的判定。
    ///
    /// 遍历是单趟、迭代、无递归、不分配的：`O(提交数 + 父边数)`。
    /// **不**要求每个提交都能从某个分支头到达（孤岛提交合法：写入 API 不产生它，
    /// 但它不构成矛盾）。
    ///
    /// # Errors
    ///
    /// 任一条不变量被破坏时返回对应的 [`CommitGraphError`]。
    pub fn validate(&self) -> Result<(), CommitGraphError> {
        for (key, commit) in &self.commits {
            if *key != commit.id {
                return Err(CommitGraphError::CommitKeyMismatch {
                    key: *key,
                    embedded: commit.id,
                });
            }
            let Some(&declared) = self.depths.get(key) else {
                return Err(CommitGraphError::DepthMissing { commit: *key });
            };
            // 只读父提交**声明的**深度（不用任何推导值），因此迭代顺序不影响结论。
            let mut deepest_parent: Option<u64> = None;
            for parent in &commit.parents {
                if !self.commits.contains_key(parent) {
                    return Err(CommitGraphError::ParentNotFound {
                        commit: *key,
                        parent: *parent,
                    });
                }
                let parent_depth = self
                    .depths
                    .get(parent)
                    .copied()
                    .ok_or(CommitGraphError::DepthMissing { commit: *parent })?;
                deepest_parent = Some(match deepest_parent {
                    Some(current) => current.max(parent_depth),
                    None => parent_depth,
                });
            }
            let derived = match deepest_parent {
                None => 1,
                Some(parent_depth) => {
                    parent_depth
                        .checked_add(1)
                        .ok_or(CommitGraphError::DepthOverflow {
                            commit: *key,
                            parent_depth,
                        })?
                }
            };
            if declared != derived {
                return Err(CommitGraphError::DepthInconsistent {
                    commit: *key,
                    declared,
                    derived,
                });
            }
        }
        // `depths` 不得有 `commits` 里没有的键（上面只检查了反方向）。
        for key in self.depths.keys() {
            if !self.commits.contains_key(key) {
                return Err(CommitGraphError::DepthOrphan { commit: *key });
            }
        }
        // 快照点占位引用必须与深度网格一致：先完成全部深度校验，再查这一层，
        // 避免被污染的深度缓存把诊断改写成快照错误。
        for (key, commit) in &self.commits {
            let depth = self.depths[key];
            let snapshot_due = snapshot_due_at_depth(depth);
            if commit.snapshot_ref.is_some() != snapshot_due {
                return Err(CommitGraphError::SnapshotRefInconsistent {
                    commit: *key,
                    depth,
                    has_ref: commit.snapshot_ref.is_some(),
                    due: snapshot_due,
                });
            }
        }
        for (name, head) in &self.branches {
            if name != &head.name {
                return Err(CommitGraphError::BranchKeyMismatch {
                    key: name.clone(),
                    embedded: head.name.clone(),
                });
            }
            if !self.commits.contains_key(&head.head) {
                return Err(CommitGraphError::BranchHeadNotFound {
                    name: name.clone(),
                    head: head.head,
                });
            }
        }
        // 活跃分支必须真的存在：指向不存在的分支时不能静默回退到 `main`
        // （那正是 T-FIX-1484 的失效形态 —— 会话会假装历史正常）。
        if let Some(name) = &self.active_branch
            && !self.branches.contains_key(name)
        {
            return Err(CommitGraphError::ActiveBranchNotFound { name: name.clone() });
        }
        Ok(())
    }

    /// 创建根提交并建立命名分支 [ARCH-OPS-002]。
    ///
    /// 根提交深度恒为 1，因此**必然**是快照点：`snapshot_ref` 取草稿里的值，
    /// 缺省时按本提交的 ops 计算一个确定性**占位摘要**（不是全量状态）。
    ///
    /// # Errors
    ///
    /// 提交身份已存在 → [`ModelError::DuplicateEntityId`]；
    /// 分支名已存在 → [`ModelError::OpStateMismatch`]。
    pub fn genesis(&mut self, draft: CommitDraft) -> Result<EntityId, ModelError> {
        if self.commits.contains_key(&draft.id) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        if self.branches.contains_key(&draft.branch_id) {
            return Err(ModelError::OpStateMismatch { op: "genesis" });
        }
        let branch_name = draft.branch_id.clone();
        let id = self.insert_commit(draft, Vec::new(), 1);
        self.branches.insert(
            branch_name.clone(),
            BranchHead {
                name: branch_name.clone(),
                head: id,
                anonymous: false,
            },
        );
        self.active_branch = Some(branch_name);
        Ok(id)
    }

    /// 在当前分支头上追加一次提交 [ARCH-OPS-002]。
    ///
    /// 深度 = 父深度 + 1；当 [`snapshot_due_at_depth`] 为真时 `snapshot_ref`
    /// 取草稿里的值（缺省则按本提交 ops 计算确定性**占位摘要**），否则一律为
    /// `None`。所有提交（含快照点）仍靠重放 ops 恢复。
    ///
    /// # Errors
    ///
    /// 分支不存在 → [`ModelError::BranchNotFound`]；提交身份已存在 →
    /// [`ModelError::DuplicateEntityId`]。
    pub fn append(&mut self, draft: CommitDraft) -> Result<EntityId, ModelError> {
        if self.commits.contains_key(&draft.id) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        let head = self.branch_head(&draft.branch_id)?.head;
        let depth = self.depth_of(&head)? + 1;
        let branch_name = draft.branch_id.clone();
        let id = self.insert_commit(draft, vec![head], depth);
        if let Some(branch) = self.branches.get_mut(&branch_name) {
            branch.head = id;
        }
        self.active_branch = Some(branch_name);
        Ok(id)
    }

    /// 在**指定提交**上创建一条**命名**分支（不写入任何提交）[ARCH-OPS-002]。
    ///
    /// 与 [`CommitGraph::genesis`]（建根提交）和 [`CommitGraph::fork_anonymous`]
    /// （把分支名强制成 `anon-<提交 ULID>`）互补：隔离分支可以直接指向一个**已存在**
    /// 的提交，分支名由调用方决定，且本方法**不**产生提交、**不**动任何既有分支头。
    ///
    /// # Errors
    ///
    /// `from` 不是已知提交 → [`ModelError::CommitNotFound`]；
    /// 分支名已被占用（含匿名分支）→ [`ModelError::OpStateMismatch`]。
    pub fn create_branch(
        &mut self,
        name: impl Into<String>,
        from: &EntityId,
    ) -> Result<BranchHead, ModelError> {
        if !self.commits.contains_key(from) {
            return Err(ModelError::CommitNotFound { id: *from });
        }
        let name = name.into();
        if self.branches.contains_key(&name) {
            return Err(ModelError::OpStateMismatch {
                op: "create_branch",
            });
        }
        let head = BranchHead {
            name: name.clone(),
            head: *from,
            anonymous: false,
        };
        self.branches.insert(name, head.clone());
        Ok(head)
    }

    /// 在当前分支头上追加一次**多父合并提交** [ARCH-OPS-002]。
    ///
    /// 父集合 = `[当前分支头] ++ extra_parents`。**第一父恒为当前分支头**，
    /// 因此 [`CommitGraph::ancestry`] 与跨提交撤销的主干方向**不变**：
    /// `main` 的祖先链上不会出现被合并那一侧的提交，撤销仍然是
    /// "一次回退整套被合并的操作"。
    ///
    /// 深度 = 所有父的最大深度 + 1（DAG 的**因果序号**）；快照点占位引用规则与
    /// [`CommitGraph::append`] 相同。
    ///
    /// # Errors
    ///
    /// `extra_parents` 为空 → [`ModelError::OpStateMismatch`]（单父提交请用
    /// [`CommitGraph::append`]）；父集合内有重复 → 同上；任一父不是已知提交 →
    /// [`ModelError::CommitNotFound`]；分支不存在 → [`ModelError::BranchNotFound`]；
    /// 提交身份已存在 → [`ModelError::DuplicateEntityId`]。
    pub fn append_merge(
        &mut self,
        draft: CommitDraft,
        extra_parents: &[EntityId],
    ) -> Result<EntityId, ModelError> {
        if self.commits.contains_key(&draft.id) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        if extra_parents.is_empty() {
            return Err(ModelError::OpStateMismatch { op: "append_merge" });
        }
        let head = self.branch_head(&draft.branch_id)?.head;
        let mut parents = Vec::with_capacity(extra_parents.len() + 1);
        parents.push(head);
        parents.extend_from_slice(extra_parents);
        let mut depth = 0_u64;
        for (index, parent) in parents.iter().enumerate() {
            if parents[..index].contains(parent) {
                return Err(ModelError::OpStateMismatch { op: "append_merge" });
            }
            depth = depth.max(self.depth_of(parent)?);
        }
        // M1-D11⑤：`depth + 1` 在父深度 `u64::MAX` 时溢出（debug panic /
        // release 回绕成 0）—— 只能经反序列化拿到这种深度（写路径的 `checked_add`
        // 校验拦住了正常构造），故干净拒绝，与本函数的其它退化父集同错。
        let depth = depth
            .checked_add(1)
            .ok_or(ModelError::OpStateMismatch { op: "append_merge" })?;
        let branch_name = draft.branch_id.clone();
        let id = self.insert_commit(draft, parents, depth);
        if let Some(branch) = self.branches.get_mut(&branch_name) {
            branch.head = id;
        }
        self.active_branch = Some(branch_name);
        Ok(id)
    }

    /// 从 `from` 派生**匿名分支**并追加一次提交 [ARCH-OPS-002]。
    ///
    /// 撤销到 `from` 之后继续编辑时调用：原分支头**不动**（作为只读孤岛永久保全），
    /// 新分支名为 `anon-<新提交 ULID>`，父提交是 `from`。
    ///
    /// # Errors
    ///
    /// `from` 不是已知提交 → [`ModelError::CommitNotFound`]；提交身份已存在 →
    /// [`ModelError::DuplicateEntityId`]。
    pub fn fork_anonymous(
        &mut self,
        from: &EntityId,
        draft: CommitDraft,
    ) -> Result<(String, EntityId), ModelError> {
        if self.commits.contains_key(&draft.id) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        let depth = self.depth_of(from)? + 1;
        let branch_name = format!(
            "{ANONYMOUS_BRANCH_PREFIX}{}",
            draft.id.to_canonical_string()
        );
        if self.branches.contains_key(&branch_name) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        let mut draft = draft;
        draft.branch_id.clone_from(&branch_name);
        let id = self.insert_commit(draft, vec![*from], depth);
        self.branches.insert(
            branch_name.clone(),
            BranchHead {
                name: branch_name.clone(),
                head: id,
                anonymous: true,
            },
        );
        self.active_branch = Some(branch_name.clone());
        Ok((branch_name, id))
    }

    /// 四个写提交的 API 共用的下半段：按快照点写入**占位引用**构造 [`Commit`]，写入
    /// `commits` 与 `depths` 两个集合，返回提交身份。
    ///
    /// 上半段（校验身份/分支、算父集合与深度、更新分支头）各调用点不同，
    /// 因此留在各自的 `pub fn` 里；这一段在四处完全相同，只有它被收进本函数。
    fn insert_commit(
        &mut self,
        draft: CommitDraft,
        parents: Vec<EntityId>,
        depth: u64,
    ) -> EntityId {
        let snapshot_ref = if snapshot_due_at_depth(depth) {
            Some(
                draft
                    .snapshot_ref
                    .unwrap_or_else(|| default_snapshot_hash(&draft.ops)),
            )
        } else {
            None
        };
        let id = draft.id;
        self.commits.insert(
            id,
            Commit {
                id,
                parents,
                branch_id: draft.branch_id,
                author: draft.author,
                message: draft.message,
                created_at: draft.created_at,
                rng_seed: draft.rng_seed,
                ops: draft.ops,
                snapshot_ref,
            },
        );
        self.depths.insert(id, depth);
        self.prune_to_limit();
        id
    }

    /// 只读读取提交。
    ///
    /// # Errors
    ///
    /// 提交不存在 → [`ModelError::CommitNotFound`]。
    pub fn commit(&self, id: &EntityId) -> Result<&Commit, ModelError> {
        #[cfg(test)]
        COMMIT_LOOKUPS.with(|cell| cell.set(cell.get() + 1));
        self.commits
            .get(id)
            .ok_or(ModelError::CommitNotFound { id: *id })
    }

    /// 只读读取分支头。
    ///
    /// # Errors
    ///
    /// 分支不存在 → [`ModelError::BranchNotFound`]。
    pub fn branch_head(&self, name: &str) -> Result<&BranchHead, ModelError> {
        self.branches
            .get(name)
            .ok_or_else(|| ModelError::BranchNotFound {
                name: name.to_owned(),
            })
    }

    /// 读取提交深度（根为 1）。
    ///
    /// # Errors
    ///
    /// 提交不存在或深度缓存缺失 → [`ModelError::CommitNotFound`]。
    pub fn depth_of(&self, id: &EntityId) -> Result<u64, ModelError> {
        self.depths
            .get(id)
            .copied()
            .ok_or(ModelError::CommitNotFound { id: *id })
    }

    /// 沿第一父提交回溯到根，返回 `[id, parent, …, root]`。
    ///
    /// # Errors
    ///
    /// 链上出现未知提交 → [`ModelError::CommitNotFound`]。
    pub fn ancestry(&self, id: &EntityId) -> Result<Vec<EntityId>, ModelError> {
        let mut chain = Vec::new();
        let mut cursor = Some(*id);
        while let Some(current) = cursor {
            let commit = self.commit(&current)?;
            chain.push(current);
            cursor = commit.first_parent();
        }
        Ok(chain)
    }

    /// **跨 Commit 边界**逆序收集最近 `steps` 条 op（最新的在前）。
    ///
    /// 当祖先链上的 op 用尽（到达根提交）时提前停止，因此返回条数可能少于
    /// `steps` —— 根提交之前没有可回放的操作，继续"撤销"只能靠加载快照，
    /// 那属于存储引擎的职责。
    ///
    /// # Errors
    ///
    /// 链上出现未知提交 → [`ModelError::CommitNotFound`]。
    pub fn ops_backwards(
        &self,
        from: &EntityId,
        steps: usize,
    ) -> Result<Vec<StampedOp>, ModelError> {
        self.ops_backwards_from(from, 0, steps)
    }

    /// 同 [`CommitGraph::ops_backwards`]，但先跳过已经处理过的 `skip` 条 op。
    ///
    /// `skip` 正是 [`UndoCursor::skip`]：调用方从同一个头提交重新取数时靠它前移。
    /// 连续单步撤销请走 [`CommitGraph::undo_with`] —— 它用游标里的位置缓存避免
    /// 每一步都重扫已撤销的前缀。
    ///
    /// # Errors
    ///
    /// 链上出现未知提交 → [`ModelError::CommitNotFound`]。
    pub fn ops_backwards_from(
        &self,
        from: &EntityId,
        skip: usize,
        steps: usize,
    ) -> Result<Vec<StampedOp>, ModelError> {
        let (collected, _) = self.collect_backwards(from, skip, steps, None)?;
        Ok(collected)
    }

    /// 用 [`UndoCursor`] 的位置缓存取"接下来要撤销的 op"（只读，不移动游标）。
    ///
    /// 与 [`CommitGraph::ops_backwards_from`] 语义相同，区别只在起点：游标里若有
    /// 仍有效的位置，就从那里继续，不再从分支头重扫已撤销前缀。预览（`dryRun`）与
    /// 真撤销因此共用 O(1) 的单步定位。
    ///
    /// # Errors
    ///
    /// 链上出现未知提交 → [`ModelError::CommitNotFound`]。
    pub fn ops_backwards_with_cursor(
        &self,
        from: &EntityId,
        cursor: &UndoCursor,
        steps: usize,
    ) -> Result<Vec<StampedOp>, ModelError> {
        let start = self.cached_undo_position(from, cursor);
        let (collected, _) = self.collect_backwards(from, cursor.skip, steps, start)?;
        Ok(collected)
    }

    /// 从 `from` 往回收集至多 `steps` 条 op，并返回"下一条要撤销的 op"位置。
    ///
    /// `start` 是 [`UndoCursor`] 已校验过的位置缓存：命中时直接从该提交/下标继续，
    /// 不再从分支头重扫；未命中则按 `skip` 从 `from` 走一遍。返回值第二项为
    /// `None` 表示已经走到根、没有更多可撤销的 op。
    fn collect_backwards(
        &self,
        from: &EntityId,
        skip: usize,
        steps: usize,
        start: Option<UndoPosition>,
    ) -> Result<(Vec<StampedOp>, Option<UndoPosition>), ModelError> {
        let (refs, next) = self.collect_backwards_refs(from, skip, steps, start)?;
        Ok((refs.into_iter().cloned().collect(), next))
    }

    fn collect_backwards_refs(
        &self,
        from: &EntityId,
        skip: usize,
        steps: usize,
        start: Option<UndoPosition>,
    ) -> Result<(Vec<&StampedOp>, Option<UndoPosition>), ModelError> {
        if steps == 0 {
            return Ok((Vec::new(), start));
        }
        let mut collected: Vec<&StampedOp> = Vec::with_capacity(steps);
        // 命中位置缓存时，`skip` 已经体现在缓存位置上，不能再跳一遍。
        let mut skipped = if start.is_some() { skip } else { 0 };
        let mut current = Some(start.map_or(*from, |position| position.commit));
        let mut start_index = start.map(|position| position.op_index);
        while let Some(id) = current {
            let commit = self.commit(&id)?;
            let from_index = match start_index.take() {
                Some(index) => {
                    if index >= commit.ops.len() {
                        // 缓存位置在提交内越界：按损坏输入处理，绝不静默跳到父提交。
                        return Err(ModelError::CommitNotFound { id });
                    }
                    index
                }
                None => {
                    if commit.ops.is_empty() {
                        current = commit.first_parent();
                        continue;
                    }
                    commit.ops.len() - 1
                }
            };
            for index in (0..=from_index).rev() {
                if collected.len() >= steps {
                    let next_skip = skip + collected.len();
                    return Ok((
                        collected,
                        Some(UndoPosition {
                            skip: next_skip,
                            head: *from,
                            commit: id,
                            op_index: index,
                        }),
                    ));
                }
                if skipped < skip {
                    skipped += 1;
                    continue;
                }
                collected.push(&commit.ops[index]);
            }
            current = commit.first_parent();
        }
        Ok((collected, None))
    }

    /// 校验游标里的位置缓存是否仍可用于当前头。
    ///
    /// 失效条件：`skip` 被外部改写、头提交变了、提交已不存在、下标越界。
    /// 任一命中都返回 `None`，由调用方回退到从头按 `skip` 扫描。
    fn cached_undo_position(&self, head: &EntityId, cursor: &UndoCursor) -> Option<UndoPosition> {
        let position = cursor.position?;
        if position.skip != cursor.skip || position.head != *head {
            return None;
        }
        let commit = self.commits.get(&position.commit)?;
        (position.op_index < commit.ops.len()).then_some(position)
    }

    /// 跨 Commit 边界连续撤销：对 `doc` 逆序应用最近 `steps` 条 op 的逆操作。
    ///
    /// 返回**实际**撤销的步数（可能小于 `steps`，见 [`CommitGraph::ops_backwards`]）。
    ///
    /// # Errors
    ///
    /// 任一步的逆操作不可构造或不可应用 → 返回对应 [`ModelError`]，
    /// 且此前已成功的步骤**不会被回滚**（撤销逐步提交，符合 `Cmd+Z` 语义）。
    pub fn undo(
        &self,
        doc: &mut YebanProjectV1,
        head: &EntityId,
        steps: usize,
    ) -> Result<usize, ModelError> {
        self.undo_with(doc, head, &mut UndoCursor::new(), steps)
    }

    /// 用显式游标连续撤销（一次 `Cmd+Z` 调一次，游标由调用方保存）。
    ///
    /// 与 [`CommitGraph::undo`] 的唯一区别是"从哪儿继续"：`cursor.skip`
    /// 记录已经撤销的步数，因此连续调用会**继续往前**而不是重复撤销同一步。
    /// 游标前移在每一步成功之后进行，因此中途失败不会让游标与文档状态错位。
    ///
    /// 连续单步撤销的总代价是 O(K)：首次调用定位 `O(skip)`，之后每一步只用
    /// 游标缓存的位置直接读当前提交，不再从分支头重扫已撤销前缀。
    ///
    /// # Errors
    ///
    /// 任一步的逆操作不可构造或不可应用 → 返回对应 [`ModelError`]。
    pub fn undo_with(
        &self,
        doc: &mut YebanProjectV1,
        head: &EntityId,
        cursor: &mut UndoCursor,
        steps: usize,
    ) -> Result<usize, ModelError> {
        let start = self.cached_undo_position(head, cursor);
        let (ops, next) = self.collect_backwards_refs(head, cursor.skip, steps, start)?;
        let mut undone = 0_usize;
        for op in ops {
            if let Err(error) = op.apply_inverse(doc) {
                // 失败的那一步没有被应用：丢掉位置缓存，下一次从头按新 skip 重扫，
                // 保证重试的是同一条 op 而不是它后面那条。
                cursor.position = None;
                return Err(error);
            }
            undone += 1;
            cursor.skip += 1;
        }
        cursor.position = next;
        Ok(undone)
    }

    /// 分支总数（含匿名分支）。
    #[must_use]
    pub fn branch_count(&self) -> usize {
        self.branches.len()
    }

    /// 提交总数。
    #[must_use]
    pub fn commit_count(&self) -> usize {
        self.commits.len()
    }

    /// 当前历史上限（`0` = 不设上限）。
    #[must_use]
    pub const fn max_commits(&self) -> usize {
        self.max_commits
    }

    /// 本图谱累计被裁剪的提交数。
    #[must_use]
    pub const fn pruned_total(&self) -> usize {
        self.pruned_total
    }

    /// 改上限并立即按新上限裁剪一次；返回本次裁剪的提交数。
    ///
    /// `0` = 不设上限（之后追加不再裁剪；已经裁剪的历史不恢复）。
    pub fn set_max_commits(&mut self, max_commits: usize) -> usize {
        self.max_commits = max_commits;
        self.prune_to_limit()
    }

    /// 历史规模读数（诊断用）：提交数 / 分支数 / op 数 / 内存浅层估计 / 上限 / 已裁剪数。
    #[must_use]
    pub fn history_stats(&self) -> HistoryStats {
        let mut estimated_bytes = std::mem::size_of_val(self);
        let mut ops = 0_usize;
        for (id, commit) in &self.commits {
            estimated_bytes += std::mem::size_of_val(id);
            estimated_bytes += std::mem::size_of_val(commit);
            estimated_bytes += commit.branch_id.len();
            estimated_bytes += commit.author.len();
            estimated_bytes += commit.message.len();
            estimated_bytes += commit.parents.len() * std::mem::size_of::<EntityId>();
            estimated_bytes += commit.ops.iter().map(std::mem::size_of_val).sum::<usize>();
            ops += commit.ops.len();
        }
        for (name, head) in &self.branches {
            estimated_bytes += name.len() + std::mem::size_of_val(head);
        }
        estimated_bytes +=
            self.depths.len() * (std::mem::size_of::<EntityId>() + std::mem::size_of::<u64>());
        HistoryStats {
            commits: self.commits.len(),
            branches: self.branches.len(),
            ops,
            estimated_bytes,
            max_commits: self.max_commits,
            pruned_total: self.pruned_total,
        }
    }

    /// 按当前上限裁剪最老提交；返回本次裁剪的提交数。
    ///
    /// 只裁**恰好被一个分支头钉住、且本身不是分支头**的提交：
    /// 多个分支共享的祖先（派生点及其祖先）与每个分支的头提交都受保护，
    /// 裁剪永不让任一分支头悬空、永不断开任一分支的祖先链。
    /// 因此上限是**尽力目标**：其它分支钉住大量旧历史时，提交数可能仍高于上限；
    /// 不被任何分支头钉住的孤岛提交同样可裁（写 API 不产生它，但不可信的
    /// `history.dag` 可能带进来）。
    ///
    /// 裁剪后最老保留提交成为新根（父集合清空、深度重算为 1），其余保留提交的
    /// 深度按旧深度排序单趟重算 —— 父提交的深度恒小于子提交，因此一趟足够，
    /// [`CommitGraph::validate`] 的不变量全程成立。被裁提交的 op 随之消失：
    /// 撤销深度缩到保留链的长度；游标（[`UndoCursor`]）若指向已裁提交会在
    /// 下次使用时失效并回退到从头扫描，不会误撤。
    ///
    /// 快照点（深度 `1, 257, 513, …`）按**新深度**重新对齐：新根深度恒为 1，
    /// 必然是快照点，缺 ref 时按本提交 ops 补一个确定性占位摘要；新深度
    /// 不是快照点的提交清掉旧 ref。撤销只靠 op 逆操作回放，不依赖快照 ——
    /// 快照只影响"重建某提交的状态"，而被裁提交的状态本来就已不在历史里。
    pub fn prune_to_limit(&mut self) -> usize {
        let max = self.max_commits;
        if max == 0 || self.commits.len() <= max {
            return 0;
        }
        let excess = self.commits.len() - max;
        // 每个提交被几个分支头"钉住"（完整父闭包计入合并边）。
        let heads: Vec<EntityId> = self.branches.values().map(|branch| branch.head).collect();
        let mut pinned_by: BTreeMap<EntityId, usize> = BTreeMap::new();
        for head in &heads {
            let mut stack = vec![*head];
            let mut seen: BTreeSet<EntityId> = BTreeSet::new();
            while let Some(id) = stack.pop() {
                if !seen.insert(id) {
                    continue;
                }
                *pinned_by.entry(id).or_insert(0) += 1;
                if let Some(commit) = self.commits.get(&id) {
                    stack.extend(commit.parents.iter().copied());
                }
            }
        }
        let head_set: BTreeSet<EntityId> = heads.iter().copied().collect();
        // 候选：至多被一个分支头钉住、且本身不是分支头的提交，按深度最老在前。
        let mut candidates: Vec<(u64, EntityId)> = self
            .commits
            .keys()
            .filter(|id| !head_set.contains(id) && pinned_by.get(id).copied().unwrap_or(0) <= 1)
            .filter_map(|id| self.depths.get(id).map(|depth| (*depth, *id)))
            .collect();
        candidates.sort();
        let to_prune: Vec<EntityId> = candidates
            .into_iter()
            .take(excess)
            .map(|(_, id)| id)
            .collect();
        if to_prune.is_empty() {
            return 0;
        }
        let pruned: BTreeSet<EntityId> = to_prune.iter().copied().collect();
        for id in &to_prune {
            self.commits.remove(id);
            self.depths.remove(id);
        }
        // 保留提交去掉已裁的父边，再按旧深度升序单趟重算深度，并按新深度
        // 重新对齐快照点占位引用（`validate` 不变量 6 要求 `is_some() ==
        // snapshot_due_at_depth(新深度)`）：新根深度恒为 1，必然是快照点，
        // 缺 ref 时按本提交 ops 补一个确定性占位摘要（与 `insert_commit`
        // 在该深度写入的值相同）；新深度不是快照点时清掉旧 ref（调用方
        // 供稿的 ref 若仍在快照点上则保留 —— 摘要只取决于本提交 ops，与
        // 深度无关）。不做这一步，裁剪后的图谱在 `validate` 直接红
        // （`SnapshotRefInconsistent`，depth 1 缺 ref）。
        let mut order: Vec<(EntityId, u64)> = self
            .depths
            .iter()
            .map(|(id, depth)| (*id, *depth))
            .collect();
        order.sort_by_key(|(_, depth)| *depth);
        for (id, _) in order {
            let Some(commit) = self.commits.get_mut(&id) else {
                continue;
            };
            commit.parents.retain(|parent| !pruned.contains(parent));
            let depth = commit
                .parents
                .iter()
                .filter_map(|parent| self.depths.get(parent))
                .max()
                .map_or(1, |deepest| deepest + 1);
            self.depths.insert(id, depth);
            if snapshot_due_at_depth(depth) {
                if commit.snapshot_ref.is_none() {
                    let hash = default_snapshot_hash(&commit.ops);
                    commit.snapshot_ref = Some(hash);
                }
            } else {
                commit.snapshot_ref = None;
            }
        }
        let removed = to_prune.len();
        self.pruned_total += removed;
        removed
    }
}

/// `history.dag`（规范 §5.3 的提交树条目）的**编解码**错误 [ARCH-OPS-002, ARCH-SEC-003]。
///
/// 只有"读"会失败：`history.dag` 来自磁盘或第三方归档，属不可信输入。
/// "写"的那一侧见 [`encode_history_dag`] —— 它是全函数，不产生错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HistoryDagError {
    /// 字节不是合法的 `CommitGraph` JSON（serde 层：语法错、缺必需键、类型不符）。
    #[error("`history.dag` is not a valid CommitGraph JSON: {detail}")]
    InvalidJson {
        /// `serde_json` 的错误文本（含行列位置）。
        detail: String,
    },
    /// JSON 合法、但图谱**自己不自洽**（见 [`CommitGraphError`]）[ARCH-OPS-002]。
    ///
    /// 与 [`HistoryDagError::InvalidJson`] 分开是刻意的：这条错误的主语是**图谱**，
    /// 不是字节的语法。它同样**绝不**降级成"空历史" —— 那等于把用户的历史悄悄丢掉。
    #[error("`history.dag` is not a self-consistent CommitGraph: {detail}")]
    InconsistentGraph {
        /// [`CommitGraph::validate`] 的错误文本。
        detail: String,
    },
}

/// `history.dag` 的**唯一**编码口径 [ARCH-OPS-002, ARCH-SEC-003]。
///
/// ## 为什么这一份口径住在 `yeban-model`
///
/// 条目载荷就是 [`CommitGraph`]。口径若由每个消费者各写一遍就会漂移：
/// `crates/yeban-mcp/src/domain/store.rs` 已有私有的 `decode_history_dag` 与内联的
/// `serde_json::to_vec(graph)`，而 `crates/yeban-app` 不依赖 `serde_json`，于是它
/// **写不出**真实的提交图谱（`force_save` 落的是空字节 `history.dag`）。两条跨 crate 的
/// needs（`docs/ledger/undo-wiring-notes.md` §9 needs-2、`docs/ledger/app-mixer-notes.md`
/// §7 第 7 条）都指向本 crate 提供这一公开面。
///
/// ## 格式
///
/// `serde_json::to_vec(CommitGraph)` —— 紧凑 JSON、无结尾换行，与 `yeban-mcp` 已经在写的
/// 字节**逐字节相同**（判据 `mcp_caliber_bytes_are_accepted`）。键序由 `BTreeMap` 决定
/// （[MODEL-AST-003]），因此同一图谱恒同字节。
///
/// ## 返回值为什么不是 `Result`
///
/// `CommitGraph` 的 JSON 编码是**全函数**：`serde_json` 只有两条失败路径 —— "JSON 对象键
/// 不是字符串"与"自定义 `Serialize` 返回错误" —— 而本类型两者都不存在（对象键只来自
/// [`EntityId`] 与 `String`，两者都序列化成字符串；没有手写的 `Serialize`）。非有限浮点
/// 被 `serde_json` 写成语义等价的 `null`，不是错误。判据
/// `non_finite_op_payload_still_encodes_and_decode_rejects_it` 钉住这一条。
///
/// # Panics
///
/// 仅当上面那条不变量被将来的改动破坏时才会 panic；本函数**不**接收不可信输入。
#[must_use]
pub fn encode_history_dag(graph: &CommitGraph) -> Vec<u8> {
    serde_json::to_vec(graph).expect("CommitGraph 的 JSON 编码不会失败（见函数文档的不变量）")
}

/// 解析 `history.dag` 的字节 [ARCH-OPS-002, ARCH-SEC-003]。
///
/// ## 口径（与 `yeban-mcp` 既有私有实现一致的部分）
///
/// - 空字节 ⇒ `Ok(None)`（容器条目存在，但还没有历史）；
/// - 零提交图谱（`{"commits":{},"branches":{},"depths":{}}`）⇒ `Ok(None)`（同上）；
/// - 合法且**自洽**的图谱 ⇒ `Ok(Some(graph))`；
/// - 非法 JSON，或 JSON 合法但形状不符（例如缺 `commits` / `branches` / `depths`
///   这三个必需键 [ADR-0001 D43]）⇒ [`HistoryDagError::InvalidJson`]；
/// - JSON 合法、但图谱自己不自洽（引用不存在的父提交、深度缓存与父集合矛盾、
///   父集合成环、分支头悬空 …）⇒ [`HistoryDagError::InconsistentGraph`]，
///   判据就是 [`CommitGraph::validate`]。
///
/// **绝不**静默降级成"空历史"：那等于把用户的历史悄悄丢掉。
///
/// ## 为什么自洽性属于本层
///
/// 这是**不可信输入**进入模型层的那一格。放行一份父集合成环的图谱会让
/// [`CommitGraph::ancestry`] / [`CommitGraph::ops_backwards`] 无限前进（挂死），
/// 放行一份深度缓存被改过的图谱会让快照点从此算错 —— 两者都不会在读取时发出任何信号，
/// 因此必须在**读取的那一刻**拒绝。容器层（`read_project_container`）刻意**不**做这件事：
/// 它按规范只搬运字节、不解读 `history.dag`（判据
/// `history_dag_bytes_land_in_the_named_entry` 把"任意字节都逐字节往返"钉死），
/// 所以边界只能在这里。
///
/// ## 刻意**不**在这一层做的判定
///
/// 分支命名策略（`yeban-mcp` 要求非空图谱必须有 `main` 分支）留在 MCP 的工具面 ——
/// 那是工具的行为契约，不是 `history.dag` 的格式契约。判据
/// `decode_does_not_impose_branch_naming_policy` 把这条分工钉住。
///
/// # Errors
///
/// 字节不是合法的 `CommitGraph` JSON 时返回 [`HistoryDagError::InvalidJson`]；
/// 语法合法但图谱不自洽时返回 [`HistoryDagError::InconsistentGraph`]。
pub fn decode_history_dag(raw: &[u8]) -> Result<Option<CommitGraph>, HistoryDagError> {
    if raw.is_empty() {
        return Ok(None);
    }
    let graph: CommitGraph =
        serde_json::from_slice(raw).map_err(|error| HistoryDagError::InvalidJson {
            detail: error.to_string(),
        })?;
    // 自洽性**先于**"零提交 ⇒ None"：一份声明了分支但没有任何提交的图谱不是
    // "还没有历史"，而是自相矛盾，必须报错而不是被静默读成空历史。
    graph
        .validate()
        .map_err(|error| HistoryDagError::InconsistentGraph {
            detail: error.to_string(),
        })?;
    if graph.commits.is_empty() {
        return Ok(None);
    }
    Ok(Some(graph))
}

/// 按 ops 计算确定性内容摘要（缺省快照引用）。
///
/// **没有**真实全量快照哈希：这里只是提交 ops 的确定性占位摘要；
/// 不要把它当成可恢复的工程状态，也不存在对应的容器载荷。
///
/// 哈希输入是**规范 JSON**，不是 `Debug` 文本：字段名按键字典序排列、数组保持
/// 逻辑顺序、枚举以外层标签形式写出变体名、数值由 `serde_json` 的稳定格式输出。
/// 因此同一逻辑载荷不会因为结构体字段声明顺序、`Debug` derive 输出或格式化空格
/// 的漂移而改变哈希。域前缀 `yeban.snapshot.v2` 把**非空**新哈希与旧的 `Debug`
/// 哈希明确隔开：旧值不会被误读成新值；空 ops 是唯一保留旧值的例外（根提交兼容）。
///
/// 兼容口径：已经持久化的非空 `snapshot_ref` 是**历史不透明引用**，不得按新算法
/// 重算后与旧值比较；新提交写 v2 值，旧提交保留旧值。需要重算的迁移工具必须显式
/// 按算法版本处理，不能把两代哈希混进同一张表。
#[must_use]
fn default_snapshot_hash(ops: &[StampedOp]) -> ContentHash {
    // 空 ops 是根提交快照的固定场景；旧的 `Debug` 拼接对空输入恰好得到空串，
    // 这里保留同一个值，避免仅因算法升级就改写所有既有 `history.dag` 的根提交字节
    // （`history_dag_and_container_zip_bytes_are_frozen` 钉住这份跨版本契约）。
    if ops.is_empty() {
        return ContentHash::of_bytes(b"");
    }
    const DOMAIN: &str = "yeban.snapshot.v2";
    let mut buffer = String::from(DOMAIN);
    buffer.push('\0');
    for op in ops {
        buffer.push_str(&canonical_snapshot_op(op));
        buffer.push('\0');
    }
    ContentHash::of_bytes(buffer.as_bytes())
}

/// 把一条 `StampedOp` 写成规范 JSON 文本。
///
/// 合法载荷全部有限（模型层 `apply` / `validate` 会拒绝非有限浮点），因此正常
/// 路径不会走到错误分支；对无法 JSON 化的非法草稿只写一个**稳定标记**，不 panic、
/// 不引入 `Debug` 文本。
fn canonical_snapshot_op(op: &StampedOp) -> String {
    match serde_json::to_value(op) {
        Ok(value) => canonical_json(&value),
        Err(_) => format!("!unserializable:{}", op.op.name()),
    }
}

/// 规范 JSON：对象键按键升序、递归处理；数组保持元素顺序。
fn canonical_json(value: &serde_json::Value) -> String {
    use serde_json::Value;

    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => {
            serde_json::to_string(text).expect("JSON string serialization cannot fail")
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        Value::Object(map) => {
            // 不依赖 `serde_json::Map` 的底层实现：显式排序，`preserve_order`
            // feature 打开时也仍然是字典序。
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable();
            let mut out = String::from("{");
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(
                    &serde_json::to_string(key).expect("JSON key serialization cannot fail"),
                );
                out.push(':');
                out.push_str(&canonical_json(&map[key]));
            }
            out.push('}');
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{Op, OpOrigin};
    use crate::project::{SectionV3, TrackKind, TrackV3, YebanProjectV1};
    use std::str::FromStr;

    fn fixture_id(index: u128) -> EntityId {
        EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("canonical fixture ulid")
    }

    fn stamped(op: Op) -> StampedOp {
        StampedOp::new(OpOrigin::UserUi, 1_760_000_000_000, op)
    }

    /// 一个只新增曲式段落的操作（可逆：逆操作是 `RemoveSection`）。
    fn add_section_op(index: u128) -> StampedOp {
        let id = fixture_id(index);
        stamped(Op::SetSection {
            section_id: id,
            old_section: None,
            new_section: SectionV3 {
                id,
                name: format!("Section {index}"),
                start_tick: 0,
                end_tick: 960,
                color: None,
            },
        })
    }

    /// 一个带主总线的文档（新增音轨用它才合法）。
    fn project_with_master() -> YebanProjectV1 {
        let master_id = fixture_id(1);
        YebanProjectV1 {
            tracks: BTreeMap::from([(
                master_id,
                TrackV3 {
                    id: master_id,
                    name: "Master".to_owned(),
                    kind: TrackKind::Master,
                    ..TrackV3::default()
                },
            )]),
            master_bus_track_id: master_id,
            ..YebanProjectV1::default()
        }
    }

    /// 正向应用最近 `steps` 条 op（把文档推到某个提交的状态）。
    fn forward(doc: &mut YebanProjectV1, graph: &CommitGraph, head: &EntityId, steps: usize) {
        for op in graph.ops_backwards(head, steps).expect("ops").iter().rev() {
            op.apply(doc).expect("apply forwards");
        }
    }

    fn reset_commit_lookups() {
        super::COMMIT_LOOKUPS.with(|cell| cell.set(0));
    }

    fn commit_lookups() -> usize {
        super::COMMIT_LOOKUPS.with(std::cell::Cell::get)
    }

    /// 连续单步撤销的提交查找数必须线性增长，而不是每步从头扫一遍的 O(K²)。
    ///
    /// 用提交查找次数当硬读数：旧实现每次 `undo_with(.., 1)` 都从分支头扫过
    /// 已撤销的 `skip` 条 op，K 步总计约 K(K+1)/2 次查找；新实现首次定位一次，
    /// 之后只读游标缓存的当前提交，总计 O(K)。
    #[test]
    fn continuous_single_step_undo_scans_each_commit_once() {
        const K: usize = 256;
        let mut graph = CommitGraph::new();
        graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "root"))
            .expect("genesis");
        for index in 1..=K {
            graph
                .append(
                    CommitDraft::new(
                        fixture_id(10_000 + index as u128),
                        "main",
                        "agent",
                        "one op",
                    )
                    .with_ops(vec![add_section_op(20_000 + index as u128)]),
                )
                .expect("append");
        }
        let head = graph.branch_head("main").expect("main").head;
        let mut doc = YebanProjectV1::default();
        let initial = doc.clone();
        forward(&mut doc, &graph, &head, K);
        assert_eq!(doc.sections.len(), K);

        reset_commit_lookups();
        let mut cursor = UndoCursor::new();
        for _ in 0..K {
            assert_eq!(
                graph
                    .undo_with(&mut doc, &head, &mut cursor, 1)
                    .expect("undo"),
                1
            );
        }
        let linear = commit_lookups();
        assert_eq!(doc, initial, "连续撤销 K 步必须逐位回到初始文档");
        assert!(cursor.position.is_none(), "撤到底后不再缓存位置");
        assert!(
            linear <= K * 4,
            "连续单步撤销应线性扫链：K={K}, commit lookups={linear}"
        );

        // 反向对照：旧路径每步都从 head 重扫 skip 前缀，读数必须明显更大。
        reset_commit_lookups();
        for skip in 0..K {
            let _ = graph
                .ops_backwards_from(&head, skip, 1)
                .expect("rescan baseline");
        }
        let quadratic_baseline = commit_lookups();
        assert!(
            quadratic_baseline > K * K / 4,
            "旧路径必须展示 O(K²) 的查找量：K={K}, lookups={quadratic_baseline}"
        );
        assert!(
            linear * 4 < quadratic_baseline,
            "新路径查找量必须显著低于旧路径：linear={linear}, baseline={quadratic_baseline}"
        );
    }

    #[test]
    fn validate_requires_snapshot_refs_exactly_at_snapshot_depths() {
        let mut graph = CommitGraph::new();
        let root = graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "root"))
            .expect("genesis");
        let child = graph
            .append(CommitDraft::new(fixture_id(2), "main", "agent", "child"))
            .expect("append");

        // 非快照点携带引用：validate 必须拒绝。
        let mut wrong = graph.clone();
        wrong.commits.get_mut(&child).expect("child").snapshot_ref =
            Some(ContentHash::of_bytes(b"bogus"));
        assert!(matches!(
            wrong.validate(),
            Err(CommitGraphError::SnapshotRefInconsistent {
                depth: 2,
                due: false,
                ..
            })
        ));

        // 快照点缺失引用：validate 也必须拒绝。
        let mut missing = graph;
        missing.commits.get_mut(&root).expect("root").snapshot_ref = None;
        assert!(matches!(
            missing.validate(),
            Err(CommitGraphError::SnapshotRefInconsistent {
                depth: 1,
                due: true,
                ..
            })
        ));
    }

    #[test]
    fn snapshot_points_are_one_and_every_256_commits() {
        assert!(snapshot_due_at_depth(1));
        assert!(snapshot_due_at_depth(257));
        assert!(snapshot_due_at_depth(513));
        assert!(!snapshot_due_at_depth(0));
        assert!(!snapshot_due_at_depth(2));
        assert!(!snapshot_due_at_depth(256));
        assert!(!snapshot_due_at_depth(258));
        assert_eq!(SNAPSHOT_INTERVAL, 256);
    }

    /// `Commit::is_merge` 的**负向**判据：只有"父提交多于一个"才是合并。
    ///
    /// 实测：把实现从 `parents.len() > 1` 改成 `>= 1`（于是每个非根提交都被算成合并）
    /// 时，全仓判据保持全绿 —— 既有判据只从"确实是合并 ⇒ 为真"这一侧钉住
    /// （`merge_commit_records_every_parent_and_keeps_the_main_line_on_the_first` 与
    /// `tests/commit_merge.rs`），从没有钉住"不是合并 ⇒ 为假"。
    #[test]
    fn is_merge_is_false_for_root_and_single_parent_commits() {
        let root = bare_commit(fixture_id(1), Vec::new());
        let linear = bare_commit(fixture_id(2), vec![fixture_id(1)]);
        let merge = bare_commit(fixture_id(3), vec![fixture_id(1), fixture_id(2)]);
        assert!(!root.is_merge(), "根提交不是合并（parents 为空）");
        assert!(!linear.is_merge(), "单父提交不是合并");
        // 正侧对照：本判据不得退化成"恒为假"的假绿。
        assert!(merge.is_merge(), "两父提交必须是合并");
        assert_eq!(merge.first_parent(), Some(fixture_id(1)));
        assert_eq!(root.first_parent(), None);
    }

    #[test]
    fn only_snapshot_depths_carry_a_snapshot_ref() {
        let mut graph = CommitGraph::new();
        let mut last = graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "genesis")
                    .with_ops(vec![add_section_op(100)]),
            )
            .expect("genesis");
        assert!(graph.commit(&last).expect("commit").has_snapshot());
        assert_eq!(graph.depth_of(&last).expect("depth"), 1);
        assert!(snapshot_due_at_depth(1));

        for depth in 2..=300_u128 {
            let current = graph
                .append(
                    CommitDraft::new(fixture_id(depth), "main", "agent", "step")
                        .with_created_at(u64::try_from(depth).expect("fits"))
                        .with_rng_seed(7)
                        .with_ops(vec![add_section_op(1000 + depth)]),
                )
                .expect("append");
            assert_eq!(
                graph.depth_of(&current).expect("depth"),
                u64::try_from(depth).expect("fits")
            );
            let commit = graph.commit(&current).expect("commit");
            // 只有深度 257 是快照点（深度 1 是根提交，已在前面断言）。
            assert_eq!(
                commit.has_snapshot(),
                depth == 257,
                "深度 {depth} 的快照判定错误"
            );
            assert_eq!(
                commit.snapshot_due(u64::try_from(depth).expect("fits")),
                depth == 257
            );
            last = current;
        }
        assert_eq!(graph.commit_count(), 300);
        assert_eq!(graph.branch_count(), 1);
        assert_eq!(graph.depth_of(&last).expect("depth"), 300);
    }

    #[test]
    fn genesis_and_append_reject_duplicates_and_unknown_branches() {
        let mut graph = CommitGraph::new();
        let genesis = fixture_id(1);
        graph
            .genesis(CommitDraft::new(genesis, "main", "agent", "genesis"))
            .expect("genesis");
        assert_eq!(
            graph.append(CommitDraft::new(fixture_id(2), "nope", "a", "m")),
            Err(ModelError::BranchNotFound {
                name: "nope".to_owned()
            })
        );
        assert_eq!(
            graph.append(CommitDraft::new(genesis, "main", "a", "m")),
            Err(ModelError::DuplicateEntityId { id: genesis })
        );
        assert_eq!(
            graph.genesis(CommitDraft::new(genesis, "other", "a", "m")),
            Err(ModelError::DuplicateEntityId { id: genesis })
        );
        assert_eq!(
            graph.genesis(CommitDraft::new(fixture_id(9), "main", "a", "m")),
            Err(ModelError::OpStateMismatch { op: "genesis" })
        );
    }

    #[test]
    fn undo_crosses_commit_boundaries() {
        let mut graph = CommitGraph::new();
        let mut doc = YebanProjectV1::default();
        let initial = doc.clone();

        graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "c1")
                    .with_ops(vec![add_section_op(11), add_section_op(12)]),
            )
            .expect("genesis");
        for (index, ops) in [
            (2_u128, vec![add_section_op(13), add_section_op(14)]),
            (3, vec![add_section_op(15), add_section_op(16)]),
        ] {
            graph
                .append(CommitDraft::new(fixture_id(index), "main", "agent", "c").with_ops(ops))
                .expect("append");
        }
        let head = graph.branch_head("main").expect("main").head;
        assert_eq!(graph.depth_of(&head).expect("depth"), 3);

        forward(&mut doc, &graph, &head, 6);
        assert_eq!(doc.sections.len(), 6);

        // 跨三个提交连续撤销 5 步：c3 的两步、c2 的两步、c1 的最后一步。
        let mut cursor = UndoCursor::new();
        let undone = graph
            .undo_with(&mut doc, &head, &mut cursor, 5)
            .expect("undo");
        assert_eq!(undone, 5);
        assert_eq!(cursor.undone(), 5);
        assert_eq!(doc.sections.len(), 1);
        assert!(doc.sections.contains_key(&fixture_id(11)));

        // 再撤销一步就回到初始状态（跨过 c1 的另一步，游标继续前移）。
        assert_eq!(
            graph
                .undo_with(&mut doc, &head, &mut cursor, 1)
                .expect("undo"),
            1
        );
        assert_eq!(cursor.undone(), 6);
        assert_eq!(doc, initial);

        // 游标已经到根提交之前，继续撤销只返回 0，绝不报错。
        assert_eq!(
            graph
                .undo_with(&mut doc, &head, &mut cursor, 1)
                .expect("undo"),
            0
        );
        assert_eq!(doc, initial);
    }

    #[test]
    fn resetting_and_forgetting_the_cursor_drops_a_stale_position_cache() {
        let mut graph = CommitGraph::new();
        let mut doc = YebanProjectV1::default();
        graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "c1")
                    .with_ops(vec![add_section_op(11), add_section_op(12)]),
            )
            .expect("genesis");
        graph
            .append(
                CommitDraft::new(fixture_id(2), "main", "agent", "c2")
                    .with_ops(vec![add_section_op(13), add_section_op(14)]),
            )
            .expect("append");
        let head = graph.branch_head("main").expect("main").head;
        forward(&mut doc, &graph, &head, 4);

        let mut cursor = UndoCursor::new();
        graph
            .undo_with(&mut doc, &head, &mut cursor, 1)
            .expect("undo");
        assert!(cursor.position.is_some(), "成功撤销一步后必须建立位置缓存");

        // 从 (文档, 图谱) 重新对齐会改写 `skip`；即使数值恰好相同，也必须把旧位置丢掉。
        cursor.reset_to(cursor.undone());
        assert!(
            cursor.position.is_none(),
            "reset_to 必须丢弃位置缓存，不能留下一个 skip 相等的旧位置"
        );

        graph
            .undo_with(&mut doc, &head, &mut cursor, 1)
            .expect("undo");
        assert!(cursor.position.is_some(), "再次撤销后缓存必须重建");
        cursor.forget_position();
        assert!(
            cursor.position.is_none(),
            "forget_position 必须丢弃位置缓存"
        );
        assert_eq!(cursor.undone(), 2, "丢弃缓存不得改变已撤销步数");
    }

    #[test]
    fn undo_stops_when_the_root_commit_runs_out_of_ops() {
        let mut graph = CommitGraph::new();
        let mut doc = YebanProjectV1::default();
        let head = graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "c1")
                    .with_ops(vec![add_section_op(11)]),
            )
            .expect("genesis");
        forward(&mut doc, &graph, &head, 1);
        assert_eq!(doc.sections.len(), 1);

        let mut cursor = UndoCursor::new();
        assert_eq!(
            graph
                .undo_with(&mut doc, &head, &mut cursor, 100)
                .expect("undo"),
            1
        );
        assert!(doc.sections.is_empty());
        assert_eq!(cursor.undone(), 1);
        // 已经到根提交、没有更多 op 可撤销（返回 0 而不是报错）。
        assert_eq!(
            graph
                .undo_with(&mut doc, &head, &mut cursor, 100)
                .expect("undo"),
            0
        );
    }

    #[test]
    fn anonymous_fork_preserves_the_original_branch_island() {
        let mut graph = CommitGraph::new();
        let mut doc = project_with_master();
        let rollback_point = graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "c1")
                    .with_ops(vec![add_section_op(11)]),
            )
            .expect("genesis");
        let head = graph
            .append(
                CommitDraft::new(fixture_id(2), "main", "agent", "c2")
                    .with_ops(vec![add_section_op(12)]),
            )
            .expect("append");

        forward(&mut doc, &graph, &head, 2);
        assert_eq!(doc.sections.len(), 2);
        // Cmd+Z 一步 → 回到 `rollback_point` 的状态。
        assert_eq!(graph.undo(&mut doc, &head, 1).expect("undo"), 1);
        assert_eq!(doc.sections.len(), 1);
        assert_eq!(graph.depth_of(&rollback_point).expect("depth"), 1);

        // 撤销后继续编辑 → 从回退点自动派生匿名分支。
        let new_track = fixture_id(500);
        let (branch_name, fork_commit) = graph
            .fork_anonymous(
                &rollback_point,
                CommitDraft::new(fixture_id(3), "", "agent", "post-undo edit").with_ops(vec![
                    stamped(Op::AddTrack {
                        track: TrackV3 {
                            id: new_track,
                            name: "New".to_owned(),
                            ..TrackV3::default()
                        },
                        index: None,
                    }),
                ]),
            )
            .expect("fork");
        for op in &graph.commit(&fork_commit).expect("commit").ops {
            op.apply(&mut doc).expect("apply fork op");
        }
        assert!(doc.tracks.contains_key(&new_track));

        // 原分叉作为只读孤岛永久保全：main 的头仍然是 c2。
        assert_eq!(graph.branch_head("main").expect("main").head, head);
        assert!(!graph.branch_head("main").expect("main").anonymous);
        let anonymous = graph.branch_head(&branch_name).expect("anon");
        assert!(anonymous.anonymous);
        assert_eq!(anonymous.head, fork_commit);
        assert!(branch_name.starts_with(ANONYMOUS_BRANCH_PREFIX));
        assert_eq!(
            graph.commit(&fork_commit).expect("commit").parents,
            vec![rollback_point]
        );
        assert_eq!(graph.depth_of(&fork_commit).expect("depth"), 2);
        assert_eq!(graph.branch_count(), 2);
        assert_eq!(graph.commit_count(), 3);

        // 匿名提交自身也可以被撤销。
        assert_eq!(graph.undo(&mut doc, &fork_commit, 1).expect("undo"), 1);
        assert!(!doc.tracks.contains_key(&new_track));
    }

    #[test]
    fn create_branch_points_at_an_existing_commit_without_writing_one() {
        let mut graph = CommitGraph::new();
        let base = graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "genesis"))
            .expect("genesis");
        let head = graph
            .append(CommitDraft::new(fixture_id(2), "main", "agent", "second"))
            .expect("append");
        let commits_before = graph.commit_count();

        // 分支指向 `base`（不是最新头）——命名分支不必等于"当前头"。
        let branch = graph.create_branch("ai/proposal-1", &base).expect("branch");
        assert_eq!(branch.name, "ai/proposal-1");
        assert_eq!(branch.head, base);
        assert!(!branch.anonymous, "create_branch 只建命名分支");
        assert_eq!(graph.branch_count(), 2);
        assert_eq!(
            graph.commit_count(),
            commits_before,
            "create_branch 不产生提交"
        );
        assert_eq!(
            graph.branch_head("main").expect("main").head,
            head,
            "既有分支头不动"
        );
        assert_eq!(graph.branch_head("ai/proposal-1").expect("p1").head, base);

        // 新分支上可以继续 `append`，且不影响 main。
        let proposal_head = graph
            .append(CommitDraft::new(
                fixture_id(3),
                "ai/proposal-1",
                "agent",
                "proposal commit",
            ))
            .expect("append on the new branch");
        assert_eq!(
            graph.commit(&proposal_head).expect("commit").parents,
            vec![base],
            "提案分支从 base 长出去，而不是从 main 的头长出去"
        );
        assert_eq!(graph.depth_of(&proposal_head).expect("depth"), 2);
        assert_eq!(graph.branch_head("main").expect("main").head, head);
    }

    #[test]
    fn create_branch_rejects_unknown_commits_and_taken_names() {
        let mut graph = CommitGraph::new();
        let genesis = fixture_id(1);
        graph
            .genesis(CommitDraft::new(genesis, "main", "agent", "genesis"))
            .expect("genesis");

        let ghost = fixture_id(77);
        assert_eq!(
            graph.create_branch("ghost-branch", &ghost),
            Err(ModelError::CommitNotFound { id: ghost })
        );
        assert_eq!(
            graph.create_branch("main", &genesis),
            Err(ModelError::OpStateMismatch {
                op: "create_branch"
            }),
            "分支名已被占用（含既有命名分支）必须拒绝"
        );

        // 匿名分支也占用名字空间：`fork_anonymous` 派生出的名字不能再被命名分支重用。
        let (anon, _) = graph
            .fork_anonymous(
                &genesis,
                CommitDraft::new(fixture_id(3), "", "agent", "fork"),
            )
            .expect("fork");
        assert_eq!(
            graph.create_branch(anon.clone(), &genesis),
            Err(ModelError::OpStateMismatch {
                op: "create_branch"
            })
        );
        assert_eq!(graph.branch_count(), 2, "两次被拒的调用不得留下分支");
    }

    #[test]
    fn merge_commit_records_every_parent_and_keeps_the_main_line_on_the_first() {
        let mut graph = CommitGraph::new();
        let mut doc = project_with_master();
        let base = graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "c1")
                    .with_ops(vec![add_section_op(11)]),
            )
            .expect("genesis");
        let main_head = graph
            .append(
                CommitDraft::new(fixture_id(2), "main", "agent", "c2")
                    .with_ops(vec![add_section_op(12)]),
            )
            .expect("append");

        // 隔离的提案分支：从 `base` 派生命名分支，长出**两条**提交
        // ⇒ 提案侧比 main 侧更深，`深度 = 最大父深度 + 1` 才有判别力
        // （只取第一父深度的实现会得到 3，而正确值是 4）。
        graph.create_branch("ai/proposal-1", &base).expect("branch");
        let proposal_first = graph
            .append(
                CommitDraft::new(fixture_id(3), "ai/proposal-1", "agent", "proposal 1")
                    .with_ops(vec![add_section_op(13)]),
            )
            .expect("append proposal 1");
        let proposal_head = graph
            .append(CommitDraft::new(
                fixture_id(5),
                "ai/proposal-1",
                "agent",
                "proposal 2",
            ))
            .expect("append proposal 2");
        assert_eq!(graph.depth_of(&proposal_first).expect("depth"), 2);
        assert_eq!(graph.depth_of(&proposal_head).expect("depth"), 3);

        // 合并：第一父 = main 的头（深度 2），第二父 = 提案分支头（深度 3）。
        let merge = graph
            .append_merge(
                CommitDraft::new(fixture_id(4), "main", "agent", "merge proposal")
                    .with_ops(vec![add_section_op(14)]),
                &[proposal_head],
            )
            .expect("merge");
        let merged = graph.commit(&merge).expect("merge commit");
        assert_eq!(merged.parents, vec![main_head, proposal_head]);
        assert!(merged.is_merge());
        assert_eq!(merged.first_parent(), Some(main_head));
        assert_eq!(merged.branch_id, "main");
        assert_eq!(
            graph.depth_of(&merge).expect("depth"),
            4,
            "深度 = 最大父深度 + 1（第一父 2，第二父 3）"
        );
        assert_ne!(
            graph.depth_of(&merge).expect("depth"),
            graph.depth_of(&main_head).expect("depth") + 1,
            "深度不得只看第一父"
        );
        assert_eq!(graph.branch_head("main").expect("main").head, merge);
        assert_eq!(
            graph.branch_head("ai/proposal-1").expect("p1").head,
            proposal_head,
            "被合并的一侧不动"
        );

        // 主干方向不变：ancestry 沿第一父走，提案提交**不在** main 的祖先链上。
        assert_eq!(
            graph.ancestry(&merge).expect("ancestry"),
            vec![merge, main_head, base]
        );
        assert!(
            !graph
                .ancestry(&merge)
                .expect("ancestry")
                .contains(&proposal_head)
        );

        // 撤销链同样只含第一父那一侧：提案分支的 op 不混进主分支。
        let undoable = graph.ops_backwards(&merge, 10).expect("ops");
        assert_eq!(undoable.len(), 3, "merge 自己的 op + main 两个提交的 op");
        let touched: Vec<EntityId> = undoable
            .iter()
            .filter_map(|stamped| match &stamped.op {
                Op::SetSection { section_id, .. } => Some(*section_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            touched,
            vec![fixture_id(14), fixture_id(12), fixture_id(11)]
        );
        assert!(
            !touched.contains(&fixture_id(13)),
            "提案分支的 op 不得进入主分支的撤销链"
        );

        // 合并提交与普通提交一样可逆：一次撤销回退它携带的 op。
        forward(&mut doc, &graph, &merge, 2);
        assert!(doc.sections.contains_key(&fixture_id(12)));
        assert!(doc.sections.contains_key(&fixture_id(14)));
        assert!(!doc.sections.contains_key(&fixture_id(13)));
        assert_eq!(graph.undo(&mut doc, &merge, 1).expect("undo"), 1);
        assert!(!doc.sections.contains_key(&fixture_id(14)));
        assert!(doc.sections.contains_key(&fixture_id(12)));
    }

    #[test]
    fn append_merge_rejects_degenerate_parent_sets() {
        let mut graph = CommitGraph::new();
        let base = graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "genesis"))
            .expect("genesis");
        let head = graph
            .append(CommitDraft::new(fixture_id(2), "main", "agent", "second"))
            .expect("append");

        // 空 `extra_parents` ⇒ 单父提交，请走 `append`。
        assert_eq!(
            graph.append_merge(
                CommitDraft::new(fixture_id(3), "main", "agent", "not a merge"),
                &[],
            ),
            Err(ModelError::OpStateMismatch { op: "append_merge" })
        );
        // 重复父（当前头自己在 `extra_parents` 里）。
        assert_eq!(
            graph.append_merge(
                CommitDraft::new(fixture_id(3), "main", "agent", "self parent"),
                &[head],
            ),
            Err(ModelError::OpStateMismatch { op: "append_merge" })
        );
        // 重复父（`extra_parents` 内部重复）。
        assert_eq!(
            graph.append_merge(
                CommitDraft::new(fixture_id(3), "main", "agent", "twice"),
                &[base, base],
            ),
            Err(ModelError::OpStateMismatch { op: "append_merge" })
        );
        // 未知父。
        let ghost = fixture_id(77);
        assert_eq!(
            graph.append_merge(
                CommitDraft::new(fixture_id(3), "main", "agent", "ghost"),
                &[ghost],
            ),
            Err(ModelError::CommitNotFound { id: ghost })
        );
        // 未知分支。
        assert_eq!(
            graph.append_merge(
                CommitDraft::new(fixture_id(3), "ghost", "agent", "branch"),
                &[base],
            ),
            Err(ModelError::BranchNotFound {
                name: "ghost".to_owned()
            })
        );
        // 提交身份已存在。
        assert_eq!(
            graph.append_merge(
                CommitDraft::new(fixture_id(2), "main", "agent", "duplicate id"),
                &[base],
            ),
            Err(ModelError::DuplicateEntityId { id: fixture_id(2) })
        );
        assert_eq!(graph.commit_count(), 2, "五次被拒的调用不得留下提交");
        assert_eq!(graph.branch_count(), 1);
        assert_eq!(
            graph.branch_head("main").expect("main").head,
            head,
            "被拒的合并不得推进分支头"
        );
    }

    /// M1-D11⑤：`append_merge` 在父深度 `u64::MAX` 时必须干净拒绝，不得溢出 ——
    /// 写路径的 `checked_add` 校验拦住了正常构造，只能经反序列化拿到这种深度
    ///（模拟磁盘上的损坏 `history.dag`）；旧写法 `depth + 1` 在 debug 下 panic、
    ///release 下回绕成 0（合并提交深度 0，图谱静默损坏）。
    #[test]
    fn append_merge_rejects_depth_overflow_instead_of_panicking() {
        let mut graph = CommitGraph::new();
        let base = graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "genesis"))
            .expect("genesis");
        let head = graph
            .append(CommitDraft::new(fixture_id(2), "main", "agent", "second"))
            .expect("append");
        // 经 JSON 篡改把 head 的深度改成 u64::MAX（反序列化不做校验）。
        let json = serde_json::to_string(&graph).expect("serialize");
        let mut value: serde_json::Value = serde_json::from_str(&json).expect("parse");
        value["depths"][head.to_string()] = serde_json::Value::from(u64::MAX);
        let mut tampered: CommitGraph =
            serde_json::from_value(value).expect("deserialize tampered graph");
        // 加载路径已被 `decode_history_dag → validate()` 挡住：篡改后的图谱在落盘
        // 恢复时就被拒；本判据守的是不走 decode 的 API 路径（内存里的图谱直接合并）。
        assert!(
            tampered.validate().is_err(),
            "篡改深度的图谱必须连 validate() 都过不了"
        );
        assert_eq!(
            tampered.append_merge(
                CommitDraft::new(fixture_id(3), "main", "agent", "merge"),
                &[base],
            ),
            Err(ModelError::OpStateMismatch { op: "append_merge" }),
            "父深度已达 u64::MAX 时合并必须干净拒绝，不得崩溃或回绕"
        );
        assert_eq!(tampered.commit_count(), 2, "被拒的合并不得留下提交");
    }

    #[test]
    fn ancestry_and_error_paths() {
        let mut graph = CommitGraph::new();
        let genesis = fixture_id(1);
        graph
            .genesis(CommitDraft::new(genesis, "main", "a", "m"))
            .expect("genesis");
        let head = graph
            .append(CommitDraft::new(fixture_id(2), "main", "a", "m"))
            .expect("append");
        assert_eq!(
            graph.ancestry(&head).expect("ancestry"),
            vec![head, genesis]
        );

        let ghost = fixture_id(77);
        assert_eq!(
            graph.commit(&ghost),
            Err(ModelError::CommitNotFound { id: ghost })
        );
        assert_eq!(
            graph.depth_of(&ghost),
            Err(ModelError::CommitNotFound { id: ghost })
        );
        assert_eq!(
            graph.branch_head("ghost"),
            Err(ModelError::BranchNotFound {
                name: "ghost".to_owned()
            })
        );
        assert_eq!(
            graph.ops_backwards(&ghost, 1),
            Err(ModelError::CommitNotFound { id: ghost })
        );
        assert!(graph.ancestry(&ghost).is_err());
    }

    #[test]
    fn commit_graph_serde_round_trip() {
        let mut graph = CommitGraph::new();
        graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "genesis")
                    .with_rng_seed(3)
                    .with_ops(vec![add_section_op(11)]),
            )
            .expect("genesis");
        graph
            .append(
                CommitDraft::new(fixture_id(2), "main", "agent", "second")
                    .with_ops(vec![add_section_op(12)]),
            )
            .expect("append");
        let json = serde_json::to_string(&graph).expect("serialize");
        let back: CommitGraph = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, graph);
        assert_eq!(back.ops_backwards(&fixture_id(2), 2).expect("ops").len(), 2);
        assert_eq!(back.branch_head("main").expect("main").head, fixture_id(2));
    }

    #[test]
    fn default_snapshot_hash_is_deterministic_and_content_sensitive() {
        let ops = vec![add_section_op(11), add_section_op(12)];
        let first = default_snapshot_hash(&ops);
        let second = default_snapshot_hash(&ops.clone());
        assert_eq!(first, second, "同一 ops 必须得到同一摘要");
        let mut different = ops.clone();
        different.push(add_section_op(13));
        assert_ne!(first, default_snapshot_hash(&different));
        assert_eq!(first.as_str().len(), 64);
    }

    #[test]
    fn empty_snapshot_keeps_the_legacy_root_hash() {
        // 根提交快照的旧 Debug 输入恰好是空串；升级到规范 JSON 后必须继续逐位
        // 保持这个值，否则所有既有 history.dag 的根快照引用都会无意义漂移。
        assert_eq!(
            default_snapshot_hash(&[]),
            ContentHash::of_bytes(b""),
            "空 ops 的根快照哈希必须保持旧值"
        );
    }

    #[test]
    fn canonical_json_sorts_object_keys_at_every_depth() {
        let left: serde_json::Value =
            serde_json::from_str(r#"{"z":1,"a":{"m":2,"b":3},"arr":[{"y":4,"x":5}]}"#)
                .expect("left json");
        let right: serde_json::Value =
            serde_json::from_str(r#"{"arr":[{"x":5,"y":4}],"a":{"b":3,"m":2},"z":1}"#)
                .expect("right json");
        assert_eq!(
            canonical_json(&left),
            r#"{"a":{"b":3,"m":2},"arr":[{"x":5,"y":4}],"z":1}"#,
            "对象键必须按键升序、递归规范化，数组顺序保持"
        );
        assert_eq!(
            canonical_json(&left),
            canonical_json(&right),
            "同一逻辑 JSON 的键重排不得改变规范文本"
        );
    }

    #[test]
    fn canonical_json_pins_enum_variant_names() {
        let add = serde_json::json!({"AddSection": {"id": "same-payload"}});
        let delete = serde_json::json!({"DeleteSection": {"id": "same-payload"}});
        assert_ne!(
            canonical_json(&add),
            canonical_json(&delete),
            "枚举变体名必须进入哈希输入，不能只看载荷"
        );
    }

    #[test]
    fn default_snapshot_hash_uses_the_v2_domain_not_legacy_debug_text() {
        let op = add_section_op(11);
        let legacy = ContentHash::of_bytes(format!("{op:?}").as_bytes());
        assert_ne!(
            default_snapshot_hash(&[op]),
            legacy,
            "新算法必须与旧的 Debug 哈希明确分离"
        );
    }

    /// 一个有形状的图谱：根提交 + 一次追加 + 一条匿名分支。
    ///
    /// 三个集合（`commits` / `branches` / `depths`）都非空，且同时含命名分支与匿名分支
    /// ⇒ 编码漏写任一处都会让字节比较变红。
    fn fixture_graph() -> CommitGraph {
        let mut graph = CommitGraph::new();
        graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "genesis")
                    .with_created_at(1_760_000_000_000)
                    .with_rng_seed(3)
                    .with_ops(vec![add_section_op(11)]),
            )
            .expect("genesis");
        graph
            .append(
                CommitDraft::new(fixture_id(2), "main", "agent", "second")
                    .with_created_at(1_760_000_000_001)
                    .with_rng_seed(4)
                    .with_ops(vec![add_section_op(12)]),
            )
            .expect("append");
        graph
            .fork_anonymous(
                &fixture_id(1),
                CommitDraft::new(fixture_id(3), "anon-placeholder", "agent", "fork")
                    .with_created_at(1_760_000_000_002)
                    .with_rng_seed(5)
                    .with_ops(vec![add_section_op(13)]),
            )
            .expect("fork");
        graph
    }

    #[test]
    fn history_dag_round_trips_and_is_byte_stable() {
        let graph = fixture_graph();
        let bytes = encode_history_dag(&graph);
        assert!(!bytes.is_empty());
        assert_eq!(
            decode_history_dag(&bytes).expect("decode"),
            Some(graph.clone()),
            "编码后必须逐字段读回同一图谱"
        );
        assert_eq!(bytes, encode_history_dag(&graph), "同一图谱必须恒同字节");
        assert_eq!(
            bytes,
            serde_json::to_vec(&graph).expect("serde_json"),
            "口径 = serde_json::to_vec(CommitGraph)，即 yeban-mcp 已在写的同一份字节"
        );
    }

    #[test]
    fn empty_or_zero_commit_history_dag_is_none() {
        assert_eq!(decode_history_dag(b"").expect("空条目"), None);
        let zero = CommitGraph::new();
        assert_eq!(zero.commit_count(), 0);
        assert_eq!(
            decode_history_dag(&encode_history_dag(&zero)).expect("零提交图谱"),
            None,
            "零提交图谱与空条目同义：都表示`还没有历史`"
        );
    }

    #[test]
    fn history_dag_rejects_broken_bytes_without_panicking() {
        let graph = fixture_graph();
        let bytes = encode_history_dag(&graph);
        let cases: [&[u8]; 6] = [
            b"not json",
            b"[]",
            b"null",
            b"{}",
            b"{\"commits\":{},\"branches\":{}}",
            &bytes[..bytes.len() / 2],
        ];
        for raw in cases {
            let error = decode_history_dag(raw).expect_err("必须拒绝，不得静默降级成空历史");
            assert!(
                matches!(error, HistoryDagError::InvalidJson { .. }),
                "字节 {raw:?} ⇒ {error}"
            );
        }
    }

    #[test]
    fn decode_does_not_impose_branch_naming_policy() {
        // 只有 `trunk`、没有 `main`：格式层接受；"非空图谱必须有 main" 是 MCP 工具面的策略。
        let mut graph = CommitGraph::new();
        graph
            .genesis(CommitDraft::new(fixture_id(1), "trunk", "agent", "genesis"))
            .expect("genesis");
        assert!(!graph.branches.contains_key("main"));
        assert_eq!(
            decode_history_dag(&encode_history_dag(&graph)).expect("decode"),
            Some(graph)
        );
    }

    #[test]
    fn non_finite_op_payload_still_encodes_and_decode_rejects_it() {
        // 人工构造的非有限载荷。正常写入路径不可达（`Op::apply` 先报 `NonFiniteValue`），
        // 但它钉住两件事：`encode_history_dag` 是全函数（`serde_json` 把非有限浮点写成
        // `null`，不是错误），而 `null` 回到 `f32` 字段会被解码拒绝。
        let mut graph = CommitGraph::new();
        graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "genesis").with_ops(vec![
                    stamped(Op::SetParam {
                        target: crate::project::AutomationTarget::TrackVolume {
                            track_id: fixture_id(1),
                        },
                        old_val: 0.0,
                        new_val: f32::NAN,
                    }),
                ]),
            )
            .expect("genesis");
        let bytes = encode_history_dag(&graph);
        assert!(
            String::from_utf8_lossy(&bytes).contains("null"),
            "非有限浮点必须被写成 null"
        );
        assert!(matches!(
            decode_history_dag(&bytes),
            Err(HistoryDagError::InvalidJson { .. })
        ));
    }

    /// 直接构造一个提交（不经过写入 API）—— 对抗性判据需要它。
    fn bare_commit(id: EntityId, parents: Vec<EntityId>) -> Commit {
        Commit {
            id,
            parents,
            branch_id: "main".to_owned(),
            author: "agent".to_owned(),
            message: "m".to_owned(),
            created_at: 0,
            rng_seed: 0,
            ops: Vec::new(),
            snapshot_ref: None,
        }
    }

    /// 一个只有 `main` 分支、指向 `head` 的最小图谱（三个集合都非空）。
    fn bare_graph(
        commits: Vec<Commit>,
        head: EntityId,
        depths: Vec<(EntityId, u64)>,
    ) -> CommitGraph {
        let mut graph = CommitGraph::new();
        for commit in commits {
            graph.commits.insert(commit.id, commit);
        }
        for (id, depth) in depths {
            graph.depths.insert(id, depth);
            let due = snapshot_due_at_depth(depth);
            if let Some(commit) = graph.commits.get_mut(&id) {
                if due && commit.snapshot_ref.is_none() {
                    commit.snapshot_ref = Some(default_snapshot_hash(&commit.ops));
                } else if !due {
                    commit.snapshot_ref = None;
                }
            }
        }
        graph.branches.insert(
            "main".to_owned(),
            BranchHead {
                name: "main".to_owned(),
                head,
                anonymous: false,
            },
        );
        graph
    }

    #[test]
    fn validate_accepts_every_graph_the_write_apis_produce() {
        let mut graph = fixture_graph();
        graph.validate().expect("genesis / append / fork_anonymous");

        // `create_branch` 不写提交，只在既有提交上挂一个命名分支头。
        graph
            .create_branch("proposal", &fixture_id(1))
            .expect("create_branch");
        graph.validate().expect("create_branch");

        // 多父合并：第一父是 `main` 的头，另一父取匿名分支的头。
        let anon_name = graph
            .branches
            .keys()
            .find(|name| name.starts_with(ANONYMOUS_BRANCH_PREFIX))
            .cloned()
            .expect("fork_anonymous 必须派生匿名分支");
        let anon_head = graph.branch_head(&anon_name).expect("anon").head;
        let merge = graph
            .append_merge(
                CommitDraft::new(fixture_id(9), "main", "agent", "merge")
                    .with_ops(vec![add_section_op(19)]),
                &[anon_head],
            )
            .expect("append_merge");
        assert!(graph.commit(&merge).expect("merge").is_merge());
        assert_eq!(graph.depth_of(&merge).expect("depth"), 3);
        graph.validate().expect("append_merge");

        // 深度跨过快照间隔（257）的长链同样必须自洽。
        let mut deep = CommitGraph::new();
        deep.genesis(CommitDraft::new(fixture_id(1), "main", "agent", "genesis"))
            .expect("genesis");
        for index in 2..=258_u128 {
            deep.append(CommitDraft::new(fixture_id(index), "main", "agent", "step"))
                .expect("append");
        }
        let head = deep.branch_head("main").expect("main").head;
        assert_eq!(deep.depth_of(&head).expect("depth"), 258);
        assert!(
            deep.commit(&fixture_id(257))
                .expect("depth 257")
                .has_snapshot(),
            "深度 257 的提交必须带快照点占位引用"
        );
        deep.validate().expect("258 条提交的链");
    }

    #[test]
    fn validate_rejects_a_cycle_and_names_the_depth_contradiction() {
        // 两个提交互为父提交：两个身份都存在，父边都存在，因此"引用完整性"查不出它。
        // 只有深度递推能抓住它 —— 也正是这条递推保证了解码后的遍历必然终止。
        let a = fixture_id(1);
        let b = fixture_id(2);
        let graph = bare_graph(
            vec![bare_commit(a, vec![b]), bare_commit(b, vec![a])],
            a,
            vec![(a, 2), (b, 2)],
        );
        let error = graph.validate().expect_err("环必须被拒绝");
        assert!(
            matches!(error, CommitGraphError::DepthInconsistent { .. }),
            "环应表现为深度矛盾，实测：{error}"
        );
        assert!(
            error.to_string().contains("declares depth"),
            "错误文本必须点名深度矛盾，实测：{error}"
        );
        // 同一个图谱经"编解码"（= 不可信输入的真实形状）同样被拒。
        assert!(
            matches!(
                decode_history_dag(&encode_history_dag(&graph)),
                Err(HistoryDagError::InconsistentGraph { .. })
            ),
            "解码边界必须拒绝它，否则 ancestry / ops_backwards 会挂死"
        );
    }

    #[test]
    fn a_poisoned_depth_cache_is_rejected_before_it_can_shift_the_snapshot_grid() {
        // 三提交链，深度缓存被改成"全是 1"。放行它会让下一次 append 得到深度 2，
        // 于是快照点（1, 257, 513, …）从此算错；这里必须在读取时拒绝。
        let a = fixture_id(1);
        let b = fixture_id(2);
        let c = fixture_id(3);
        let graph = bare_graph(
            vec![
                bare_commit(a, Vec::new()),
                bare_commit(b, vec![a]),
                bare_commit(c, vec![b]),
            ],
            c,
            vec![(a, 1), (b, 1), (c, 1)],
        );
        let error = graph.validate().expect_err("被改过的深度缓存必须被拒绝");
        match error {
            CommitGraphError::DepthInconsistent {
                commit,
                declared,
                derived,
            } => {
                assert_eq!(commit, b, "先被查出的应当是链上第二个提交");
                assert_eq!(declared, 1);
                assert_eq!(derived, 2);
            }
            other => panic!("期望 DepthInconsistent，实测 {other}"),
        }
        // 对照：同一形状但深度自洽（1/2/3）必须通过。
        let sound = bare_graph(
            vec![
                bare_commit(a, Vec::new()),
                bare_commit(b, vec![a]),
                bare_commit(c, vec![b]),
            ],
            c,
            vec![(a, 1), (b, 2), (c, 3)],
        );
        sound.validate().expect("自洽的深度缓存必须通过");
    }

    /// `CommitDraft::with_snapshot` 的载荷**只在快照点被原样采纳**，非快照点被丢弃。
    ///
    /// 为什么需要（第五轮注入实测）：本方法是全 crate **零调用点、零判据引用**的公开
    /// 构造器（`grep -w with_snapshot` 只命中定义行自身），因此把
    /// `self.snapshot_ref = Some(snapshot_ref)` 改成 `self.snapshot_ref = None` 时
    /// 全仓判据保持全绿 —— 而 `insert_commit` 里
    /// `draft.snapshot_ref.unwrap_or_else(|| default_snapshot_hash(&draft.ops))`
    /// 这条"调用方提供优先"的分支也就完全没有判据。
    #[test]
    fn the_caller_supplied_snapshot_ref_is_adopted_verbatim_only_at_snapshot_depths() {
        let provided = ContentHash::of_bytes(b"caller-supplied-snapshot");
        assert_ne!(
            provided,
            default_snapshot_hash(&[add_section_op(11)]),
            "探针必须与缺省摘要不同, 否则下面两条断言区分不了两条分支"
        );

        let mut graph = CommitGraph::new();
        // 深度 1（根提交）必然是快照点 ⇒ 采纳载荷里的引用。
        let root = graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "genesis")
                    .with_ops(vec![add_section_op(11)])
                    .with_snapshot(provided.clone()),
            )
            .expect("genesis");
        assert_eq!(
            graph.commit(&root).expect("commit").snapshot_ref,
            Some(provided.clone()),
            "快照点必须**原样**采纳调用方给的快照引用"
        );

        // 深度 2 不是快照点 ⇒ 载荷里的引用被丢弃。
        let child = graph
            .append(
                CommitDraft::new(fixture_id(2), "main", "agent", "step")
                    .with_ops(vec![add_section_op(12)])
                    .with_snapshot(provided),
            )
            .expect("append");
        assert_eq!(
            graph.commit(&child).expect("commit").snapshot_ref,
            None,
            "非快照深度不得携带快照引用"
        );
    }

    /// 缺省快照摘要必须**内容敏感**，而不只是**长度敏感**。
    ///
    /// 为什么需要（第五轮注入实测）：既有的
    /// `default_snapshot_hash_is_deterministic_and_content_sensitive` 比较的是
    /// **不同长度**的 ops（2 条 vs 3 条），于是把摘要里的 `{op:?}` 换成常量串时它
    /// 仍然全绿 —— 名称里的 content-sensitive 只被"长度"这一维探过。
    #[test]
    fn the_default_snapshot_hash_distinguishes_equal_length_different_content() {
        let left = vec![add_section_op(11), add_section_op(12)];
        let right = vec![add_section_op(11), add_section_op(13)];
        assert_eq!(left.len(), right.len(), "本判据的分母: 两侧长度必须相同");
        assert_ne!(
            default_snapshot_hash(&left),
            default_snapshot_hash(&right),
            "同长度的不同 ops 必须给出不同摘要"
        );
        // ops 的**顺序**也是内容的一部分。
        let reversed = vec![add_section_op(12), add_section_op(11)];
        assert_ne!(
            default_snapshot_hash(&left),
            default_snapshot_hash(&reversed)
        );
        // 同一输入重复计算必须稳定。
        assert_eq!(
            default_snapshot_hash(&left),
            default_snapshot_hash(&left.clone())
        );
    }

    /// 草稿里的随机种子必须**原样**进入提交，并且真的落进 `history.dag` 的字节里。
    ///
    /// 为什么需要（第六轮注入实测）：把 `CommitDraft::with_rng_seed` 的
    /// `self.rng_seed = rng_seed` 换成 `self.rng_seed = 0` 时全仓判据保持全绿 ——
    /// 既有 5 处调用只用 `with_rng_seed(3)` 之类的形式**构造**草稿，从没有断言过提交里的
    /// 种子。`Commit::rng_seed` 是**持久化字段**（`rng_seed: draft.rng_seed` ⇒ 进
    /// `history.dag`），不是运行态。
    #[test]
    fn the_draft_rng_seed_reaches_the_commit_and_the_history_dag() {
        const SEED: u64 = 0x0BAD_C0DE_0BAD_C0DE;
        let mut graph = CommitGraph::new();
        let root = graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "genesis")
                    .with_rng_seed(SEED)
                    .with_ops(vec![add_section_op(11)]),
            )
            .expect("genesis");
        assert_eq!(
            graph.commit(&root).expect("commit").rng_seed,
            SEED,
            "草稿里的种子必须原样进入提交"
        );
        let decoded = decode_history_dag(&encode_history_dag(&graph))
            .expect("解码")
            .expect("非空图谱");
        assert_eq!(
            decoded.commit(&root).expect("commit").rng_seed,
            SEED,
            "种子必须真的落进 history.dag 的字节里（持久化字段, 不是运行态）"
        );
    }

    /// `ops_backwards` 必须**恰好**尊重步数预算，含"预算小于历史长度"这一格。
    ///
    /// 为什么需要（第六轮注入实测）：把 `steps` 换成 `steps.saturating_add(1)` 时全仓判据
    /// 保持全绿 —— 既有 6 处调用都用"预算 ≥ 历史长度"的输入（`ops_backwards(&id, 2)`
    /// 那条恰好等于历史长度），于是"要 1 条时只给 1 条"这一格没有任何判据。
    #[test]
    fn ops_backwards_honours_a_step_budget_smaller_than_the_history() {
        let mut graph = CommitGraph::new();
        let mut head = graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "agent", "genesis")
                    .with_ops(vec![add_section_op(1)]),
            )
            .expect("genesis");
        for index in 2..=3_u128 {
            head = graph
                .append(
                    CommitDraft::new(fixture_id(index), "main", "agent", "step")
                        .with_ops(vec![add_section_op(index)]),
                )
                .expect("append");
        }
        for budget in 1..=3_usize {
            assert_eq!(
                graph.ops_backwards(&head, budget).expect("ops").len(),
                budget,
                "预算 {budget} 必须恰好取回 {budget} 条"
            );
        }
        assert_eq!(
            graph.ops_backwards(&head, 9).expect("ops").len(),
            3,
            "预算超出历史长度时必须封顶在历史长度"
        );
    }

    /// `Commit` 的**四个"只写不读"持久化字段**必须经草稿 → 提交 → `history.dag` 往返存活。
    ///
    /// 为什么需要（第八轮 · 按**类型**消歧的读点普查）：`Commit` 的 9 个字段里
    /// `branch_id` / `author` / `created_at` / `rng_seed` 在全仓**没有任何读点**
    /// —— 本仓所有 `.author` / `.created_at` / `.branch_id` / `.rng_seed` 的接收者都是
    /// `CommitDraft`、`YebanProjectV1`、`RenderOptions` 或别处同名字段（这正是按**名字**
    /// 索引的普查会漏掉它们的机制）。它们是写进 `history.dag` 的**审计字段**：
    /// 没有任何消费者读 ⇒ 读点判据抓不到，只能靠"往返逐字段相等"钉住。
    #[test]
    fn every_write_only_commit_field_survives_the_draft_to_dag_round_trip() {
        let mut graph = CommitGraph::new();
        let root = graph
            .genesis(
                CommitDraft::new(fixture_id(1), "main", "gradetwo", "genesis")
                    .with_created_at(1_760_000_000_777)
                    .with_rng_seed(0xDEAD_BEEF_DEAD_BEEF)
                    .with_ops(vec![add_section_op(11)]),
            )
            .expect("genesis");

        let commit = graph.commit(&root).expect("commit");
        assert_eq!(commit.branch_id, "main");
        assert_eq!(commit.author, "gradetwo");
        assert_eq!(commit.created_at, 1_760_000_000_777);
        assert_eq!(commit.rng_seed, 0xDEAD_BEEF_DEAD_BEEF);

        let decoded = decode_history_dag(&encode_history_dag(&graph))
            .expect("解码")
            .expect("非空图谱");
        let back = decoded.commit(&root).expect("commit");
        assert_eq!(back.branch_id, "main");
        assert_eq!(back.author, "gradetwo");
        assert_eq!(back.created_at, 1_760_000_000_777);
        assert_eq!(back.rng_seed, 0xDEAD_BEEF_DEAD_BEEF);

        // R58：同一个 `==` 上补一条 `assert_ne!`（`PartialEq` 被削弱时上面全变空判据）。
        assert_ne!(back.author, "other-agent");
        assert_ne!(back.branch_id, "other");
        assert_ne!(back.created_at, 0_u64);
        assert_ne!(back.rng_seed, 0_u64);
    }

    /// `CommitGraph` 的**图级** `==` 必须逐字段有牙（R58 形状③：单字段差异）。
    ///
    /// 为什么需要（第九轮 face 1）：`assert_eq!(back, graph)`（本文件的
    /// `history_dag_round_trips_and_is_byte_stable` 与 `tests/commit_merge.rs`）依赖的是
    /// **`CommitGraph` 的图级 `==`**（内部经 `BTreeMap<EntityId, Commit>` 落到 `Commit`
    /// 的 `==`）。此前只有**字段级**的 `assert_ne!`（`back.author` / `created_at` …）
    /// ⇒ 图级 `PartialEq` 被削弱成"恒等"时，那条往返判据会变成空判据而无一变红。
    /// 本判据给"只差**一个** `Commit` 字段"的两张图谱一条 `assert_ne!` ＋ 正侧 `assert_eq!`。
    #[test]
    fn commit_graph_equality_separates_a_single_commit_field() {
        let build = |created_at: u64, branch: &str, message: &str| {
            let mut graph = CommitGraph::new();
            graph
                .genesis(
                    CommitDraft::new(fixture_id(1), branch, "agent", message)
                        .with_created_at(created_at)
                        .with_rng_seed(7)
                        .with_ops(vec![add_section_op(11)]),
                )
                .expect("genesis");
            graph
        };
        let base = build(1_760_000_000_000, "main", "genesis");
        assert_eq!(base, base.clone(), "同一图谱必须与自己的副本相等（正侧）");
        assert_ne!(
            base,
            build(1_760_000_000_001, "main", "genesis"),
            "只差 `created_at` 的图谱必须判为不同"
        );
        assert_ne!(
            base,
            build(1_760_000_000_000, "other", "genesis"),
            "只差分支名必须判为不同"
        );
        assert_ne!(
            base,
            build(1_760_000_000_000, "main", "other"),
            "只差提交消息必须判为不同"
        );
    }

    #[test]
    fn fork_anonymous_rejects_existing_branch_collision() {
        let mut graph = CommitGraph::new();
        let genesis_id = fixture_id(1);
        graph
            .genesis(CommitDraft::new(genesis_id, "main", "agent", "genesis"))
            .expect("genesis");
        let fork_id = fixture_id(2);
        let branch_name = format!("{ANONYMOUS_BRANCH_PREFIX}{}", fork_id.to_canonical_string());
        graph
            .create_branch(&branch_name, &genesis_id)
            .expect("预占同名分支");
        let err = graph
            .fork_anonymous(
                &genesis_id,
                CommitDraft::new(fork_id, "ignored", "agent", "fork"),
            )
            .expect_err("已存在同名分支时不得覆盖");
        assert_eq!(err, ModelError::DuplicateEntityId { id: fork_id });
    }

    /// 在 `main` 上追加 `count` 次提交，每次带 1 条新增段落 op；返回分支头。
    fn append_sections(graph: &mut CommitGraph, first: u128, count: usize) -> EntityId {
        for index in 0..count {
            let n = first + index as u128;
            graph
                .append(
                    CommitDraft::new(fixture_id(100_000 + n), "main", "agent", "one op")
                        .with_ops(vec![add_section_op(200_000 + n)]),
                )
                .expect("append");
        }
        graph.branch_head("main").expect("main").head
    }

    /// 默认上限 1024：超过上限的追加只保留最近的提交，最老提交被裁剪，图谱仍自洽。
    #[test]
    fn default_history_cap_prunes_oldest_commits() {
        let mut graph = CommitGraph::new();
        assert_eq!(graph.max_commits(), DEFAULT_MAX_COMMITS);
        graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "root"))
            .expect("genesis");
        append_sections(&mut graph, 1, DEFAULT_MAX_COMMITS + 6);
        assert_eq!(graph.commit_count(), DEFAULT_MAX_COMMITS);
        assert_eq!(graph.pruned_total(), 7);
        graph.validate().expect("裁剪后的图谱必须自洽");
        let head = graph.branch_head("main").expect("main").head;
        let chain = graph.ancestry(&head).expect("ancestry");
        assert_eq!(chain.len(), DEFAULT_MAX_COMMITS);
        // 最老保留提交成了新根：无父提交、深度 1。
        let root = *chain.last().expect("root");
        assert_eq!(
            graph.commit(&root).expect("root").parents,
            Vec::<EntityId>::new()
        );
        assert_eq!(graph.depth_of(&root).expect("depth"), 1);
    }

    /// `set_max_commits` 立即裁剪；0 = 不设上限。
    #[test]
    fn set_max_commits_prunes_immediately_and_zero_is_unbounded() {
        let mut graph = CommitGraph::new();
        graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "root"))
            .expect("genesis");
        append_sections(&mut graph, 1, 9);
        assert_eq!(graph.commit_count(), 10);
        assert_eq!(graph.set_max_commits(3), 7);
        assert_eq!(graph.commit_count(), 3);
        graph.validate().expect("裁剪后的图谱必须自洽");
        assert_eq!(graph.set_max_commits(0), 0);
        append_sections(&mut graph, 100, 5);
        assert_eq!(graph.commit_count(), 8);
    }

    /// 裁剪绝不破坏其它分支的祖先链：被其它分支头钉住的提交受保护，上限只是尽力目标。
    #[test]
    fn pruning_never_breaks_other_branch_ancestry() {
        let mut graph = CommitGraph::new();
        graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "root"))
            .expect("genesis");
        let head10 = append_sections(&mut graph, 1, 10);
        // 祖先链最新在前：第 3 次提交在下标 7。
        let third = graph.ancestry(&head10).expect("ancestry")[7];
        let (fork_name, _) = graph
            .fork_anonymous(
                &third,
                CommitDraft::new(fixture_id(900_001), "ignored", "agent", "fork")
                    .with_ops(vec![add_section_op(901_001)]),
            )
            .expect("fork");
        // 12 提交、上限 4 ⇒ 超 8 条；但派生点及其祖先受保护、两分支头不受保护，
        // 只能裁 #4..#9 共 6 条。
        assert_eq!(graph.set_max_commits(4), 6);
        assert_eq!(graph.commit_count(), 6);
        graph.validate().expect("裁剪后的图谱必须自洽");
        let fork_head = graph.branch_head(&fork_name).expect("fork branch").head;
        let fork_chain = graph.ancestry(&fork_head).expect("fork ancestry");
        assert!(fork_chain.contains(&third), "派生点必须保留");
        assert_eq!(
            graph.branch_head("main").expect("main").head,
            head10,
            "活跃分支头不得移动"
        );
    }

    /// 诊断读数：节点数、分支数、op 数与内存估计。
    #[test]
    fn history_stats_reports_counts_and_estimate() {
        let mut graph = CommitGraph::new();
        graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "root"))
            .expect("genesis");
        append_sections(&mut graph, 1, 5);
        let stats = graph.history_stats();
        assert_eq!(stats.commits, 6);
        assert_eq!(stats.branches, 1);
        assert_eq!(stats.ops, 5);
        assert!(stats.estimated_bytes > 0);
        assert_eq!(stats.max_commits, DEFAULT_MAX_COMMITS);
        assert_eq!(stats.pruned_total, 0);
    }

    /// 裁剪后撤销仍能回到保留根：对保留下来的 op 逐条逆操作，文档回到初始态。
    #[test]
    fn undo_reaches_retained_root_after_pruning() {
        let mut graph = CommitGraph::new();
        graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "root"))
            .expect("genesis");
        let head = append_sections(&mut graph, 1, 8);
        assert_eq!(graph.set_max_commits(5), 4);
        assert_eq!(
            graph.branch_head("main").expect("main").head,
            head,
            "活跃分支头不得移动"
        );
        let mut doc = YebanProjectV1::default();
        let initial = doc.clone();
        forward(&mut doc, &graph, &head, 5);
        assert_eq!(doc.sections.len(), 5);
        let undone = graph.undo(&mut doc, &head, 5).expect("undo");
        assert_eq!(undone, 5);
        assert_eq!(doc, initial, "撤销保留的全部 op 必须回到初始文档");
        assert_eq!(graph.ancestry(&head).expect("ancestry").len(), 5);
    }

    /// 上限与裁剪计数随 `history.dag` 往返；缺字段的旧文件读作默认上限。
    #[test]
    fn history_cap_survives_dag_round_trip_and_old_files_default() {
        let mut graph = CommitGraph::new();
        graph
            .genesis(CommitDraft::new(fixture_id(1), "main", "agent", "root"))
            .expect("genesis");
        append_sections(&mut graph, 1, 3);
        graph.set_max_commits(2);
        let bytes = encode_history_dag(&graph);
        let decoded = decode_history_dag(&bytes).expect("decode").expect("some");
        assert_eq!(decoded.max_commits(), 2);
        assert_eq!(decoded.commit_count(), 2);
        // 旧文件：删掉 `max_commits` / `pruned_total` 两个键，读作默认上限 1024 与 0。
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
        let obj = value.as_object_mut().expect("object");
        obj.remove("max_commits");
        obj.remove("pruned_total");
        let legacy = decode_history_dag(&serde_json::to_vec(&value).expect("json"))
            .expect("decode legacy")
            .expect("some");
        assert_eq!(legacy.max_commits(), DEFAULT_MAX_COMMITS);
        assert_eq!(legacy.pruned_total(), 0);
    }
}
