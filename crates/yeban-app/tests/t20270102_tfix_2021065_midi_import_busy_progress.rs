//! T-FIX-2021065 (ISS-MYBWVJNF-2C4C7A): drag-drop MIDI import must keep its
//! busy/progress disclosure visible for the whole parse+commit instead of
//! letting the 4s toast timer clear it while parsing is still running.

use std::fs;
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(root.join(rel))
        .unwrap_or_else(|e| panic!("{rel} must be readable: {e}"))
        .replace("\r\n", "\n")
}

#[test]
fn midi_drop_sets_progress_before_spawn_and_clears_only_at_terminal_branches() {
    let src = read("src/host/project_io.rs");
    let midi_branch = src
        .find("DropImportKind::Midi => {")
        .expect("MIDI drop branch");
    let block = &src[midi_branch..src.len().min(midi_branch + 4200)];
    let progress_on = block
        .find("ui.set_module_status_progress(0);")
        .expect("MIDI drop must mark busy progress before spawning parser");
    let spawn = block
        .find("std::thread::spawn(move ||")
        .expect("MIDI drop worker thread");
    assert!(
        progress_on < spawn,
        "progress must be set before worker spawn"
    );
    assert!(
        block.contains("yeban_midi::import::note_limit_refusal"),
        "over-cap parse error must keep the shared refusal wording"
    );
    let commit = block
        .find("import_midi_parsed(")
        .expect("MIDI drop commit call");
    assert!(
        block[commit..].contains("ui.set_module_status_progress(-1);"),
        "progress must stay visible through parse AND commit, then clear at commit terminal branches"
    );
    assert!(
        block.matches("ui.set_module_status_progress(-1);").count() >= 4,
        "every terminal outcome (missing port/success/commit error/parse error) must clear progress"
    );
}

#[test]
fn toast_timer_does_not_auto_dismiss_while_progress_is_active() {
    let src = read("ui/app.slint");
    assert!(
        src.contains(
            "running: root.toast-message != \"\" && !root.toast-is-error && root.module-status-progress < 0;"
        ),
        "toast auto-dismiss timer must be paused while module-status-progress >= 0"
    );
}
