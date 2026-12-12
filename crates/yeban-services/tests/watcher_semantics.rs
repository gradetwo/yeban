//! T-FIX-2016689 判据：`yeban-services` 的 crate 层语义（此前无 `tests/`、无内联 `#[cfg(test)]`）。
//! 覆盖裁决 3862 F-01 要求的两组：`FileWatcher::poll`（新增/修改/删除/无变化 + `accepts()` 过滤）
//! 与 `ReloadPrompt`（有变化 Some、无变化 None、`message()` 点名文件且声明不会自动重载）。
//!
//! 全部用临时目录，不读写真实工程与用户家目录。
//!
//! 红对照（回执 §4）：把 `FileWatcher::poll` 里 `Some(previous) if previous != meta` 的判等改成
//! 恒真（`Some(_) if true`），`first_poll_builds_baseline_and_idle_poll_is_empty` 立即红
//! （无变化也会每轮报 Modified）。

use std::path::{Path, PathBuf};

use yeban_services::{ChangeKind, FileWatcher, ReloadPrompt, WatchKind};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-svc-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时工程根");
    dir
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("建父目录");
    }
    std::fs::write(path, bytes).expect("写文件");
}

/// 判据 1：`WatchKind` 的四类目录、相对路径与 `accepts()` 过滤规则。
#[test]
fn watch_kind_paths_and_accepts_filters() {
    assert_eq!(
        WatchKind::ALL,
        [
            WatchKind::Assets,
            WatchKind::Samples,
            WatchKind::Sfz,
            WatchKind::Presets
        ],
        "四类目录顺序必须稳定（诊断文案逐项核对依赖它）"
    );
    assert_eq!(WatchKind::Assets.relative_path(), "assets");
    assert_eq!(WatchKind::Sfz.relative_path(), "assets");
    assert_eq!(WatchKind::Samples.relative_path(), "assets/samples");
    assert_eq!(WatchKind::Presets.relative_path(), "assets/presets");

    assert!(WatchKind::Sfz.accepts(Path::new("assets/samples/piano.sfz")));
    assert!(
        WatchKind::Sfz.accepts(Path::new("assets/samples/PIANO.SFZ")),
        "扩展名比较必须大小写不敏感"
    );
    assert!(
        !WatchKind::Sfz.accepts(Path::new("assets/samples/piano.wav")),
        "SFZ 目录只收 .sfz"
    );
    assert!(!WatchKind::Sfz.accepts(Path::new("assets/samples/no-extension")));
    for kind in [WatchKind::Assets, WatchKind::Samples, WatchKind::Presets] {
        assert!(
            kind.accepts(Path::new("assets/anything.bin")),
            "{kind:?} 接受目录下普通文件"
        );
    }
}

/// 判据 2：第一次 `poll` 只建立基线（返回空），第二次无变化仍返回空。
#[test]
fn first_poll_builds_baseline_and_idle_poll_is_empty() {
    let root = scratch("baseline");
    write_file(&root.join("assets/kick.wav"), b"kick");
    let mut watcher = FileWatcher::new(&root);
    assert_eq!(watcher.poll(), vec![], "首轮只建基线，不报 Added");
    assert_eq!(watcher.poll(), vec![], "无变化必须返回空");
    let _ = std::fs::remove_dir_all(&root);
}

/// 判据 3：新增 → Modified → 删除 三种变化各自只报一次，文件路径为工程根相对路径。
#[test]
fn add_modify_remove_are_each_reported_once() {
    let root = scratch("changes");
    let mut watcher = FileWatcher::new(&root);
    assert_eq!(watcher.poll(), vec![]);

    let asset = root.join("assets/presets/lead.json");
    write_file(&asset, b"v1");
    let added = watcher.poll();
    assert_eq!(added.len(), 1, "只报一处变化: {added:?}");
    assert_eq!(added[0].path, PathBuf::from("assets/presets/lead.json"));
    assert_eq!(added[0].kind, ChangeKind::Added);

    write_file(&asset, b"v1-changed-longer");
    let modified = watcher.poll();
    assert_eq!(modified.len(), 1, "只报一处变化: {modified:?}");
    assert_eq!(
        modified[0].kind,
        ChangeKind::Modified,
        "字节数变化必须报 Modified"
    );
    assert_eq!(modified[0].path, PathBuf::from("assets/presets/lead.json"));

    std::fs::remove_file(&asset).expect("删文件");
    let removed = watcher.poll();
    assert_eq!(removed.len(), 1, "只报一处变化: {removed:?}");
    assert_eq!(removed[0].kind, ChangeKind::Removed);
    assert_eq!(removed[0].path, PathBuf::from("assets/presets/lead.json"));
    assert_eq!(watcher.poll(), vec![], "删完再无变化");
    let _ = std::fs::remove_dir_all(&root);
}

/// 判据 4：只盯四类目录 —— 工程根下的其它文件、assets 之外的目录变化一律不报。
#[test]
fn files_outside_the_four_watched_dirs_are_ignored() {
    let root = scratch("scope");
    let mut watcher = FileWatcher::new(&root);
    assert_eq!(watcher.poll(), vec![]);

    write_file(&root.join("project.yeban"), b"{}");
    write_file(&root.join("notes.txt"), b"hello");
    write_file(&root.join("exports/song.wav"), b"wav");
    assert_eq!(watcher.poll(), vec![], "四类目录之外的变化不得触发提示");

    write_file(&root.join("assets/samples/cello.sfz"), b"<region>");
    let changes = watcher.poll();
    assert_eq!(changes.len(), 1, "四类目录内的文件必须被检出: {changes:?}");
    assert_eq!(changes[0].path, PathBuf::from("assets/samples/cello.sfz"));
    let _ = std::fs::remove_dir_all(&root);
}

/// 判据 5：`samples/` 下的非 `.sfz` 文件仍属 Samples 类 —— 必须被检出（不许静默忽略）。
#[test]
fn non_sfz_files_in_samples_dir_are_still_watched() {
    let root = scratch("samples");
    write_file(&root.join("assets/samples/loop.wav"), b"wav");
    let mut watcher = FileWatcher::new(&root);
    assert_eq!(watcher.poll(), vec![]);
    write_file(&root.join("assets/samples/loop2.wav"), b"wav2");
    let changes = watcher.poll();
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].path, PathBuf::from("assets/samples/loop2.wav"));
    let _ = std::fs::remove_dir_all(&root);
}

/// 判据 6：`ReloadPrompt` —— 空清单不产生提示；有变化时 `message()` 点名路径、
/// 给出变化数，并明确"需要用户确认、不会自动重载"。
#[test]
fn reload_prompt_requires_changes_and_names_them() {
    assert!(
        ReloadPrompt::new(Vec::new()).is_none(),
        "无变化不得产生提示（不许拿空提示骚扰用户）"
    );

    let changes = vec![
        yeban_services::FileChange {
            path: PathBuf::from("assets/samples/piano.sfz"),
            kind: ChangeKind::Modified,
        },
        yeban_services::FileChange {
            path: PathBuf::from("assets/presets/lead.json"),
            kind: ChangeKind::Removed,
        },
    ];
    let prompt = ReloadPrompt::new(changes.clone()).expect("有变化必须有提示");
    assert_eq!(prompt.changes, changes, "提示保留原始变化清单");
    let message = prompt.message();
    assert!(!message.trim().is_empty(), "文案不能为空");
    assert!(message.contains("2"), "文案必须给出变化数: {message}");
    assert!(
        message.contains("assets/samples/piano.sfz")
            && message.contains("assets/presets/lead.json"),
        "文案必须点名具体文件: {message}"
    );
    assert!(
        message.contains("需要用户确认") && message.contains("不会自动重载"),
        "文案必须声明需确认且不自动重载: {message}"
    );
}
