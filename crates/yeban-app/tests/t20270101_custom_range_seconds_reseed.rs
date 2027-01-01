//! T-FIX-2021079 (ISS-MYBZ68JM-6CF73C): after choosing the custom
//! start/end export range and then editing the custom endpoints, the
//! export-duration field kept the value seeded when the range was chosen
//! while the actual product followed the edited range (auto seconds), so
//! the field disagreed with the exported file. Editing the custom
//! endpoints must re-seed the duration field while it is still in auto
//! mode, and must never overwrite a hand-edited duration.
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270101_custom_range_seconds_reseed`

use std::rc::Rc;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::demo_project_assets;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot(project: &yeban_model::YebanProjectV1) -> Harness {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "t20270101_custom_range_seconds_reseed",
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
    Harness {
        port,
        undo,
        _midi: midi,
    }
}

#[test]
fn custom_range_edit_reseeds_auto_seconds_field() {
    let project = demo_project();
    let harness = boot(&project);
    let ui = harness.port.ui();
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();

    // Choosing custom seeds the duration field with the seeded range
    // duration and leaves it in auto mode.
    ui.invoke_select_export_range("custom".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "custom");
    assert!(ui.get_export_wav_seconds_auto(), "seeded seconds stay auto");
    let seeded = ui.get_export_wav_seconds().to_string();
    assert_ne!(seeded, "0.500", "seeded duration must differ from edit");

    // Editing the endpoints to a 0.5s window: the product follows the
    // edited range, so the auto duration field must follow too instead
    // of keeping the stale seeded value.
    ui.set_export_wav_custom_start("1s".into());
    ui.set_export_wav_custom_end("1.5s".into());
    ui.invoke_export_wav_custom_range_edited();
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        "0.500",
        "auto duration field must track the edited custom range"
    );
    assert!(ui.get_export_wav_seconds_auto(), "re-seed keeps auto mode");
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("0.500"),
        "readout and duration field agree: {readout}"
    );

    // A hand-edited duration (auto off) is the user's override and must
    // survive further custom-endpoint edits.
    ui.set_export_wav_seconds("9.5".into());
    ui.set_export_wav_seconds_auto(false);
    ui.set_export_wav_custom_end("2s".into());
    ui.invoke_export_wav_custom_range_edited();
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        "9.5",
        "hand-edited duration must not be overwritten"
    );
    let _ = harness.undo;
}
