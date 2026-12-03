//! T-FIX-825 / MODEL-AST-002 / UI-TEST-001: live launch-quantization selection and round trip.

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use live::{LiveUi, LiveWiringOptions, build_live_ui_with};
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{EntityId, LaunchQuantization, TransportConfig};
use yeban_ui_test_port::inspect::{find_by_accessible_id, property_of, tree_from_element_root};
use yeban_ui_test_port::{Permission, write_artifact};

const SELECTOR: &str = "transport-launch-quantization-button";
const FIRST_ROW: &str = "transport-launch-quantization-off-row";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("yeban-launch-quantization-{}", EntityId::new()));
        std::fs::create_dir(&path).expect("scratch directory");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn assemble(save_path: Option<&Path>) -> (LiveUi, Rc<UndoPort>) {
    let mut project = yeban_model::samples::default_project();
    project.transport.metronome_enabled = true;
    project.transport.count_in_bars = 2;
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<launch-quantization>",
            "yeban-app",
            project.clone(),
            1_700_000_000_000,
        )
        .expect("open the live document"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            save_path: save_path.map(Path::to_path_buf),
            ..LiveWiringOptions::default()
        },
    )
    .expect("wire the production window");
    (ui, port)
}

fn invoke(ui: &LiveUi, id: &str) {
    find_by_accessible_id(ui.ui(), id)
        .unwrap_or_else(|| panic!("missing live control {id}"))
        .invoke_accessible_default_action();
}

fn value(ui: &LiveUi) -> String {
    let control = find_by_accessible_id(ui.ui(), SELECTOR).expect("quantization selector");
    property_of(&control, "value").expect("accessible value")
}

fn config(port: &UndoPort) -> TransportConfig {
    port.with_project(|project| project.transport)
        .expect("the authoritative transport configuration")
}

fn capture(ui: &LiveUi, name: &str, expected: &str) {
    let tree = tree_from_element_root(ui.ui(), None).expect("control tree");
    let control = tree
        .find_by_id(SELECTOR)
        .expect("selector in the control tree");
    assert_eq!(control.value.as_deref(), Some(expected));
    let image = ui.capture().expect("render the live window");
    let path = write_artifact(name, &image).expect("write the screenshot");
    std::fs::write(path.with_extension("json"), tree.dump_json()).expect("write the control tree");
}

#[test]
fn all_nine_tiers_commit_once_preserve_siblings_and_round_trip() {
    use LaunchQuantization::*;

    let scratch = Scratch::new();
    let path = scratch.0.join("quantization.yeban");
    let (ui, port) = assemble(Some(&path));
    host::apply_language(ui.ui(), Language::EnUs);
    let before = config(&port);
    let undoable = port.display().undoable;
    assert_eq!(before.launch_quantization, Bar);
    capture(&ui, "t2004764-before", "1 bar");

    for (step, (id, expected)) in [
        (FIRST_ROW, Off),
        ("transport-launch-quantization-bar-row", Bar),
        ("transport-launch-quantization-two-bars-row", TwoBars),
        ("transport-launch-quantization-four-bars-row", FourBars),
        ("transport-launch-quantization-eight-bars-row", EightBars),
        ("transport-launch-quantization-half-beat-row", HalfBeat),
        (
            "transport-launch-quantization-quarter-beat-row",
            QuarterBeat,
        ),
        ("transport-launch-quantization-eighth-beat-row", EighthBeat),
        (
            "transport-launch-quantization-sixteenth-beat-row",
            SixteenthBeat,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        invoke(&ui, SELECTOR);
        invoke(&ui, id);
        assert_eq!(
            config(&port),
            TransportConfig {
                launch_quantization: expected,
                ..before
            },
            "the live document after selecting {id}"
        );
        assert_eq!(port.display().undoable, undoable + step + 1);
    }
    capture(&ui, "t2004764-after", "1/16 beat");

    invoke(&ui, SELECTOR);
    invoke(&ui, "transport-launch-quantization-sixteenth-beat-row");
    assert_eq!(port.display().undoable, undoable + 9);

    ui.ui().invoke_undo_step();
    assert_eq!(config(&port).launch_quantization, EighthBeat);
    assert_eq!(value(&ui), "1/8 beat");
    ui.ui().invoke_redo_step();
    assert_eq!(config(&port).launch_quantization, SixteenthBeat);
    assert_eq!(value(&ui), "1/16 beat");

    ui.ui().invoke_transport_set_launch_quantization(99);
    assert!(ui.ui().get_toast_is_error());
    assert!(ui.ui().get_toast_message().contains("99"));
    assert_eq!(config(&port).launch_quantization, SixteenthBeat);
    assert_eq!(port.display().undoable, undoable + 9);

    invoke(&ui, "transport-save-button");
    let reopened = yeban_app::open::open_project_document_file(&path, &Default::default())
        .expect("reopen the saved archive");
    assert_eq!(reopened.archive.project.transport, config(&port));
}

#[test]
fn selector_value_follows_explicit_english_and_chinese_locales() {
    let (ui, _port) = assemble(None);
    host::apply_language(ui.ui(), Language::ZhCn);
    assert_eq!(value(&ui), "1 小节");
    host::apply_language(ui.ui(), Language::EnUs);
    assert_eq!(value(&ui), "1 bar");
    invoke(&ui, SELECTOR);
    invoke(&ui, "transport-launch-quantization-half-beat-row");
    assert_eq!(value(&ui), "1/2 beat");
    host::apply_language(ui.ui(), Language::ZhCn);
    assert_eq!(value(&ui), "1/2 拍");
}
