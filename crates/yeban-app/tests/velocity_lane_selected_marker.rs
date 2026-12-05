//! 审计 126 F-07：选中音符的力度柱必须有可辨标记，且随选区变化。
//!
//! 红对照：旧力度柱恒为 `background: Tokens.gold-deep`、无边框，`note-selected`
//! 完全不参与 ⇒ 本判据红。修复后边框取自同一投影下标，随选区变化 ⇒ 绿。
//! 语义 ID 不变（`velocity-{i}-bar`），故无障碍注册表无需新增条目。

const SLINT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/ui/console/piano_roll.slint"
));

#[test]
fn selected_note_velocity_bar_carries_a_visible_border() {
    let start = SLINT
        .find("for note_ulid[velocity_index] in root.note-ulids")
        .expect("力度柱循环");
    let rel = SLINT[start..].find("\n        }").expect("力度柱循环末尾");
    let end = start + rel;
    let bar = &SLINT[start..end];
    assert!(
        bar.contains("border-width: root.note-selected[velocity_index] ? 2px : 0px;"),
        "选中力度柱必须有 2px 边框：{bar:?}"
    );
    assert!(
        bar.contains(
            "border-color: root.note-selected[velocity_index] ? Tokens.selection : transparent;"
        ),
        "选中力度柱边框颜色必须与卷帘选中同口径：{bar:?}"
    );
    assert!(
        bar.contains("background: Tokens.gold-deep;"),
        "柱体底色口径不得改动"
    );
}

#[test]
fn velocity_bar_marker_follows_selection_and_keeps_its_semantic_id() {
    // 卷帘音符块用 `note-selected[note_index] ? Tokens.selection`；力度柱必须同口径。
    let note_border =
        "border-color: root.note-selected[note_index] ? Tokens.selection : transparent;";
    assert!(SLINT.contains(note_border), "卷帘选中边框口径必须存在");
    let bar_border =
        "border-color: root.note-selected[velocity_index] ? Tokens.selection : transparent;";
    assert!(SLINT.contains(bar_border), "力度柱选中边框必须同源同色");
    assert!(
        SLINT.contains(
            "accessible-id: root.velocity-a11y-prefix + \"velocity-\" + velocity_index + \"-bar\";"
        ),
        "力度柱语义 ID 不得改动（注册表无需新增）"
    );
    assert_eq!(
        SLINT
            .matches("velocity-a11y-prefix + \"velocity-\" + velocity_index + \"-bar\"")
            .count(),
        1
    );
}
