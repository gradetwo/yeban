//! T-FIX-2005447：编排层吸附开关与网格精度的判据。
//!
//! 纯函数部分钉住"按调用方网格吸附 / 关吸附即自由拖动"，源码守卫部分钉住
//! 编排层两枚控件与宿主读点确实存在（UI 判据由 CI 在无头控件树上执行）。
//!
//! ⚠ 本文件是否在本机执行见回执；AGENTS.md §5 把 app test 判绿交给 CI。

use yeban_app::host::{
    ROLL_SNAP_GRID_TICKS, clip_drag_target_tick, clip_drag_target_tick_with_grid,
};

#[test]
fn snap_off_means_free_drag() {
    // 30 tick/px × 37 px = 1110 tick；网格 0（吸附关闭）⇒ 原样返回。
    assert_eq!(clip_drag_target_tick_with_grid(0, 37.0, 30, 0), 1110);
}

#[test]
fn grid_precision_changes_the_snap_target() {
    // 同一位移 1110 tick：1/8（480）落到 960，1/16（240）落到 1200。
    assert_eq!(clip_drag_target_tick_with_grid(0, 37.0, 30, 480), 960);
    assert_eq!(clip_drag_target_tick_with_grid(0, 37.0, 30, 240), 1200);
    // 旧入口仍是固定 1/16，既有判据零回归。
    assert_eq!(ROLL_SNAP_GRID_TICKS, 240);
    assert_eq!(clip_drag_target_tick(0, 37.0, 30), 1200);
}

#[test]
fn snap_keeps_zero_floor_and_nonfinite_guard() {
    assert_eq!(clip_drag_target_tick_with_grid(100, -100.0, 30, 240), 0);
    assert_eq!(clip_drag_target_tick_with_grid(100, f32::NAN, 30, 240), 100);
}

#[test]
fn arrangement_ui_and_host_expose_the_two_controls() {
    let arrangement = include_str!("../ui/arrangement.slint");
    for marker in [
        "arrangement-snap-toggle",
        "arrangement-grid-note-button",
        "in-out property <bool> arr-snap-enabled",
        "in-out property <int> arr-grid-note",
        "public function cycle-arr-grid-note()",
    ] {
        assert!(arrangement.contains(marker), "编排层缺少 {marker}");
    }

    let app = include_str!("../ui/app.slint");
    assert!(app.contains("arr-snap-enabled <=> root.arr-snap-enabled"));
    assert!(app.contains("arr-grid-note <=> root.arr-grid-note"));

    let host = include_str!("../src/host.rs");
    assert!(host.contains("pub fn arr_snap_ticks_from_ui"));
    assert!(host.contains("clip_drag_target_tick_with_grid"));
}
