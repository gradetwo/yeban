//! T-FIX-250 static guard: every `*-open` switch in `app.slint` must be handled
//! by the window-level `Key.Escape` fallback.
//!
//! The runtime judge checks surfaces by hand; this test mechanically covers all
//! of them so a newly added `*-open` property cannot silently ship without an
//! Esc arm. A second case proves the guard goes red when one arm is removed
//! (the red-control required by the task).

fn source() -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"))
        .expect("read app.slint")
}

/// The Escape section: from the `Key.Escape` arm to the key handler's bare
/// `accept` (the arm ends with `return accept`, so this slice contains only
/// Esc handling, not the rest of the key table).
fn esc_section(src: &str) -> &str {
    let start = src
        .find("if (event.text == Key.Escape) {")
        .expect("app.slint must have a global Esc arm");
    let tail = &src[start..];
    let end = tail
        .find("\n            accept\n        }")
        .expect("Esc arm must end at the key handler's bare accept");
    &tail[..end]
}

fn open_switches(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in src.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("in-out property <bool>") else {
            continue;
        };
        let name = rest.split(':').next().unwrap_or("").trim();
        if name.ends_with("-open") {
            out.push(name.to_owned());
        }
    }
    out
}

fn missing_in(esc: &str, src: &str) -> Vec<String> {
    open_switches(src)
        .into_iter()
        .filter(|name| !esc.contains(&format!("root.{name}")))
        .collect()
}

#[test]
fn every_open_switch_has_an_esc_arm() {
    let src = source();
    let esc = esc_section(&src);
    let switches = open_switches(&src);
    assert!(
        switches.len() >= 20,
        "unexpectedly small switch set: {switches:?}"
    );
    assert_eq!(
        missing_in(esc, &src),
        Vec::<String>::new(),
        "every *-open switch must appear in the Esc arm"
    );
}

#[test]
fn deleting_one_esc_arm_turns_the_guard_red() {
    let src = source();
    let esc = esc_section(&src).to_owned();
    let needle = "if (root.export-wav-open) { export-wav-dialog.request-close(); return accept; }";
    assert!(esc.contains(needle), "export-wav Esc arm must exist");
    let trimmed = esc.replace(needle, "");
    assert!(
        missing_in(&trimmed, &src).contains(&"export-wav-open".to_owned()),
        "red control: removing the export-wav arm must be reported"
    );
}
