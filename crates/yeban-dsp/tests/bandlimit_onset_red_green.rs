//! 上移调带限 onset click 红→绿回归（base 失败，修复后通过）。
use yeban_dsp::audio_clip_transform::render_transformed_pcm;

#[test]
fn bandlimited_upward_pitch_suppresses_onset_click_without_touching_normal_audio() {
    let sr = 48_000u32;
    let frames = 48_000usize;
    let sine = |freq: f32, frames: usize| -> Vec<f32> {
        (0..frames)
            .map(|i| 0.7 * (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin())
            .collect()
    };
    let high = sine(15_000.0, frames);
    let out = render_transformed_pcm(&high, 1, sr, 1.0, 1200.0).unwrap();
    let onset_peak = out
        .iter()
        .take(7_200)
        .fold(0.0_f32, |peak, &sample| peak.max(sample.abs()));
    assert!(
        onset_peak <= 0.05,
        "15 kHz +1200 cents onset click must be suppressed, got {onset_peak}"
    );
    let rms = (out.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / out.len() as f64).sqrt();
    assert!(
        rms < 0.01,
        "bandlimited 15 kHz +1200 should stay near-silent, rms={rms}"
    );

    // 正常低频素材（1 kHz 上移八度后 2 kHz 仍远低于 Nyquist）不触发起始淡入。
    let low = sine(1_000.0, 4_800);
    let out = render_transformed_pcm(&low, 1, sr, 1.0, 1200.0).unwrap();
    let rms = (out.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / out.len() as f64).sqrt();
    assert!(
        rms > 0.30,
        "normal 1 kHz +1200 must not be onset-faded, rms={rms}"
    );
}
