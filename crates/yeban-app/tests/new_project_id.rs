//! T-FIX-1923：新建工程的 `project.id` 必须是唯一持久 ULID。
//!
//! 红对照：`new_project_archive()` 直接取 `samples::default_project()`（纯样本，
//! id 为全零），两次新建都是 `00000000000000000000000000`；保存再打开仍是全零。
//! 修法：只在新工程归档构造点分配 `EntityId::new()` 一次，纯样本不动。

use std::path::PathBuf;

use yeban_app::host::new_project_archive;
use yeban_app::open::{ProjectOpenOptions, open_project_archive_file};
use yeban_app::save::save_new_archive_file;

fn scratch(index: usize) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-new-project-id-{}-{index}.yeban",
        std::process::id()
    ))
}

#[test]
fn new_project_ids_are_nonzero_unique_and_survive_save_and_reopen() {
    let first = new_project_archive();
    let second = new_project_archive();
    assert!(!first.project.id.is_nil(), "新建工程 id 不得全零");
    assert!(!second.project.id.is_nil(), "第二个工程 id 也不得全零");
    assert_ne!(first.project.id, second.project.id, "两次新建 id 必须不同");
    assert_eq!(
        first.project.id.to_canonical_string().len(),
        26,
        "project.id 必须是 26 字符规范 ULID"
    );

    for (index, archive) in [first, second].into_iter().enumerate() {
        let path = scratch(index);
        let _ = std::fs::remove_file(&path);
        save_new_archive_file(&archive, &path)
            .unwrap_or_else(|error| panic!("新建落盘失败: {error:?}"));
        let opened = open_project_archive_file(&path, &ProjectOpenOptions::default())
            .unwrap_or_else(|error| panic!("重开失败: {error:?}"));
        assert_eq!(
            opened.project.id, archive.project.id,
            "保存→重开后 id 必须原样不变"
        );
        assert!(!opened.project.id.is_nil(), "重开后 id 不得全零");
        let _ = std::fs::remove_file(&path);
    }
}
