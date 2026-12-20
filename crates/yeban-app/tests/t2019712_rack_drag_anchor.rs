//! T-FIX-2019712：`lower_dock.slint` 的设备机架拖动必须锚定按下时的 content-x。
//!
//! 与 `T-FIX-2019635` / `T-FIX-2019623` 同型：旧写法在 `moved` 里做
//! `rack_device_scroll.content-x + delta`，而 delta 是 `mouse-x - pressed-x`
//! 的**总位移**——触控板每次 moved 都把总位移重新叠到已经变过的 content-x 上，
//! 拖动越久越加速冲过头。正确形态是 pointer down 时把起始 content-x 存进锚点，
//! moved 只做「锚点 + 本次总位移」。
//!
//! 判据是源码钉形（参照 `t2019635_arrangement_split_anchor.rs`）：本机不构建 GUI，
//! 形态回归由本测试挡在 CI。

use std::fs;
use std::path::Path;

fn lower_dock() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/lower_dock.slint");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// 取 `rack_drag_touch := TouchArea {` 起、到该块结束（下一个 `:= TouchArea {` 或文件尾）。
fn rack_drag_block(source: &str) -> &str {
    let head = "rack_drag_touch := TouchArea {";
    let start = source
        .find(head)
        .expect("rack_drag_touch 必须在 lower_dock.slint 里");
    let rest = &source[start + head.len()..];
    let end = rest.find(":= TouchArea {").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn rack_drag_anchors_on_pointer_down() {
    let source = lower_dock();
    assert_eq!(
        source
            .matches("private property <length> rack-drag-start-content-x")
            .count(),
        1,
        "锚点属性必须只声明一次（单处即可，不许多份）"
    );

    let block = rack_drag_block(&source);
    assert!(
        block.contains("pointer-event(event) => {"),
        "rack_drag_touch 必须在 pointer down 时记起点"
    );
    assert!(
        block.contains(
            "if event.kind == PointerEventKind.down && event.button == PointerEventButton.left {"
        ),
        "rack_drag_touch 的 pointer-event 必须只看左键 down"
    );
    assert!(
        block.contains("root.rack-drag-start-content-x = rack_device_scroll.content-x;"),
        "down 分支必须把当前 content-x 存进锚点"
    );
    assert!(
        block.contains("root.rack-drag-start-content-x + delta"),
        "moved 必须从锚点起算"
    );
    assert!(
        !block.contains("rack_device_scroll.content-x + delta"),
        "moved 不得再把总位移叠到当前 content-x 上"
    );
    assert!(
        block.contains("let lo = rack_device_scroll.width - rack_device_scroll.content-width;")
            && block.contains("nx < lo ? lo : (nx > 0px ? 0px : nx)"),
        "钳位区间（lo..0）必须原样保留"
    );
}

#[test]
fn no_cumulative_rack_drag_left_in_lower_dock() {
    let source = lower_dock();
    assert_eq!(
        source
            .matches("rack_device_scroll.content-x + delta")
            .count(),
        0,
        "lower_dock.slint 里不得残留从当前值累加的旧写法"
    );
}
