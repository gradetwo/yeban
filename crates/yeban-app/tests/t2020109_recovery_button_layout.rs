//! T-FIX-2020109 regression: the recovery-prompt draft button must stay a
//! fixed ~38 px row inside the scrolling list, and long absolute paths must
//! not be hard-clipped from both sides while the accessible label keeps the
//! complete path.

const APP: &str = include_str!("../ui/app.slint");

fn draft_button_block() -> &'static str {
    let anchor = "for draft[idx] in root.recovery-paths : Rectangle {";
    let start = APP
        .find(anchor)
        .expect("app.slint 缺恢复草稿按钮循环，判据失效");
    let open = APP[start..]
        .find('{')
        .map(|offset| start + offset)
        .expect("恢复草稿按钮块缺 '{'");
    let mut depth = 0usize;
    for (offset, ch) in APP[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &APP[open..=open + offset];
                }
            }
            _ => {}
        }
    }
    panic!("恢复草稿按钮块大括号不配平");
}

#[test]
fn recovery_draft_button_height_is_fixed_not_stretched() {
    let block = draft_button_block();
    assert!(
        block.contains("\n                                height: 38px;"),
        "恢复草稿按钮必须显式固定 height: 38px，不能再只写 min-height 被 ScrollView/VerticalLayout 拉伸：\n{block}"
    );
    assert!(
        !block.contains("min-height: 38px;"),
        "恢复草稿按钮固定高度后不应保留可被拉伸的 min-height：\n{block}"
    );
}

#[test]
fn recovery_draft_long_path_is_elided_and_accessible_label_kept_whole() {
    let block = draft_button_block();
    assert!(
        block.contains("accessible-label: @tr(\"恢复草稿\") + \" \" + draft;"),
        "无障碍标签必须继续携带完整草稿路径 draft：\n{block}"
    );
    assert!(
        block.contains("text: @tr(\"恢复草稿\") + \" \" + draft;"),
        "可见文本必须仍绑定完整 draft，再交给显示层 elide，不得在值上截断：\n{block}"
    );
    assert!(
        block.contains("overflow: elide;"),
        "长绝对路径必须以 overflow: elide 省略显示，不能硬裁剪：\n{block}"
    );
    assert!(
        block.contains("x: 12px;")
            && block.contains("width: parent.width - 24px;")
            && block.contains("height: parent.height;"),
        "描边文本必须限定在按钮内并给左右留白，避免长路径越界/被两侧裁掉：\n{block}"
    );
    assert!(
        !block.contains("substr(") && !block.contains("draft["),
        "不得截断 draft 值本身（只允许显示层 elide）：\n{block}"
    );
}
