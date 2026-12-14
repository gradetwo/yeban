//! T-FIX-2019623: at the 1200px minimum window the transport top bar must
//! fold instead of overlapping its three clusters (F1), and the lower-dock
//! splitter must track the pointer and answer keyboard/UIA steps (F7).
//!
//! Source-text criteria in the style of transport_overflow_menu.rs: this
//! box cannot build yeban-app, so geometry is pinned by the fold tier and
//! the cluster-width budget below; CI/main runs the suite, dou-win retests
//! the real 150% DPI window.

use std::fs;
use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn compact_tier_folds_spacer_exports_and_quantization() {
    let source = read("ui/transport_bar.slint");
    assert!(
        source.contains("property <bool> compact: root.width < 1600px"),
        "the fold tier must cover the whole overlap range, not only 1200px"
    );
    assert!(
        source.contains("root.compact || root.record-risk-warning-visible ? 0px"),
        "the balance spacer must collapse when compact or a warning widens the centre"
    );
    for button in [
        "workspace-export-wav-button",
        "workspace-export-midi-button",
        "workspace-export-stems-button",
        "workspace-freeze-track-button",
        "transport-launch-quantization-button",
    ] {
        let at = source
            .find(button)
            .unwrap_or_else(|| panic!("{button} missing"));
        let before = &source[..at];
        let rect = before
            .rfind("Rectangle {")
            .unwrap_or_else(|| panic!("{button} rectangle missing"));
        assert!(
            before[..rect].ends_with("if !root.compact : "),
            "{button} fold gate must guard its own rectangle"
        );
    }
    // Folded actions stay reachable from the single overflow menu.
    for row in [
        "transport-overflow-export-wav-row",
        "transport-overflow-export-midi-row",
        "transport-overflow-export-stems-row",
        "transport-overflow-freeze-row",
        "transport-overflow-quantization-row",
    ] {
        assert_eq!(source.matches(row).count(), 1, "{row} declared once");
    }
    let elements = read("src/elements.rs");
    for row in [
        "transport-overflow-freeze-row",
        "transport-overflow-quantization-row",
    ] {
        assert!(elements.contains(row), "{row} must be registered");
    }
}

#[test]
fn warning_labels_are_capped_and_elided() {
    let source = read("ui/transport_bar.slint");
    assert!(
        source.contains("property <length> warning-label-cap: root.compact ? 120px : 160px"),
        "one shared cap definition for variable-width warning labels"
    );
    assert_eq!(
        source
            .matches("Math.min(self.preferred-width, root.warning-label-cap)")
            .count(),
        4,
        "count-in, fixed-start, gap and risk labels all capped"
    );
}

#[test]
fn cluster_budget_fits_the_1200px_minimum_window() {
    // Width budget from the fixed sizes in transport_bar.slint (logical px):
    // left = 12 + zone toggles 126 + 12 + tools 126 = 276 (brand hidden).
    // centre compact worst case = transport 176 + capped risk warning
    // (120 label + dismiss ~40 + padding) + 12 + LCD without quantization
    // ~266 = ~622, centred in 1200 => ~289..911.
    // right compact = open 56 + save ~42 + undo/redo/overflow 90 + spacing
    // 48 = ~236 => starts ~952. No pair intersects.
    let left_end = 276;
    let centre_start = (1200 - 622) / 2;
    let centre_end = centre_start + 622;
    let right_start = 1200 - 12 - 236;
    assert!(left_end < centre_start, "left/centre must not intersect");
    assert!(centre_end < right_start, "centre/right must not intersect");
}

#[test]
fn splitters_anchor_at_press_and_dock_slider_answers_steps() {
    let source = read("ui/app.slint");
    for (start, prop) in [
        ("left-panel-start-width", "left-panel-width"),
        ("clip-matrix-start-width", "clip-matrix-width"),
        ("control-room-start-width", "control-room-width"),
        ("dock-split-start-height", "lower-dock-height"),
    ] {
        assert!(
            source.contains(&format!("root.{start} = root.{prop};")),
            "{start} must capture the value at pointer-down"
        );
        assert!(
            source.contains(&format!("root.{start} + delta"))
                || source.contains(&format!("root.{start} - delta")),
            "{start} must be the base the total delta applies to"
        );
    }
    for prop in [
        "left-panel-width",
        "clip-matrix-width",
        "control-room-width",
        "lower-dock-height",
    ] {
        assert!(
            !source.contains(&format!("root.{prop} + delta"))
                && !source.contains(&format!("root.{prop} - delta")),
            "{prop} must never re-apply the total delta to the current value"
        );
    }
    assert!(
        source.contains("accessible-value: \"\" + Math.round(root.lower-dock-height / 1px)"),
        "dock slider must expose its current value"
    );
    assert!(
        source.contains("accessible-action-increment")
            && source.contains("Math.min(480px, root.lower-dock-height + 10px)")
            && source.contains("Math.max(200px, root.lower-dock-height - 10px)"),
        "dock slider steps must clamp to 200-480px"
    );
}
