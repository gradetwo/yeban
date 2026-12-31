//! T-FIX-2020872 (ISS-MYB0BL05-EFD02E): mixer alias fields carrying
//! conflicting values must be rejected loudly instead of silently
//! precedence-winning with `warnings=[]`. Same-value aliases stay legal.

use serde_json::json;
use yeban_mcp::domain::notes;

fn parse_err(op: serde_json::Value) -> String {
    match notes::parse_ops(&json!([op])) {
        Ok(ops) => panic!("conflicting aliases must reject, parsed as {ops:?}"),
        Err(fault) => format!("{fault:?}"),
    }
}

#[test]
fn conflicting_volume_aliases_reject_all_combinations() {
    // value vs volumeDb
    let err = parse_err(json!({"kind": "setTrackVolume", "value": -6.0, "volumeDb": -12.0}));
    assert!(err.contains("conflictingMixerAliases"), "{err}");
    // value vs gainDb
    let err = parse_err(json!({"kind": "setTrackVolume", "value": -6.0, "gainDb": -3.0}));
    assert!(err.contains("conflictingMixerAliases"), "{err}");
    // volumeDb vs gainDb (no value at all)
    let err = parse_err(json!({"kind": "setTrackVolume", "volumeDb": -12.0, "gainDb": -3.0}));
    assert!(err.contains("conflictingMixerAliases"), "{err}");
    // all three present, one dissenting
    let err = parse_err(
        json!({"kind": "setTrackVolume", "value": -6.0, "volumeDb": -6.0, "gainDb": -3.0}),
    );
    assert!(err.contains("conflictingMixerAliases"), "{err}");
}

#[test]
fn conflicting_pan_aliases_reject() {
    let err = parse_err(json!({"kind": "setTrackPan", "value": 0.25, "pan": -0.5}));
    assert!(err.contains("conflictingMixerAliases"), "{err}");
    let err = parse_err(json!({"kind": "setPan", "value": -1.0, "pan": 1.0}));
    assert!(err.contains("conflictingMixerAliases"), "{err}");
}

#[test]
fn same_value_aliases_stay_legal() {
    for op in [
        json!({"kind": "setTrackVolume", "value": -6.0, "volumeDb": -6.0}),
        json!({"kind": "setTrackVolume", "value": -6.0, "gainDb": -6.0}),
        json!({"kind": "setTrackVolume", "volumeDb": -6.0, "gainDb": -6.0}),
        json!({"kind": "setTrackVolume", "value": -6.0, "volumeDb": -6.0, "gainDb": -6.0}),
        json!({"kind": "setTrackPan", "value": 0.25, "pan": 0.25}),
        // single-alias forms unchanged
        json!({"kind": "setTrackVolume", "gainDb": -3.0}),
        json!({"kind": "setTrackPan", "pan": -0.5}),
    ] {
        assert!(
            notes::parse_ops(&json!([op.clone()])).is_ok(),
            "same-value aliases must parse: {op}"
        );
    }
}
