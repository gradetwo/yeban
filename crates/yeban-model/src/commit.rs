//! 提交图谱 (Commit DAG) 与非线性历史分叉 [ARCH-OPS-002, ROAD-M1-003]。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::ModelError;
use crate::ids::{ContentHash, EntityId};
use crate::ops::StampedOp;
use crate::project::YebanProjectV1;

#[cfg(test)]
thread_local! {
    static COMMIT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 全量快照点的提交深度间隔（深度 `1, 257, 513, …` 处写入全量快照载荷或摘要引用）。
pub const SNAPSHOT_INTERVAL: u64 = 256;

/// 撤销历史的**默认上限** [ARCH-OPS-002]：图谱最多保留的提交数。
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
    pub estimated_bytes: usize,
    /// 当前上限（`0` = 不设上限）。
    pub max_commits: usize,
    /// 本图谱累计被裁剪的提交数。
    pub pruned_total: usize,
}

/// 匿名分支名的前缀（`anon-<提交 ULID>`）。
pub const ANONYMOUS_BRANCH_PREFIX: &str = "anon-";

/// 判定某个**深度**（根提交深度为 1）是否到达快照点 [ROAD-M1-003]。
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
    /// 提交消息（旧读端兼容与未命中兜底原文；展示优先用稳定键）。
    pub message: String,
    /// 历史标签稳定键（中文 msgid；旧 history.dag 无此键时为 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_key: Option<String>,
    /// 历史标签占位参数（按 `{}` 顺序）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub label_params: Vec<String>,
    /// 创建时间 (Unix 毫秒)。
    pub created_at: u64,
    /// 本次提交使用的确定性随机种子 [MODEL-AST-005]。
    pub rng_seed: u64,
    /// 本次提交捕获的操作日志（磁盘上用紧凑列式共享编码，内存仍为完整 op）。
    #[serde(with = "crate::ops::compact_ops")]
    pub ops: Vec<StampedOp>,
    /// 快照点**占位引用**；`None` 表示非快照点。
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

    /// 展示用历史标签：优先存的稳定键+参数；旧提交无键时由 message
    /// 经注册表映射；未命中返回 None（调用方原样显示 message）。
    #[must_use]
    pub fn history_label(&self) -> Option<crate::history_label::HistoryLabel> {
        if let Some(key) = &self.label_key {
            return Some(crate::history_label::HistoryLabel {
                key: key.clone(),
                params: self.label_params.clone(),
            });
        }
        crate::history_label::history_label_for_message(&self.message)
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
    /// 历史标签稳定键（None 时写入单点按 message 注册表派生）。
    pub label_key: Option<String>,
    /// 历史标签占位参数。
    pub label_params: Vec<String>,
    /// 创建时间 (Unix 毫秒)。
    pub created_at: u64,
    /// 确定性随机种子。
    pub rng_seed: u64,
    /// 本次提交捕获的操作日志。
    pub ops: Vec<StampedOp>,
    /// 调用方提供的**不透明**快照点引用（仅在快照点被采用）。
    pub snapshot_ref: Option<ContentHash>,
    /// 可选的全量工程快照载荷（仅在快照点写入 [`CommitGraph::snapshots`]，供 `restore_commit` 加速恢复）。
    pub snapshot_project: Option<YebanProjectV1>,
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
            label_key: None,
            label_params: Vec::new(),
            created_at: 0,
            rng_seed: 0,
            ops: Vec::new(),
            snapshot_ref: None,
            snapshot_project: None,
        }
    }

    /// 显式设置历史标签稳定键+参数（不设则写入时按 message 派生）。
    #[must_use]
    pub fn with_label(mut self, key: impl Into<String>, params: Vec<String>) -> Self {
        self.label_key = Some(key.into());
        self.label_params = params;
        self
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

    /// 设置快照点引用（仅在快照点会被采用）。
    #[must_use]
    pub fn with_snapshot(mut self, snapshot_ref: ContentHash) -> Self {
        self.snapshot_ref = Some(snapshot_ref);
        self
    }

    /// 附带全量工程快照载荷（在快照点存入 [`CommitGraph::snapshots`]，并用确定性内容哈希作为 `snapshot_ref`）。
    #[must_use]
    pub fn with_project_snapshot(mut self, project: YebanProjectV1) -> Self {
        self.snapshot_ref = Some(snapshot_project_hash(&project));
        self.snapshot_project = Some(project);
        self
    }
}

/// 连续撤销的游标：记录"已经从当前头往回撤销了多少步"。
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
    pub fn reset_to(&mut self, skip: usize) {
        self.skip = skip;
        self.position = None;
    }

    /// 丢弃位置缓存，保留已撤销步数。
    pub fn forget_position(&mut self) {
        self.position = None;
    }
}

/// [`CommitGraph`] 的**结构自洽**错误 [ARCH-OPS-002, ARCH-SEC-003]。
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
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CommitGraph {
    /// 提交集合，键为提交身份。
    pub commits: BTreeMap<EntityId, Commit>,
    /// 分支集合，键为分支名。
    pub branches: BTreeMap<String, BranchHead>,
    /// 保存瞬间的**活跃分支**名（T-FIX-1484）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_branch: Option<String>,
    /// 保存瞬间的撤销步数游标（`None` = 旧版未记录，重开走启发式/重放推导；`Some(k)` = 精确恢复）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_undone: Option<usize>,
    /// 深度缓存（根为 1），键为提交身份。
    pub depths: BTreeMap<EntityId, u64>,
    /// 撤销历史的**软上限**：提交数超过它时，最老的未受保护提交在
    /// 下一次写入时被裁剪；受保护提交（分支头与共享祖先）本身超过
    /// 上限时总数如实超过，不凑数裁剪（见 [`CommitGraph::prune_to_limit`]）。
    #[serde(default = "default_max_commits")]
    pub max_commits: usize,
    /// 本图谱累计被裁剪的提交数（诊断用）。
    #[serde(default)]
    pub pruned_total: usize,
    /// 快照点全量工程载荷表（按 `ContentHash` 去重；旧版 `history.dag` 缺此键时默认空表）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub snapshots: BTreeMap<ContentHash, YebanProjectV1>,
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
            saved_undone: None,
            depths: BTreeMap::new(),
            max_commits: DEFAULT_MAX_COMMITS,
            pruned_total: 0,
            snapshots: BTreeMap::new(),
        }
    }

    /// 检查三个集合互相自洽（**不可信输入的边界**，见 [`CommitGraphError`]）
    pub fn validate(&self) -> Result<(), CommitGraphError> {
        for (key, commit) in &self.commits {
            if *key != commit.id {
                return Err(CommitGraphError::CommitKeyMismatch {
                    key: *key,
                    embedded: commit.id,
                });
            }
            let &declared = some_or_return!(
                self.depths.get(key),
                Err(CommitGraphError::DepthMissing { commit: *key })
            );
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
        for key in self.depths.keys() {
            if !self.commits.contains_key(key) {
                return Err(CommitGraphError::DepthOrphan { commit: *key });
            }
        }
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
        if let Some(name) = &self.active_branch
            && !self.branches.contains_key(name)
        {
            return Err(CommitGraphError::ActiveBranchNotFound { name: name.clone() });
        }
        Ok(())
    }

    /// 创建根提交并建立命名分支 [ARCH-OPS-002]。
    pub fn genesis(&mut self, draft: CommitDraft) -> Result<EntityId, ModelError> {
        if self.commits.contains_key(&draft.id) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        if self.branches.contains_key(&draft.branch_id) {
            return Err(ModelError::OpStateMismatch { op: "genesis" });
        }
        let branch_name = draft.branch_id.clone();
        let id = self.insert_commit(draft, Vec::new(), 1, |graph, id| {
            graph.branches.insert(
                branch_name.clone(),
                BranchHead {
                    name: branch_name.clone(),
                    head: id,
                    anonymous: false,
                },
            );
            graph.active_branch = Some(branch_name);
        });
        Ok(id)
    }

    /// 在当前分支头上追加一次提交 [ARCH-OPS-002]。
    pub fn append(&mut self, draft: CommitDraft) -> Result<EntityId, ModelError> {
        if self.commits.contains_key(&draft.id) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        let head = self.branch_head(&draft.branch_id)?.head;
        let depth = self.depth_of(&head)? + 1;
        let branch_name = draft.branch_id.clone();
        let id = self.insert_commit(draft, vec![head], depth, |graph, id| {
            if let Some(branch) = graph.branches.get_mut(&branch_name) {
                branch.head = id;
            }
            graph.active_branch = Some(branch_name);
            graph.saved_undone = None;
        });
        Ok(id)
    }

    /// 在**指定提交**上创建一条**命名**分支（不写入任何提交）[ARCH-OPS-002]。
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

    /// 切换当前活动分支到已存在的命名分支，返回该分支当前的头提交 ID。
    pub fn switch_branch(&mut self, name: &str) -> Result<EntityId, ModelError> {
        let head = self.branch_head(name)?.head;
        self.active_branch = Some(name.to_owned());
        Ok(head)
    }

    /// 按字典序列出提交图里全部已登记的分支名称。
    #[must_use]
    pub fn branch_names(&self) -> Vec<&str> {
        self.branches.keys().map(String::as_str).collect()
    }

    /// 在当前分支头上追加一次**多父合并提交** [ARCH-OPS-002]。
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
        let depth = depth
            .checked_add(1)
            .ok_or(ModelError::OpStateMismatch { op: "append_merge" })?;
        let branch_name = draft.branch_id.clone();
        let id = self.insert_commit(draft, parents, depth, |graph, id| {
            if let Some(branch) = graph.branches.get_mut(&branch_name) {
                branch.head = id;
            }
            graph.active_branch = Some(branch_name);
            graph.saved_undone = None;
        });
        Ok(id)
    }

    /// 从 `from` 派生**匿名分支**并追加一次提交 [ARCH-OPS-002]。
    /// `extra_parents` 非空时写成多父合并提交（第一父恒为 `from`）：
    /// 撤销后合并提案走这条路，合并父不得静默丢弃（T-FIX-2019976）。
    pub fn fork_anonymous(
        &mut self,
        from: &EntityId,
        draft: CommitDraft,
        extra_parents: &[EntityId],
    ) -> Result<(String, EntityId), ModelError> {
        if self.commits.contains_key(&draft.id) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        let mut parents = Vec::with_capacity(extra_parents.len() + 1);
        parents.push(*from);
        parents.extend_from_slice(extra_parents);
        let mut depth = 0_u64;
        for (index, parent) in parents.iter().enumerate() {
            if parents[..index].contains(parent) {
                return Err(ModelError::OpStateMismatch {
                    op: "fork_anonymous",
                });
            }
            depth = depth.max(self.depth_of(parent)?);
        }
        let depth = depth.checked_add(1).ok_or(ModelError::OpStateMismatch {
            op: "fork_anonymous",
        })?;
        let branch_name = format!(
            "{ANONYMOUS_BRANCH_PREFIX}{}",
            draft.id.to_canonical_string()
        );
        if self.branches.contains_key(&branch_name) {
            return Err(ModelError::DuplicateEntityId { id: draft.id });
        }
        let mut draft = draft;
        draft.branch_id.clone_from(&branch_name);
        let registered = branch_name.clone();
        let id = self.insert_commit(draft, parents, depth, |graph, id| {
            graph.branches.insert(
                registered.clone(),
                BranchHead {
                    name: registered.clone(),
                    head: id,
                    anonymous: true,
                },
            );
            graph.active_branch = Some(registered);
            graph.saved_undone = None;
        });
        Ok((branch_name, id))
    }

    /// 四个写提交的 API 共用的下半段：按快照点写入**占位引用**构造 [`Commit`]，写入
    /// 图谱后先由 `register` 把新提交登记为分支头，**然后**才
    /// [`CommitGraph::prune_to_limit`]。顺序不可换（T-FIX-2020093）：
    /// 登记前新提交不被任何分支头钉住，是唯一可裁候选时会被裁掉，
    /// 调用方随即把分支头指向已删除的提交，产生悬空头。
    fn insert_commit(
        &mut self,
        draft: CommitDraft,
        parents: Vec<EntityId>,
        depth: u64,
        register: impl FnOnce(&mut Self, EntityId),
    ) -> EntityId {
        let snapshot_ref = if snapshot_due_at_depth(depth) {
            if let Some(project) = draft.snapshot_project {
                let hash = draft
                    .snapshot_ref
                    .unwrap_or_else(|| snapshot_project_hash(&project));
                self.snapshots.insert(hash.clone(), project);
                Some(hash)
            } else {
                Some(
                    draft
                        .snapshot_ref
                        .unwrap_or_else(|| default_snapshot_hash(&draft.ops)),
                )
            }
        } else {
            None
        };
        let id = draft.id;
        let (label_key, label_params) = match draft.label_key {
            Some(key) => (Some(key), draft.label_params),
            None => match crate::history_label::history_label_for_message(&draft.message) {
                Some(label) => (Some(label.key), label.params),
                None => (None, Vec::new()),
            },
        };
        self.commits.insert(
            id,
            Commit {
                id,
                parents,
                branch_id: draft.branch_id,
                author: draft.author,
                message: draft.message,
                label_key,
                label_params,
                created_at: draft.created_at,
                rng_seed: draft.rng_seed,
                ops: draft.ops,
                snapshot_ref,
            },
        );
        self.depths.insert(id, depth);
        register(self, id);
        self.prune_to_limit();
        id
    }

    /// 只读读取提交。
    pub fn commit(&self, id: &EntityId) -> Result<&Commit, ModelError> {
        #[cfg(test)]
        COMMIT_LOOKUPS.with(|cell| cell.set(cell.get() + 1));
        self.commits
            .get(id)
            .ok_or(ModelError::CommitNotFound { id: *id })
    }

    /// 只读读取分支头。
    pub fn branch_head(&self, name: &str) -> Result<&BranchHead, ModelError> {
        self.branches
            .get(name)
            .ok_or_else(|| ModelError::BranchNotFound {
                name: name.to_owned(),
            })
    }

    /// 读取提交深度（根为 1）。
    pub fn depth_of(&self, id: &EntityId) -> Result<u64, ModelError> {
        self.depths
            .get(id)
            .copied()
            .ok_or(ModelError::CommitNotFound { id: *id })
    }

    /// 沿第一父提交回溯到根，返回 `[id, parent, …, root]`。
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

    /// 读取指定提交挂载的全量工程快照（仅当该提交为快照点且图谱存有对应载荷时返回 `Some`）。
    #[must_use]
    pub fn snapshot_for(&self, commit_id: &EntityId) -> Option<&YebanProjectV1> {
        let hash = self.commits.get(commit_id)?.snapshot_ref.as_ref()?;
        self.snapshots.get(hash)
    }

    /// 为已存在的快照点提交补挂或更新全量工程快照载荷，并返回其内容哈希。
    pub fn attach_snapshot(
        &mut self,
        commit_id: &EntityId,
        project: YebanProjectV1,
    ) -> Result<ContentHash, ModelError> {
        let depth = self.depth_of(commit_id)?;
        if !snapshot_due_at_depth(depth) {
            return Err(ModelError::OpStateMismatch {
                op: "attach_snapshot",
            });
        }
        let hash = snapshot_project_hash(&project);
        let commit = self
            .commits
            .get_mut(commit_id)
            .ok_or(ModelError::CommitNotFound { id: *commit_id })?;
        commit.snapshot_ref = Some(hash.clone());
        self.snapshots.insert(hash.clone(), project);
        Ok(hash)
    }

    /// 从最近的全量快照祖先加速重建 `target` 提交的工程状态，返回 `(工程, 正向重放 op 数)`；
    /// 若沿第一父链没有任何祖先存有全量快照载荷则返回 `Ok(None)`（调用方可退回常规逆向撤销）。
    pub fn restore_commit(
        &self,
        target: &EntityId,
    ) -> Result<Option<(YebanProjectV1, usize)>, ModelError> {
        let mut trailing: Vec<EntityId> = Vec::new();
        let mut cursor = Some(*target);
        let mut base_snapshot: Option<&YebanProjectV1> = None;
        while let Some(current) = cursor {
            let commit = self.commit(&current)?;
            if let Some(ref hash) = commit.snapshot_ref
                && let Some(project) = self.snapshots.get(hash)
            {
                base_snapshot = Some(project);
                break;
            }
            trailing.push(current);
            cursor = commit.first_parent();
        }
        let Some(snapshot) = base_snapshot else {
            return Ok(None);
        };
        let mut doc = snapshot.clone();
        let mut replayed_ops = 0_usize;
        for commit_id in trailing.into_iter().rev() {
            let commit = self.commit(&commit_id)?;
            for stamped in &commit.ops {
                stamped.apply(&mut doc)?;
                replayed_ops += 1;
            }
        }
        Ok(Some((doc, replayed_ops)))
    }

    /// **跨 Commit 边界**逆序收集最近 `steps` 条 op（最新的在前）。
    pub fn ops_backwards(
        &self,
        from: &EntityId,
        steps: usize,
    ) -> Result<Vec<StampedOp>, ModelError> {
        self.ops_backwards_from(from, 0, steps)
    }

    /// 同 [`CommitGraph::ops_backwards`]，但先跳过已经处理过的 `skip` 条 op。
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
        let mut skipped = if start.is_some() { skip } else { 0 };
        let mut current = Some(start.map_or(*from, |position| position.commit));
        let mut start_index = start.map(|position| position.op_index);
        while let Some(id) = current {
            let commit = self.commit(&id)?;
            let from_index = match start_index.take() {
                Some(index) => {
                    if index >= commit.ops.len() {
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
    fn cached_undo_position(&self, head: &EntityId, cursor: &UndoCursor) -> Option<UndoPosition> {
        let position = cursor.position?;
        if position.skip != cursor.skip || position.head != *head {
            return None;
        }
        let commit = self.commits.get(&position.commit)?;
        (position.op_index < commit.ops.len()).then_some(position)
    }

    /// 跨 Commit 边界连续撤销：对 `doc` 逆序应用最近 `steps` 条 op 的逆操作。
    pub fn undo(
        &self,
        doc: &mut YebanProjectV1,
        head: &EntityId,
        steps: usize,
    ) -> Result<usize, ModelError> {
        self.undo_with(doc, head, &mut UndoCursor::new(), steps)
    }

    /// 用显式游标连续撤销（一次 `Cmd+Z` 调一次，游标由调用方保存）。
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
        estimated_bytes += self.snapshots.len()
            * (std::mem::size_of::<ContentHash>() + std::mem::size_of::<YebanProjectV1>());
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
    /// 上限是**软上限**（T-FIX-2020093）：分支头本身与被多个分支头
    /// Remove a resolved branch head (e.g. merged/rejected proposal branch).
    /// Refuses to remove the active branch. Returns `true` if removed.
    pub fn remove_branch(&mut self, name: &str) -> bool {
        if self.active_branch.as_deref() == Some(name) {
            return false;
        }
        let removed = self.branches.remove(name).is_some();
        if removed {
            // Re-run pruning now that this head no longer pins ancestors (otherwise the
            // next proposal cycle would immediately create another branch before pruning).
            self.prune_to_limit();
        }
        removed
    }

    /// 共同钉住的共享祖先永不裁剪；可裁候选不足以凑齐超额时，
    /// 提交总数如实超过上限，不为凑数裁掉受保护提交或新登记的头。
    pub fn prune_to_limit(&mut self) -> usize {
        let max = self.max_commits;
        if max == 0 || self.commits.len() <= max {
            return 0;
        }
        // Snapshot-aligned hysteresis: when `max >= SNAPSHOT_INTERVAL` (e.g. 1024),
        // wait until `max + SNAPSHOT_INTERVAL` (1280) and prune 256 commits at once so
        // linear depths shift by an exact multiple of 256, keeping `(depth - 1) % 256`
        // invariant and avoiding 4x full canonical-JSON SHA-256 re-hashing on every commit.
        let interval = SNAPSHOT_INTERVAL as usize;
        if max >= interval && self.commits.len() < max.saturating_add(interval) {
            return 0;
        }
        let excess = self.commits.len() - max;
        let to_prune: Vec<EntityId> = if self.branches.len() <= 1 {
            // Single-branch fast path: skip O(B * N) multi-head DFS and pin-count map.
            let active_head = self.branches.values().next().map(|b| b.head);
            let mut candidates: Vec<(u64, EntityId)> = self
                .commits
                .keys()
                .filter(|id| Some(**id) != active_head)
                .filter_map(|id| self.depths.get(id).map(|depth| (*depth, *id)))
                .collect();
            candidates.sort_unstable();
            candidates
                .into_iter()
                .take(excess)
                .map(|(_, id)| id)
                .collect()
        } else {
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum PinState {
                Unvisited,
                One(usize),
                Multiple,
            }

            let commit_ids: Vec<EntityId> = self.commits.keys().copied().collect();
            let n = commit_ids.len();
            let heads: Vec<EntityId> = self.branches.values().map(|branch| branch.head).collect();
            let head_set: BTreeSet<EntityId> = heads.iter().copied().collect();
            let mut pin_state = vec![PinState::Unvisited; n];
            let mut stack: Vec<usize> = Vec::new();
            for (head_idx, head) in heads.iter().enumerate() {
                let Ok(start) = commit_ids.binary_search(head) else {
                    continue;
                };
                stack.push(start);
                while let Some(idx) = stack.pop() {
                    match pin_state[idx] {
                        PinState::Unvisited => pin_state[idx] = PinState::One(head_idx),
                        PinState::One(prev) if prev == head_idx => continue,
                        PinState::One(_) => pin_state[idx] = PinState::Multiple,
                        PinState::Multiple => continue,
                    }
                    if let Some(commit) = self.commits.get(&commit_ids[idx]) {
                        for parent in &commit.parents {
                            if let Ok(p_idx) = commit_ids.binary_search(parent) {
                                stack.push(p_idx);
                            }
                        }
                    }
                }
            }
            let mut candidates: Vec<(u64, EntityId)> = commit_ids
                .iter()
                .enumerate()
                .filter(|(idx, id)| !head_set.contains(id) && pin_state[*idx] != PinState::Multiple)
                .filter_map(|(_, id)| self.depths.get(id).map(|depth| (*depth, *id)))
                .collect();
            candidates.sort_unstable();
            candidates
                .into_iter()
                .take(excess)
                .map(|(_, id)| id)
                .collect()
        };
        if to_prune.is_empty() {
            return 0;
        }
        let pruned: BTreeSet<EntityId> = to_prune.iter().copied().collect();
        for id in &to_prune {
            self.commits.remove(id);
            self.depths.remove(id);
        }
        let mut order: Vec<(EntityId, u64)> = self
            .depths
            .iter()
            .map(|(id, depth)| (*id, *depth))
            .collect();
        order.sort_by_key(|(_, depth)| *depth);
        for (id, _) in order {
            let commit = some_or_continue!(self.commits.get_mut(&id));
            // 主线第一父被裁剪时，绝不把合并提交的侧父（提案/手势分支头）
            // 提升成 first_parent：侧父带同一笔 op 但未施加到主线，提升后
            // 撤销会先撞到已撤销的重复 op 报 Model conflict。第一父没了
            // 就把该提交视作保留历史的根（额外父一并断开）。
            if commit
                .parents
                .first()
                .is_some_and(|parent| pruned.contains(parent))
            {
                commit.parents.clear();
            } else {
                commit.parents.retain(|parent| !pruned.contains(parent));
            }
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
        if !self.snapshots.is_empty() {
            let live_refs: BTreeSet<ContentHash> = self
                .commits
                .values()
                .filter_map(|commit| commit.snapshot_ref.clone())
                .collect();
            self.snapshots.retain(|hash, _| live_refs.contains(hash));
        }
        let removed = to_prune.len();
        self.pruned_total += removed;
        removed
    }
}

/// `history.dag`（规范 §5.3 的提交树条目）的**编解码**错误 [ARCH-OPS-002, ARCH-SEC-003]。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HistoryDagError {
    /// 字节不是合法的 `CommitGraph` JSON（serde 层：语法错、缺必需键、类型不符）。
    #[error("`history.dag` is not a valid CommitGraph JSON: {detail}")]
    InvalidJson {
        /// `serde_json` 的错误文本（含行列位置）。
        detail: String,
    },
    /// JSON 合法、但图谱**自己不自洽**（见 [`CommitGraphError`]）[ARCH-OPS-002]。
    #[error("`history.dag` is not a self-consistent CommitGraph: {detail}")]
    InconsistentGraph {
        /// [`CommitGraph::validate`] 的错误文本。
        detail: String,
    },
}

/// `history.dag` 的**唯一**编码口径 [ARCH-OPS-002, ARCH-SEC-003]。
#[must_use]
pub fn encode_history_dag(graph: &CommitGraph) -> Vec<u8> {
    serde_json::to_vec(graph).expect("CommitGraph 的 JSON 编码不会失败（见函数文档的不变量）")
}

/// 携带保存瞬间撤销游标 `saved_undone` 编码 `history.dag`（重开时 O(1) 精确恢复，免去值回环歧义）。
#[must_use]
pub fn encode_history_dag_with_undone(graph: &CommitGraph, undone: Option<usize>) -> Vec<u8> {
    if graph.saved_undone == undone {
        return encode_history_dag(graph);
    }
    let mut stamped = graph.clone();
    stamped.saved_undone = undone;
    encode_history_dag(&stamped)
}

/// 解析 `history.dag` 的字节 [ARCH-OPS-002, ARCH-SEC-003]。
pub fn decode_history_dag(raw: &[u8]) -> Result<Option<CommitGraph>, HistoryDagError> {
    if raw.is_empty() {
        return Ok(None);
    }
    let graph: CommitGraph =
        serde_json::from_slice(raw).map_err(|error| HistoryDagError::InvalidJson {
            detail: error.to_string(),
        })?;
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

/// 按全量 `YebanProjectV1` 计算确定性内容摘要（所有内部映射均为 `BTreeMap`，编码确定）。
#[must_use]
pub fn snapshot_project_hash(project: &YebanProjectV1) -> ContentHash {
    const DOMAIN: &[u8] = b"yeban.project.snapshot.v1\0";
    let encoded = serde_json::to_vec(project).unwrap_or_default();
    let mut buf = Vec::with_capacity(DOMAIN.len() + encoded.len());
    buf.extend_from_slice(DOMAIN);
    buf.extend_from_slice(&encoded);
    ContentHash::of_bytes(&buf)
}

/// 按 ops 计算确定性内容摘要（缺省快照引用）。
#[must_use]
fn default_snapshot_hash(ops: &[StampedOp]) -> ContentHash {
    if ops.is_empty() {
        return ContentHash::of_bytes(b"");
    }
    const DOMAIN: &[u8] = b"yeban.snapshot.v2";
    let mut buffer = Vec::with_capacity(DOMAIN.len() + 1 + ops.len() * 128);
    buffer.extend_from_slice(DOMAIN);
    buffer.push(0);
    for op in ops {
        write_canonical_snapshot_op(op, &mut buffer);
        buffer.push(0);
    }
    ContentHash::of_bytes(&buffer)
}

/// 把一条 `StampedOp` 写入规范 JSON 字节缓冲（单缓冲零逐节点 String 分配）。
fn write_canonical_snapshot_op(op: &StampedOp, out: &mut Vec<u8>) {
    match serde_json::to_value(op) {
        Ok(value) => write_canonical_json(&value, out),
        Err(_) => {
            out.extend_from_slice(b"!unserializable:");
            out.extend_from_slice(op.op.name().as_bytes());
        }
    }
}

/// 规范 JSON：对象键按键升序、递归直接写入 `out`；数组保持元素顺序。
fn write_canonical_json(value: &serde_json::Value, out: &mut Vec<u8>) {
    use serde_json::Value;
    use std::io::Write as _;

    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(number) => {
            let _ = write!(out, "{number}");
        }
        Value::String(text) => {
            serde_json::to_writer(&mut *out, text).expect("JSON string serialization cannot fail");
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical_json(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable();
            out.push(b'{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key).expect("JSON key serialization cannot fail");
                out.push(b':');
                write_canonical_json(&map[key], out);
            }
            out.push(b'}');
        }
    }
}

#[cfg(test)]
mod snapshot_payload_tests {
    use super::*;
    use crate::ops::{Op, OpOrigin, StampedOp};

    #[test]
    fn restore_commit_uses_nearest_full_project_snapshot() {
        let mut project = YebanProjectV1::default();
        let mut graph = CommitGraph::new();

        let root_id = EntityId::new();
        graph
            .genesis(
                CommitDraft::new(root_id, "main", "tester", "init")
                    .with_project_snapshot(project.clone()),
            )
            .expect("genesis");
        assert!(graph.snapshot_for(&root_id).is_some());

        // Advance past SNAPSHOT_INTERVAL (256) so depth 257 gets a second full snapshot,
        // then add 3 trailing commits (depths 258, 259, 260).
        let mut last_id = root_id;
        for step in 1..=259_u32 {
            let new_bpm = 100.0 + f64::from(step) * 0.25;
            let op = Op::SetTempo {
                old_bpm: project.bpm,
                new_bpm,
            };
            op.apply(&mut project).expect("apply tempo");
            let stamped = StampedOp::new(OpOrigin::UserUi, u64::from(step), op);
            let id = EntityId::new();
            let depth = u64::from(step) + 1;
            let mut draft = CommitDraft::new(id, "main", "tester", format!("tempo {step}"))
                .with_ops(vec![stamped]);
            if snapshot_due_at_depth(depth) {
                draft = draft.with_project_snapshot(project.clone());
            }
            last_id = graph.append(draft).expect("append");
        }

        // Round-trip through history.dag serialization.
        let encoded = encode_history_dag(&graph);
        let decoded = decode_history_dag(&encoded)
            .expect("decode")
            .expect("non-empty");
        assert_eq!(decoded.snapshots.len(), 2);

        let (restored, replayed) = decoded
            .restore_commit(&last_id)
            .expect("restore_commit")
            .expect("snapshot available");
        assert_eq!(restored, project);
        // Depth 260 restores from depth 257 snapshot -> only 3 trailing ops replayed!
        assert_eq!(replayed, 3);
    }

    #[test]
    fn append_clears_stale_saved_undone() {
        let project = YebanProjectV1::default();
        let mut graph = CommitGraph::new();
        let root_id = EntityId::new();
        graph
            .genesis(CommitDraft::new(root_id, "main", "tester", "root"))
            .expect("genesis");
        graph.saved_undone = Some(2);

        let op = Op::SetTempo {
            old_bpm: project.bpm,
            new_bpm: 132.0,
        };
        let next_id = EntityId::new();
        graph
            .append(
                CommitDraft::new(next_id, "main", "tester", "tempo change")
                    .with_ops(vec![StampedOp::new(OpOrigin::UserUi, 1, op)]),
            )
            .expect("append");
        assert_eq!(graph.saved_undone, None);
    }

    #[test]
    fn fork_anonymous_clears_stale_saved_undone() {
        let project = YebanProjectV1::default();
        let mut graph = CommitGraph::new();
        let root_id = EntityId::new();
        graph
            .genesis(CommitDraft::new(root_id, "main", "tester", "root"))
            .expect("genesis");
        graph.saved_undone = Some(3);

        let op = Op::SetTempo {
            old_bpm: project.bpm,
            new_bpm: 128.0,
        };
        let next_id = EntityId::new();
        graph
            .fork_anonymous(
                &root_id,
                CommitDraft::new(next_id, "main", "tester", "anon edit")
                    .with_ops(vec![StampedOp::new(OpOrigin::UserUi, 1, op)]),
                &[],
            )
            .expect("fork_anonymous");
        assert_eq!(graph.saved_undone, None);
    }
}
