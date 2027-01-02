//! T-FIX-2021449 (ISS-MYCW2059-A2FABA): the French export dialog range
//! button label was hard-clipped inside its fixed 90px width with no wrap,
//! so the tail of the translation was invisible. All six range buttons now
//! share an adaptive third-of-row width in two rows of three and wrap their
//! labels, so long translations in every locale stay fully visible.

fn read(rel: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// The block of one range button: from its geometry lines before the
/// accessible id through the label that follows it.
fn button_block<'a>(slint: &'a str, accessible_id: &str) -> &'a str {
    let id_at = slint
        .find(accessible_id)
        .unwrap_or_else(|| panic!("{accessible_id} missing from export dialog"));
    let start = slint[..id_at]
        .rfind("Rectangle {")
        .unwrap_or_else(|| panic!("{accessible_id} has no Rectangle"));
    let end = (id_at + 900).min(slint.len());
    &slint[start..end]
}

#[test]
fn range_buttons_are_adaptive_width_and_wrap_labels() {
    let slint = read("ui/dialogs/export_wav_dialog.slint");
    for id in [
        "export-wav-range-all",
        "export-wav-range-cue",
        "export-wav-range-cycle",
        "export-wav-range-selection",
        "export-wav-range-custom",
        "export-wav-range-section",
    ] {
        let block = button_block(&slint, id);
        assert!(
            block.contains("width: (parent.width - 64px) / 3;"),
            "{id} must use the adaptive third-of-row width, not a fixed width that clips long translations"
        );
        assert!(
            block.contains("height: 28px;"),
            "{id} must be tall enough for a wrapped two-line label"
        );
        assert!(
            block.contains("wrap: word-wrap;"),
            "{id} label must wrap instead of hard-clipping"
        );
        assert!(
            !block.contains("overflow: elide;"),
            "{id} label must not elide the translation tail"
        );
    }
    // Two rows of three: second row starts below the first.
    assert_eq!(slint.matches("y: 224px + root.below-row-shift;").count(), 4);
    assert_eq!(slint.matches("y: 260px + root.below-row-shift;").count(), 3);
}

#[test]
fn longest_range_labels_in_all_locales_fit_button_width() {
    // Full panel width is 560px, so each button is (560 - 64) / 3 = 165px.
    // At the 10px label font a conservative 6px per character still fits
    // every locale label on one line; wrap covers narrower panels.
    const BUTTON_WIDTH_PX: usize = 165;
    const PX_PER_CHAR: usize = 6;
    let labels = ["全曲", "循环", "选中片段", "自定义起止", "章节区段"];
    for locale in [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let po = read(&format!("translations/{locale}/LC_MESSAGES/yeban-app.po"));
        for label in labels {
            let needle = format!("msgid \"{label}\"\nmsgstr \"");
            let start = po
                .find(&needle)
                .unwrap_or_else(|| panic!("{locale} missing translation for {label}"))
                + needle.len();
            let end = po[start..]
                .find('"')
                .unwrap_or_else(|| panic!("{locale} unterminated msgstr for {label}"))
                + start;
            let translated = &po[start..end];
            assert!(
                translated.chars().count() * PX_PER_CHAR <= BUTTON_WIDTH_PX,
                "{locale} label {translated:?} for {label} exceeds the {BUTTON_WIDTH_PX}px range button"
            );
        }
    }
    // The reported French label specifically.
    let fr = read("translations/fr-FR/LC_MESSAGES/yeban-app.po");
    assert!(fr.contains("msgstr \"Début/fin personnalisés\""));
    assert!("Début/fin personnalisés".chars().count() * PX_PER_CHAR <= BUTTON_WIDTH_PX);
}
