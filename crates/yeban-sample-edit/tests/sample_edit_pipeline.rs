//! Integration tests for `yeban-sample-edit`: WAV I/O, audio slicing + transforms,
//! vocal polishing pipeline, and audio-to-MIDI note extraction.

use std::f32::consts::TAU;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use yeban_sample_edit::{
    AudioSlicerError, NoiseGateParams, SliceOptions, SliceTransform, audio_to_midi_notes,
    load_wav_mono, polish_vocal_mono, slice_audio_file, write_wav_mono,
};

fn unique_temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "yeban-sample-edit-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn synth_sine_burst(sample_rate: u32, freq_hz: f32, dur_s: f32, amp: f32) -> Vec<f32> {
    let n = (sample_rate as f32 * dur_s) as usize;
    let fade = (sample_rate as usize / 200).min(n / 4).max(1);
    (0..n)
        .map(|i| {
            let env = if i < fade {
                i as f32 / fade as f32
            } else if i + fade >= n {
                (n - 1 - i) as f32 / fade as f32
            } else {
                1.0
            };
            amp * env * (TAU * freq_hz * (i as f32) / (sample_rate as f32)).sin()
        })
        .collect()
}

#[test]
fn wav_mono_roundtrip_and_non_finite_rejection() {
    let dir = unique_temp_dir("wav-rt");
    let wav_path = dir.join("tone.wav");
    let sr = 48_000;
    let signal = synth_sine_burst(sr, 440.0, 0.05, 0.5);

    write_wav_mono(&wav_path, &signal, sr).expect("write wav");
    let (loaded, loaded_sr) = load_wav_mono(&wav_path).expect("load wav");
    assert_eq!(loaded_sr, sr);
    assert_eq!(loaded.len(), signal.len());
    for (a, b) in signal.iter().zip(loaded.iter()) {
        assert!((a - b).abs() < 1e-6, "sample mismatch: {a} vs {b}");
    }

    // Non-finite samples must be rejected before creating a partial file.
    let bad_path = dir.join("bad.wav");
    let err = write_wav_mono(&bad_path, &[0.0, f32::NAN, 0.1], sr).unwrap_err();
    assert!(matches!(err, AudioSlicerError::Transform { .. }));
    assert!(!bad_path.exists());

    // Missing file returns Read error.
    let missing = load_wav_mono(&dir.join("does_not_exist.wav")).unwrap_err();
    assert!(matches!(missing, AudioSlicerError::Read { .. }));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slice_audio_file_explicit_cuts_and_tape_transform() {
    let dir = unique_temp_dir("slice-rev");
    let src_wav = dir.join("drum_loop.wav");
    let out_dir = dir.join("slices");
    let sr = 48_000;

    // 3 distinct bursts at 0.0s, 0.25s, 0.50s (total 0.75s).
    let mut pcm = Vec::new();
    for &freq in &[110.0_f32, 220.0, 440.0] {
        pcm.extend(synth_sine_burst(sr, freq, 0.15, 0.7));
        pcm.resize(pcm.len() + (sr as usize / 10), 0.0);
    }
    write_wav_mono(&src_wav, &pcm, sr).expect("write source wav");

    let opts = SliceOptions {
        transform: SliceTransform::Tape { rate: 1.25 },
        base_key: 60,
        cuts: Some(vec![0.0, 0.25, 0.50]),
        ..SliceOptions::default()
    };
    let report = slice_audio_file(&src_wav, &out_dir, &opts).expect("slice audio");
    assert_eq!(report.slices, 3);
    assert_eq!(report.dropped_leading_frames, 0);
    assert!(report.sfz_path.is_file(), "SFZ mapping should be written");
    let sfz_text = std::fs::read_to_string(&report.sfz_path).expect("read sfz");
    assert!(sfz_text.contains("lokey=60"));
    assert!(sfz_text.contains("lokey=62"));
    let wav_count = std::fs::read_dir(&out_dir)
        .expect("read out_dir")
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("wav"))
        .inspect(|e| {
            let (s, loaded_sr) = load_wav_mono(&e.path()).expect("reload slice");
            assert_eq!(loaded_sr, sr);
            assert!(!s.is_empty());
            assert!(s.iter().all(|v| v.is_finite()));
        })
        .count();
    assert_eq!(wav_count, 3);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn polish_vocal_mono_handles_empty_and_active_signal() {
    let sr = 48_000;
    let (empty_out, empty_report) =
        polish_vocal_mono(&[], sr, NoiseGateParams::DEFAULT, &[], &[], &[]);
    assert!(empty_out.is_empty());
    assert_eq!(empty_report.gated_samples, 0);
    assert_eq!(empty_report.breath_spans, 0);
    assert_eq!(empty_report.eq_applied_bands, 0);

    let signal = synth_sine_burst(sr, 261.63, 0.2, 0.4);
    let (out, report) = polish_vocal_mono(&signal, sr, NoiseGateParams::DEFAULT, &[], &[], &[]);
    assert_eq!(out.len(), signal.len());
    // Loud 0.4 (-8 dBFS) sine burst opens the gate after its short fade-in and closes on its fade-out.
    assert!(
        report.gated_samples > 0 && report.gated_samples < signal.len(),
        "expected partial gating on fade-in/out of loud burst, got {}/{}",
        report.gated_samples,
        signal.len()
    );
    assert!(out.iter().all(|v| v.is_finite()));

    let quiet = synth_sine_burst(sr, 261.63, 0.2, 0.0005);
    let (quiet_out, quiet_report) =
        polish_vocal_mono(&quiet, sr, NoiseGateParams::DEFAULT, &[], &[], &[]);
    assert_eq!(quiet_out.len(), quiet.len());
    assert_eq!(quiet_report.gated_samples, quiet.len());
    assert!(quiet_out.iter().all(|v| v.is_finite()));
}

#[test]
fn audio_to_midi_extracts_melodic_pitches_and_handles_edge_inputs() {
    let sr = 48_000;

    // Edge cases: empty audio, zero sample rate, non-positive BPM, empty onsets.
    assert!(audio_to_midi_notes(&[], sr, 120.0, &[0.0]).is_empty());
    assert!(audio_to_midi_notes(&[0.0; 100], 0, 120.0, &[0.0]).is_empty());
    assert!(audio_to_midi_notes(&[0.0; 100], sr, 0.0, &[0.0]).is_empty());
    assert!(audio_to_midi_notes(&[0.0; 100], sr, f64::NAN, &[0.0]).is_empty());
    assert!(audio_to_midi_notes(&[0.0; 100], sr, 120.0, &[]).is_empty());

    // Two clean melodic notes: A4 (440 Hz -> MIDI 69) at 0.05s, E5 (659.255 Hz -> MIDI 76) at 0.45s.
    let mut pcm = vec![0.0_f32; sr as usize]; // 1.0s
    let note1 = synth_sine_burst(sr, 440.0, 0.25, 0.6);
    let note2 = synth_sine_burst(sr, 659.255, 0.25, 0.6);
    let s1 = (0.05 * sr as f32) as usize;
    let s2 = (0.45 * sr as f32) as usize;
    pcm[s1..s1 + note1.len()].copy_from_slice(&note1);
    pcm[s2..s2 + note2.len()].copy_from_slice(&note2);

    let notes = audio_to_midi_notes(&pcm, sr, 120.0, &[0.05, 0.45]);
    assert_eq!(notes.len(), 2, "expected 2 extracted notes, got {notes:?}");
    assert_eq!(notes[0].pitch, 69);
    assert_eq!(notes[1].pitch, 76);
    assert!(notes[0].start_tick < notes[1].start_tick);
    assert!(notes[0].duration_ticks > 0 && notes[1].duration_ticks > 0);
    assert!((1..=127).contains(&notes[0].velocity));
    assert!((1..=127).contains(&notes[1].velocity));
}
