//! T-FIX-2020386 回归：30min fit 横向滚动条拖动路径的窗口/合帧/缓存判定。
//! 纯逻辑测试不依赖 Slint 后端，可直接用 `rustc --test` 做修复前红对照。

#[path = "../src/host/scroll_window.rs"]
mod scroll_window;

use scroll_window::{HScrollDragCoalescer, visible_bar_multiple_window};

const ARRANGEMENT_SLINT: &str = include_str!("../ui/arrangement.slint");
const PIANO_ROLL_SLINT: &str = include_str!("../ui/console/piano_roll.slint");
const TRACKS_MIXER_RS: &str = include_str!("../src/host/tracks_mixer.rs");

#[test]
fn fit_view_only_instantiates_visible_label_and_grid_nodes() {
    // 30min/120bpm fit：900 小节，标签步长 64、网格单位 8。
    let labels = visible_bar_multiple_window(0, 900, 64);
    let lines = visible_bar_multiple_window(0, 900, 8);
    assert_eq!(labels, (0, 15));
    assert_eq!(lines, (0, 113));
    assert!(labels.1 + lines.1 <= 128, "fit 视图节点应受视口约束");
    // 窗口起点不是倍数时推进到首个倍数；越出范围即时归零。
    assert_eq!(visible_bar_multiple_window(13, 20, 8), (16, 3));
    assert_eq!(visible_bar_multiple_window(13, 5, 8), (16, 1));
    assert_eq!(visible_bar_multiple_window(5, 4, 2), (6, 2));
    assert_eq!(visible_bar_multiple_window(0, 0, 8), (0, 0));
}

#[test]
fn arrangement_slint_has_no_unbounded_bar_count_loops() {
    assert!(
        !ARRANGEMENT_SLINT.contains("for i in root.bar-count : Text"),
        "标尺标签不得按全曲 bar-count 实例化隐藏节点"
    );
    assert!(
        !ARRANGEMENT_SLINT.contains("for _bar in root.bar-count : Rectangle"),
        "小节网格线不得按全曲 bar-count 实例化隐藏节点"
    );
    assert!(
        !ARRANGEMENT_SLINT.contains("for _beat_bar in root.bar-count : Rectangle"),
        "拍/细分容器不得在关闭拍线时仍按 bar-count 实例化"
    );
    assert!(ARRANGEMENT_SLINT.contains("for i in root.ruler-label-count : Text"));
    assert!(ARRANGEMENT_SLINT.contains("for i in root.lane-grid-count : Rectangle"));
    assert!(
        ARRANGEMENT_SLINT
            .contains("for _beat_bar in (root.grid-show-lane-beats ? root.bar-count : 0)")
    );
}

#[test]
fn piano_roll_culls_unreadable_overdense_bar_nodes() {
    assert!(
        !PIANO_ROLL_SLINT.contains("for bar_i in root.bar-count : Rectangle"),
        "钢琴卷帘不得在全曲缩放视图按 bar-count 实例化整棵小节子树"
    );
    assert!(
        PIANO_ROLL_SLINT.contains("for bar_i in (root.bar-px < 8px ? 0 : root.bar-count)"),
        "bar-px 低于可读阈值时应整段剔除小节线/文本/拍线"
    );
    assert!(
        !PIANO_ROLL_SLINT.contains("for beat_i in root.beats-per-bar : Rectangle"),
        "拍线应按可见条件计数，避免创建隐藏子节点"
    );
    assert!(PIANO_ROLL_SLINT.contains("root.bar-px >= 28px ? root.beats-per-bar : 0"));
    assert!(PIANO_ROLL_SLINT.contains("if root.bar-px >= 12px : UiMonoText"));
}

#[test]
fn scroll_projection_cache_compares_underlying_window() {
    assert!(
        !TRACKS_MIXER_RS.contains("std::ptr::eq(&window, ui)"),
        "MainWindow 包装句柄地址恒不等，缓存会永远未命中"
    );
    assert!(
        TRACKS_MIXER_RS.contains("slint::ComponentHandle::window(&window)")
            && TRACKS_MIXER_RS.contains("slint::ComponentHandle::window(ui)"),
        "应比较升级后句柄与当前句柄指向的同一个 Slint Window"
    );
}

#[test]
fn hscroll_drag_is_frame_coalesced_to_latest_target() {
    assert!(TRACKS_MIXER_RS.contains("ui.on_arrangement_hscroll_drag_to("));
    assert!(TRACKS_MIXER_RS.contains("DRAG_PENDING"));
    assert!(
        ARRANGEMENT_SLINT
            .contains("root.arrangement-hscroll-drag-to(fraction * arr_hscroll_bar.span)"),
        "滚动条拖动必须走合并回调"
    );
    assert!(
        !ARRANGEMENT_SLINT.contains("root.arrangement-scroll-to(fraction * arr_hscroll_bar.span)"),
        "滚动条拖动不得每次 pointermove 同步提交"
    );

    let mut coalescer = HScrollDragCoalescer::default();
    assert!(coalescer.push(0.0), "首事件应启动合并定时器");
    for i in 1..144 {
        assert!(!coalescer.push(i as f32), "同一回合后续事件不得重复定时");
    }
    assert_eq!(coalescer.take(), Some(143.0), "一帧只提交最新目标");
    assert_eq!(coalescer.take(), None);
    assert!(coalescer.push(7.0), "下一帧重新启动定时");
    assert_eq!(coalescer.take(), Some(7.0));
}
