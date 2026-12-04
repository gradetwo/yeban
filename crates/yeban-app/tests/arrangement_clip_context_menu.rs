//! T-FIX-2004668（返工 T-FIX-451）：编曲区片段的右键菜单与内联重命名。
//!
//! 链路：片段拖动面右键 → `clip-context-popup` 的「重命名片段」→ 片段标题
//! 内联输入 → Enter 提交 `Op::SetClipName`；Esc 取消。界面传的是**摆放身份**
//! （`ClipPlacement::id`）；宿主与断言侧都先解析出 `clip_pool` 的键再读写
//! 池条目；空名照模型现状允许。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
mod live;

use live::{LiveControlPlane, LiveWiringOptions, build_live_ui_with};
use serde_json::json;
use slint::Model as _;
use std::rc::Rc;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::{
    METHOD_DISPATCH_KEY_PRESS, METHOD_DISPATCH_POINTER_DOWN, METHOD_DISPATCH_POINTER_UP,
    METHOD_NODE,
};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_760_000_000_000;

fn assemble() -> (yeban_app::ui::MainWindow, Rc<UndoPort>, LiveControlPlane) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<arrangement-clip-context-menu>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let view = yeban_app::bridge::ViewState::from_project(&project).expect("投影");
    yeban_app::host::wire_aether_actions(
        ui.ui(),
        Rc::clone(&port),
        Rc::new(std::cell::RefCell::new(
            yeban_app::engine_host::EngineHost::new(),
        )),
        Rc::new(std::cell::RefCell::new(view)),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    let plane = ui.into_control_plane(Permission::Interactive);
    (window, port, plane)
}

fn node_bounds(plane: &mut LiveControlPlane, seq: i64, id: &str) -> serde_json::Value {
    let node = plane.plane().try_line(&request_line(
        seq,
        METHOD_NODE,
        Some(json!({ "elementId": id })),
    ));
    assert!(!node.is_error(), "`{id}` 必须在运行时控件树里: {node:?}");
    node.result.expect("有 result")["node"]["bounds"].clone()
}

fn tree_has(plane: &mut LiveControlPlane, seq: i64, id: &str) -> bool {
    !plane
        .plane()
        .try_line(&request_line(
            seq,
            METHOD_NODE,
            Some(json!({ "elementId": id })),
        ))
        .is_error()
}

fn press_key(plane: &mut LiveControlPlane, seq: i64, key_code: &str) {
    let pressed = plane.plane().try_line(&request_line(
        seq,
        METHOD_DISPATCH_KEY_PRESS,
        Some(json!({ "keyCode": key_code })),
    ));
    assert!(
        !pressed.is_error(),
        "键盘注入 {key_code} 必须落到真实窗口: {pressed:?}"
    );
}

/// 摆放身份 → 池条目名：先在各轨 `clips` 里找摆放，再取它的 `clip_id` 读池。
/// （`timeline-blocks` 的 `clip_ulid` 是摆放身份，⛔ 不是 `clip_pool` 的键。）
fn pool_name(port: &Rc<UndoPort>, placement_ulid: &str) -> String {
    let placement_id = placement_ulid
        .parse::<yeban_model::EntityId>()
        .expect("摆放身份");
    let project = port.project();
    let clip_id = project
        .tracks
        .values()
        .find_map(|track| track.clips.get(&placement_id).map(|p| p.clip_id))
        .expect("摆放必须在某轨上");
    project
        .clip_pool
        .get(&clip_id)
        .expect("片段仍在池里")
        .name
        .clone()
}

/// 在片段拖动面中心右键，返回 `(clip 下标, 片段身份, 旧标签)`。
fn right_click_first_clip(
    plane: &mut LiveControlPlane,
    seq: i64,
    window: &yeban_app::ui::MainWindow,
) -> (usize, String, String) {
    let blocks = window.get_timeline_blocks();
    let (index, clip_id, label) = (0..blocks.row_count())
        .find_map(|i| {
            let blk = blocks.row_data(i)?;
            let id = blk.clip_ulid.to_string();
            (!id.is_empty()).then(|| (i, id, blk.label.to_string()))
        })
        .expect("演示工程必须至少有一个带身份的片段");
    let body_id = format!("clip-{clip_id}-body");
    let bounds = node_bounds(plane, seq, &body_id);
    let x = bounds["width"].as_f64().expect("width") / 2.0;
    let y = bounds["height"].as_f64().expect("height") / 2.0;
    let down = plane.plane().try_line(&request_line(
        seq + 1,
        METHOD_DISPATCH_POINTER_DOWN,
        Some(json!({ "elementId": body_id, "xOffset": x, "yOffset": y, "button": "right" })),
    ));
    assert!(!down.is_error(), "片段右键必须落到真实窗口: {down:?}");
    let up = plane.plane().try_line(&request_line(
        seq + 2,
        METHOD_DISPATCH_POINTER_UP,
        Some(json!({ "button": "right" })),
    ));
    assert!(!up.is_error(), "右键松手必须成功: {up:?}");
    (index, clip_id, label)
}

#[test]
fn clip_context_menu_rename_enter_updates_authority_and_ui() {
    use slint::ComponentHandle as _;
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let (window, port, mut plane) = assemble();
    let (index, clip_id, old_label) = right_click_first_clip(&mut plane, 1, &window);
    assert!(
        tree_has(&mut plane, 4, "arrangement-clip-context-rename"),
        "片段右键后菜单项必须进入运行时树"
    );

    find_by_accessible_id(&window, "arrangement-clip-context-rename")
        .expect("菜单项必须可寻址")
        .invoke_accessible_default_action();
    assert!(
        !tree_has(&mut plane, 6, "arrangement-clip-context-rename"),
        "点「重命名片段」后菜单必须关闭"
    );
    let input = find_by_accessible_id(&window, "arrangement-clip-rename-input")
        .expect("片段内联改名输入必须进入运行时树");
    assert_eq!(
        input.accessible_value().as_deref(),
        Some(old_label.as_str()),
        "编辑器必须预填当前片段名"
    );
    input.set_accessible_value("主歌 A");
    press_key(&mut plane, 8, "Enter");

    assert_eq!(
        pool_name(&port, &clip_id),
        "主歌 A",
        "Enter 必须提交 Op::SetClipName 到权威工程"
    );
    assert_eq!(
        window
            .get_timeline_blocks()
            .row_data(index)
            .expect("片段块")
            .label,
        "主歌 A",
        "重投影后界面片段标签必须同步更新"
    );
    assert!(
        !tree_has(&mut plane, 12, "arrangement-clip-rename-input"),
        "提交后内联编辑器必须关闭"
    );
}

#[test]
fn clip_rename_escape_leaves_the_name_unchanged() {
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let (window, port, mut plane) = assemble();
    let (_, clip_id, old_label) = right_click_first_clip(&mut plane, 1, &window);
    find_by_accessible_id(&window, "arrangement-clip-context-rename")
        .expect("菜单项必须可寻址")
        .invoke_accessible_default_action();
    let _ = find_by_accessible_id(&window, "arrangement-clip-rename-input").expect("改名输入出现");
    press_key(&mut plane, 4, "Escape");
    assert_eq!(
        pool_name(&port, &clip_id),
        old_label,
        "Esc 必须取消，不改工程名"
    );
    assert!(
        !tree_has(&mut plane, 8, "arrangement-clip-rename-input"),
        "Esc 后内联编辑器必须关闭"
    );
}

#[test]
fn clip_rename_allows_clearing_the_name_like_the_model() {
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let (window, port, mut plane) = assemble();
    let (_, clip_id, _) = right_click_first_clip(&mut plane, 1, &window);
    find_by_accessible_id(&window, "arrangement-clip-context-rename")
        .expect("菜单项必须可寻址")
        .invoke_accessible_default_action();
    let input =
        find_by_accessible_id(&window, "arrangement-clip-rename-input").expect("改名输入必须出现");
    // 模型 `Op::SetClipName` 不查空名；界面照模型现状允许清空。
    input.set_accessible_value("");
    press_key(&mut plane, 4, "Enter");
    assert_eq!(
        pool_name(&port, &clip_id),
        "",
        "空名必须按模型口径提交，而不是被界面静默丢弃"
    );
}

/// ISS-MX9HEO4X-000901：Windows 实机右键**片段头**无菜单。根因不是缺功能，
/// 是菜单挂在原生 `PopupWindow` 上：Windows 另建顶层窗口，主窗口截图与 UIA
/// 都看不到它。判据要求菜单项属于主窗口的控件树（`parent` 非空），而不是
/// 独立顶层弹窗；旧实现此处 `parent == null`，红。
#[test]
fn clip_header_right_click_menu_is_in_main_window_tree() {
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let (window, _port, mut plane) = assemble();
    let blocks = window.get_timeline_blocks();
    let (index, clip_id) = (0..blocks.row_count())
        .find_map(|i| {
            let blk = blocks.row_data(i)?;
            let id = blk.clip_ulid.to_string();
            (!id.is_empty()).then_some((i, id))
        })
        .expect("演示工程必须至少有一个带身份的片段");
    let old_label = blocks.row_data(index).expect("片段块").label.to_string();
    let header_id = format!("clip-{clip_id}-header");
    let bounds = node_bounds(&mut plane, 1, &header_id);
    let x = bounds["width"].as_f64().expect("width") / 2.0;
    let y = 6.0_f64.min(bounds["height"].as_f64().expect("height") / 2.0);
    let down = plane.plane().try_line(&request_line(
        2,
        METHOD_DISPATCH_POINTER_DOWN,
        Some(json!({ "elementId": header_id, "xOffset": x, "yOffset": y, "button": "right" })),
    ));
    assert!(!down.is_error(), "片段头右键必须落到真实窗口: {down:?}");
    let up = plane.plane().try_line(&request_line(
        3,
        METHOD_DISPATCH_POINTER_UP,
        Some(json!({ "button": "right" })),
    ));
    assert!(!up.is_error(), "右键松手必须成功: {up:?}");

    let node = plane.plane().try_line(&request_line(
        4,
        METHOD_NODE,
        Some(json!({ "elementId": "arrangement-clip-context-rename" })),
    ));
    assert!(
        !node.is_error(),
        "片段头右键后「重命名片段」必须可寻址: {node:?}"
    );
    let menu = &node.result.expect("有 result")["node"];
    assert_eq!(
        menu["visible"],
        json!(true),
        "菜单项必须在主窗口可见，而不是隐藏的顶层弹窗"
    );
    assert!(
        !menu["parent"].is_null(),
        "菜单项必须挂在主窗口控件树里（Windows UIA 才能枚举）；独立顶层弹窗的 parent 为空"
    );

    find_by_accessible_id(&window, "arrangement-clip-context-rename")
        .expect("菜单项必须可寻址")
        .invoke_accessible_default_action();
    let input = find_by_accessible_id(&window, "arrangement-clip-rename-input")
        .expect("片段头右键也必须到达内联重命名输入");
    assert_eq!(
        input.accessible_value().as_deref(),
        Some(old_label.as_str()),
        "内联输入必须预填当前片段名"
    );
    press_key(&mut plane, 6, "Escape");
    assert!(
        !tree_has(&mut plane, 8, "arrangement-clip-rename-input"),
        "Esc 后内联输入必须关闭"
    );
    assert_eq!(
        blocks.row_data(index).expect("片段块").label,
        old_label,
        "取消不得改名"
    );
}
