//! T-FIX-2018003：片段裁边吸附改走编排吸附控件（裁决 4773，审计 573 B1）。
//!
//! 此前裁边界面路径固定 240 tick（1/16）吸附、不读 arr-snap-enabled /
//! arr-grid-note，与 ch03 九语手册断言冲突。修复后 preview/commit 传
//! `arr_snap_ticks_from_ui`（关吸附 ⇒ 0 自由落点），与剪辑拖动统一。
//! 本判据钉纯函数网格语义；旧固定入口作红对照。

use yeban_app::host::{
    ClipTrimEdge, clip_trim_target_duration, clip_trim_target_duration_with_grid,
};

#[test]
fn trim_start_follows_arr_grid_not_fixed_240() {
    // 起点 0、时长 3840、30 tick/px、右拖 20px ⇒ 原始目标 600 tick。
    // 1/4 档（960 网格）：600 吸附到 960。
    let (trimmed, new_duration) =
        clip_trim_target_duration_with_grid(0, 3840, ClipTrimEdge::Start, 20.0, 30, 960);
    assert_eq!((trimmed, new_duration), (960, 2880));
    // 关吸附（网格 0）：自由落点 600。
    let (trimmed, new_duration) =
        clip_trim_target_duration_with_grid(0, 3840, ClipTrimEdge::Start, 20.0, 30, 0);
    assert_eq!((trimmed, new_duration), (600, 3240));
    // 红对照：旧固定 240 入口把 600 吸附到 720（正中平局取晚，
    // ARCH-SNAP 口径；修复前生产行为）。
    let (trimmed, _) = clip_trim_target_duration(0, 3840, ClipTrimEdge::Start, 20.0, 30);
    assert_eq!(trimmed, 720);
}

#[test]
fn trim_end_follows_arr_grid_not_fixed_240() {
    // 终点 3840、左拖 20px ⇒ 原始目标终点 3240。
    // 1/4 档（960 网格）：3240 吸附到 2880，新时长 2880。
    let (trimmed, new_duration) =
        clip_trim_target_duration_with_grid(0, 3840, ClipTrimEdge::End, -20.0, 30, 960);
    assert_eq!((trimmed, new_duration), (960, 2880));
    // 关吸附：自由落点 3240。
    let (trimmed, new_duration) =
        clip_trim_target_duration_with_grid(0, 3840, ClipTrimEdge::End, -20.0, 30, 0);
    assert_eq!((trimmed, new_duration), (600, 3240));
}
