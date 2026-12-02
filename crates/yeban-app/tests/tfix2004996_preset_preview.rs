//! T-FIX-2004996：内联「更换音色」预设选择的试听 / 确认 / 提示判据。
//!
//! ① 契约面：列表必须分组、每行有独立试听，且选择不再直接应用。
//! ② 行为面：`track-instrument-preview` 不写工程；`track-instrument-apply` 才写，
//!    并且回执同时含预置显示名与实际设备名。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::Permission;

/// 契约面：分组标题、逐行试听键、确认条（预置名 + 当前设备名）都在源码里。
#[test]
fn preset_picker_groups_previews_and_confirms_with_both_names() {
    let panel = std::fs::read_to_string("ui/left_panel.slint").expect("left_panel");
    let app = std::fs::read_to_string("ui/app.slint").expect("app.slint");
    let host = std::fs::read_to_string("src/host.rs").expect("host.rs");

    assert!(panel.contains("乐器音色（选择后可先试听）"), "缺乐器分组");
    assert!(panel.contains("插入效果器"), "缺效果器分组");
    assert!(panel.contains("preset-preview-"), "缺逐行试听键");
    assert!(panel.contains("确认应用预置："), "确认条缺预置名");
    assert!(panel.contains("当前设备："), "确认条缺实际设备名");
    assert!(panel.contains("preset-confirm-apply"), "缺确认应用键");
    assert!(
        app.contains("callback track-instrument-preview(int, string);"),
        "MainWindow 缺 preview 回调"
    );
    assert!(
        app.contains("callback track-instrument-apply(int, string, string);"),
        "MainWindow 缺 apply 回调"
    );
    assert!(
        host.contains("on_track_instrument_preview")
            && host.contains("on_track_instrument_apply")
            && host.contains("已应用预置“"),
        "宿主缺试听/确认应用回执"
    );
}

/// 行为面：试听不改指纹；确认应用改指纹，并同时报预置与实际设备。
#[test]
fn preview_does_not_touch_the_project_and_apply_reports_both_names() {
    const NOW: u64 = 1_760_000_000_000;
    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<t2004996>", "yeban-app", project.clone(), NOW).expect("会话"),
    ));
    let opts = LiveWiringOptions {
        permission: Permission::Interactive,
        console_tab: 0,
        save_path: None,
        engine_quanta: 4,
        undo: Some(Rc::clone(&port)),
        proposal_source: yeban_app::proposals::ProposalSource::none(),
    };
    let live = build_live_ui_with(&project, &opts).expect("活窗口");
    let ui = ComponentHandle::clone_strong(live.ui());
    let before = port.fingerprint().expect("起始指纹");

    ui.invoke_track_instrument_preview(1, "synth:hollow".into());
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(before.as_str()),
        "试听不得改工程"
    );
    let preview_status = ui.get_module_status().to_string();
    assert!(preview_status.contains("试听预置"), "试听回执缺预置");
    assert!(
        preview_status.contains("预览不改变当前工程"),
        "试听回执必须说明不改工程"
    );

    ui.invoke_track_instrument_apply(1, "synth:hollow".into(), "空灵合成 Pad (Hollow)".into());
    let after = port.fingerprint().expect("应用后指纹");
    assert_ne!(after, before, "确认应用必须写工程");
    let applied = ui.get_module_status().to_string();
    assert!(
        applied.contains("已应用预置“空灵合成 Pad (Hollow)”"),
        "应用回执缺预置显示名: {applied}"
    );
    assert!(
        applied.contains("实际设备“Hollow Lead”"),
        "应用回执缺实际设备名: {applied}"
    );
}
