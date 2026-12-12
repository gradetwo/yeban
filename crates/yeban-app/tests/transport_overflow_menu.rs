//! T-FIX-2016213: the narrow-width transport overflow menu must stay one single
//! definition and must carry the three export entries without dropping any of the
//! original rows, and its content height must follow the real column height so the
//! tail of the list stays reachable.

use std::fs;
use std::path::Path;

fn transport_bar() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/transport_bar.slint");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn there_is_exactly_one_overflow_trigger_and_one_overflow_popup() {
    let source = transport_bar();
    assert_eq!(
        source.matches("transport-overflow-button").count(),
        1,
        "the overflow trigger must be declared exactly once"
    );
    assert_eq!(
        source.matches("overflow-popup := PopupWindow").count(),
        1,
        "the overflow menu must be one single popup definition"
    );
    assert_eq!(
        source.matches("transport-overflow-button-wide").count(),
        0,
        "no wide-only duplicate of the overflow trigger may exist"
    );
}

#[test]
fn the_overflow_menu_carries_the_three_export_rows() {
    let source = transport_bar();
    for (row, callback) in [
        (
            "transport-overflow-export-wav-row",
            "root.open-export-wav()",
        ),
        ("transport-overflow-export-midi-row", "root.export-midi()"),
        ("transport-overflow-export-stems-row", "root.export-stems()"),
    ] {
        assert_eq!(
            source.matches(row).count(),
            1,
            "{row} must be declared once in the overflow menu"
        );
        let line = source
            .lines()
            .find(|line| line.contains(row))
            .unwrap_or_else(|| panic!("no declaration line for {row}"));
        assert!(
            line.contains(callback),
            "{row} must call {callback} rather than duplicating export logic: {line}"
        );
    }
}

#[test]
fn no_original_overflow_row_is_dropped() {
    let source = transport_bar();
    for row in [
        "transport-overflow-count-in-row",
        "transport-overflow-input-monitor-row",
        "transport-overflow-punch-in-row",
        "transport-overflow-punch-out-row",
        "transport-overflow-punch-clear-row",
        "transport-overflow-midi-entry-row",
        "transport-overflow-set-loop-row",
        "transport-overflow-metronome-row",
        "transport-overflow-marker-add-row",
        "transport-overflow-marker-prev-row",
        "transport-overflow-marker-next-row",
        "transport-overflow-marker-delete-row",
        "transport-overflow-marker-list-row",
        "transport-overflow-command-palette-row",
        "transport-overflow-scale-row",
        "transport-overflow-buffer-row",
        "transport-overflow-persona-default-row",
    ] {
        assert!(
            source.contains(row),
            "{row} must stay reachable from the narrow overflow menu"
        );
    }
    // T-FIX-2016853：编造的 DSP CPU 负荷行已删除（无真实来源，不得再出现）。
    assert!(
        !source.contains("transport-overflow-dsp-row"),
        "fabricated DSP CPU row must stay removed"
    );
}

#[test]
fn the_overflow_content_height_follows_the_column() {
    let source = transport_bar();
    assert!(
        !source.contains("content-height: 760px"),
        "a hard-coded content height clips the menu tail: it must follow the column"
    );
    assert!(
        source.contains("content-height: max(parent.height, menu_column.preferred-height)"),
        "the flickable content height must track the menu column"
    );
}
