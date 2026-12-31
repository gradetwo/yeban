//! T-FIX-2020649 (ISS-MYA78JUR-2C82A5 / ISS-MYA78R8O-28C078): unavailable
//! export-range buttons must loud-reject instead of silently ignoring the
//! click (which left full-song selected), reverse-drag loop clamps must be
//! disclosed in the final receipt, and export readouts must disclose a
//! silence tail past the audible end / near-empty range.

fn read(rel: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

#[test]
fn unavailable_range_buttons_fire_select_range_for_loud_reject() {
    let slint = read("ui/dialogs/export_wav_dialog.slint");
    for mode in ["cycle", "selection", "section"] {
        assert!(
            slint.contains(&format!("clicked => {{ root.select-range(\"{mode}\"); }}")),
            "{mode} button click must always fire select-range"
        );
    }
    assert!(
        !slint.contains(
            "if (root.selection-range-available) {\n                            root.select-range"
        ),
        "selection button must not silently swallow clicks"
    );
}

#[test]
fn readout_discloses_silence_tail_and_tiny_range() {
    let src = read("src/host/project_io.rs");
    assert!(src.contains("range_disclosure_suffix"));
    assert!(src.contains("project_audible_end_seconds(project)"));
    assert!(src.contains("duration_seconds < 0.005"));
}

#[test]
fn loop_release_receipt_discloses_clamp() {
    let src = read("src/host/devices_transport.rs");
    assert!(src.contains("已钳位到至少 1 tick"));
    assert!(src.contains("report_notice(&ui, &receipt, clamped)"));
}
