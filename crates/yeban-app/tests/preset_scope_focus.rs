//! T-FIX-2005458：预制保存作用域与名称输入鼠标聚焦。
//!
//! 纯函数判据钉住作用域选择；源码守卫钉住 GUI 不再硬编码 Instrument、
//! 且名称栏有显式取焦入口（活窗口输入由 CI 判据覆盖）。
//!
//! ⚠ 本文件是否在本机执行见回执；AGENTS.md §5 把 app test 判绿交给 CI。

use yeban_app::host::preset_scope_for_track;
use yeban_model::preset::PresetScope;
use yeban_model::project::{SamplerBinding, TrackV3};

#[test]
fn no_sampler_means_track_scope() {
    assert_eq!(
        preset_scope_for_track(&TrackV3::default()),
        PresetScope::Track
    );
}

#[test]
fn portable_sampler_without_devices_keeps_instrument_scope() {
    let track = TrackV3 {
        sampler: Some(SamplerBinding {
            path: "factory/piano.sfz".to_owned(),
            note_octave_override: None,
        }),
        ..TrackV3::default()
    };
    assert_eq!(preset_scope_for_track(&track), PresetScope::Instrument);
}

#[test]
fn save_uses_actual_scope_and_name_field_takes_mouse_focus() {
    let host = include_str!("../src/host.rs");
    assert!(
        host.contains("pub fn preset_scope_for_track"),
        "宿主必须按轨的实际内容选作用域"
    );
    assert!(
        host.contains("!track.devices.is_empty()"),
        "效果器链必须落 Track 快照，否则存出的预制没有 devices"
    );
    assert!(
        host.contains("let scope = project\n                .track(&track_id)\n                .map(preset_scope_for_track)"),
        "保存路径不得再硬编码 Instrument"
    );
    let ui = include_str!("../ui/dialogs/preset_library.slint");
    assert!(
        ui.contains("preset-name-touch := TouchArea"),
        "名称栏必须有鼠标取焦 TouchArea"
    );
    assert!(
        ui.contains("clicked => { preset-name-input.focus(); }"),
        "点名称栏必须把焦点交给输入框"
    );
}
