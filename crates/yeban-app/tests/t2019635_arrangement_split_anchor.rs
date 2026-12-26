//! T-FIX-2019635：`arrangement.slint` 六处分隔条必须锚定起始宽度。
//!
//! 与 `T-FIX-2019623` 同型：旧写法在 `moved` 里做
//! `root.headers-width = clamp(root.headers-width + delta)`，delta 又是
//! `mouse-x - pressed-x` —— 触控板连发 moved 时累计增量被反复叠到已经变过的
//! 当前值上，一拖就撞 320px 钳位端。正确形态是 pointer down 时把起始宽度存进
//! 共享锚点，moved 只做「锚点 ± 本次位移」。
//!
//! 判据是源码钉形（参照 `t2019623_min_window_topbar_splitter.rs` 的写法）：
//! 本机不构建 GUI，形态回归由本测试挡在 CI。

use std::fs;
use std::path::Path;

const SPLITTERS: [&str; 6] = [
    "split-header-top-left",
    "split-header-top-right",
    "split-header-left",
    "split-header-right",
    "split-header-btm-left",
    "split-header-btm-right",
];

fn arrangement() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/arrangement.slint");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// 取某个分隔条 TouchArea 的源码片段（到下一个 `:= TouchArea {` 或文件末尾为止）。
fn splitter_block<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(&format!("{name} := TouchArea {{"))
        .unwrap_or_else(|| panic!("{name} 必须在 arrangement.slint 里"));
    let after_head = start + name.len() + " := TouchArea {".len();
    let rest = &source[after_head..];
    let end = rest.find(":= TouchArea {").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn every_splitter_anchors_on_pointer_down() {
    let source = arrangement();
    assert_eq!(
        source
            .matches("private property <length> headers-split-start-width")
            .count(),
        1,
        "六个分隔条共用一个锚点属性，且只声明一次"
    );
    for name in SPLITTERS {
        let block = splitter_block(&source, name);
        assert!(
            block.contains("pointer-event(event) => {"),
            "{name} 必须在 pointer down 时记起点"
        );
        assert!(
            block.contains(
                "if event.kind == PointerEventKind.down && event.button == PointerEventButton.left {"
            ),
            "{name} 的 pointer-event 必须只看左键 down"
        );
        assert!(
            block.contains("root.headers-split-start-width = root.headers-width;"),
            "{name} 的 down 分支必须把当前宽度存进锚点"
        );
        assert!(
            block.contains("root.headers-split-start-width + delta")
                || block.contains("root.headers-split-start-width - delta"),
            "{name} 的 moved 必须从锚点起算"
        );
        assert!(
            !block.contains("root.headers-width + delta")
                && !block.contains("root.headers-width - delta"),
            "{name} 不得再把累计增量叠到当前宽度上"
        );
        assert!(
            block.contains("Math.min(320px, Math.max(208px,"),
            "{name} 的钳位范围（208..320，避免裁切 201px 底部混音条）不得改动"
        );
        assert!(
            block.contains("root.headers-width = 240px;"),
            "{name} 的双击复位（240px）不得改动"
        );
    }
}

#[test]
fn no_cumulative_drag_left_in_arrangement() {
    let source = arrangement();
    assert_eq!(
        source.matches("root.headers-width + delta").count(),
        0,
        "arrangement.slint 里不得残留从当前值累加的旧写法"
    );
    assert_eq!(
        source.matches("root.headers-width - delta").count(),
        0,
        "arrangement.slint 里不得残留从当前值累减的旧写法"
    );
    assert_eq!(
        source.matches("root.headers-split-start-width").count(),
        12,
        "6 处 down 赋值 + 6 处 moved 使用（声明本身不带 root. 前缀）"
    );
}
