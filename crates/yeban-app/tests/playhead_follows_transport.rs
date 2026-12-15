//! T-FIX-2019937（审计 R1811-2 F1）：播放头跟随决策判据。
//!
//! ARCH §1.4 引用的同名判据文件此前不存在，跟随决策零覆盖。本文件钉住
//! `follow_scroll`（经典 Catch）、`follow_scroll_centered`（Scroll in Play）
//! 与 `ArrangementFollow::observe`（挂/脱状态机，含 `written=None` 窗口）。

use yeban_app::host::{ArrangementFollow, follow_scroll, follow_scroll_centered};

const VIEWPORT: f32 = 800.0;

#[test]
fn catch_flips_page_only_when_playhead_leaves_the_view() {
    // 界内不动（含恰在右缘）。
    assert_eq!(follow_scroll(400.0, 0.0, VIEWPORT, true, true), None);
    assert_eq!(follow_scroll(800.0, 0.0, VIEWPORT, true, true), None);
    // 越右缘整页翻：新偏移 = 播放头位置（贴左缘）。
    assert_eq!(follow_scroll(801.0, 0.0, VIEWPORT, true, true), Some(801.0));
    // 定位到左缘之前同样翻页对齐。
    assert_eq!(
        follow_scroll(100.0, 400.0, VIEWPORT, true, true),
        Some(100.0)
    );
}

#[test]
fn catch_never_moves_when_paused_or_disengaged() {
    // 暂停/停止定位不对齐；播放中已脱开定位不对齐。
    assert_eq!(follow_scroll(2000.0, 0.0, VIEWPORT, false, true), None);
    assert_eq!(follow_scroll(2000.0, 0.0, VIEWPORT, true, false), None);
    assert_eq!(follow_scroll(2000.0, 0.0, VIEWPORT, false, false), None);
    // 病态输入不翻页（不静默写 NaN 偏移）。
    assert_eq!(follow_scroll(f32::NAN, 0.0, VIEWPORT, true, true), None);
    assert_eq!(follow_scroll(2000.0, 0.0, 0.0, true, true), None);
}

#[test]
fn centered_pins_playhead_to_view_centre_with_epsilon() {
    // 目标 = 播放头 − 半可视宽。
    assert_eq!(
        follow_scroll_centered(1000.0, 0.0, VIEWPORT, true, true),
        Some(600.0)
    );
    // 靠近起点夹到 0。
    assert_eq!(
        follow_scroll_centered(100.0, 50.0, VIEWPORT, true, true),
        Some(0.0)
    );
    // 差值 ≤ FOLLOW_SCROLL_EPSILON（0.5）不重写偏移。
    assert_eq!(
        follow_scroll_centered(1000.0, 600.5, VIEWPORT, true, true),
        None
    );
    assert_eq!(
        follow_scroll_centered(1000.0, 600.6, VIEWPORT, true, true),
        Some(600.0)
    );
    // 暂停或脱开不动。
    assert_eq!(
        follow_scroll_centered(1000.0, 0.0, VIEWPORT, false, true),
        None
    );
    assert_eq!(
        follow_scroll_centered(1000.0, 0.0, VIEWPORT, true, false),
        None
    );
}

#[test]
fn observe_engages_on_playing_rising_edge_only() {
    let mut follow = ArrangementFollow::new();
    assert!(!follow.observe(false, 0.0), "未播不挂");
    assert!(follow.observe(true, 0.0), "播放上升沿挂上");
    assert!(follow.observe(true, 0.0), "持续播放保持挂上");
    assert!(!follow.observe(false, 0.0), "暂停不跟");
    assert!(follow.observe(true, 0.0), "下一次播放上升沿重新挂上");
}

#[test]
fn observe_detaches_on_manual_scroll_after_first_write() {
    let mut follow = ArrangementFollow::new();
    assert!(follow.observe(true, 0.0));
    follow.commit(800.0);
    // 自己写回再读出的值在容差内：不误判手动滚开。
    assert!(follow.observe(true, 800.5));
    // 偏移差 > 0.5 判手动滚开并脱开，本轮播放内不再恢复。
    assert!(!follow.observe(true, 900.0));
    assert!(!follow.observe(true, 900.0));
    // 下一次播放上升沿恢复。
    assert!(!follow.observe(false, 900.0));
    assert!(follow.observe(true, 900.0));
}

#[test]
fn observe_written_none_window_does_not_detach() {
    // F3 窗口：经典 Catch 本轮首次翻页前 written=None，播放开始后、
    // 播放头越右缘前手动滚动不被识别，跟进仍挂着（越界仍整页翻一次）。
    let mut follow = ArrangementFollow::new();
    assert!(follow.observe(true, 0.0));
    assert_eq!(follow.written, None);
    assert!(
        follow.observe(true, 300.0),
        "written=None 窗口内手动滚动不脱开"
    );
    // 首次翻页写下偏移后，手动滚开才被识别。
    follow.commit(801.0);
    assert!(!follow.observe(true, 300.0));
}
