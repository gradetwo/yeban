//! ADR-0075 性能热路径机械守卫（B5 恢复）：
//! 1. `preview_clip_drag` 必须经 `with_project` 借用工程，不得回退到 `try_project` 全量克隆；
//! 2. `UndoPort::with_project` 的 `Local` 分支必须直接借用 `session.project()` 而非 `.clone()`；
//! 3. `arm_audio_clips_into_snapshot` 必须原地 `attach_audio_asset`，不得按资产克隆整份快照。

use std::path::Path;

fn read_crate_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

#[test]
fn preview_clip_drag_uses_with_project_and_not_try_project() {
    let src = read_crate_file("src/host/roll_editing.rs");
    let start = src
        .find("pub(super) fn preview_clip_drag(")
        .expect("preview_clip_drag must exist in src/host/roll_editing.rs");
    let mut end = src.len().min(start + 2500);
    while !src.is_char_boundary(end) {
        end -= 1;
    }
    let body = &src[start..end];
    assert!(
        body.contains("with_project("),
        "preview_clip_drag must borrow project via with_project"
    );
    assert!(
        !body.contains("try_project("),
        "preview_clip_drag must not full-clone via try_project"
    );
}

#[test]
fn undo_port_with_project_local_branch_borrows_without_clone() {
    let src = read_crate_file("src/undo.rs");
    let start = src
        .find("pub fn with_project<R>(")
        .expect("with_project must exist in src/undo.rs");
    let mut end = src.len().min(start + 1200);
    while !src.is_char_boundary(end) {
        end -= 1;
    }
    let body = &src[start..end];
    assert!(
        body.contains("f(session.project())") || body.contains("f(&"),
        "UndoPort::with_project Local branch must borrow project without cloning"
    );
}

#[test]
fn arm_audio_clips_does_not_clone_snapshot_per_asset() {
    let src = read_crate_file("src/engine_host.rs");
    let start = src
        .find("fn arm_audio_clips_into_snapshot(")
        .expect("arm_audio_clips_into_snapshot must exist in src/engine_host.rs");
    let mut end = src.len().min(start + 2500);
    while !src.is_char_boundary(end) {
        end -= 1;
    }
    let body = &src[start..end];
    assert!(
        body.contains("attach_audio_asset(")
            || body.contains("attach_audio_asset_with_transforms("),
        "arm_audio_clips_into_snapshot should attach PCM in place via attach_audio_asset"
    );
    assert!(
        !body.contains("snapshot.clone().with_audio_asset("),
        "arm_audio_clips_into_snapshot must not clone EngineSnapshot per audio asset"
    );
}
