//! T-FIX-2021011 (ISS-MYBMORBV-8FAC25): audio clip waveform / sample editor
//! entry points. Double-clicking an audio clip (looped and non-looped),
//! pressing E, invoking the View menu command, clicking the bottom dock
//! editor tab, and the clip context-menu command must all open the bottom
//! waveform editor; MIDI double-click must keep opening the piano roll; and
//! unavailable entries (MIDI explicit open / no selection) must report a loud
//! error instead of silently doing nothing.
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270102_tfix_2021011_waveform_editor_entry`

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::str::FromStr as _;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::{DEFAULT_TICKS_PER_PIXEL, TrackHeightLayout, ViewState};
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{ClipContent, ClipPlacement, LoopConfig};
use yeban_model::samples::{demo_project, demo_project_assets};
use yeban_model::{EntityId, TrackKind};
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    audio_loop: EntityId,
    audio_plain: EntityId,
    midi_clip: EntityId,
    _midi: host::MidiInState,
}

fn ulid(n: u64) -> EntityId {
    EntityId::from_str(&format!("01MA{n:022}")).expect("ULID")
}

fn boot() -> Harness {
    let mut project = demo_project();
    let audio_template = project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .cloned()
        .expect("demo project must have an audio clip template");
    let midi_template = project
        .clip_pool
        .values()
        .find(|entry| matches!(entry.content, ClipContent::Midi { .. }))
        .cloned()
        .expect("demo project must have a MIDI clip template");
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    let display_ids = project.display_track_ids();
    assert!(display_ids.len() >= 4, "fixture needs at least 3 tracks");
    let audio_loop_track = display_ids[0];
    let audio_plain_track = display_ids[1];
    let midi_track = display_ids[2];

    let audio_loop_pool = ulid(5101);
    let audio_plain_pool = ulid(5102);
    let midi_pool = ulid(5103);
    let audio_loop = ulid(5201);
    let audio_plain = ulid(5202);
    let midi_clip = ulid(5203);

    let mut audio_loop_entry = audio_template.clone();
    audio_loop_entry.id = audio_loop_pool;
    audio_loop_entry.name = "AudioLoopClip".to_owned();
    project
        .clip_pool
        .insert(audio_loop_pool, audio_loop_entry.clone());

    let mut audio_plain_entry = audio_template;
    audio_plain_entry.id = audio_plain_pool;
    audio_plain_entry.name = "AudioPlainClip".to_owned();
    project
        .clip_pool
        .insert(audio_plain_pool, audio_plain_entry);

    let mut midi_entry = midi_template;
    midi_entry.id = midi_pool;
    midi_entry.name = "MidiClip".to_owned();
    project.clip_pool.insert(midi_pool, midi_entry);

    {
        let track = project.tracks.get_mut(&audio_loop_track).expect("track 0");
        track.kind = TrackKind::Audio;
        track.name = "AudioLoopTrack".to_owned();
        track.clips.insert(
            audio_loop,
            ClipPlacement {
                id: audio_loop,
                clip_id: audio_loop_pool,
                start_tick: 0,
                duration_ticks: 1920,
                loop_config: LoopConfig {
                    enabled: true,
                    start_tick: 0,
                    end_tick: 960,
                },
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
    }
    {
        let track = project.tracks.get_mut(&audio_plain_track).expect("track 1");
        track.kind = TrackKind::Audio;
        track.name = "AudioPlainTrack".to_owned();
        track.clips.insert(
            audio_plain,
            ClipPlacement {
                id: audio_plain,
                clip_id: audio_plain_pool,
                start_tick: 1920,
                duration_ticks: 1920,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
    }
    {
        let track = project.tracks.get_mut(&midi_track).expect("track 2");
        track.kind = TrackKind::Midi;
        track.name = "MidiTrack".to_owned();
        track.clips.insert(
            midi_clip,
            ClipPlacement {
                id: midi_clip,
                clip_id: midi_pool,
                start_tick: 0,
                duration_ticks: 1920,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
    }

    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        DEFAULT_TICKS_PER_PIXEL,
        yeban_app::automation::AUTOMATION_CURSOR_TICK,
        &TrackHeightLayout::default(),
        None,
        &HashSet::new(),
    )
    .expect("project view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_view(port.ui(), &view, 1600.0, 0.0);
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "tfix-2021011-waveform-editor",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live view"),
    ));
    host::wire_clip_scope(port.ui(), Rc::clone(&live_view), Some(Rc::clone(&undo)));
    host::wire_undo(port.ui(), &undo);
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_track_select(port.ui(), &undo);
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(NoPicker),
    );
    port.ui().invoke_focus_shortcut_layer();
    port.ui().set_show_lower_dock(false);
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("initial tree");
    Harness {
        port,
        undo,
        audio_loop,
        audio_plain,
        midi_clip,
        _midi: midi,
    }
}

fn click_node(h: &mut Harness, id: &str, button: PointerEventButton) {
    let tree = h.port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("node {id} missing from accessibility tree"));
    let b = node.bounds.expect("node bounds");
    let pos = LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    );
    h.port.window().pointer_down(pos, button);
    h.port.window().pointer_up(pos, button);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after click");
}

fn double_click_node(h: &mut Harness, id: &str) {
    let tree = h.port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("node {id} missing from accessibility tree"));
    let b = node.bounds.expect("node bounds");
    let pos = LogicalPosition::new(
        b.x as f32 + b.width as f32 / 2.0,
        b.y as f32 + b.height as f32 / 2.0,
    );
    h.port.window().pointer_down(pos, PointerEventButton::Left);
    h.port.window().pointer_up(pos, PointerEventButton::Left);
    h.port.window().pointer_down(pos, PointerEventButton::Left);
    h.port.window().pointer_up(pos, PointerEventButton::Left);
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree after double click");
}

#[test]
fn waveform_editor_entry_points_and_midi_no_regression() {
    let mut h = boot();
    // Let the session waveform pump analyze the demo audio so the screenshot
    // shows real peaks when decoding succeeds (placeholder status otherwise).
    for _ in 0..40 {
        host::pump_waveform_analysis(h.port.ui(), &h.undo);
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    host::pump_waveform_analysis(h.port.ui(), &h.undo);
    let audio_loop_node = format!("clip-{}-body", h.audio_loop);
    let audio_plain_node = format!("clip-{}-body", h.audio_plain);
    let midi_node = format!("clip-{}-body", h.midi_clip);

    // 1) Looped audio clip double-click opens the bottom waveform editor.
    double_click_node(&mut h, &audio_loop_node);
    assert!(
        h.port.ui().get_show_lower_dock(),
        "audio double-click must open the lower dock"
    );
    assert_eq!(
        h.port.ui().get_console_tab(),
        0,
        "editor tab must be active"
    );
    assert!(
        h.port.ui().get_waveform_editor_active(),
        "audio double-click must activate the waveform editor surface"
    );
    assert_eq!(
        h.port.ui().get_waveform_editor_clip_ulid().as_str(),
        h.audio_loop.to_string()
    );
    assert!(
        h.port.ui().get_waveform_editor_open(),
        "waveform-editor-open must be true after double-clicking audio"
    );
    let tree = h
        .port
        .refresh_tree(None)
        .expect("tree with waveform editor");
    let panel = tree
        .find_by_id("waveform-editor-panel")
        .expect("waveform editor panel must be visible after double-clicking audio");
    let bounds = panel.bounds.expect("panel bounds");
    assert!(
        bounds.width > 0 && bounds.height > 0,
        "waveform editor panel must be visible: {bounds:?}"
    );
    assert!(
        tree.find_by_id("waveform-editor-canvas").is_some(),
        "waveform peak canvas must be visible"
    );
    assert!(
        tree.find_by_id("waveform-editor-status").is_some(),
        "waveform status disclosure must be visible"
    );
    assert!(
        tree.find_by_id("piano-roll").is_none(),
        "piano roll must not cover the waveform editor for audio clips"
    );
    let title = h.port.ui().get_waveform_editor_title().to_string();
    assert!(
        title.contains("AudioLoopClip") && title.contains("AudioLoopTrack"),
        "panel title must name clip and track: {title}"
    );
    let status = h.port.ui().get_waveform_editor_status().to_string();
    assert!(
        status.contains("波形"),
        "panel status must disclose waveform state: {status}"
    );
    let toast = h.port.ui().get_toast_message().to_string();
    assert!(
        h.port.ui().get_show_floating_toast() && toast.contains("波形编辑器"),
        "opening waveform editor must give a visible toast receipt: {toast}"
    );

    // Full-size screenshot evidence for the visible editor entry.
    let shot = h
        .port
        .window()
        .capture()
        .expect("capture waveform editor screenshot");
    let shot_path = write_artifact("t20270102_tfix_2021011_waveform_editor", &shot)
        .expect("write screenshot artifact");
    println!("screenshot={}", shot_path.display());

    // 2) Non-looped audio clip double-click also opens the waveform editor.
    h.port.ui().set_show_lower_dock(false);
    double_click_node(&mut h, &audio_plain_node);
    assert!(h.port.ui().get_waveform_editor_active());
    assert_eq!(
        h.port.ui().get_waveform_editor_clip_ulid().as_str(),
        h.audio_plain.to_string()
    );
    assert!(h.port.ui().get_waveform_editor_open());
    let tree = h.port.refresh_tree(None).expect("tree after plain audio");
    assert!(
        tree.find_by_id("waveform-editor-panel").is_some(),
        "non-looped audio clip must also open waveform editor"
    );

    // 3) MIDI clip double-click keeps the old piano-roll behaviour (no regression).
    h.port.ui().set_show_lower_dock(false);
    double_click_node(&mut h, &midi_node);
    assert!(
        !h.port.ui().get_waveform_editor_active(),
        "MIDI double-click must not activate the audio waveform editor"
    );
    assert!(h.port.ui().get_show_lower_dock());
    assert_eq!(h.port.ui().get_console_tab(), 0);
    let tree = h
        .port
        .refresh_tree(None)
        .expect("tree after MIDI double-click");
    assert!(
        tree.find_by_id("piano-roll").is_some(),
        "MIDI double-click must still show the piano roll"
    );
    assert!(
        tree.find_by_id("waveform-editor-panel").is_none(),
        "waveform editor must stay hidden for MIDI clips"
    );

    // 4) Explicit waveform entry on MIDI is unavailable and must be loud.
    click_node(&mut h, &midi_node, PointerEventButton::Left);
    h.port.ui().set_show_lower_dock(false);
    h.port.window().request_redraw();
    h.port.ui().invoke_command_execute("tab-waveform".into());
    assert!(
        !h.port.ui().get_waveform_editor_active(),
        "MIDI clip must not open waveform editor"
    );
    let toast = h.port.ui().get_toast_message().to_string();
    assert!(
        h.port.ui().get_toast_is_error()
            && h.port.ui().get_show_floating_toast()
            && toast.contains("波形编辑器")
            && toast.contains("MIDI"),
        "unavailable waveform entry must report a loud error toast: {toast}"
    );

    // 5) E key on a selected audio clip opens the waveform editor (even when dock is hidden).
    click_node(&mut h, &audio_plain_node, PointerEventButton::Left);
    h.port.ui().set_show_lower_dock(false);
    h.port.ui().set_console_tab(2);
    h.port.ui().set_last_edit_surface("arrangement".into());
    h.port.ui().invoke_focus_shortcut_layer();
    let handled = h
        .port
        .ui()
        .invoke_key_action("e".into(), false, false, false, false);
    assert!(handled, "E key must be accepted");
    h.port.window().request_redraw();
    assert!(h.port.ui().get_show_lower_dock());
    assert_eq!(h.port.ui().get_console_tab(), 0);
    assert!(h.port.ui().get_waveform_editor_active());
    assert_eq!(
        h.port.ui().get_waveform_editor_clip_ulid().as_str(),
        h.audio_plain.to_string()
    );
    let tree = h.port.refresh_tree(None).expect("tree after E key");
    assert!(
        tree.find_by_id("waveform-editor-panel").is_some(),
        "E key must open the waveform editor panel"
    );

    // 6) Bottom dock editor tab click re-opens the waveform surface for audio selection.
    h.port.ui().invoke_apply_dock_tab("mixer".into());
    h.port.window().request_redraw();
    let _ = h.port.refresh_tree(None).expect("tree on mixer tab");
    click_node(&mut h, "dock-tab-pianoroll", PointerEventButton::Left);
    assert_eq!(h.port.ui().get_console_tab(), 0);
    assert!(h.port.ui().get_waveform_editor_active());
    let tree = h
        .port
        .refresh_tree(None)
        .expect("tree after dock tab click");
    assert!(
        tree.find_by_id("waveform-editor-panel").is_some(),
        "dock editor tab must reach the waveform editor for audio clips"
    );

    // 7) View menu command and clip context-menu command both route to the same opener.
    h.port.ui().set_show_lower_dock(false);
    h.port.ui().invoke_command_execute("tab-waveform".into());
    assert!(h.port.ui().get_waveform_editor_open());
    h.port.ui().set_show_lower_dock(false);
    h.port
        .ui()
        .invoke_command_execute("clip-open-waveform-editor".into());
    assert!(h.port.ui().get_waveform_editor_open());
    let tree = h.port.refresh_tree(None).expect("tree after menu commands");
    assert!(tree.find_by_id("waveform-editor-panel").is_some());

    // 8) Empty selection explicit open is loud rather than silently ignored.
    host::apply_clip_selection_with_region(h.port.ui(), &[], "", None);
    h.port.ui().set_show_lower_dock(false);
    h.port.ui().invoke_command_execute("tab-waveform".into());
    let toast = h.port.ui().get_toast_message().to_string();
    assert!(
        h.port.ui().get_toast_is_error() && toast.contains("没有选中"),
        "no-selection waveform open must report a loud error: {toast}"
    );
    let _ = &h.undo;
}
