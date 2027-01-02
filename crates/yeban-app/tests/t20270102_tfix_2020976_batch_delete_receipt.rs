//! T-FIX-2020976 / ISS-MYBDMNHF-056997：多选轨道批量删除的拒绝与成功回执。
//! 拒绝文案单前缀、只用轨名、中文/英文均不泄露内部 ULID 或英文模型错误；
//! 成功删除 2/3 轨的 toast 与底栏 module-receipt 计数与实删一致；单轨与 undo/redo 回归。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{TrackHeightLayout, ViewState};
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::demo_project;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

type Port = LivePort<MainWindow>;

struct Harness {
    port: Port,
    undo: Rc<UndoPort>,
    track_ids: Vec<yeban_model::EntityId>,
}

fn node_value(port: &mut Port, id: &str) -> String {
    let toast = port.ui().get_toast_message().to_string();
    let status = port.ui().get_module_status_text().to_string();
    let tree = port.refresh_tree(None).expect("tree");
    let Some(node) = tree.find_by_id(id) else {
        panic!("missing {id}; toast={toast:?}; status={status:?}");
    };
    node.value.clone().unwrap_or_else(|| node.label.clone())
}

fn maybe_capture(port: &mut Port, name: &str) {
    let Ok(dir) = std::env::var("YEBAN_T2020976_SCREENSHOT_DIR") else {
        return;
    };
    if dir.trim().is_empty() {
        return;
    }
    let _ = port.refresh_tree(None);
    let png = port.capture_png().expect("capture UI screenshot");
    std::fs::create_dir_all(&dir).expect("screenshot dir");
    let path = std::path::Path::new(&dir).join(name);
    std::fs::write(&path, png).expect("write screenshot");
    println!("screenshot={}", path.display());
}

fn boot() -> Harness {
    let mut project = demo_project();
    // 确定性轨名与冻结预置：0 普通，1/2 冻结，3..5 普通。
    let ids = project.display_track_ids();
    assert!(ids.len() >= 6, "demo tracks: {}", ids.len());
    for (index, id) in ids.iter().enumerate() {
        let track = project.tracks.get_mut(id).expect("track");
        track.frozen = match index {
            1 | 2 => Some(true),
            _ => None,
        };
        let name = match index {
            0 => "OriginalOnly",
            1 => "Narration",
            2 => "Choir",
            3 => "Lead",
            4 => "Pad",
            5 => "Perc",
            _ => "Extra",
        };
        track.name = name.to_owned();
    }
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        yeban_app::bridge::DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        None,
        &std::collections::HashSet::new(),
    )
    .expect("project view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("main window");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    host::apply_language(port.ui(), Language::ZhCn);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("t2020976", "ui-test", project.clone(), 1).expect("undo"),
    ));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    host::wire_clip_scope(port.ui(), Rc::clone(&live_view), Some(Rc::clone(&undo)));
    host::wire_undo(port.ui(), &undo);
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_clip_fade(port.ui(), &undo);
    host::wire_track_select(port.ui(), &undo);
    host::wire_track_strip(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    port.ui().invoke_focus_shortcut_layer();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");
    Harness {
        port,
        undo,
        track_ids: ids,
    }
}

fn track_names(h: &Harness) -> Vec<String> {
    h.undo
        .with_project(|project| {
            project
                .display_track_ids()
                .iter()
                .map(|id| project.tracks[id].name.clone())
                .collect()
        })
        .expect("project")
}

fn project_snapshot(h: &Harness) -> yeban_model::project::YebanProjectV1 {
    h.undo
        .with_project(|project| project.clone())
        .expect("project")
}

fn ctrl_z(h: &Harness) {
    let handled = h.port.ui().invoke_key_action(
        if cfg!(target_os = "macos") {
            "z"
        } else {
            "\u{1a}"
        }
        .into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    assert!(handled, "Ctrl+Z must be handled");
}

fn assert_no_leak(message: &str) {
    assert!(
        !message.contains("批量删除轨道被拒绝：批量删除轨道被拒绝"),
        "duplicate prefix leaked: {message}"
    );
    assert!(
        !message.contains("RemoveTrack") && !message.contains("is not allowed"),
        "internal model error leaked: {message}"
    );
    for id in [
        "01J8Z5Q0R7K3M9X2V4B6N8P1",
        "M0",
        "T1",
        "T2",
        "T3",
        "T4",
        "T5",
        "T6",
    ] {
        assert!(!message.contains(id), "internal id {id} leaked: {message}");
    }
    assert!(
        !message.contains("01MB") && !message.contains("01M0"),
        "26-char ULID leaked: {message}"
    );
}

#[test]
fn batch_delete_frozen_rejection_and_success_receipts_are_localized_and_consistent() {
    yeban_ui_test_port::enable_event_loop_proxy();
    let mut h = boot();
    let before = project_snapshot(&h);
    assert_eq!(
        track_names(&h),
        vec!["OriginalOnly", "Narration", "Choir", "Lead", "Pad", "Perc"]
    );

    // 1) 混选普通轨 + 冻结轨：横幅批量删除被原子拒绝，单前缀 + 轨名 + 中文下一步。
    h.port.ui().invoke_track_select(0);
    h.port.ui().invoke_track_select_range(1);
    assert_eq!(h.port.ui().get_multi_selected_track_count(), 2);
    h.port.ui().invoke_batch_selected_tracks_delete();
    let toast = h.port.ui().get_toast_message().to_string();
    let receipt = node_value(&mut h.port, "module-receipt-text");
    assert_eq!(
        toast, "批量删除轨道被拒绝：轨道「Narration」已冻结，请先解冻",
        "single frozen rejection must use one prefix, track name and Chinese next step"
    );
    assert_eq!(receipt, toast, "bottom module-receipt must match toast");
    assert!(
        h.port.ui().get_show_floating_toast(),
        "rejection must toast"
    );
    assert!(
        h.port.ui().get_toast_is_error(),
        "rejection must be error toast"
    );
    assert_no_leak(&toast);
    assert_eq!(
        project_snapshot(&h),
        before,
        "rejected batch must leave project byte/model-identical"
    );
    assert_eq!(
        h.port.ui().get_multi_selected_track_count(),
        2,
        "rejected batch must keep selection"
    );
    maybe_capture(&mut h.port, "rejection_zh_single.png");

    // 2) 两条冻结轨同批被拒：逐条点名计数，不得只报一条。
    h.port.ui().invoke_track_select(0);
    h.port.ui().invoke_track_select_range(2);
    assert_eq!(h.port.ui().get_multi_selected_track_count(), 3);
    h.port.ui().invoke_batch_selected_tracks_delete();
    let toast = h.port.ui().get_toast_message().to_string();
    let receipt = node_value(&mut h.port, "module-receipt-text");
    assert_eq!(
        toast,
        "批量删除轨道被拒绝：2 条轨道已冻结（Narration、Choir），请先解冻"
    );
    assert_eq!(receipt, toast);
    assert_no_leak(&toast);
    assert_eq!(project_snapshot(&h), before);

    // 3) 切 en-US 复核提示文案：不混中文，不含内部错误/ID，单前缀。
    assert!(host::apply_language(h.port.ui(), Language::EnUs));
    h.port.ui().invoke_batch_selected_tracks_delete();
    let toast_en = h.port.ui().get_toast_message().to_string();
    let receipt_en = node_value(&mut h.port, "module-receipt-text");
    assert_eq!(
        toast_en,
        "Batch track delete was rejected: 2 tracks are frozen (Narration, Choir); unfreeze them first"
    );
    assert_eq!(receipt_en, toast_en);
    assert!(
        !toast_en
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "English receipt must not contain Chinese: {toast_en}"
    );
    assert_eq!(
        toast_en.matches("Batch track delete was rejected:").count(),
        1,
        "English receipt must have exactly one prefix: {toast_en}"
    );
    assert_no_leak(&toast_en);
    maybe_capture(&mut h.port, "rejection_en_multi.png");
    assert!(host::apply_language(h.port.ui(), Language::ZhCn));

    // 4) 通过 Track 菜单/Del 多选入口拒绝：共用同一文案，无双前缀。
    h.port.ui().invoke_track_delete();
    let toast = h.port.ui().get_toast_message().to_string();
    assert_eq!(
        toast,
        "批量删除轨道被拒绝：2 条轨道已冻结（Narration、Choir），请先解冻"
    );
    assert_no_leak(&toast);
    assert_eq!(project_snapshot(&h), before);

    // 5) 成功批量删 2 轨：toast 与底栏回执计数一致，含 Ctrl+Z 提示。
    h.port.ui().invoke_track_select(3);
    h.port.ui().invoke_track_select_range(4);
    assert_eq!(h.port.ui().get_multi_selected_track_count(), 2);
    h.port.ui().invoke_batch_selected_tracks_delete();
    let toast = h.port.ui().get_toast_message().to_string();
    let receipt = node_value(&mut h.port, "module-receipt-text");
    assert_eq!(toast, "已删除 2 条选中轨道（Ctrl+Z 可撤销）");
    assert_eq!(receipt, toast);
    assert!(
        !h.port.ui().get_toast_is_error(),
        "success must be non-error toast"
    );
    assert!(h.port.ui().get_show_floating_toast(), "success must toast");
    assert_eq!(
        track_names(&h),
        vec!["OriginalOnly", "Narration", "Choir", "Perc"]
    );
    assert_eq!(
        h.port.ui().get_multi_selected_track_count(),
        0,
        "successful delete must clear selection"
    );
    maybe_capture(&mut h.port, "success_2_tracks.png");

    // undo 恢复 2 轨；redo 再次删除 2 轨；再 undo 回原位。
    ctrl_z(&h);
    assert_eq!(
        track_names(&h),
        vec!["OriginalOnly", "Narration", "Choir", "Lead", "Pad", "Perc"],
        "one undo restores both deleted tracks"
    );
    h.port.ui().invoke_redo_step();
    assert_eq!(
        track_names(&h),
        vec!["OriginalOnly", "Narration", "Choir", "Perc"],
        "redo reapplies both deleted tracks"
    );
    ctrl_z(&h);
    assert_eq!(
        track_names(&h),
        vec!["OriginalOnly", "Narration", "Choir", "Lead", "Pad", "Perc"]
    );

    // 6) 通过 Track 菜单入口成功批量删 3 轨：计数与实删一致。
    h.port.ui().invoke_track_select(3);
    h.port.ui().invoke_track_select_range(5);
    assert_eq!(h.port.ui().get_multi_selected_track_count(), 3);
    h.port.ui().invoke_track_delete();
    let toast = h.port.ui().get_toast_message().to_string();
    let receipt = node_value(&mut h.port, "module-receipt-text");
    assert_eq!(toast, "已删除 3 条选中轨道（Ctrl+Z 可撤销）");
    assert_eq!(receipt, toast);
    assert_eq!(track_names(&h), vec!["OriginalOnly", "Narration", "Choir"]);
    ctrl_z(&h);
    assert_eq!(
        track_names(&h),
        vec!["OriginalOnly", "Narration", "Choir", "Lead", "Pad", "Perc"],
        "undo restores all three deleted tracks"
    );

    // 7) 单轨删除回归：既有单轨完成回执与 undo 不变。
    h.port.ui().invoke_track_select(5);
    h.port.ui().invoke_track_delete();
    let toast = h.port.ui().get_toast_message().to_string();
    let receipt = node_value(&mut h.port, "module-receipt-text");
    assert_eq!(toast, "已删除轨道「Perc」（Ctrl+Z 可撤销）");
    assert_eq!(receipt, toast);
    assert_eq!(
        track_names(&h),
        vec!["OriginalOnly", "Narration", "Choir", "Lead", "Pad"]
    );
    ctrl_z(&h);
    assert_eq!(
        track_names(&h),
        vec!["OriginalOnly", "Narration", "Choir", "Lead", "Pad", "Perc"]
    );
    assert_eq!(
        project_snapshot(&h),
        before,
        "undo chain must return to the exact original project"
    );

    // 8) 冻结轨自身被单独选为多选成员且只选一条冻结轨时也不泄露内部 ID。
    let frozen_id = h.track_ids[1];
    h.port.ui().invoke_track_select(1);
    h.port.ui().invoke_track_select_range(1);
    h.port.ui().invoke_batch_selected_tracks_delete();
    let toast = h.port.ui().get_toast_message().to_string();
    assert_eq!(
        toast,
        "批量删除轨道被拒绝：轨道「Narration」已冻结，请先解冻"
    );
    assert_no_leak(&toast);
    assert!(!toast.contains(&frozen_id.to_string()));
    assert_eq!(project_snapshot(&h), before);
}
