//! T-FIX-2021108 (ISS-MYC2W0PH-50FA57): localized main-window controls at 150% DPI
//! must stay inside their containers, wrap or clearly ellide with full accessible label,
//! and must not overlap adjacent controls.
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use yeban_app::bridge::{
    BuiltinEffect, DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState, builtin_effect_device,
};
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size};

const WINDOW_W: u32 = 2244;
const WINDOW_H: u32 = 999;
const SCALE: f32 = 1.5;
const LOGICAL_W: f32 = WINDOW_W as f32 / SCALE;
const LOGICAL_H: f32 = WINDOW_H as f32 / SCALE;

fn pump_for(d: Duration) {
    let start = std::time::Instant::now();
    while start.elapsed() < d {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
    }
}

fn boot() -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let mut project = yeban_model::samples::filled_project();
    let mut names = ["OriginalOnly", "Narration", "Motif"].into_iter();
    for track in project.tracks.values_mut() {
        if track.kind != yeban_model::TrackKind::Master
            && let Some(name) = names.next()
        {
            track.name = name.to_owned();
        }
    }
    let lead = project
        .tracks
        .values_mut()
        .find(|t| t.name == "OriginalOnly")
        .expect("OriginalOnly track");
    lead.devices = vec![
        builtin_effect_device(BuiltinEffect::Reverb).expect("Reverb"),
        builtin_effect_device(BuiltinEffect::Delay).expect("Delay"),
        builtin_effect_device(BuiltinEffect::Eq).expect("EQ"),
    ];
    let lead_id = lead.id.to_canonical_string();
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        Some(&lead_id),
        &HashSet::new(),
    )
    .expect("view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new_with_scale(
        Size::new(WINDOW_W, WINDOW_H),
        SCALE,
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("LivePort");
    {
        let ui = port.ui();
        host::apply_language(ui, Language::ZhCn);
        host::apply_view(ui, &view, LOGICAL_W, 0.0);
        ui.set_selected_track_id(lead_id.as_str().into());
        ui.set_window_h(LOGICAL_H);
        ui.set_show_control_room(true);
        ui.set_control_room_width(200.0);
        ui.set_show_lower_dock(true);
        ui.set_lower_dock_height(320.0);
        ui.invoke_apply_dock_tab("devices".into());
    }
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("i18n-ui-overflow-fix", "test", project.clone(), 1).expect("undo"),
    ));
    host::wire_device_rack(port.ui(), &undo);
    pump_for(Duration::from_millis(80));
    let _ = port.window().capture().expect("capture");
    let _ = port.refresh_tree(None).expect("tree");
    (port, undo)
}

fn switch_lang(port: &mut LivePort<MainWindow>, undo: &Rc<UndoPort>, lang: Language) {
    assert!(host::apply_language(port.ui(), lang));
    host::reproject_now(port.ui(), undo);
    pump_for(Duration::from_millis(80));
    let _ = port.window().capture().expect("capture after lang");
    let _ = port.refresh_tree(None).expect("tree after lang");
}

fn right(r: &yeban_ui_test_port::Rect) -> i64 {
    r.x as i64 + r.width as i64
}

fn bottom(r: &yeban_ui_test_port::Rect) -> i64 {
    r.y as i64 + r.height as i64
}

fn inside(child: &yeban_ui_test_port::Rect, parent: &yeban_ui_test_port::Rect) -> bool {
    child.x >= parent.x - 1
        && child.y >= parent.y - 1
        && right(child) <= right(parent) + 1
        && bottom(child) <= bottom(parent) + 1
}

#[test]
fn localized_main_window_controls_fit_without_overlap_or_hard_clip() {
    let (mut port, undo) = boot();
    for lang in Language::ALL {
        switch_lang(&mut port, &undo, lang);
        let tree = port.refresh_tree(None).expect("tree");
        let get = |id: &str| {
            tree.find_by_id(id)
                .unwrap_or_else(|| panic!("{lang:?}: missing accessible node {id}"))
                .bounds
                .unwrap_or_else(|| panic!("{lang:?}: missing bounds for {id}"))
        };

        // --- Control room: A/B and master output inside the logical window ---
        for (button_id, label_id) in [
            ("control-room-monitor-a", "control-room-monitor-a-label"),
            ("control-room-monitor-b", "control-room-monitor-b-label"),
            (
                "control-room-master-output",
                "control-room-master-output-label",
            ),
        ] {
            let button = get(button_id);
            let label = get(label_id);
            assert!(
                button.x >= 0 && right(&button) <= LOGICAL_W as i64,
                "{lang:?}: {button_id} overflows window: {button:?} logical_w={LOGICAL_W}"
            );
            assert!(
                inside(&label, &button),
                "{lang:?}: {label_id} leaves its control: label={label:?} control={button:?}"
            );
            assert!(
                label.height >= 12 && label.width > 0,
                "{lang:?}: {label_id} has no readable bounds: {label:?}"
            );
        }

        // --- Routing header/buttons: title full width, labels wrap inside buttons ---
        let panel = get("track-routing-panel");
        let title = get("track-routing-title");
        assert!(
            inside(&title, &panel),
            "{lang:?}: routing title leaves panel: {title:?} {panel:?}"
        );
        assert!(
            title.width >= 140,
            "{lang:?}: routing title width too narrow for localized text: {title:?}"
        );
        for button_id in [
            "track-create-midi-button",
            "track-create-audio-button",
            "track-create-aux-button",
            "track-delete-button",
        ] {
            let button = get(button_id);
            assert!(
                inside(&button, &panel),
                "{lang:?}: {button_id} leaves panel: {button:?} {panel:?}"
            );
        }
        for label_id in [
            "track-create-midi-label",
            "track-create-audio-label",
            "track-create-aux-label",
            "track-delete-label",
        ] {
            let label = get(label_id);
            let button_id = label_id.replace("-label", "-button");
            let button = get(&button_id);
            assert!(
                inside(&label, &button),
                "{lang:?}: {label_id} leaves its button: label={label:?} button={button:?}"
            );
            assert!(
                label.height >= 20,
                "{lang:?}: {label_id} clipped to one-line height: {label:?}"
            );
        }

        // --- Send create row: button/label wrap, picker does not overlap or overflow ---
        let send_button = get("send-create-button");
        let send_label = get("send-create-label");
        let picker = get("send-destination-picker");
        let send_strip = get("send-strip");
        assert!(
            inside(&send_button, &send_strip),
            "{lang:?}: send-create-button leaves send strip: {send_button:?} {send_strip:?}"
        );
        assert!(
            inside(&send_label, &send_button),
            "{lang:?}: send-create-label leaves button: {send_label:?} {send_button:?}"
        );
        assert!(
            inside(&picker, &send_strip),
            "{lang:?}: send picker leaves strip: {picker:?} {send_strip:?}"
        );
        assert!(
            right(&send_button) <= picker.x as i64,
            "{lang:?}: send button overlaps picker: button={send_button:?} picker={picker:?}"
        );

        // --- Device card: bypass switch and title do not overlap; bypass label stays inside ---
        let card = get("device-0-card");
        let device_name = get("device-0-name");
        let bypass_switch = get("device-0-bypass-switch");
        let bypass_label = get("device-0-bypass-label");
        assert!(
            card.height >= 160,
            "{lang:?}: device card collapsed, height={}",
            card.height
        );
        assert!(
            right(&bypass_switch) <= device_name.x as i64,
            "{lang:?}: bypass overlaps device title: bypass={bypass_switch:?} title={device_name:?}"
        );
        assert!(
            inside(&bypass_label, &bypass_switch),
            "{lang:?}: bypass label spills out of switch: label={bypass_label:?} switch={bypass_switch:?}"
        );
        assert!(
            bypass_label.width >= 30,
            "{lang:?}: bypass label has no readable width: {bypass_label:?}"
        );
        assert!(
            send_strip.height >= 190,
            "{lang:?}: send strip collapsed, height={}",
            send_strip.height
        );

        if matches!(lang, Language::RuRu | Language::EsEs | Language::EnUs) {
            port.window().request_redraw();
            let shot = port
                .window()
                .capture()
                .expect("capture localized full-size screenshot");
            write_artifact(&format!("i18n-ui-overflow-{lang:?}-150pct"), &shot)
                .expect("write screenshot artifact");
        }
    }

    // One-step send creation (auto-create aux return): the longest send button copy
    // must wrap inside the widened button without clipping or overlapping the picker.
    for lang in Language::ALL {
        switch_lang(&mut port, &undo, lang);
        port.ui().set_send_create_onestep(true);
        pump_for(Duration::from_millis(40));
        let tree = port.refresh_tree(None).expect("onestep tree");
        let get = |id: &str| {
            tree.find_by_id(id)
                .unwrap_or_else(|| panic!("{lang:?} onestep: missing {id}"))
                .bounds
                .unwrap_or_else(|| panic!("{lang:?} onestep: missing bounds for {id}"))
        };
        let send_button = get("send-create-button");
        let send_label = get("send-create-label");
        let picker = get("send-destination-picker");
        let send_strip = get("send-strip");
        assert!(
            inside(&send_button, &send_strip),
            "{lang:?} onestep: send button leaves strip: {send_button:?} {send_strip:?}"
        );
        assert!(
            inside(&send_label, &send_button),
            "{lang:?} onestep: send label leaves button: {send_label:?} {send_button:?}"
        );
        assert!(
            send_label.height >= 32,
            "{lang:?} onestep: send label height clipped: {send_label:?}"
        );
        assert!(
            right(&send_button) <= picker.x as i64,
            "{lang:?} onestep: send button overlaps picker: {send_button:?} {picker:?}"
        );
        if matches!(lang, Language::RuRu | Language::EsEs | Language::EnUs) {
            port.window().request_redraw();
            let shot = port.window().capture().expect("capture onestep screenshot");
            write_artifact(&format!("i18n-ui-overflow-onestep-{lang:?}-150pct"), &shot)
                .expect("write onestep screenshot artifact");
        }
    }
    port.ui().set_send_create_onestep(false);

    // Control room full-height view with the bottom dock hidden: verify A/B and the
    // master-output strip are all visible together in the logical window.
    port.ui().set_show_lower_dock(false);
    switch_lang(&mut port, &undo, Language::RuRu);
    let tree = port.refresh_tree(None).expect("control-room tree");
    for (button_id, label_id) in [
        ("control-room-monitor-a", "control-room-monitor-a-label"),
        ("control-room-monitor-b", "control-room-monitor-b-label"),
        (
            "control-room-master-output",
            "control-room-master-output-label",
        ),
    ] {
        let button = tree
            .find_by_id(button_id)
            .and_then(|n| n.bounds)
            .expect(button_id);
        let label = tree
            .find_by_id(label_id)
            .and_then(|n| n.bounds)
            .expect(label_id);
        assert!(
            button.x >= 0
                && right(&button) <= LOGICAL_W as i64
                && button.y >= 0
                && bottom(&button) <= LOGICAL_H as i64,
            "RuRu control-room {button_id} outside window: {button:?}"
        );
        assert!(
            inside(&label, &button),
            "RuRu {label_id} outside {button_id}: {label:?} {button:?}"
        );
    }
    let shot = port
        .window()
        .capture()
        .expect("capture control-room full-size screenshot");
    write_artifact("i18n-ui-overflow-RuRu-control-room-150pct", &shot)
        .expect("write control-room screenshot artifact");
}
