//! T-FIX-2005429：主输出静音的判据（工程落点 / 撤销 / 导出旁通）。
//!
//! 纯函数部分钉住导出旁通；源码守卫部分钉住下坞按钮、可撤销回调、
//! elements 注册表与指定判据的接线（活窗口与撤销由 CI 执行）。
//!
//! ⚠ 本文件是否在本机执行见回执；AGENTS.md §5 把 app test 判绿交给 CI。

use yeban_app::export_wav::unmute_master_for_export;

#[test]
fn export_bypasses_master_mute_without_touching_other_tracks() {
    let mut project = yeban_model::samples::filled_project();
    let master_id = project.master_bus_track_id;
    project.tracks.get_mut(&master_id).expect("主总线").mute = true;
    let before_others: Vec<_> = project
        .tracks
        .iter()
        .filter(|(id, _)| **id != master_id)
        .map(|(id, track)| (*id, track.mute))
        .collect();

    let export_project = unmute_master_for_export(&project).expect("主静音工程须旁通");
    assert!(
        !export_project.tracks.get(&master_id).expect("主总线").mute,
        "导出工程里主总线必须未静音"
    );
    assert!(
        project.tracks.get(&master_id).expect("主总线").mute,
        "原工程不能被改"
    );
    let after_others: Vec<_> = export_project
        .tracks
        .iter()
        .filter(|(id, _)| **id != master_id)
        .map(|(id, track)| (*id, track.mute))
        .collect();
    assert_eq!(before_others, after_others, "旁通只动主总线 mute");
}

#[test]
fn unmuted_project_needs_no_clone() {
    let project = yeban_model::samples::filled_project();
    assert!(unmute_master_for_export(&project).is_none());
}

#[test]
fn mute_button_undo_and_export_bypass_are_wired() {
    let dock = include_str!("../ui/lower_dock.slint");
    assert!(dock.contains("accessible-id: \"dock-master-mute\""));
    assert!(dock.contains("accessible-checked: root.master-mute"));
    assert!(dock.contains("root.execute-action(\"master-mute-toggle\")"));
    assert!(dock.contains("总输出静音： 监听与电平表归零，导出自动旁通"));
    assert!(!dock.contains("电平表仍显示信号"));

    let app = include_str!("../ui/app.slint");
    assert!(app.contains("master-mute: root.master-mute;"));

    let elements = include_str!("../src/elements.rs");
    assert!(elements.contains("\"dock-master-mute\""));

    let host = include_str!("../src/host.rs");
    assert!(host.contains("\"master-mute-toggle\" => ui.invoke_mixer_master_mute_toggle()"));

    let export = include_str!("../src/export_wav.rs");
    assert!(export.contains("pub fn unmute_master_for_export"));
    assert!(export.contains("let unmuted = unmute_master_for_export(project);"));
}
