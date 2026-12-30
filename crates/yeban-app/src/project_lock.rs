//! 工程文件的 `.yeban.lock` —— **与 `yeban-mcp` 字面上同一份源码**

#[path = "../../yeban-mcp/src/domain/lock.rs"]
pub mod lock;

use std::path::Path;
use std::sync::Mutex;

/// 当前 GUI 会话持有的排他写建议锁（ISS-MY1978JQ）。
/// 随工程打开获取、切换工程或退出时释放；GUI 保存路径通过
/// [`with_session_lock_for`] 借用同一把锁，避免自锁死。
static SESSION_LOCK: Mutex<Option<lock::LockGuard>> = Mutex::new(None);

fn canonical_eq(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(l), Ok(r)) => l == r,
        _ => false,
    }
}

/// 为当前 GUI 会话获取 `path` 的排他写锁。
/// - 若已持有同一规范路径的排他锁则直接返回 `Ok(())`。
/// - 先尝试获取新锁、成功后再替换旧锁；新锁失败时保留旧锁不动。
pub fn acquire_session_lock(path: &Path) -> Result<(), lock::LockError> {
    if !path.is_file() {
        return Ok(());
    }
    {
        let guard = SESSION_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(held) = guard.as_ref()
            && held.mode().is_exclusive()
            && canonical_eq(held.project_path(), path)
        {
            return Ok(());
        }
    }
    let next = lock::acquire(path, lock::LockMode::ExclusiveWrite)?;
    let mut guard = SESSION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(next);
    Ok(())
}

/// 释放当前 GUI 会话持有的 `.yeban.lock`（无锁时为空操作）。
pub fn release_session_lock() {
    let mut guard = SESSION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = None;
}

/// 若当前 GUI 会话持有 `path`（规范路径一致）的排他锁，则借用给保存路径复用；
/// 否则传 `None` 由保存路径按常规临时取锁。
pub fn with_session_lock_for<R>(path: &Path, f: impl FnOnce(Option<&lock::LockGuard>) -> R) -> R {
    let guard = SESSION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let matching = guard
        .as_ref()
        .filter(|held| held.mode().is_exclusive() && canonical_eq(held.project_path(), path));
    f(matching)
}

/// 检查给定路径是否与当前会话已锁定的路径相同（`tests` 与 `project_io` 共用）。
#[must_use]
pub fn holds_session_lock_for(path: &Path) -> bool {
    with_session_lock_for(path, |held| held.is_some())
}
