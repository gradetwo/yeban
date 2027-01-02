//! Wave 3 regression tests (2027-01-02):
//! - Bonus (`yeban-theory/src/chord.rs`): `ChordKind::Dominant7Sus4`, `Add9`, `SixNine` interval table rotation fixed
//! - ISS-MY7DVIOJ / ISS-MXSKMVDC / ISS-MXSHEQCB (`domain/sample_edit.rs`): bound `minGapMs` (0..=60000), `thresholdDb` (-120..=0), and `breathGaps` intervals
//!
//! (Unit tests for `vocal_shifter::formant_link` and `yeban-sfz` inverted ranges live inside their respective crates.)

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

#[test]
fn chord_kind_intervals_dom7sus4_add9_sixnine_fixed() {
    assert_eq!(
        yeban_theory::ChordKind::Dominant7Sus4.intervals(),
        &[0, 5, 7, 10]
    );
    assert_eq!(yeban_theory::ChordKind::Add9.intervals(), &[0, 4, 7, 14]);
    assert_eq!(
        yeban_theory::ChordKind::SixNine.intervals(),
        &[0, 4, 7, 9, 14]
    );
}

#[test]
fn slice_audio_bounds_min_gap_ms_and_threshold_db() {
    let mut domain = Domain::new();
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-wave3-slice-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let wav = dir.join("in.wav");
    std::fs::write(&wav, b"RIFF").expect("write");

    let bad_gap = domain::execute(
        &mut domain,
        &call(
            "slice_audio",
            json!({
                "path": wav.to_string_lossy(),
                "outDir": dir.to_string_lossy(),
                "minGapMs": 100_000.0
            }),
        ),
    )
    .expect("execute");
    assert_eq!(bad_gap["status"], "error", "{bad_gap}");
    assert_eq!(
        bad_gap["error"]["data"]["parameter"], "minGapMs",
        "{bad_gap}"
    );

    let bad_thr = domain::execute(
        &mut domain,
        &call(
            "slice_audio",
            json!({
                "path": wav.to_string_lossy(),
                "outDir": dir.to_string_lossy(),
                "thresholdDb": 12.0
            }),
        ),
    )
    .expect("execute");
    assert_eq!(bad_thr["status"], "error", "{bad_thr}");
    assert_eq!(
        bad_thr["error"]["data"]["parameter"], "thresholdDb",
        "{bad_thr}"
    );

    let bad_gap_pair = domain::execute(
        &mut domain,
        &call(
            "polish_vocal",
            json!({
                "path": wav.to_string_lossy(),
                "outPath": dir.join("out.wav").to_string_lossy(),
                "breathGaps": [[0.5, 0.2]]
            }),
        ),
    )
    .expect("execute");
    assert_eq!(bad_gap_pair["status"], "error", "{bad_gap_pair}");
    assert_eq!(
        bad_gap_pair["error"]["data"]["parameter"], "breathGaps",
        "{bad_gap_pair}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
