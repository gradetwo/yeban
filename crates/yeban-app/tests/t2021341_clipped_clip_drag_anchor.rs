//! T-FIX-2021341：片段左缘被视口裁掉时拖动落点多出被遮挡段的回归判据。
//!
//! 根因：片段元素 x 是裁剪后的可见左缘 `blk-vis-x = max(blk-raw-x, 0)`，
//! 而拖动面（body 矩形 + 其内 clip-touch）的 x 旧写 `-clip-drag-preview-dx`，
//! 假设可见左缘随拖动预览 1:1 右移、两者抵消后 `mouse-x` 位移等于指针位移。
//! 左缘被裁时可见左缘钳在 0 不动，抵消失效：宿主按 `mouse-x - origin`
//! 算出的位移多出整段被遮挡宽度（实测铺底 +2160 ticks、贝斯 +6000 ticks），
//! 保存落盘错误 `start_tick`。
//!
//! 修复形态：拖动面 x 改为 `max(blk-raw-x - blk-drag-preview-px, 0) - blk-vis-x`，
//! 即拖动面绝对 x 恒等于抓取时可见左缘，`mouse-x` 位移恒等于指针位移，
//! 与左缘是否被裁无关；片段全可见时与旧写法代数等价。
//!
//! 本文件两层判据：源码钉形（防形态回归）+ 几何算术模型（逐像素拖动、
//! 宿主每步按吸附网格回写预览，复现 issue 的落盘值并断言修复后落点）。
//! 算术模型与 Slint 侧公式逐字对应，由源码钉形把公式钉在发货代码上。

use std::fs;
use std::path::Path;

fn arrangement() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/arrangement.slint");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn drag_surface_x_is_pinned_to_grab_time_visible_left_edge() {
    let source = arrangement();
    assert_eq!(
        source
            .matches("property <length> blk-drag-preview-px: root.drag-preview-in-group(blk.clip_ulid, blk.index) ? root.clip-drag-preview-dx * 1px : 0px;")
            .count(),
        1,
        "拖动预览像素只定义一处，真实左缘与拖动面共用"
    );
    assert!(
        source.contains("property <length> blk-raw-x: blk.start_px - root.scroll-x\n                                    + blk-drag-preview-px"),
        "真实左缘必须由同一预览量构成，拖动面才能减回去还原抓取时左缘"
    );
    assert_eq!(
        source
            .matches("x: Math.max(blk-raw-x - blk-drag-preview-px, 0px) - blk-vis-x;")
            .count(),
        1,
        "拖动面 x 必须钉在抓取时可见左缘（T-FIX-2021341）"
    );
    assert!(
        !source.contains("0px - root.clip-drag-preview-dx * 1px"),
        "旧写法 -preview 在左缘被裁时抵消失效，不得回归"
    );
}

/// 几何模型：元素 x = 可见左缘 `max(raw0 + preview, 0)`；拖动面 x 按
/// `body_x` 给出；`mouse-x = pointer - (vis + body)`，抓取 origin 为
/// 按下时 mouse-x。逐像素右拖，每步宿主按 30 ticks/px、240 tick 网格
/// 把位移吸附后回写预览（与 `clip_drag_target_tick_with_grid` +
/// `clip_drag_preview_dx_px` 同口径，起点均为网格倍数）。
/// 返回松手时宿主算出的位移像素与吸附后目标起点 tick。
fn simulate_drag(
    raw0_px: f64,
    start_tick: i64,
    grab_px: f64,
    drag_px: i64,
    body_x: impl Fn(f64, f64) -> f64,
) -> (f64, i64) {
    let vis = |preview: f64| (raw0_px + preview).max(0.0);
    let origin = grab_px - (vis(0.0) + body_x(0.0, vis(0.0)));
    let mut preview = 0.0;
    let mut delta = 0.0;
    for step in 1..=drag_px {
        delta = (grab_px + step as f64) - (vis(preview) + body_x(preview, vis(preview))) - origin;
        preview = (delta * 30.0 / 240.0).round() * 240.0 / 30.0;
    }
    delta = (grab_px + drag_px as f64) - (vis(preview) + body_x(preview, vis(preview))) - origin;
    let target = ((start_tick as f64 + delta * 30.0) / 240.0).round() as i64 * 240;
    (delta, target)
}

/// 旧公式：拖动面 x = -preview。
fn old_body_x(preview: f64, _vis: f64) -> f64 {
    -preview
}

/// 新公式：拖动面 x = max(raw0, 0) - vis（raw0 由 raw - preview 还原）。
fn new_body_x(raw0_px: f64) -> impl Fn(f64, f64) -> f64 {
    move |_preview, vis| raw0_px.max(0.0) - vis
}

#[test]
fn clipped_clip_drag_lands_on_pointer_delta_not_hidden_segment() {
    // issue 夹具口径：30 ticks/px、1/16 网格 240 ticks。
    // 铺底：start 5760，真实左缘被裁 72px（2160 ticks），按下点距可见左缘 80px，右拖 80px。
    // 贝斯：start 1920，真实左缘被裁 200px（6000 ticks），右拖 50px。
    for (raw0, start, grab, drag, want_delta, want_target) in [
        (-72.0, 5760, 80.0, 80, 80.0, 8160),
        (-200.0, 1920, 122.0, 50, 50.0, 3360),
    ] {
        let (delta, target) = simulate_drag(raw0, start, grab, drag, new_body_x(raw0));
        assert_eq!(delta, want_delta, "位移必须等于指针位移，不含被遮挡段");
        assert_eq!(target, want_target, "落点 = 原起点 + 指针位移吸附");
    }
}

#[test]
fn old_formula_reproduces_the_reported_wrong_drop() {
    // 旧公式在同一几何下精确复现 issue 落盘值，证明模型抓住了根因。
    let (_, pad) = simulate_drag(-72.0, 5760, 80.0, 80, old_body_x);
    assert_eq!(pad, 10320, "旧公式多出被遮挡 2160 ticks");
    let (_, bass) = simulate_drag(-200.0, 1920, 122.0, 50, old_body_x);
    assert_eq!(bass, 9360, "旧公式多出被遮挡 6000 ticks");
}

#[test]
fn fully_visible_clip_drag_is_unchanged() {
    // 对照组：片段完整可见时新旧公式代数等价，落点不变（issue 对照 7200）。
    for body in [old_body_x as fn(f64, f64) -> f64] {
        let (delta, target) = simulate_drag(62.0, 5760, 102.0, 50, body);
        assert_eq!((delta, target), (50.0, 7200));
    }
    let (delta, target) = simulate_drag(62.0, 5760, 102.0, 50, new_body_x(62.0));
    assert_eq!((delta, target), (50.0, 7200));
}
