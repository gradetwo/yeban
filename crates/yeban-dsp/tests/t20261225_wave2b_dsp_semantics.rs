//! Wave 2B DSP semantics regression tests (P1-1, P1-2, P1-5, P1-6).

use yeban_dsp::device_param::{AmpCabField, CrusherField, delay_sync_time_s};
use yeban_dsp::math::apply_true_pan;
use yeban_dsp::modulation::{Modulation, ModulationKind, ModulationParams};
use yeban_dsp::polysynth::{NoteEvent, PolySynth, PolySynthParams, PolySynthTables};
use yeban_dsp::tape::{TapeParams, TapeSaturation};

#[test]
fn tape_is_active_for_asym_exciter_modulation_and_trim_without_drive() {
    let mut tape = TapeSaturation::new();
    tape.configure(48_000.0);
    tape.set_params(TapeParams::default());
    assert!(!tape.is_active(), "default zeroed tape must be inactive");

    let asym = TapeParams {
        asym: 0.2,
        mix: 0.5,
        ..Default::default()
    };
    tape.set_params(asym);
    assert!(tape.is_active(), "asym + mix > 0 must activate tape");

    let exc = TapeParams {
        exciter_lo_hz: 2_000.0,
        mix: 0.5,
        ..Default::default()
    };
    tape.set_params(exc);
    assert!(tape.is_active(), "exciter + mix > 0 must activate tape");

    let wow = TapeParams {
        wow_depth_ms: 0.5,
        ..Default::default()
    };
    tape.set_params(wow);
    assert!(tape.is_active(), "wow modulation must activate tape");

    let trim = TapeParams {
        trim_db: 3.0,
        ..Default::default()
    };
    tape.set_params(trim);
    assert!(tape.is_active(), "non-zero trim_db must activate tape");
}

#[test]
fn modulation_kinds_produce_distinct_outputs_and_vibrato_zeroes_feedback() {
    let sr = 48_000.0_f32;
    let input: Vec<f32> = (0..4096)
        .map(|i| 0.4 * libm::sinf(core::f32::consts::TAU * 330.0 * i as f32 / sr))
        .collect();

    let run = |kind: ModulationKind, feedback: f32| {
        let mut m = Modulation::new(sr);
        m.set_params(ModulationParams {
            kind,
            rate_hz: 1.8,
            depth_ms: 2.5,
            delay_ms: 6.0,
            feedback,
            mix: 0.5,
            stereo_phase: 0.25,
            output_db: 0.0,
            ceiling_db: 0.0,
        });
        let mut l = input.clone();
        let mut r = input.clone();
        m.process_stereo(&mut l, &mut r);
        (l, r)
    };

    let (cl, cr) = run(ModulationKind::Chorus, 0.3);
    let (fl, fr) = run(ModulationKind::Flanger, 0.3);
    let (vl0, vr0) = run(ModulationKind::Vibrato, 0.0);
    let (vl9, vr9) = run(ModulationKind::Vibrato, 0.85);

    let rms_diff = |a: &[f32], b: &[f32]| -> f32 {
        (a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>() / a.len() as f32).sqrt()
    };

    assert!(
        rms_diff(&cl, &fl) > 1e-3 || rms_diff(&cr, &fr) > 1e-3,
        "chorus and flanger must differ measurably"
    );
    assert!(
        rms_diff(&cl, &vl0) > 1e-3,
        "chorus and vibrato must differ measurably"
    );
    assert_eq!(vl0, vl9, "vibrato must zero feedback (left)");
    assert_eq!(vr0, vr9, "vibrato must zero feedback (right)");
}

#[test]
fn delay_sync_modes_and_dsp_aliases_match_contract() {
    // 120 BPM quarter = 0.5s; num=1, den=4 -> 1 quarter.
    let straight = delay_sync_time_s(120.0, 1.0, 4.0, 0);
    let dotted = delay_sync_time_s(120.0, 1.0, 4.0, 1);
    let double_dotted = delay_sync_time_s(120.0, 1.0, 4.0, 2);
    let triplet = delay_sync_time_s(120.0, 1.0, 4.0, 3);
    assert!((straight - 0.5).abs() < 1e-6);
    assert!((dotted - 0.75).abs() < 1e-6);
    assert!((double_dotted - 0.875).abs() < 1e-6);
    assert!((triplet - (0.5 * 2.0 / 3.0)).abs() < 1e-6);

    assert_eq!(
        CrusherField::from_name("crush_wet"),
        Some(CrusherField::Mix)
    );
    assert_eq!(
        CrusherField::from_name("crush_ceiling"),
        Some(CrusherField::CeilingDb)
    );
    assert_eq!(
        AmpCabField::from_name("amp_limit_db"),
        Some(AmpCabField::CeilingDb)
    );
}

#[test]
fn true_pan_folds_opposite_channel_and_preserves_unity() {
    assert_eq!(apply_true_pan(0.3, -0.7, 0.0), (0.3, -0.7));
    let (l, r) = apply_true_pan(0.0, 1.0, -1.0);
    assert!((l - 0.5).abs() < 1e-6 && r.abs() < 1e-6, "got ({l}, {r})");
    let (dl, dr) = apply_true_pan(1.0, 1.0, -1.0);
    assert!(
        (dl - 1.0).abs() < 1e-6 && dr.abs() < 1e-6,
        "got ({dl}, {dr})"
    );
    let (rl, rr) = apply_true_pan(1.0, 0.0, 1.0);
    assert!(
        rl.abs() < 1e-6 && (rr - 0.5).abs() < 1e-6,
        "got ({rl}, {rr})"
    );
}

#[test]
fn polysynth_fm_and_filter_tracking_change_spectrum_measurably() {
    let tables = PolySynthTables::from_recipes(&[yeban_dsp::oscillator::HOLLOW]);
    let sr = 48_000_u32;
    let render = |params: PolySynthParams, freq_hz: f32, gain: f32| {
        let mut synth = PolySynth::<8>::new(sr);
        synth.set_params(params, &tables);
        synth.note_on(NoteEvent::new(0, 4096, freq_hz, gain), &tables);
        let mut out = vec![0.0f32; 4096];
        synth.render(&tables, 0, &mut out);
        out
    };

    let base = PolySynthParams::new();
    let fm = PolySynthParams::new().with_fm(3.0, 3.5);
    let sine_out = render(base, 440.0, 0.7);
    let fm_out = render(fm, 440.0, 0.7);
    let diff = (sine_out
        .iter()
        .zip(&fm_out)
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f32>()
        / 4096.0)
        .sqrt();
    assert!(
        diff > 0.1,
        "FM synthesis must diverge from sine: diff={diff}"
    );

    let slope_energy = |buf: &[f32]| -> f32 {
        buf.windows(2)
            .map(|w| (w[1] - w[0]) * (w[1] - w[0]))
            .sum::<f32>()
    };
    let tracked = PolySynthParams::new()
        .with_filter(600.0, 0.0, 0.0, false)
        .with_filter_tracking(2.0, 1.0);
    let soft_low = render(tracked, 130.8128, 0.2);
    let loud_high = render(tracked, 1046.5024, 0.9);
    // Normalize by RMS so we measure brightness, not just level.
    let norm_hf = |buf: &[f32]| -> f32 {
        let rms2 = buf.iter().map(|s| s * s).sum::<f32>();
        if rms2 > 0.0 {
            slope_energy(buf) / rms2
        } else {
            0.0
        }
    };
    assert!(
        norm_hf(&loud_high) > norm_hf(&soft_low) * 2.0,
        "vel_to_cutoff + key_track must brighten loud/high notes: low={} high={}",
        norm_hf(&soft_low),
        norm_hf(&loud_high)
    );
}
