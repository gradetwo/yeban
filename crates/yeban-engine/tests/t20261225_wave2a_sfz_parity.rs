//! Wave 2A regression tests (P1-12):
//! - Parser emits `Warning::EmptyLoopRange` for invalid `loop_start >= loop_end`
//!   (loop ignored/one-shot, ISS-MYAOAVQA-92B84B) and `Warning::EmptyRange`
//!   for `locc > hicc` (can never match).
//! - `PreparedRegion::cc_gates_ok(None)` evaluates against default CC value `0`.
//! - `group=G` chokes active `one_shot` voices whose `off_by == G`.

use std::sync::Arc;

use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};
use yeban_sfz::{ParseLimits, Warning};

fn const_sample(val: f32, frames: usize, hz: f32) -> InMemorySample {
    InMemorySample {
        pcm: Arc::new(vec![val; frames]),
        channels: 1,
        sample_hz: hz,
        loop_points: None,
        dfd: None,
    }
}

#[test]
fn parser_warns_on_empty_loop_and_cc_ranges() {
    let text = "\
<region> sample=a.wav key=60 loop_mode=loop_continuous loop_start=100 loop_end=50
<region> sample=b.wav key=62 locc64=100 hicc64=20
";
    let inst = SfzInstrument::load(text.to_owned(), &ParseLimits::default()).expect("parse sfz");
    let empty: Vec<String> = inst
        .warnings()
        .iter()
        .filter_map(|w| match w {
            Warning::EmptyRange { detail, .. } => Some(detail.clone()),
            _ => None,
        })
        .collect();
    let loop_warnings: Vec<String> = inst
        .warnings()
        .iter()
        .filter(|w| matches!(w, Warning::EmptyLoopRange { .. }))
        .map(ToString::to_string)
        .collect();
    assert!(
        loop_warnings
            .iter()
            .any(|d| d.contains("loop_start=100") && d.contains("one-shot")),
        "expected EmptyLoopRange warning, got: {loop_warnings:?}"
    );
    assert!(
        !loop_warnings.iter().any(|d| d.contains("can never match")),
        "loop warning must not claim never-match: {loop_warnings:?}"
    );
    assert!(
        empty.iter().any(|d| d.contains("cc64")),
        "expected cc64 EmptyRange warning, got: {empty:?}"
    );
}

#[test]
fn cc_gates_default_to_zero_when_no_cc_lane_present() {
    let text = "\
<region> sample=low.wav key=60 locc64=0 hicc64=63
<region> sample=high.wav key=62 locc64=64 hicc64=127
";
    let inst = SfzInstrument::load(text.to_owned(), &ParseLimits::default()).expect("parse sfz");
    let samples = vec![
        ("low.wav".to_owned(), const_sample(0.25, 128, 48_000.0)),
        ("high.wav".to_owned(), const_sample(0.25, 128, 48_000.0)),
    ];
    let prepared =
        PreparedSfz::prepare_with_samples(&inst, &samples, 48_000.0).expect("prepare sfz");
    assert_eq!(prepared.regions().len(), 2);
    assert!(
        prepared.regions()[0].cc_gates_ok(None),
        "locc64=0 hicc64=63 must match default CC 0 when no MidiCc lane exists"
    );
    assert!(
        !prepared.regions()[1].cc_gates_ok(None),
        "locc64=64 hicc64=127 must remain gated out at default CC 0"
    );
}

#[test]
fn group_chokes_active_one_shot_voice_with_matching_off_by() {
    let text = "\
<region> sample=open.wav key=46 loop_mode=one_shot group=2 off_by=1 off_mode=fast
<region> sample=closed.wav key=42 loop_mode=one_shot group=1 off_by=1 off_mode=fast
";
    let inst = SfzInstrument::load(text.to_owned(), &ParseLimits::default()).expect("parse sfz");
    let samples = vec![
        ("open.wav".to_owned(), const_sample(0.5, 4096, 48_000.0)),
        ("closed.wav".to_owned(), const_sample(0.5, 512, 48_000.0)),
    ];
    let prepared =
        PreparedSfz::prepare_with_samples(&inst, &samples, 48_000.0).expect("prepare sfz");
    let mut pool = SfzVoicePool::new(48_000.0);
    let started_open = pool.trigger_note(&prepared, 46, 100, 4096, 1.0, None);
    assert!(started_open > 0, "open hat voice should start");
    assert_eq!(pool.active_count(), 1);

    let started_closed = pool.trigger_note(&prepared, 42, 100, 640, 1.0, None);
    assert!(started_closed > 0, "closed hat voice should start");

    // Advance past fast choke fade so the choked one_shot open-hat voice terminates.
    let mut out = vec![0.0_f32; 512];
    pool.render_into(&prepared, 128, &mut out);
    assert!(
        pool.active_count() <= 1,
        "group=1 closed hat must choke one_shot open hat with off_by=1 (active={})",
        pool.active_count()
    );
}
