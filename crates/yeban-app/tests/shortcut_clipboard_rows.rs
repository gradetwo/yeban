//! T-FIX-2003162：剪贴板三键必须进 `SHORTCUTS`（`--print-shortcuts` 与速查对话框的唯一数据源）。
//!
//! 修前菜单、`input.rs` 解析与宿主落点都有 `Cmd/Ctrl+C/V/X`，但 `cli.rs` 的
//! 70 行表里没有对应三行 ⇒ 两处“速查”都查不到。本判据把表、解析与表计数一起钉住。

use yeban_app::cli::shortcut_rows;
use yeban_app::input::{Action, Focus, InputContext, Modifiers, PhysicalKey};

#[test]
fn clipboard_shortcuts_are_in_the_table_and_resolve() {
    let rows = shortcut_rows();
    for (label, action, key) in [
        (
            "Cmd/Ctrl+C → 复制音符或片段",
            Action::CopyClipboard,
            PhysicalKey::KeyC,
        ),
        (
            "Cmd/Ctrl+V → 粘贴音符或片段",
            Action::PasteClipboard,
            PhysicalKey::KeyV,
        ),
        (
            "Cmd/Ctrl+X → 剪切音符或片段",
            Action::CutClipboard,
            PhysicalKey::KeyX,
        ),
    ] {
        let row = rows
            .iter()
            .find(|row| row.label == label)
            .unwrap_or_else(|| panic!("SHORTCUTS 缺 `{label}` 行"));
        assert_eq!(row.action, action, "{label} 的 action 不符");
        assert_eq!(row.key, key, "{label} 的物理键不符");
        assert!(row.implemented, "{label} 必须标为已落地");

        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::MainCanvas);
        match ctx.resolve(key, Modifiers::ctrl()) {
            yeban_app::input::Resolution::Action(actual) => {
                assert_eq!(actual, action, "{label} 解析出的动作不符")
            }
            other => panic!("{label} 应解析为 Action，实得 {other:?}"),
        }
    }
    // T-FIX-2005011：钉数随表长走 —— 28f448d89 加 Ctrl+N 两行后表已是 75 行，
    // 本钉仍写 73（尖端既存失准）；本次补 7 行 ⇒ 82 行，一并校准。
    assert_eq!(rows.len(), 82, "SHORTCUTS 应为 82 行");
}
