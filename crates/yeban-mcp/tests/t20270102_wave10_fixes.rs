//! Regression tests for Wave 10 DSP/audio/sample-edit/SFZ honesty & bounds (2027-01-02).

use yeban_mcp::domain::audio_analysis::analyze_stereo_buffers;

#[test]
fn audio_analysis_discloses_lufs_unmeasurable_reason_on_silent_buffer() {
    let sr = 48_000u32;
    let silent = vec![0.0_f32; sr as usize];
    let silent_analysis = analyze_stereo_buffers(sr, 1, &silent, &silent, None);
    let silent_json = silent_analysis.to_value();
    assert!(silent_json["lufs"].is_null(), "{silent_json}");
    assert!(
        silent_json["lufsUnmeasurableReason"]
            .as_str()
            .is_some_and(|s| s.contains("silent")),
        "expected lufsUnmeasurableReason for silent buffer, got: {silent_json}"
    );

    let tone: Vec<f32> = (0..sr as usize)
        .map(|i| 0.25 * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin())
        .collect();
    let tone_analysis = analyze_stereo_buffers(sr, 1, &tone, &tone, None);
    let tone_json = tone_analysis.to_value();
    assert!(tone_json["lufs"].is_number(), "{tone_json}");
    assert!(
        tone_json["lufsUnmeasurableReason"].is_null(),
        "expected null reason when lufs is measurable, got: {tone_json}"
    );
}
