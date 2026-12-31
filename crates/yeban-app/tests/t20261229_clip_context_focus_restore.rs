// @ui-declaration-guard: T-FIX-2020362 — Slint 声明守卫：片段右键菜单/内联编辑关闭与片段点击必须归还快捷键层焦点。
//! 回归判据：片段右键菜单应用增益/淡入淡出或按 Esc/点外部关闭后，焦点必须回到快捷键层，
//! 否则下一次 Ctrl+Z / Delete 被残留文本焦点吞掉；单击片段任意可见区域也必须恢复画布焦点。

use std::path::Path;

fn read_arrangement() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/arrangement.slint");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn read_app() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn flatten(src: &str) -> String {
    src.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn block_at(src: &str, marker: &str) -> String {
    let start = src
        .find(marker)
        .unwrap_or_else(|| panic!("missing marker: {marker}"));
    let open = src[start..]
        .find('{')
        .map(|offset| start + offset)
        .unwrap_or_else(|| panic!("missing opening brace after: {marker}"));
    let mut depth = 0usize;
    for (index, byte) in src.bytes().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return src[open..=index].to_string();
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced brace after: {marker}");
}

fn enclosing_touch_block(src: &str, marker: &str) -> String {
    let index = src
        .find(marker)
        .unwrap_or_else(|| panic!("missing marker: {marker}"));
    let touch_start = src[..index]
        .rfind("TouchArea {")
        .unwrap_or_else(|| panic!("missing TouchArea for: {marker}"));
    block_at(&src[touch_start..], "TouchArea")
}

#[test]
fn declares_close_clip_context_menu_is_shared_focus_restore_path() {
    let src = read_arrangement();
    let flat = flatten(&src);
    assert!(
        flat.contains(
            "function close-clip-context-menu() { root.clip-context-open = false; clip-context-popup.close(); root.request-focus-shortcut-layer(); }"
        ),
        "close-clip-context-menu 必须统一关闭 PopupWindow 并归还快捷键层焦点"
    );
    assert_eq!(
        src.matches("root.clip-context-open = false").count(),
        1,
        "片段菜单关闭只能走 close-clip-context-menu 这一处，禁止旁路直接置 false"
    );
    for path in [
        "accepted => { root.close-clip-context-menu(); root.clip-gain-apply(root.clip-context-clip-ulid, root.clip-gain-draft); }",
        "activate => { root.close-clip-context-menu(); root.clip-gain-apply(root.clip-context-clip-ulid, root.clip-gain-draft); }",
        "activate => { root.close-clip-context-menu(); root.execute-action(\"clip-fade-in-bar\"); }",
    ] {
        assert!(
            flat.contains(path),
            "片段菜单关闭路径必须复用 close-clip-context-menu: {path}"
        );
    }
    for marker in [
        "clip-context-popup := PopupWindow {",
        "track-context-popup := PopupWindow {",
        "close-policy: close-on-click-outside;",
        "property <bool> clip-popup-open: clip-context-popup.is-open;",
        "if !root.clip-popup-open && root.clip-context-open { root.close-clip-context-menu(); }",
        "changed clip-context-open => { if !root.clip-context-open { clip-context-popup.close(); } }",
    ] {
        assert!(
            flat.contains(marker),
            "PopupWindow 点外/Esc 自动关闭后必须同步回收状态并走 close-clip-context-menu: {marker}"
        );
    }
    assert!(
        !flat.contains(
            "root.clip-gain-apply(root.clip-context-clip-ulid, root.clip-gain-draft); root.request-focus-shortcut-layer();"
        ),
        "增益输入 accepted 不得重复调用焦点归还，应由共用 close-clip-context-menu 承担"
    );
    // T-FIX-2020994：close-on-click-outside 已覆盖点外不穿透/焦点恢复，不新增 app 级全窗 overlay。
    let app = read_app();
    assert!(
        !app.contains("close-arrangement-context-menus"),
        "PopupWindow 已覆盖点外关闭，不应再引入冗余的 App 级全窗关闭遮罩"
    );
    assert!(
        flatten(&app).contains(
            "if (root.arrangement-clip-context-open) { root.arrangement-clip-context-open = false; root.focus-shortcut-layer(); return accept; }"
        ),
        "App Esc 仍须关闭片段菜单状态并归还快捷键焦点"
    );
}

#[test]
fn declares_clip_pointer_down_restores_shortcut_focus_for_every_visible_region() {
    let src = read_arrangement();
    for marker in [
        "pointer-event(event) => {",
        "root.clip-fade-drag-grab(blk.clip_ulid, \"in\"",
        "root.clip-fade-drag-grab(blk.clip_ulid, \"out\"",
        "root.clip-trim-grab(blk.clip_ulid, \"left\"",
        "root.clip-trim-grab(blk.clip_ulid, \"right\"",
    ] {
        let block = if marker == "pointer-event(event) => {" {
            block_at(&src, "clip-touch := TouchArea")
        } else {
            enclosing_touch_block(&src, marker)
        };
        assert!(
            block.contains("root.request-focus-shortcut-layer();"),
            "片段的点击/拖动区域缺少焦点归还: {marker}"
        );
    }
}

#[test]
fn declares_inline_rename_commit_and_cancel_restore_shortcut_focus() {
    let src = read_arrangement();
    for function in [
        "commit-track-rename",
        "cancel-track-rename",
        "commit-clip-rename",
        "cancel-clip-rename",
    ] {
        let body = block_at(&src, &format!("function {function}()"));
        assert!(
            body.contains("root.request-focus-shortcut-layer();"),
            "{function} 必须把键盘焦点归还快捷键层"
        );
    }
}
