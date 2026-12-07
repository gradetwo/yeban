//! T-FIX-257：宏面板的映射编辑**行为**判据（活窗口，一条回调链到底）。
//!
//! ## 本文件要证的句子
//!
//! > 面板的映射编辑入口不是装饰：点"编辑映射"打开编辑器后，建立 / 改绑 / 删除
//! > 三次手势各自**恰好一次**提交，载荷是 `Op::SetMacroMappings`，工程文档随之
//! > 变化；没有一条路径绕过 `Op` 直改模型。
//!
//! ## 判据（同一个 #[test] 里按生产顺序复现）
//!
//! 1. 打开编辑器 ⇒ 候选目标从**当时的工程**投影出来（音量 / 声相 / 发送 / 设备参数），
//!    与 `macro_mapping_choices` 同源；
//! 2. 删除规范样本 lead 轨 Brightness 宏的既有映射 ⇒ 工程里该宏 `mappings` 变空，
//!    提交数 +1；
//! 3. 点"音量" ⇒ 建立一条 `TrackVolume` 映射，种子深度 +6，提交数再 +1；
//! 4. 选中第 0 行再点"声相" ⇒ 改绑为 `TrackPan`，跨单位重种 0.5，提交数再 +1；
//! 5. 删除第 0 行 ⇒ 回到空列表，提交数再 +1。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是线程局部的，且每个线程只能装配一次 ⇒
//! 本文件只有一个 `#[test]`（与 `tests/ui_macro_panel.rs` 同款）。
use std::rc::Rc;

use slint::Model as _;

use yeban_app::bridge::{TrackHeightLayout, ViewState};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_model::project::AutomationTarget;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::tree::ControlTree;
use yeban_ui_test_port::{PointerButton, Size, UiTestPort as _};

const NOW_MS: u64 = 1_700_000_000_000;

fn live_window(project: &YebanProjectV1, track_id: yeban_model::EntityId) -> LivePort<MainWindow> {
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        project,
        30,
        0,
        &TrackHeightLayout::default(),
        Some(&track_id.to_string()),
        &std::collections::HashSet::new(),
    )
    .expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口")
}

fn undo_port(project: &YebanProjectV1) -> Rc<UndoPort> {
    Rc::new(UndoPort::new(
        UndoSession::open("<判据 T-FIX-257>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ))
}

fn brightness_track(project: &YebanProjectV1) -> yeban_model::EntityId {
    project
        .tracks
        .values()
        .find(|track| track.macros.iter().any(|m| m.name == "Brightness"))
        .map(|track| track.id)
        .expect("规范样本必须有 Brightness 宏")
}

fn macro_mappings(
    project: &YebanProjectV1,
    track_id: yeban_model::EntityId,
) -> Vec<yeban_model::project::MacroMapping> {
    project
        .track(&track_id)
        .expect("lead 轨必须在工程里")
        .macros
        .first()
        .expect("lead 轨必须有一个宏")
        .mappings
        .clone()
}

#[test]
fn the_macro_panel_edits_mappings_through_set_macro_mappings() {
    let project = yeban_model::samples::filled_project();
    let track_id = brightness_track(&project);
    assert_eq!(
        macro_mappings(&project, track_id).len(),
        1,
        "前提：规范样本的 Brightness 宏恰有一条映射（设备 0 参数 0）"
    );

    let mut live = live_window(&project, track_id);
    let port = undo_port(&project);
    host::wire_edit_surfaces(live.ui(), &port);
    live.ui().set_selected_track_id(track_id.to_string().into());
    live.ui().set_macro_panel_open(true);

    // ARCH-UI-005 / TEST-SPEC-004: open through the real control and compare
    // pixels inside the static add button, outside meters and playhead regions.
    let closed_json = live
        .refresh_tree(None)
        .expect("closed editor tree")
        .dump_json();
    let tree = ControlTree::from_json(&closed_json).expect("closed editor JSON");
    assert!(tree.find_by_id("macro-0-mappings-edit").is_some());
    assert!(tree.find_by_id("macro-mapping-editor").is_none());
    let before_frame = live.window().capture().expect("closed editor frame");
    live.dispatch_pointer_down("macro-0-mappings-edit", 24.0, 8.0, PointerButton::Left)
        .expect("press the mapping edit button");
    live.dispatch_pointer_up(PointerButton::Left)
        .expect("release the mapping edit button");
    let open_json = live
        .refresh_tree(None)
        .expect("open editor tree")
        .dump_json();
    let tree = ControlTree::from_json(&open_json).expect("open editor JSON");
    let bounds = tree
        .find_by_id("macro-mapping-add")
        .and_then(|node| node.bounds)
        .expect("the add button has visible geometry");
    assert!(tree.find_by_id("macro-mapping-editor").is_some());
    assert!(tree.find_by_id("macro-mapping-target-0").is_some());
    let x = u32::try_from(bounds.x + 4).expect("visible x");
    let y = u32::try_from(bounds.y + 4).expect("visible y");
    let after_frame = live.window().capture().expect("open editor frame");
    let changed = (y..y + 8).any(|row| {
        (x..x + 24).any(|col| before_frame.pixel(col, row) != after_frame.pixel(col, row))
    });
    assert!(
        changed,
        "the add button must render inside its control bounds"
    );
    let closed =
        write_artifact("t2005043-macro-mappings-closed", &before_frame).expect("closed evidence");
    let open = write_artifact("t2005043-macro-mappings-open", &after_frame).expect("open evidence");
    std::fs::write(closed.with_extension("json"), closed_json).expect("closed tree evidence");
    std::fs::write(open.with_extension("json"), open_json).expect("open tree evidence");

    // ① 打开编辑器：候选目标来自当时的工程。
    let ui = live.ui();
    assert_eq!(ui.get_macro_mapping_edit_macro(), 0);
    let keys = ui.get_macro_mapping_target_keys();
    let labels = ui.get_macro_mapping_target_labels();
    assert_eq!(
        keys.row_count(),
        labels.row_count(),
        "候选键与显示名必须同索引集"
    );
    let key_list: Vec<String> = keys.iter().map(|key| key.to_string()).collect();
    assert!(key_list.iter().any(|key| key == "volume"), "候选必须含音量");
    assert!(key_list.iter().any(|key| key == "pan"), "候选必须含声相");
    assert!(
        key_list.iter().any(|key| key.starts_with("device-")),
        "候选必须含设备参数"
    );
    assert_eq!(
        ui.get_macro_mapping_labels().row_count(),
        1,
        "编辑器必须投影出这条既有映射"
    );

    // ② 删除既有映射 ⇒ 工程变空，提交数 +1。
    let before = port.display().commit_count;
    ui.invoke_macro_mapping_remove(0);
    assert_eq!(
        port.display().commit_count,
        before + 1,
        "删除一次手势 = 恰好一次提交"
    );
    assert!(
        macro_mappings(&port.try_project().expect("工程仍可读"), track_id).is_empty(),
        "删除后映射列表必须为空"
    );
    assert_eq!(
        ui.get_macro_mapping_labels().row_count(),
        0,
        "编辑器必须跟着清空"
    );

    // ③ 点"音量" ⇒ 建立 TrackVolume 映射（种子 +6 dB）。
    let before = port.display().commit_count;
    ui.invoke_macro_mapping_target("volume".into());
    assert_eq!(
        port.display().commit_count,
        before + 1,
        "建立一次手势 = 恰好一次提交"
    );
    let added = macro_mappings(&port.try_project().expect("工程仍可读"), track_id);
    assert_eq!(added.len(), 1, "必须恰好建立一条映射");
    assert_eq!(
        added[0].target,
        AutomationTarget::TrackVolume { track_id },
        "目标必须落到展示轨的音量"
    );
    assert!(
        (added[0].depth - 6.0).abs() < f32::EPSILON,
        "dB 目标的种子深度必须是 6.0，实际 {}",
        added[0].depth
    );

    // ④ 选中第 0 行再点"声相" ⇒ 改绑（跨单位重种 0.5）。
    let before = port.display().commit_count;
    ui.invoke_macro_mapping_select(0);
    ui.invoke_macro_mapping_target("pan".into());
    assert_eq!(
        port.display().commit_count,
        before + 1,
        "改绑一次手势 = 恰好一次提交"
    );
    let rebound = macro_mappings(&port.try_project().expect("工程仍可读"), track_id);
    assert_eq!(rebound.len(), 1, "改绑不得增删行");
    assert_eq!(
        rebound[0].target,
        AutomationTarget::TrackPan { track_id },
        "目标必须改绑到声相"
    );
    assert!(
        (rebound[0].depth - 0.5).abs() < f32::EPSILON,
        "跨单位改绑必须重种双极深度 0.5，实际 {}",
        rebound[0].depth
    );

    // ⑤ 删除改绑后的那一行 ⇒ 回到空列表。
    let before = port.display().commit_count;
    ui.invoke_macro_mapping_remove(0);
    assert_eq!(
        port.display().commit_count,
        before + 1,
        "删除一次手势 = 恰好一次提交"
    );
    assert!(
        macro_mappings(&port.try_project().expect("工程仍可读"), track_id).is_empty(),
        "最终映射列表必须为空"
    );

    // ⑥ 收起编辑器：不产生提交。
    let before = port.display().commit_count;
    ui.invoke_macro_mapping_close();
    assert_eq!(ui.get_macro_mapping_edit_macro(), -1);
    assert_eq!(
        port.display().commit_count,
        before,
        "收起编辑器不得提交任何 Op"
    );
}
