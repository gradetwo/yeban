//! 鼓机音色特征判据：用 RMS 与过零率钉住 kick/snare/hat 的可观测差异。
use yeban_dsp::drums::{DrumHit, DrumKitParams, DrumMachine, DrumVoice};

fn rms(buf: &[f32]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    let sum: f32 = buf.iter().map(|&x| x * x).sum();
    (sum / buf.len() as f32).sqrt()
}

fn zero_crossings(buf: &[f32]) -> usize {
    buf.windows(2)
        .filter(|w| (w[0] <= 0.0 && w[1] > 0.0) || (w[0] >= 0.0 && w[1] < 0.0))
        .count()
}

#[test]
fn bass808_portamento_glides_between_pitches() {
    let sr = 48_000u32;
    let mut no_porta = DrumMachine::<16>::new(sr);
    let mut with_porta = DrumMachine::<16>::new(sr);

    let mut kit_a = DrumKitParams::DEFAULT;
    kit_a.bass808.portamento_s = 0.0;
    kit_a.bass808.glide_s = 0.005;
    kit_a.bass808.decay_s = 0.6;
    no_porta.set_params(kit_a);

    let mut kit_b = kit_a;
    kit_b.bass808.portamento_s = 0.14;
    with_porta.set_params(kit_b);

    // Trigger low 808 at t=0, then high (+12 semitones = 2.0x) 808 at t=2400 (50 ms) while still ringing.
    no_porta.trigger(DrumHit::new(DrumVoice::Bass808, 0, 1.0));
    no_porta.trigger(DrumHit::new(DrumVoice::Bass808, 2400, 1.0).with_pitch_ratio(2.0));

    with_porta.trigger(DrumHit::new(DrumVoice::Bass808, 0, 1.0));
    with_porta.trigger(DrumHit::new(DrumVoice::Bass808, 2400, 1.0).with_pitch_ratio(2.0));

    let mut buf_a = vec![0.0f32; 9600];
    let mut buf_b = vec![0.0f32; 9600];
    no_porta.render(0, &mut buf_a);
    with_porta.render(0, &mut buf_b);

    // During the glide window (2600..5600), portamento starts from the lower pitch and sweeps up,
    // so it has noticeably fewer zero crossings than the instant jump to +12 semitones.
    let zc_a = zero_crossings(&buf_a[2600..5600]);
    let zc_b = zero_crossings(&buf_b[2600..5600]);
    assert!(
        zc_b < zc_a,
        "expected portamento glide to have lower early pitch frequency (zc_b={zc_b}, zc_a={zc_a})"
    );
    assert!(rms(&buf_b[2600..5600]) > 0.05);
}

#[test]
fn tom_talking_adds_pitch_arch_and_harmonic_drive() {
    let sr = 48_000u32;
    let mut dry = DrumMachine::<16>::new(sr);
    let mut talking = DrumMachine::<16>::new(sr);

    let mut kit_dry = DrumKitParams::DEFAULT;
    kit_dry.tom.talking = 0.0;
    dry.set_params(kit_dry);

    let mut kit_talk = kit_dry;
    kit_talk.tom.talking = 0.85;
    talking.set_params(kit_talk);

    dry.trigger(DrumHit::new(DrumVoice::TomMid, 0, 0.9));
    talking.trigger(DrumHit::new(DrumVoice::TomMid, 0, 0.9));

    let mut buf_dry = vec![0.0f32; 4800];
    let mut buf_talk = vec![0.0f32; 4800];
    dry.render(0, &mut buf_dry);
    talking.render(0, &mut buf_talk);

    let diff_rms: f32 = {
        let sum: f32 = buf_dry
            .iter()
            .zip(buf_talk.iter())
            .map(|(a, b)| (a - b) * (a - b))
            .sum();
        (sum / buf_dry.len() as f32).sqrt()
    };
    assert!(
        diff_rms > 0.05,
        "talking tom should diverge clearly from dry tom (diff_rms={diff_rms})"
    );
    assert!(buf_talk.iter().all(|s| s.is_finite()));
}

#[test]
fn cowbell_phonk_saturates_and_tracks_pitch() {
    let sr = 48_000u32;
    let mut dry = DrumMachine::<16>::new(sr);
    let mut phonk = DrumMachine::<16>::new(sr);

    let mut kit_dry = DrumKitParams::DEFAULT;
    kit_dry.cowbell.phonk = 0.0;
    dry.set_params(kit_dry);

    let mut kit_phonk = kit_dry;
    kit_phonk.cowbell.phonk = 0.9;
    phonk.set_params(kit_phonk);

    let fifth = 2.0_f32.powf(7.0 / 12.0);
    dry.trigger(DrumHit::new(DrumVoice::Cowbell, 0, 0.95).with_pitch_ratio(fifth));
    phonk.trigger(DrumHit::new(DrumVoice::Cowbell, 0, 0.95).with_pitch_ratio(fifth));

    let mut buf_dry = vec![0.0f32; 4800];
    let mut buf_phonk = vec![0.0f32; 4800];
    dry.render(0, &mut buf_dry);
    phonk.render(0, &mut buf_phonk);

    assert!(
        rms(&buf_phonk) > rms(&buf_dry),
        "phonk drive should increase RMS density"
    );
    assert!(buf_phonk.iter().all(|s| s.is_finite()));
}

#[test]
fn custom_choke_group_silences_previous_voice() {
    let sr = 48_000u32;
    let mut unchoked = DrumMachine::<16>::new(sr);
    let mut choked = DrumMachine::<16>::new(sr);

    let mut kit_unchoked = DrumKitParams::DEFAULT;
    kit_unchoked.crash.decay_s = 1.2;
    unchoked.set_params(kit_unchoked);

    let mut kit_choked = kit_unchoked;
    kit_choked.choke_groups[DrumVoice::Crash as usize] = 3;
    kit_choked.choke_groups[DrumVoice::Rimshot as usize] = 3;
    choked.set_params(kit_choked);

    // Crash at t=0, Rimshot in same choke group at t=2400 (50 ms).
    unchoked.trigger(DrumHit::new(DrumVoice::Crash, 0, 1.0));
    unchoked.trigger(DrumHit::new(DrumVoice::Rimshot, 2400, 0.01));

    choked.trigger(DrumHit::new(DrumVoice::Crash, 0, 1.0));
    choked.trigger(DrumHit::new(DrumVoice::Rimshot, 2400, 0.01));

    let mut buf_u = vec![0.0f32; 14_400];
    let mut buf_c = vec![0.0f32; 14_400];
    unchoked.render(0, &mut buf_u);
    choked.render(0, &mut buf_c);

    // After t=4800 (100 ms, well past 3 ms choke fade), the choked crash tail should be near silent.
    let tail_u = rms(&buf_u[4800..]);
    let tail_c = rms(&buf_c[4800..]);
    assert!(
        tail_c < tail_u * 0.15,
        "expected choke group to silence crash tail (tail_c={tail_c}, tail_u={tail_u})"
    );
}

#[test]
fn drum_master_ceiling_bounds_full_kit_sum() {
    let sr = 48_000u32;
    let mut drum = DrumMachine::<16>::new(sr);
    let mut kit = DrumKitParams::DEFAULT;
    kit.master_level = 1.0;
    kit.master_ceiling_db = -6.0;
    drum.set_params(kit);
    for (i, voice) in DrumVoice::ALL.iter().copied().enumerate() {
        drum.trigger(DrumHit::new(voice, (i as u64) * 24, 1.0));
    }
    let mut out = vec![0.0f32; 4800];
    drum.render(0, &mut out);
    let ceiling = 10f32.powf(-6.0 / 20.0);
    let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(
        peak <= ceiling + 1e-5,
        "drum output exceeded ceiling: peak={peak} ceiling={ceiling}"
    );
    assert!(peak > 0.1, "drum output unexpectedly silent");
}

#[test]
fn drum_additive_ceiling_does_not_clip_existing_bus_signal() {
    let sr = 48_000u32;
    let mut drum = DrumMachine::<16>::new(sr);
    let mut kit = DrumKitParams::DEFAULT;
    kit.master_ceiling_db = -12.0;
    drum.set_params(kit);
    // 鼓机静音时，同轨已有音频必须原封不动，不被鼓机 ceiling 误削。
    let mut left = vec![0.9_f32; 512];
    let mut right = vec![-0.85_f32; 512];
    drum.render_stereo_additive(0, &mut left, &mut right);
    assert!(left.iter().all(|&v| (v - 0.9).abs() < 1e-6));
    assert!(right.iter().all(|&v| (v + 0.85).abs() < 1e-6));
    // 鼓机发声时，自身贡献受 ceiling 限制，叠加后仍保留已有信号。
    drum.trigger(DrumHit::new(DrumVoice::Kick, 0, 1.0));
    let mut mono = vec![0.8_f32; 512];
    drum.render_additive(0, &mut mono);
    let ceil = 10f32.powf(-12.0 / 20.0);
    assert!(
        mono.iter().all(|&v| (v - 0.8).abs() <= ceil + 1e-5),
        "鼓机增量贡献不得超出 master_ceiling_db"
    );
    assert!(
        mono.iter().any(|&v| v > 0.8 + 0.05),
        "已有 0.8 信号不应被鼓机 ceiling 压低"
    );
}
