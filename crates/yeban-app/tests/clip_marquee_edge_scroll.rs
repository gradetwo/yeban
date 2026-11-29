//! T-FIX-1477：编曲区框选拖到视口边缘时按帧自动滚动，松手即停。
//!
//! 旧单 T-FIX-859 的补丁只在本地分支、从未合入 main，活尖端仍无边缘滚动。
//! 本判据钉住"两处 marquee 状态机都接了边缘检测 + 同一个 Timer 推进 +
//! 松手/cancel 清零"的结构前提；`clip_marquee_selection` 继续看守既有框选语义。
//!
//! 本机 headless 无 DISPLAY/Xvfb：16ms Slint Timer + 真指针保持需要事件循环
//! 长跑，无法在本机可靠复现；像素/时序级的"按住边缘持续滚动"由 CI/大机补跑。
//! 本文件用源码结构判据 + 红对照给出可机械复核的证据，⛔ 不冒充已看过的走查。

#![allow(unused)]

const ARR: &str = include_str!("../ui/arrangement.slint");

fn block_between(start: &str, end: &str) -> String {
    let a = ARR
        .find(start)
        .unwrap_or_else(|| panic!("找不到起点锚 `{start}`"));
    let b = ARR[a..]
        .find(end)
        .unwrap_or_else(|| panic!("找不到终点锚 `{end}`"))
        + a;
    ARR[a..b].to_owned()
}

#[test]
fn both_marquee_state_machines_detect_the_four_edges() {
    // 空白车道 move 分支（到松手分支为止）
    let blank = block_between(
        "else if event.kind == PointerEventKind.move && root.marquee-pressed {",
        "} else if event.kind == PointerEventKind.up {",
    );
    // 自动化泳道 move 分支
    let lane = block_between(
        "} else if event.kind == PointerEventKind.move && self.gesture-pressed {",
        "} else if event.kind == PointerEventKind.up {",
    );
    for (name, block) in [("空白车道", blank), ("自动化泳道", lane)] {
        for dir in [
            "marquee-edge-left",
            "marquee-edge-right",
            "marquee-edge-up",
            "marquee-edge-down",
        ] {
            assert!(block.contains(dir), "{name} 的 move 分支必须设置 `{dir}`");
        }
        assert!(block.contains("16px"), "{name} 必须用 16px 边缘阈值");
    }
}

#[test]
fn one_timer_advances_both_axes_and_reports_the_extended_selection() {
    let timer = block_between("Timer {", "// ⭐ 悬停时间气泡");
    assert!(
        timer.contains("interval: 16ms;"),
        "边缘推进必须按帧（16ms）"
    );
    assert!(
        timer.contains("running: root.marquee-pressed &&"),
        "Timer 只在框选按住且在边缘时跑，⛔ 不许后台静默滚动"
    );
    assert!(
        timer.contains("root.arrangement-scroll-to(next-x)"),
        "横向推进必须走宿主既有滚动落点，让 root 属性与标尺同步"
    );
    assert!(
        timer.contains("arr_tracks_flickable.content-y"),
        "纵向必须推进 Flickable 的 content-y（interactive:false 下手动写）"
    );
    assert!(
        timer.contains("root.clip-marquee-select("),
        "推进期间必须重报选区，视口外片段才能进入选区"
    );
    assert!(timer.contains("Math.max(0px"), "左/上边界必须钳位");
    assert!(timer.contains("Math.min(0px"), "右/下边界必须钳位");
    // 24px/帧 ≈ 1.5px/ms，与 16ms 间隔一起给出可预期速度。
    assert!(timer.contains("step = 24px"), "每帧步长必须钉住 24px");
}

#[test]
fn edges_are_cleared_on_release_and_cancel() {
    // 四处收尾（空白车道 up/cancel + 泳道 up/cancel）都要清边缘标志。
    assert!(
        ARR.matches("root.clear-marquee-edges();").count() >= 4,
        "松手与 cancel 都必须立即停止边缘滚动"
    );
    let clear = block_between("function clear-marquee-edges()", "Timer {");
    for dir in [
        "marquee-edge-left",
        "marquee-edge-right",
        "marquee-edge-up",
        "marquee-edge-down",
    ] {
        assert!(clear.contains(dir), "清零函数必须覆盖 `{dir}`");
    }
}
