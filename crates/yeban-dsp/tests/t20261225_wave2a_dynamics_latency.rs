//! Wave 2A regression tests (P1-7, P1-10):
//! - Limiter engages lookahead GR when `ceiling < threshold` and captures mid-block peaks.
//! - NoiseGate / DeEsser / MultibandComp expose non-negative `max_reduction_db()`.
//! - Compressor supports `hold_s` and `auto_makeup`.
//! - Clipper exposes `latency_frames()` / `latency_samples()`.

use yeban_dsp::clipper::{Clipper, ClipperParams};
use yeban_dsp::compressor::{Compressor, CompressorParams};
use yeban_dsp::deesser::{DeEsser, DeEsserParams};
use yeban_dsp::gate::{GateMode, NoiseGate, NoiseGateParams};
use yeban_dsp::limiter::{Limiter, LimiterConfig};
use yeban_dsp::math::db_to_gain;
use yeban_dsp::multiband_comp::{MultibandComp, MultibandCompParams};

#[test]
fn limiter_engages_when_ceiling_below_threshold_and_tracks_mid_block_peak() {
    let cfg = LimiterConfig {
        threshold: db_to_gain(-1.0),
        ceiling: db_to_gain(-6.0),
        release_per_sample: 0.01,
        lookahead: 16,
        true_peak: false,
    };
    let mut limiter = Limiter::<128>::with_config(cfg);

    let mut left = vec![0.0_f32; 2048];
    let mut right = vec![0.0_f32; 2048];
    // Loud transient near the beginning, silence afterwards so release completes before block end.
    for i in 0..64 {
        left[i] = 0.9;
        right[i] = 0.9;
    }
    limiter.process_stereo(&mut left, &mut right);

    assert!(
        limiter.reduction_count() > 0,
        "ceiling < threshold must engage lookahead gain reduction"
    );
    assert!(
        limiter.max_reduction_db() > 1.0,
        "mid-block peak GR must be retained even after release completes: {}",
        limiter.max_reduction_db()
    );
}

#[test]
fn gate_deesser_and_multiband_report_non_negative_max_reduction_db() {
    let sr = 48_000.0_f32;

    // NoiseGate: quiet signal below threshold produces attenuation.
    let mut gate = NoiseGate::new(
        NoiseGateParams {
            threshold_db: -20.0,
            range_db: -40.0,
            mode: GateMode::Gate,
            attack_s: 0.001,
            release_s: 0.01,
            ..NoiseGateParams::DEFAULT
        },
        sr,
    );
    let mut gl = vec![0.01_f32; 512];
    let mut gr = vec![0.01_f32; 512];
    gate.process_stereo(&mut gl, &mut gr);
    assert!(
        gate.max_reduction_db() > 1.0,
        "gate max_reduction_db must be positive: {}",
        gate.max_reduction_db()
    );

    // DeEsser: loud 7 kHz sine triggers sibilance reduction.
    let mut de = DeEsser::new(sr);
    de.set_params(DeEsserParams {
        freq_hz: 7000.0,
        threshold_db: -24.0,
        range_db: 12.0,
        ratio: 8.0,
        ..DeEsserParams::DEFAULT
    });
    let mut dl: Vec<f32> = (0..2048)
        .map(|i| 0.7 * (2.0 * std::f32::consts::PI * 7000.0 * i as f32 / sr).sin())
        .collect();
    let mut dr = dl.clone();
    de.process_stereo(&mut dl, &mut dr);
    assert!(
        de.max_reduction_db() > 1.0,
        "deesser max_reduction_db must be positive: {}",
        de.max_reduction_db()
    );

    // MultibandComp: loud low/mid signal triggers GR.
    let mut mb = MultibandComp::new(sr);
    mb.set_params(MultibandCompParams {
        low_threshold_db: -24.0,
        low_ratio: 6.0,
        mid_threshold_db: -24.0,
        mid_ratio: 6.0,
        ..MultibandCompParams::DEFAULT
    });
    let mut ml: Vec<f32> = (0..2048)
        .map(|i| 0.6 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr).sin())
        .collect();
    let mut mr = ml.clone();
    mb.process_stereo(&mut ml, &mut mr);
    assert!(
        mb.max_reduction_db() > 0.5,
        "multiband max_reduction_db must be positive: {}",
        mb.max_reduction_db()
    );
}

#[test]
fn compressor_hold_and_auto_makeup_work() {
    let sr = 48_000.0_f32;
    let base = CompressorParams {
        threshold_db: -18.0,
        ratio: 4.0,
        attack_s: 0.001,
        release_s: 0.01,
        makeup_db: 0.0,
        hold_s: 0.0,
        auto_makeup: false,
        ..CompressorParams::DEFAULT
    };
    assert_eq!(base.effective_makeup_db(), 0.0);
    let with_auto = CompressorParams {
        auto_makeup: true,
        ..base
    };
    assert!(
        with_auto.effective_makeup_db() > 5.0,
        "auto_makeup should compensate based on threshold & ratio: {}",
        with_auto.effective_makeup_db()
    );

    let mut c_no_hold = Compressor::new(base, sr);
    let mut c_hold = Compressor::new(
        CompressorParams {
            hold_s: 0.05,
            ..base
        },
        sr,
    );
    for _ in 0..512 {
        c_no_hold.process_gain(0.9, 0.9);
        c_hold.process_gain(0.9, 0.9);
    }
    for _ in 0..1024 {
        c_no_hold.process_gain(0.0, 0.0);
        c_hold.process_gain(0.0, 0.0);
    }
    assert!(
        c_hold.gain_db() < c_no_hold.gain_db() - 0.5,
        "hold must keep compression engaged longer: hold={} no_hold={}",
        c_hold.gain_db(),
        c_no_hold.gain_db()
    );
}

#[test]
fn clipper_reports_oversample_latency() {
    let p1 = ClipperParams {
        oversample: 1.0,
        mix: 1.0,
        ..ClipperParams::DEFAULT
    };
    let p4 = ClipperParams {
        oversample: 4.0,
        mix: 1.0,
        ..ClipperParams::DEFAULT
    };
    assert_eq!(p1.latency_frames(), 0);
    assert!(p4.latency_frames() > 0);
    let mut c = Clipper::new();
    c.set_params(p4);
    assert_eq!(c.latency_samples(), p4.latency_frames() as usize);
}
