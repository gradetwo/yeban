//! T-FIX-2020947 (ISS-MYB9D66P-07531F): export dialog supports selecting the
//! placement-cue range, references cue number/name/placement/standby in the
//! range readout and preflight, discloses cues outside the chosen range,
//! follows a moved placement, survives project save/reopen, and visibly
//! discloses a cue-to-full reset instead of silently exporting the whole song.

use std::cell::RefCell;
use std::rc::Rc;
use std::str::FromStr as _;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::{demo_id, demo_project_assets};
use yeban_model::{ClipPlacement, EntityId, Op, PlacementCue, YebanProjectV1};
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot(project: &YebanProjectV1) -> Harness {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "t20270102_tfix_2020947_export_cue_range",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(project).expect("live view"),
    ));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(NoPicker),
    );
    Harness {
        port,
        undo,
        _midi: midi,
    }
}

fn cue_id(id: EntityId) -> String {
    format!("cue:{}", id.to_canonical_string())
}

/// Four placement cues at ticks 0/3840/7680/11520, 1920 ticks each (1 s at
/// 120 BPM): C-01 Intro, C-02 Verse, C-03 Drop (standby), C-04 Outro.
fn four_cue_fixture() -> (YebanProjectV1, [EntityId; 4]) {
    let mut project = demo_project();
    project.placement_cues.clear();
    let track_id = demo_id("T1");
    let midi_clip_id = demo_id("K1");
    let placement_ids = [
        EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P2A1").expect("ulid"),
        EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P2A2").expect("ulid"),
        EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P2A3").expect("ulid"),
        EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P2A4").expect("ulid"),
    ];
    let specs = [
        ("C-01", "Intro", false, 0_u64),
        ("C-02", "Verse", false, 3840),
        ("C-03", "Drop", true, 7680),
        ("C-04", "Outro", false, 11520),
    ];
    let track = project.tracks.get_mut(&track_id).expect("demo drum track");
    assert_eq!(track.name, "鼓");
    for (index, (number, name, standby, start_tick)) in specs.into_iter().enumerate() {
        let placement_id = placement_ids[index];
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id: midi_clip_id,
                start_tick,
                duration_ticks: 1920,
                ..ClipPlacement::default()
            },
        );
        project.placement_cues.insert(
            placement_id,
            PlacementCue {
                number: number.to_owned(),
                name: name.to_owned(),
                standby,
                ..PlacementCue::default()
            },
        );
    }
    (project, placement_ids)
}

fn assert_cue3_reference(readout: &str, placement_id: EntityId) {
    let placement = placement_id.to_canonical_string();
    for needle in [
        "Cue C-03 Drop",
        "number=C-03",
        "name=Drop",
        &format!("placement={placement}"),
        "track=鼓",
        "standby=true",
        "覆盖 1/4",
        "区间外 3 条",
        "C-01 Intro",
        "C-02 Verse",
        "C-04 Outro",
    ] {
        assert!(
            readout.contains(needle),
            "readout missing {needle:?}: {readout}"
        );
    }
}

#[test]
fn export_cue_range_reference_outside_follow_save_reopen_and_reset_disclosure() {
    let (project, placement_ids) = four_cue_fixture();
    let harness = boot(&project);
    let ui = harness.port.ui();

    // Selecting Cue 3 and opening the export dialog auto-selects the Cue range.
    ui.set_selected_marker_cue_id(cue_id(placement_ids[2]).into());
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "cue");
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.starts_with("Cue 区间 · Cue C-03 Drop")
            && readout.contains("4.000–5.000 秒（1.000 秒）"),
        "Cue 3 export readout range must be its placement span: {readout}"
    );
    assert_cue3_reference(&readout, placement_ids[2]);
    let preflight = ui.get_export_wav_preflight();
    assert!(
        preflight.contains("Cue C-03 Drop")
            && preflight.contains("standby=true")
            && preflight.contains("C-01 Intro")
            && preflight.contains("C-02 Verse")
            && preflight.contains("C-04 Outro")
            && preflight.contains("区间外 3 条"),
        "preflight must immediately reference cue and outside cues: {preflight}"
    );
    harness.port.window().request_redraw();
    let shot = harness
        .port
        .window()
        .capture()
        .expect("capture export dialog cue range screenshot");
    write_artifact("tfix2020947-export-cue3-range", &shot).expect("write screenshot");

    // Choosing Cue 1 discloses Cue 2/3/4 outside the 0..1920 range.
    ui.set_selected_marker_cue_id(cue_id(placement_ids[0]).into());
    ui.invoke_select_export_range("cue".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "cue");
    let cue1 = ui.get_export_wav_range_readout();
    let placement0 = placement_ids[0].to_canonical_string();
    for needle in [
        "Cue C-01 Intro",
        "name=Intro",
        &format!("placement={placement0}"),
        "standby=false",
        "覆盖 1/4",
        "区间外 3 条",
        "C-02 Verse",
        "C-03 Drop",
        "C-04 Outro",
    ] {
        assert!(
            cue1.contains(needle),
            "Cue 1 readout missing {needle:?}: {cue1}"
        );
    }
    let preflight1 = ui.get_export_wav_preflight();
    assert!(
        preflight1.contains("Cue C-01 Intro")
            && preflight1.contains("C-02 Verse")
            && preflight1.contains("C-03 Drop")
            && preflight1.contains("C-04 Outro"),
        "Cue 1 preflight must reference cue and outside cues: {preflight1}"
    );

    // Moving Cue 3's placement from 7680 to 9600 ticks: reopening follows the
    // new span (5.000–6.000 s) while keeping the cue reference.
    ui.set_export_wav_open(false);
    let track_id = project
        .tracks
        .iter()
        .find(|(_, track)| track.clips.contains_key(&placement_ids[2]))
        .map(|(id, _)| *id)
        .expect("cue 3 host track");
    harness
        .undo
        .commit_ops(
            1_700_000_000_000,
            "move cue 3 placement",
            vec![Op::MoveClipPlacement {
                track_id,
                placement_id: placement_ids[2],
                old_start_tick: 7680,
                new_start_tick: 9600,
            }],
        )
        .expect("commit placement move");
    ui.set_selected_marker_cue_id(cue_id(placement_ids[2]).into());
    ui.invoke_open_export_wav();
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "cue");
    let moved_readout = ui.get_export_wav_range_readout();
    assert!(
        moved_readout.starts_with("Cue 区间 · Cue C-03 Drop")
            && moved_readout.contains("5.000–6.000 秒（1.000 秒）"),
        "moved cue range must follow the placement: {moved_readout}"
    );
    assert_cue3_reference(&moved_readout, placement_ids[2]);

    // Save/reopen: serialize the moved project, reload it into the session
    // (same as reopening the saved file), select the same cue, and verify
    // the readout/preflight are identical.
    let moved_project = harness.undo.try_project().expect("project after move");
    let json = serde_json::to_string(&moved_project).expect("serialize project");
    let reloaded: YebanProjectV1 = serde_json::from_str(&json).expect("reload project");
    assert_eq!(reloaded.placement_cues.len(), 4);
    ui.set_export_wav_open(false);
    harness
        .undo
        .open_project_session(
            "reloaded",
            None,
            reloaded,
            demo_project_assets(),
            &[],
            None,
            1,
        )
        .expect("reopen saved project");
    ui.set_selected_marker_cue_id(cue_id(placement_ids[2]).into());
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "cue");
    let reopened = ui.get_export_wav_range_readout();
    assert_eq!(
        reopened, moved_readout,
        "save/reopen must preserve the cue range readout"
    );
    let reopened_preflight = ui.get_export_wav_preflight();
    assert!(
        reopened_preflight.contains("Cue C-03 Drop") && reopened_preflight.contains("区间外 3 条"),
        "save/reopen preflight must preserve cue reference: {reopened_preflight}"
    );
    let ui2 = ui;

    // Reopening with no selected cue after a Cue range must visibly disclose
    // the reset to the whole song (never silently fall back).
    ui2.set_export_wav_open(false);
    ui2.set_selected_marker_cue_id("".into());
    ui2.invoke_open_export_wav();
    assert_eq!(ui2.get_export_wav_range_mode().as_str(), "full");
    let reset_readout = ui2.get_export_wav_range_readout();
    assert!(
        reset_readout.starts_with("全曲")
            && reset_readout.contains("已重置为全曲")
            && reset_readout.contains("未选中 cue")
            && reset_readout.contains("重新选择 Cue 范围"),
        "reset to full must carry visible warning in readout: {reset_readout}"
    );
    assert!(ui2.get_show_floating_toast());
    let toast = ui2.get_toast_message().to_string();
    assert!(
        toast.contains("已重置为全曲") && toast.contains("未选中 cue"),
        "reset to full must carry visible toast warning: {toast}"
    );

    // Explicitly choosing the Cue range with no cue selected loud-rejects.
    ui2.invoke_select_export_range("cue".into());
    let unavailable = ui2.get_export_wav_range_readout();
    assert!(
        unavailable.contains("未选中 placement cue"),
        "manual Cue range with no selected cue must loud-reject: {unavailable}"
    );
    assert!(ui2.get_toast_message().contains("未选中 placement cue"));
}
