//! T-FIX-2021084 (ISS-MYC01E23-50877D): a project with unsaved changes must
//! show a locale-independent unsaved marker in the native window title, and
//! clear it after undo returns to the saved point or after a successful save.

use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::save_action::SaveOutcome;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::Op;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2021084-title-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn setup(path: &std::path::Path) -> (LivePort<MainWindow>, Rc<UndoPort>, ViewState) {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let ui = port.ui();
    host::apply_language(ui, Language::ZhCn);
    yeban_app::autosave::set_current_target(None);
    let session = UndoSession::open("t2021084-title", "ui-test", project, 1).expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_quit_guard(ui, &undo);
    host::wire_undo(ui, &undo);
    host::apply_opened_project_save_status(ui, Some(path));
    host::apply_view(ui, &view, 1600.0, 0.0);
    (port, undo, view)
}

#[test]
fn dirty_title_marker_follows_undo_save_and_locale() {
    let dir = scratch_dir();
    let path = dir.join("locale_full.yeban");
    let (port, undo, view) = setup(&path);
    let ui = port.ui();

    assert_eq!(ui.get_window_title().as_str(), "locale_full");
    eprintln!("TITLE clean={}", ui.get_window_title());

    // Edit: commit a title change to leave the saved point.
    let old_title = undo
        .with_project(|project| project.title.clone())
        .expect("live project");
    undo.commit_ops(
        yeban_model::project::now_unix_ms(),
        "edit title",
        vec![Op::SetTitle {
            old_title,
            new_title: "edited".to_owned(),
        }],
    )
    .expect("commit edit");
    host::refresh_save_status_after_edit(ui, &undo);
    assert_eq!(ui.get_window_title().as_str(), "*locale_full");
    eprintln!("TITLE dirty={}", ui.get_window_title());

    // A projection while dirty must keep the marker.
    host::apply_view(ui, &view, 1600.0, 0.0);
    assert_eq!(ui.get_window_title().as_str(), "*locale_full");

    // The untranslated marker survives locale switches.
    for lang in [Language::EnUs, Language::JaJp, Language::ZhCn] {
        host::apply_language(ui, lang);
        assert_eq!(
            ui.get_window_title().as_str(),
            "*locale_full",
            "dirty marker must not depend on locale: {lang:?}"
        );
        eprintln!("TITLE dirty locale={lang:?}={}", ui.get_window_title());
    }

    // Undo back to the saved point clears the marker.
    ui.invoke_undo_step();
    assert_eq!(ui.get_window_title().as_str(), "locale_full");
    eprintln!("TITLE undo_clean={}", ui.get_window_title());

    // Redo returns to dirty and restores the marker.
    ui.invoke_redo_step();
    assert_eq!(ui.get_window_title().as_str(), "*locale_full");
    eprintln!("TITLE redo_dirty={}", ui.get_window_title());

    // Successful save clears the marker and the saved-as base title follows path.
    let saved_path = dir.join("save-02.yeban");
    host::apply_save_outcome(
        ui,
        &SaveOutcome::Saved {
            path: saved_path.clone(),
            bytes: 1,
            by_authority: false,
            missing: Vec::new(),
            warning: None,
        },
    );
    yeban_app::autosave::set_current_target(Some(saved_path));
    host::apply_view(ui, &view, 1600.0, 0.0);
    assert_eq!(ui.get_window_title().as_str(), "save-02");
    eprintln!("TITLE saved_clean={}", ui.get_window_title());

    // Locale switch on a clean project keeps the clean base title.
    host::apply_language(ui, Language::EnUs);
    assert_eq!(ui.get_window_title().as_str(), "save-02");
    eprintln!("TITLE saved_clean locale=EnUs={}", ui.get_window_title());

    yeban_app::autosave::set_current_target(None);
    let _ = std::fs::remove_dir_all(&dir);
}
