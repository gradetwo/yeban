//! T-FIX-2020073 F1：TUI 自动保存快照写盘不得接管/释放正式工程会话锁。
//!
//! 修复前 `write_autosave_snapshot` 走 `save_to`，快照路径与原工程不同，
//! `take_over_session_lock` 先释放 `<name>.yeban.lock` 再改锁快照路径，
//! 另一进程即可并发写原工程。修复后快照走不接管锁的写盘路径：
//! 原锁仍持有、快照锁不残留接管。

use std::path::PathBuf;

use yeban_app::project_lock::lock::{LockMode, acquire};
use yeban_tui::app::App;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tui-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn autosave_snapshot_keeps_project_lock_and_does_not_take_over_snapshot_lock() {
    let dir = temp_dir("autosave-lock");
    let project = dir.join("song.yeban");
    let snapshot = dir.join("song.autosave.yeban");

    let mut app = App::with_demo().expect("demo app");
    app.save_to(&project)
        .expect("save project takes session lock");
    assert!(
        acquire(&project, LockMode::ExclusiveWrite).is_err(),
        "保存后正式工程锁必须被本会话持有"
    );

    app.execute_command("autosave now");
    assert!(snapshot.exists(), "快照必须落盘：{:?}", app.log);
    assert!(
        app.log
            .iter()
            .any(|line| line.contains("自动保存快照已落盘")),
        "快照回执必须响亮，实际日志：{:?}",
        app.log
    );
    assert!(
        acquire(&project, LockMode::ExclusiveWrite).is_err(),
        "快照写盘后正式工程锁仍须被本会话持有，不得被释放"
    );
    let snapshot_guard =
        acquire(&snapshot, LockMode::ExclusiveWrite).expect("快照锁不得被本会话接管残留");
    drop(snapshot_guard);

    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// T-FIX-2020073 F2：旧版 `.recover` 与草稿同口径——恢复会话无正式落点。
#[test]
fn recover_candidate_is_recovery_session_path_like_draft() {
    use std::path::Path;

    use yeban_app::autosave::is_recovery_session_path;

    assert!(is_recovery_session_path(Path::new("song.yeban.recover")));
    assert!(is_recovery_session_path(Path::new("song.yeban.autosave")));
    assert!(!is_recovery_session_path(Path::new("song.yeban")));
}
