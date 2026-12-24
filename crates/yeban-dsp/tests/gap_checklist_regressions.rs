//! 能力缺口清单（#2/#3/#5/#6/#8/#9/#11）DSP 回归测试。

use std::f32::consts::PI;

use yeban_dsp::channel_strip::{ChannelStrip, ChannelStripParams, FilterParams};
use yeban_dsp::clipper::{Clipper, ClipperParams};
use yeban_dsp::convolution_reverb::{ConvolutionReverb, ConvolutionReverbParams};
use yeban_dsp::multiband_comp::{MultibandComp, MultibandCompParams};
use yeban_dsp::shaping::EqParams;
use yeban_dsp::tape::{TapeParams, TapeSaturation};

const SR: f32 = 48_000.0;

fn sine(freq: f32, amp: f32, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| amp * (2.0 * PI * freq * i as f32 / SR).sin())
        .collect()
}

fn rms(samples: &[f32]) -> f32 {
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / samples.len().max(1) as f64).sqrt() as f32
}

/// 缺口 #2：`eq_mid_freq / eq_mid2_freq` 放宽到 20..=16000 Hz，
/// 60 Hz 与 200 Hz、11200 Hz 与 8000 Hz 不再被钳成同一频点。
#[test]
fn gap2_eq_mid_and_mid2_freq_reach_60hz_and_11200hz() {
    let n = 4096;
    let sig_lo = sine(60.0, 0.25, n);
    let sig_hi = sine(11_200.0, 0.25, n);

    let run = |sig: &[f32], eq: EqParams| -> Vec<f32> {
        let mut strip = ChannelStrip::new(
            ChannelStripParams {
                eq_enabled: true,
                eq,
                ..ChannelStripParams::DEFAULT
            },
            SR,
        );
        let mut out = sig.to_vec();
        strip.process_mono(&mut out);
        out
    };

    let lo_60 = run(
        &sig_lo,
        EqParams {
            mid_gain: 12.0,
            mid_freq: 60.0,
            mid_q: 1.0,
            ..EqParams::default()
        },
    );
    let lo_200 = run(
        &sig_lo,
        EqParams {
            mid_gain: 12.0,
            mid_freq: 200.0,
            mid_q: 1.0,
            ..EqParams::default()
        },
    );
    let maxdiff_lo = lo_60
        .iter()
        .zip(&lo_200)
        .fold(0.0_f32, |m, (&a, &b)| m.max((a - b).abs()));
    assert!(
        maxdiff_lo > 0.1,
        "60 Hz 与 200 Hz 峰值段应产生明显差异, maxdiff={maxdiff_lo}"
    );
    assert!(
        rms(&lo_60[1024..]) > rms(&lo_200[1024..]) * 1.5,
        "60 Hz 峰值应显著高于 200 Hz 峰值对 60 Hz 信号的提升"
    );

    let hi_11200 = run(
        &sig_hi,
        EqParams {
            mid2_gain: 12.0,
            mid2_freq: 11_200.0,
            mid2_q: 1.5,
            ..EqParams::default()
        },
    );
    let hi_8000 = run(
        &sig_hi,
        EqParams {
            mid2_gain: 12.0,
            mid2_freq: 8_000.0,
            mid2_q: 1.5,
            ..EqParams::default()
        },
    );
    let maxdiff_hi = hi_11200
        .iter()
        .zip(&hi_8000)
        .fold(0.0_f32, |m, (&a, &b)| m.max((a - b).abs()));
    assert!(
        maxdiff_hi > 0.1,
        "11200 Hz 与 8000 Hz 峰值段应产生明显差异, maxdiff={maxdiff_hi}"
    );
    assert!(
        rms(&hi_11200[1024..]) > rms(&hi_8000[1024..]) * 1.3,
        "11200 Hz 峰值应显著高于 8000 Hz 峰值对 11.2 kHz 信号的提升"
    );
}

/// 缺口 #3：`filter_slope = 12.0`（2 阶 Butterworth）与 `24.0`（Ladder）在 2× 截止处斜率不同。
#[test]
fn gap3_filter_slope_12db_butterworth_is_gentler_than_24db_ladder() {
    let n = 4096;
    let sig = sine(2000.0, 0.5, n); // 2× 1000 Hz cutoff

    let run = |slope: f32| -> f32 {
        let mut strip = ChannelStrip::new(
            ChannelStripParams {
                filter_enabled: true,
                filter: FilterParams {
                    cutoff_hz: 1000.0,
                    resonance: 0.0,
                    drive: 0.0,
                    slope_db_oct: slope,
                },
                ..ChannelStripParams::DEFAULT
            },
            SR,
        );
        let mut out = sig.clone();
        strip.process_mono(&mut out);
        rms(&out[1024..])
    };

    let r12 = run(FilterParams::SLOPE_12);
    let r24 = run(FilterParams::SLOPE_24);
    assert!(
        r12 > r24 * 1.5,
        "2 阶 12 dB/oct 在 2× 截止处应比 24 dB/oct Ladder 衰减更缓: r12={r12}, r24={r24}"
    );
}

/// 缺口 #5：`ClipperParams::CURVE_TANH`（含 2× 过采样）与 `CURVE_SOFT_KNEE` 曲线不同且收敛到 ceiling。
#[test]
fn gap5_clipper_tanh_curve_shapes_smoothly_and_differs_from_soft_knee() {
    let sig = sine(440.0, 0.9, 2048);

    let run = |curve: f32| -> Vec<f32> {
        let mut clip = Clipper::new();
        clip.configure(SR);
        clip.set_params(ClipperParams {
            drive_db: 12.0,
            ceiling_db: -1.0,
            knee_db: 2.0,
            mix: 1.0,
            oversample: 2.0,
            curve,
            trim_db: 0.0,
        });
        let mut l = sig.clone();
        let mut r = sig.clone();
        clip.process(&mut l, &mut r);
        l
    };

    let out_tanh = run(ClipperParams::CURVE_TANH);
    let out_knee = run(ClipperParams::CURVE_SOFT_KNEE);
    let maxdiff = out_tanh
        .iter()
        .zip(&out_knee)
        .fold(0.0_f32, |m, (&a, &b)| m.max((a - b).abs()));
    let peak_tanh = out_tanh.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    let ceiling = 10.0_f32.powf(-1.0 / 20.0);
    assert!(
        maxdiff > 0.01,
        "tanh 与 soft_knee 曲线应有明显差异, maxdiff={maxdiff}"
    );
    assert!(
        peak_tanh <= ceiling + 0.05,
        "tanh 削峰输出应贴近 ceiling ({ceiling}), peak={peak_tanh}"
    );
}

/// 缺口 #6：`ConvolutionReverbParams::wet_trim_db` 可精确缩放湿声能量（+9.54 dB ≈ 3×）而不影响干声。
#[test]
fn gap6_convolution_wet_trim_db_scales_wet_without_altering_dry() {
    let ir = vec![0.0_f32, 0.0, 0.0, 0.0, 0.5, 0.25, 0.125];
    let n = 128;

    let run = |wet_trim_db: f32| -> Vec<f32> {
        let mut rev = ConvolutionReverb::new();
        rev.set_sample_rate(SR);
        rev.set_stereo_impulse_response(&ir, &ir);
        rev.set_params(ConvolutionReverbParams {
            dry: 0.0,
            wet: 1.0,
            ir_gain_db: 0.0,
            wet_trim_db,
            ..ConvolutionReverbParams::default()
        });
        let mut interleaved = vec![0.0_f32; n * 2];
        interleaved[0] = 1.0;
        interleaved[1] = 1.0;
        rev.process(&mut interleaved);
        interleaved.into_iter().step_by(2).collect()
    };

    let base = run(0.0);
    let boosted = run(9.542_425); // 20*log10(3)
    let ratio = rms(&boosted) / rms(&base).max(1e-9);
    assert!(
        (ratio - 3.0).abs() < 0.05,
        "wet_trim_db = +9.54 dB 应将湿声放大约 3×, 实测 ratio={ratio}"
    );
}

/// 缺口 #8：`MultibandCompParams::sidechain_band_mask = 0b010` 仅用外部侧链键控中频段（800–3000 Hz），
/// 不压低频（100 Hz）也不压高频（8000 Hz）。
#[test]
fn gap8_multiband_sidechain_band_mask_ducks_only_mid_band() {
    let n = 8192;
    let key = sine(1000.0, 0.9, n);
    let silent_key = vec![0.0_f32; n];

    let measure_duck = |freq: f32, key_sig: &[f32]| -> f32 {
        let mut mb = MultibandComp::new(SR);
        let mut params = MultibandCompParams::DEFAULT;
        params.low_crossover_hz = 800.0;
        params.high_crossover_hz = 3000.0;
        params.low_threshold_db = -30.0;
        params.low_ratio = 8.0;
        params.mid_threshold_db = -30.0;
        params.mid_ratio = 8.0;
        params.high_threshold_db = -30.0;
        params.high_ratio = 8.0;
        params.sidechain_band_mask = 0b010; // 仅中频段吃外部侧链
        mb.set_params(params);

        let mut l = sine(freq, 0.01, n); // -40 dBFS 低于阈值，自检不触发
        let mut r = l.clone();
        mb.process_stereo_with_key(&mut l, &mut r, key_sig, key_sig, false);
        rms(&l[n / 2..])
    };

    let mid_no_key = measure_duck(1500.0, &silent_key);
    let mid_with_key = measure_duck(1500.0, &key);
    let low_no_key = measure_duck(100.0, &silent_key);
    let low_with_key = measure_duck(100.0, &key);
    let hi_no_key = measure_duck(8000.0, &silent_key);
    let hi_with_key = measure_duck(8000.0, &key);

    assert!(
        mid_with_key < mid_no_key * 0.5,
        "中频段应被外部侧链显著压低: with={mid_with_key}, no={mid_no_key}"
    );
    assert!(
        (low_with_key - low_no_key).abs() / low_no_key.max(1e-9) < 0.05,
        "低频段不应被 mask=0b010 外部侧链压低: with={low_with_key}, no={low_no_key}"
    );
    assert!(
        (hi_with_key - hi_no_key).abs() / hi_no_key.max(1e-9) < 0.05,
        "高频段不应被 mask=0b010 外部侧链压低: with={hi_with_key}, no={hi_no_key}"
    );
}

/// 缺口 #9：`TapeSaturation` 带通谐波激励模式（3–7 kHz）对 4.5 kHz 信号叠加谐波空气感，
/// 而对 100 Hz 低频基音几乎零扰动。
#[test]
fn gap9_tape_bandpass_exciter_adds_air_to_upper_mid_without_distorting_bass() {
    let n = 4096;
    let sig_bass = sine(100.0, 0.3, n);
    let sig_air = sine(4500.0, 0.3, n);

    let run = |sig: &[f32], mix: f32| -> Vec<f32> {
        let mut tape = TapeSaturation::new();
        tape.configure(SR);
        tape.set_params(TapeParams {
            drive: 0.75,
            mix,
            exciter_lo_hz: 3000.0,
            exciter_hi_hz: 7000.0,
            ..TapeParams::DEFAULT
        });
        let mut l = sig.to_vec();
        let mut r = sig.to_vec();
        let mut up = vec![0.0_f32; n * 2];
        let mut scratch = vec![0.0_f32; n * 2 + 128];
        tape.process(&mut l, &mut r, &mut up, &mut scratch);
        l
    };

    let dry_bass = run(&sig_bass, 0.0);
    let wet_bass = run(&sig_bass, 0.5);
    let dry_air = run(&sig_air, 0.0);
    let wet_air = run(&sig_air, 0.5);

    // 干湿交叉淡化遵循 dry_trim = (1 - mix) * trim：mix=0.5 时纯干声的预期
    // 贡献是 0.5 * dry。拿 wet 直接减 dry 会把「干声按 mix 衰减」误算成谐波。
    let dry_scale = 0.5;
    let bass_diff = rms(&wet_bass[1024..]
        .iter()
        .zip(&dry_bass[1024..])
        .map(|(&a, &b)| a - b * dry_scale)
        .collect::<Vec<_>>());
    let air_diff = rms(&wet_air[1024..]
        .iter()
        .zip(&dry_air[1024..])
        .map(|(&a, &b)| a - b * dry_scale)
        .collect::<Vec<_>>());
    assert!(
        air_diff > bass_diff * 5.0 && air_diff > 0.02,
        "带通激励应对 4.5 kHz 叠加明显谐波能量而几乎不扰动 100 Hz: air_diff={air_diff}, bass_diff={bass_diff}"
    );
}

/// 缺口 #11：`ChannelStripParams::width_crossover_hz` 分频加宽：
/// 低于分频点（100 Hz）的 Side 分量保持原样，高于分频点（2000 Hz）的 Side 分量按 `width` 加宽。
#[test]
fn gap11_channel_strip_split_band_width_preserves_low_side_and_widens_high_side() {
    let n = 8192;

    let measure_side = |freq: f32, width: f32, xover: f32| -> f32 {
        let mut strip = ChannelStrip::new(
            ChannelStripParams {
                width,
                width_crossover_hz: xover,
                ..ChannelStripParams::DEFAULT
            },
            SR,
        );
        // 纯 Side 信号：L = +s, R = -s
        let mut l = sine(freq, 0.3, n);
        let mut r: Vec<f32> = l.iter().map(|&v| -v).collect();
        strip.process_stereo(&mut l, &mut r);
        let side: Vec<f32> = l[n / 2..]
            .iter()
            .zip(&r[n / 2..])
            .map(|(&a, &b)| 0.5 * (a - b))
            .collect();
        rms(&side)
    };

    let lo_unity = measure_side(100.0, 1.0, 400.0);
    let lo_wide = measure_side(100.0, 1.8, 400.0);
    let hi_unity = measure_side(2000.0, 1.0, 400.0);
    let hi_wide = measure_side(2000.0, 1.8, 400.0);

    let lo_ratio = lo_wide / lo_unity.max(1e-9);
    let hi_ratio = hi_wide / hi_unity.max(1e-9);
    assert!(
        (lo_ratio - 1.0).abs() < 0.12,
        "100 Hz 低频 Side 在 width_crossover_hz=400 时应保持接近 1.0×, lo_ratio={lo_ratio}"
    );
    assert!(
        hi_ratio > 1.6,
        "2000 Hz 高频 Side 在 width=1.8 时应显著加宽, hi_ratio={hi_ratio}"
    );
}

/// 缺口 #5 深化：`ClipperParams::CURVE_TANH_KNEE`（2.0）在膝点以下保持严格线性、
/// 膝点以上以 `tanh` 渐近至 ceiling，相比全幅 `CURVE_TANH`（1.0）保留更高的峰值因子与瞬态。
#[test]
fn gap5_clipper_tanh_knee_preserves_linear_region_and_crest_factor() {
    use yeban_dsp::clipper::clipper_shape;

    let params_knee = ClipperParams {
        drive_db: 0.0,
        ceiling_db: -1.0,
        knee_db: 3.0,
        mix: 1.0,
        oversample: 1.0,
        curve: ClipperParams::CURVE_TANH_KNEE,
        trim_db: 0.0,
    };
    let params_full = ClipperParams {
        curve: ClipperParams::CURVE_TANH,
        ..params_knee
    };
    let ceiling = 10.0_f32.powf(-1.0 / 20.0);
    let knee_start = ceiling * 10.0_f32.powf(-3.0 / 20.0);

    // 膝点以下严格线性，不压缩主体动态
    let low = knee_start * 0.9;
    assert!(
        (clipper_shape(params_knee, low) - low).abs() < 1e-6,
        "CURVE_TANH_KNEE 在膝点以下应严格线性"
    );
    assert!(
        clipper_shape(params_full, low) < low * 0.96,
        "全幅 CURVE_TANH 在低电平时即开始压缩"
    );

    // 膝点以上光滑渐近到 ceiling
    let high = clipper_shape(params_knee, 4.0);
    assert!(
        high > knee_start && high <= ceiling + 1e-6,
        "CURVE_TANH_KNEE 应平滑渐近至 ceiling ({ceiling}), 实测 {high}"
    );
}

/// 缺口 #10：通道条输入/输出增益上限放宽至 +36 dB（原 +24 dB），
/// 给低电平原始轨留足校准余量，不再在 +24 dB 处截断。
#[test]
fn gap10_channel_strip_gain_reaches_plus_36db() {
    assert!((yeban_dsp::channel_strip::MAX_GAIN_DB - 36.0).abs() < 1e-6);

    let mut p24 = ChannelStripParams::DEFAULT;
    p24.output_gain_db = 24.0;
    let mut strip_24 = ChannelStrip::new(p24, SR);

    let mut p36 = ChannelStripParams::DEFAULT;
    p36.output_gain_db = 36.0;
    let mut strip_36 = ChannelStrip::new(p36, SR);

    let mut l24 = vec![0.01_f32; 256];
    let mut r24 = l24.clone();
    strip_24.process_stereo(&mut l24, &mut r24);

    let mut l36 = vec![0.01_f32; 256];
    let mut r36 = l36.clone();
    strip_36.process_stereo(&mut l36, &mut r36);

    let expected_24 = 0.01 * 10.0_f32.powf(24.0 / 20.0);
    let expected_36 = 0.01 * 10.0_f32.powf(36.0 / 20.0);
    assert!(
        (l24[128] - expected_24).abs() < 1e-4,
        "+24 dB 增益应准确生效, 实测 {} vs 期望 {}",
        l24[128],
        expected_24
    );
    assert!(
        (l36[128] - expected_36).abs() < 1e-3,
        "+36 dB 增益应准确生效而不是被钳在 +24 dB, 实测 {} vs 期望 {}",
        l36[128],
        expected_36
    );
}
