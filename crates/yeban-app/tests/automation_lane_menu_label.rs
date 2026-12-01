//! 判据：视图菜单「显示 / 隐藏自动化泳道」的尾注快捷键必须与实际键位一致。
//!
//! 实绑定是 `Cmd/Ctrl+Shift+A`（`input.rs`：`Character('a'), shift` ⇒ `ToggleAutomation`；
//! 裸 `a` 仍是 `PassThrough`，见 `input::tests`）。菜单曾写 `(A)`，与实绑定矛盾
//! （ISS-MX4RSHW5-3DE30C）。本判据盯住菜单这一行文本：必须写明 `(Cmd/Ctrl+Shift+A)`，
//! 且不得再出现裸 `(A)` 尾注 —— 防止九语词表/手册改好之后菜单又漂回去。

#[test]
fn automation_lane_menu_label_names_the_real_shortcut() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/app.slint"))
        .expect("读 ui/app.slint 失败");
    let menu_line = source
        .lines()
        .find(|line| line.contains("MenuItem") && line.contains("自动化泳道"))
        .expect("视图菜单里找不到自动化泳道菜单项");
    assert!(
        menu_line.contains("(Cmd/Ctrl+Shift+A)"),
        "菜单尾注必须写明实绑定 Cmd/Ctrl+Shift+A，实际: {menu_line}"
    );
    assert!(
        !menu_line.contains("(A)"),
        "菜单不得回退到裸 (A) 尾注（裸 A 无绑定），实际: {menu_line}"
    );
}
