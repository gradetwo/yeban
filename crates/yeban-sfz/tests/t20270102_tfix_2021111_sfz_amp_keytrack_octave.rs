//! T-FIX-2021111 / ISS-MYC3353Q-F108E8: SFZ `amp_keytrack` is dB per octave
//! (12 semitones), not dB per semitone. The parser enforces -96..=12 and the
//! gain factor must apply amp_keytrack * semitone_delta / 12 dB.

use yeban_sfz::playback::keytrack_gain_factor;

fn db(gain: f32) -> f64 {
    20.0 * f64::from(gain).log10()
}

fn assert_db(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-3,
        "expected {expected:.6} dB, got {actual:.6} dB"
    );
}

#[test]
fn amp_keytrack_is_db_per_octave_for_positive_negative_and_center_changes() {
    // v=1 amp_keycenter=60: +0.17/+0.33/+0.58 dB at notes 62/64/67.
    assert_eq!(keytrack_gain_factor(0.0, 60, 67), 1.0);
    assert_eq!(keytrack_gain_factor(1.0, 60, 60), 1.0);
    assert_db(db(keytrack_gain_factor(1.0, 60, 62)), 1.0 / 6.0);
    assert_db(db(keytrack_gain_factor(1.0, 60, 64)), 1.0 / 3.0);
    assert_db(db(keytrack_gain_factor(1.0, 60, 67)), 7.0 / 12.0);
    // Negative track is also per octave, symmetric to positive.
    assert_db(db(keytrack_gain_factor(-1.0, 60, 62)), -1.0 / 6.0);
    // A typical piano value (v=6) gives +3.5 dB at note 67, not +42 dB.
    assert_db(db(keytrack_gain_factor(6.0, 60, 67)), 3.5);
    // v=12 with amp_keycenter=72 is -12 dB at note 60 (one octave below).
    assert_db(db(keytrack_gain_factor(12.0, 72, 60)), -12.0);
    assert!((keytrack_gain_factor(12.0, 72, 60) - 0.251_188_64).abs() < 1e-5);
}
