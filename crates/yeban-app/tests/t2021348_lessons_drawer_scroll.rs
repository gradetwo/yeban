//! T-FIX-2021348：Help→Lessons 抽屉在 150% 缩放下末行课程被底部裁切
//! 41px 且滚轮无法滚动。根因是课程列表为无界 VerticalLayout 直接挂在
//! clip 的抽屉下：7 行 × 76px + 6 × 6px 间距 = 568px，自 y=48px 起
//! 末端 616px，超过实机抽屉逻辑高约 589px（883 物理 px / 1.5），
//! 溢出约 27 逻辑 px = 41 物理 px，且无 Flickable 承载滚轮、无滚动条。
//!
//! 修复后列表必须位于有界视口内的 Flickable 中（content-height 取
//! 布局 preferred-height），并配 ListScrollHint 可见滚动条，模式同
//! help_shortcuts。本判据钉住该结构，防止回退为无界布局。

const DRAWER: &str = include_str!("../ui/dialogs/lessons_drawer.slint");

fn inactive_list_section() -> &'static str {
    let start = DRAWER
        .find("if !root.active:")
        .expect("lessons drawer must keep an inactive (list) branch");
    let end = DRAWER[start..]
        .find("if root.active:")
        .map(|offset| start + offset)
        .expect("lessons drawer must keep an active (step) branch after the list");
    &DRAWER[start..end]
}

#[test]
fn lesson_list_is_bounded_and_scrollable() {
    let section = inactive_list_section();
    // 视口高度有界：不得超过抽屉底边（留底部内边距）。
    assert!(
        section.contains("height: Math.max(0px, parent.height - 48px - Tokens.space-4);"),
        "lesson list viewport must be bounded by the drawer height"
    );
    // 滚轮滚动载体：Flickable 的 content-height 必须来自行布局的
    // preferred-height，超出视口部分靠滚动到达而非被 clip 裁切。
    let flick = section
        .find("rows-flick := Flickable {")
        .expect("lesson rows must live inside a Flickable");
    assert!(
        section.contains("content-height: Math.max(self.height, rows-layout.preferred-height);"),
        "Flickable content-height must track the row layout preferred-height"
    );
    let rows = section
        .find("for row in root.rows: Rectangle {")
        .expect("lesson rows must still be rendered from root.rows");
    assert!(
        flick < rows,
        "Flickable must wrap the lesson rows, not sit beside them"
    );
    // 可见滚动条：ListScrollHint 与 Flickable 双向接线（显示位置 +
    // 拖动回写 content-y），a11y id 须与 elements 注册表一致。
    assert!(
        section.contains("ListScrollHint {"),
        "lesson list must show a scrollbar hint when content overflows"
    );
    assert!(
        section.contains("a11y-id: \"lessons-scrollbar\";"),
        "scrollbar hint must carry the registered lessons-scrollbar id"
    );
    assert!(
        section.contains("scroll-y: 0px - rows-flick.content-y;"),
        "scrollbar thumb must follow the Flickable scroll offset"
    );
    assert!(
        section.contains("rows-flick.content-y = 0px - f"),
        "dragging the scrollbar must write back the Flickable content-y"
    );
}

#[test]
fn reported_geometry_overflows_unbounded_list() {
    // 实机几何（逻辑 px）：列表自 48 起，7 行 76px、间距 6px，
    // 末端 616px；抽屉逻辑高约 589px。无界布局必然溢出约 27px
    // （×1.5 = 41 物理 px），故有界滚动视口是必需而非装饰。
    let list_end = 48 + 7 * 76 + 6 * 6;
    assert_eq!(list_end, 616);
    assert!(list_end > 589, "7 lessons cannot fit the reported drawer");
}
