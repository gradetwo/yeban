//! 工程「脏标记」的**纯逻辑层**（T-FIX-208，数据丢失级缺陷）。
use std::cell::RefCell;
use std::rc::Rc;

use yeban_model::EntityId;

/// 一个会话的「上次保存点」。
#[derive(Debug, Default)]
pub struct SavedHead(
    RefCell<Option<EntityId>>,
    RefCell<Option<String>>, // T-FIX-736：保存那一刻的文档指纹
);

impl SavedHead {
    /// 以空工程为基线新建一个保存点（无工程 / 新工程未保存）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 记下「刚刚保存成功」这一刻的头指针。
    pub fn mark_saved(&self, head: Option<EntityId>) {
        *self.0.borrow_mut() = head;
        *self.1.borrow_mut() = None;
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
