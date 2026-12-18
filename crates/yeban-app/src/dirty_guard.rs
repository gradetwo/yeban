//! 工程「脏标记」的**纯逻辑层**（T-FIX-208，数据丢失级缺陷）。
use std::cell::RefCell;
use std::rc::Rc;

use yeban_model::{CommitGraph, EntityId};

/// 撤销/重做归一化位置：沿 `first_parent` 退完完整提交后，剩余落点 `(effective_head, remainder_ops)`。
/// 同一工程状态下，`save at A -> edit B -> Ctrl+Z` 与保存点 `A` 归一到完全相同的坐标，
/// 使编辑/撤销热路径可在 O(undone_commits) 内精确判脏，无需同步做整工程 JSON+ZIP+SHA-256。
pub type EffectiveUndoPosition = (Option<EntityId>, usize);

/// 把 `(head, undone_ops)` 沿提交图谱 `first_parent` 归一到有效提交坐标。
#[must_use]
pub fn effective_undo_position(
    graph: &CommitGraph,
    head: Option<EntityId>,
    undone_ops: usize,
) -> EffectiveUndoPosition {
    let mut cursor = head;
    let mut remaining = undone_ops;
    while remaining > 0 {
        let Some(id) = cursor else {
            break;
        };
        let Some(commit) = graph.commits.get(&id) else {
            break;
        };
        let commit_ops = commit.ops.len();
        if commit_ops == 0 || remaining < commit_ops {
            break;
        }
        remaining -= commit_ops;
        cursor = commit.first_parent();
    }
    (cursor, remaining)
}

/// 一个会话的「上次保存点」。
#[derive(Debug, Default)]
pub struct SavedHead(
    RefCell<Option<EntityId>>,
    RefCell<Option<String>>,        // T-FIX-736：保存那一刻的文档指纹
    RefCell<EffectiveUndoPosition>, // 归一化有效提交位置（Ctrl+Z/Y O(1) 判脏）
);

impl SavedHead {
    /// 以空工程为基线新建一个保存点（无工程 / 新工程未保存）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 记下「刚刚保存成功」这一刻的头指针（默认 `undone = 0`）。
    pub fn mark_saved(&self, head: Option<EntityId>) {
        self.mark_saved_at(head, (head, 0));
    }

    /// 记下「刚刚保存成功」这一刻的头指针与归一化有效提交位置。
    pub fn mark_saved_at(&self, head: Option<EntityId>, effective: EffectiveUndoPosition) {
        *self.0.borrow_mut() = head;
        *self.1.borrow_mut() = None;
        *self.2.borrow_mut() = effective;
    }

    /// 记下「刚刚保存成功」这一刻的文档指纹（T-FIX-736）。
    pub fn mark_saved_fingerprint(&self, fingerprint: Option<String>) {
        *self.1.borrow_mut() = fingerprint;
    }

    /// 当前保存点（用于回执 / 判据读数）。
    #[must_use]
    pub fn saved(&self) -> Option<EntityId> {
        *self.0.borrow()
    }

    /// 当前保存点的归一化有效提交位置。
    #[must_use]
    pub fn saved_effective(&self) -> EffectiveUndoPosition {
        *self.2.borrow()
    }

    /// 当前保存点的文档指纹（T-FIX-736，判据读数）。
    #[must_use]
    pub fn saved_fingerprint(&self) -> Option<String> {
        self.1.borrow().clone()
    }

    /// 当前头相对保存点是否「脏」（有未保存改动）。
    #[must_use]
    pub fn is_dirty(&self, current: Option<EntityId>) -> bool {
        current != *self.0.borrow()
    }

    /// 按归一化有效提交位置判脏（O(1)，不做全工程序列化哈希）。
    #[must_use]
    pub fn is_dirty_effective(&self, effective: EffectiveUndoPosition) -> bool {
        effective != *self.2.borrow()
    }

    /// T-FIX-736：带文档指纹的脏判定 —— 撤销/重做场景的真源。
    #[must_use]
    pub fn is_dirty_with_fingerprint(
        &self,
        current: Option<EntityId>,
        current_fingerprint: Option<String>,
    ) -> bool {
        let saved_fp = self.1.borrow();
        if let (Some(saved), Some(current)) = (saved_fp.as_ref(), current_fingerprint) {
            return saved != &current;
        }
        current != *self.0.borrow()
    }
}

/// 无副作用的脏判定（给判据 / 其它装配直接复用，不要求持有 `SavedHead`）。
#[must_use]
pub fn head_is_dirty(current: Option<&EntityId>, saved: Option<&EntityId>) -> bool {
    current != saved
}

thread_local! {
    static ACTIVE_SAVED_HEAD: RefCell<Option<Rc<SavedHead>>> = const { RefCell::new(None) };
    static ACTIVE_CURRENT_FINGERPRINT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 在 GUI 装配时安装本线程的保存点（只应由 `host::wire_quit_guard` 调用一次）。
pub fn install(head: Rc<SavedHead>) {
    ACTIVE_SAVED_HEAD.with(|slot| *slot.borrow_mut() = Some(head));
}

/// 保存成功后记账当前头指针（只应由保存回调在 `Saved` 分支调用）。
pub fn mark_saved(current: Option<EntityId>) {
    ACTIVE_SAVED_HEAD.with(|slot| {
        if let Some(head) = slot.borrow().as_ref() {
            head.mark_saved(current);
        }
    });
}

/// 保存成功后记账当前头指针与归一化有效提交位置（Ctrl+Z/Y O(1) 判脏用）。
pub fn mark_saved_at(current: Option<EntityId>, effective: EffectiveUndoPosition) {
    ACTIVE_SAVED_HEAD.with(|slot| {
        if let Some(head) = slot.borrow().as_ref() {
            head.mark_saved_at(current, effective);
        }
    });
}

/// 保存成功后记账当前文档指纹（T-FIX-736，与 [`mark_saved`] 同在 `Saved` 分支）。
pub fn mark_saved_fingerprint(fingerprint: Option<String>) {
    ACTIVE_SAVED_HEAD.with(|slot| {
        if let Some(head) = slot.borrow().as_ref() {
            head.mark_saved_fingerprint(fingerprint);
        }
    });
}

/// 装配层在判定前现读现写「当前工程指纹」（T-FIX-736）。
pub fn set_current_fingerprint(fingerprint: Option<String>) {
    ACTIVE_CURRENT_FINGERPRINT.with(|slot| *slot.borrow_mut() = fingerprint);
}

/// 本线程是否已安装保存点（`wire_quit_guard` 装配过）。
#[must_use]
pub fn is_installed() -> bool {
    ACTIVE_SAVED_HEAD.with(|slot| slot.borrow().is_some())
}

/// 当前保存点的提交头指针（未安装或尚未保存时为 `None`）。
#[must_use]
pub fn saved_head() -> Option<EntityId> {
    ACTIVE_SAVED_HEAD.with(|slot| slot.borrow().as_ref().and_then(|head| head.saved()))
}

/// 当前归一化有效提交位置相对保存点是否脏（编辑/撤销热路径 O(1) 判脏用）。
#[must_use]
pub fn current_is_dirty_effective(effective: EffectiveUndoPosition) -> bool {
    ACTIVE_SAVED_HEAD.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|head| head.is_dirty_effective(effective))
    })
}

/// 当前头相对保存点是否脏（app-quit / 关窗判定用）。未安装 ⇒ false（不拦）。
#[must_use]
pub fn current_is_dirty(current: Option<EntityId>) -> bool {
    let current_fp = ACTIVE_CURRENT_FINGERPRINT.with(|slot| slot.borrow().clone());
    ACTIVE_SAVED_HEAD.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|head| head.is_dirty_with_fingerprint(current, current_fp))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::{CommitDraft, Op, OpOrigin, StampedOp};

    fn make_op() -> StampedOp {
        StampedOp {
            op: Op::SetTitle {
                old_title: "a".to_owned(),
                new_title: "b".to_owned(),
            },
            origin: OpOrigin::UserUi,
            timestamp: 1,
        }
    }

    #[test]
    fn effective_undo_position_matches_saved_after_edit_and_ctrl_z() {
        let mut graph = CommitGraph::new();
        let a = graph
            .genesis(
                CommitDraft::new(EntityId::new(), "main", "user", "a").with_ops(vec![make_op()]),
            )
            .expect("commit a");
        let saved = SavedHead::new();
        saved.mark_saved_at(Some(a), effective_undo_position(&graph, Some(a), 0));
        assert!(!saved.is_dirty_effective(effective_undo_position(&graph, Some(a), 0)));

        let b = graph
            .append(
                CommitDraft::new(EntityId::new(), "main", "user", "b")
                    .with_ops(vec![make_op(), make_op()]),
            )
            .expect("commit b");
        // After 2-op commit B: dirty at undone=0 and undone=1; clean again at undone=2 (back at A)
        assert!(saved.is_dirty_effective(effective_undo_position(&graph, Some(b), 0)));
        assert!(saved.is_dirty_effective(effective_undo_position(&graph, Some(b), 1)));
        assert!(!saved.is_dirty_effective(effective_undo_position(&graph, Some(b), 2)));
        // Undoing past A (undone=3) is dirty again
        assert!(saved.is_dirty_effective(effective_undo_position(&graph, Some(b), 3)));
    }
}
