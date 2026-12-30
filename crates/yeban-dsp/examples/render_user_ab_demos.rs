//! 渲染给用户实耳听感对比的前后 A/B 立体声 WAV（48 kHz / 24-bit PCM）。
//!
//! 输出：
//! 1. `yeban_ab_physical_modeling.wav` — 5 件代表性原声乐器的「原始基线 A vs 72B MFCC 精调参数律 B」逐对对比 + 连续 Morph
//! 2. `yeban_ab_synth_genomes.wav` — 4 件合成器音色的「干单声道 PolySynth A vs 66B 立体声母带级基因组 B」逐对对比 + 4 宏快调 + 连续 Morph

#![allow(missing_docs)]

use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::modal::{ModalParams, ModalVoice};
use yeban_dsp::oscillator::FACTORY_RECIPES;
use yeban_dsp::polysynth::{NoteEvent, PolySynth, PolySynthTables};
use yeban_dsp::timbre_law::{
    ModalInstrumentVoice, ModalTimbreLaw, SynthTimbreGenome, SynthTimbreStage,
    modal_timbre_by_name, synth_genome_by_name,
};

const SR: f32 = 48_000.0;
const SR_U32: u32 = 48_000;

fn write_wav_stereo_24(path: &Path, left: &[f32], right: &[f32]) {
    let n = left.len().min(right.len());
    let mut peak = 0.0_f32;
    for i in 0..n {
        peak = peak.max(left[i].abs()).max(right[i].abs());
    }
    let norm = if peak > 0.84 { 0.84 / peak } else { 1.0 };

    let data_bytes = (n * 2 * 3) as u32;
    let riff_size = 36 + data_bytes;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create output dir");
    }
    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    w.write_all(b"RIFF").unwrap();
    w.write_all(&riff_size.to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&SR_U32.to_le_bytes()).unwrap();
    w.write_all(&(SR_U32 * 6).to_le_bytes()).unwrap();
    w.write_all(&6u16.to_le_bytes()).unwrap();
    w.write_all(&24u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();

    for i in 0..n {
        for s in [left[i] * norm, right[i] * norm] {
            let clamped = s.clamp(-1.0, 1.0);
            let q = (clamped * 8_388_607.0).round() as i32;
            let bytes = q.to_le_bytes();
            w.write_all(&bytes[0..3]).unwrap();
        }
    }
    w.flush().unwrap();

    let mut sum_sq = 0.0_f64;
    for i in 0..n {
        let l = f64::from(left[i] * norm);
        let r = f64::from(right[i] * norm);
        sum_sq += 0.5 * (l * l + r * r);
    }
    let rms_db = 10.0 * (sum_sq / n.max(1) as f64).max(1e-12).log10();
    let peak_db = 20.0 * (peak * norm).max(1e-6).log10();
    println!(
        "Wrote {} ({:.2}s, Peak {:.1} dBFS, RMS {:.1} dBFS)",
        path.display(),
        n as f32 / SR,
        peak_db,
        rms_db
    );
}

fn push_silence(l: &mut Vec<f32>, r: &mut Vec<f32>, secs: f32) {
    let n = (secs * SR) as usize;
    l.resize(l.len() + n, 0.0);
    r.resize(r.len() + n, 0.0);
}

fn normalize_phrase_rms(l: &mut [f32], r: &mut [f32], target_rms: f32) {
    let n = l.len().min(r.len()).max(1);
    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f32;
    for i in 0..n {
        sum_sq += 0.5 * (f64::from(l[i]) * f64::from(l[i]) + f64::from(r[i]) * f64::from(r[i]));
        peak = peak.max(l[i].abs()).max(r[i].abs());
    }
    let rms = (sum_sq / n as f64).sqrt() as f32;
    if rms > 1e-5 {
        let g = (target_rms / rms).min(0.82 / peak.max(1e-5));
        for i in 0..n {
            l[i] *= g;
            r[i] *= g;
        }
    }
}

fn render_baseline_modal_phrase(
    law: &ModalTimbreLaw,
    params: &ModalParams,
    notes: &[(f32, u8, u8, f32)],
    total_s: f32,
    is_bowed: bool,
) -> (Vec<f32>, Vec<f32>) {
    let total = (total_s * SR) as usize;
    let mut out = vec![0.0_f32; total];
    for &(start_s, midi, vel, dur_s) in notes {
        let st = (start_s * SR) as usize;
        let len = ((dur_s + 0.55) * SR) as usize;
        let off = (dur_s * SR) as usize;
        let mut voice = ModalVoice::idle(law.exciter);
        voice.note_on(SR, law.model, midi, vel, params);
        for i in 0..len {
            if st + i >= total {
                break;
            }
            if is_bowed && i == off {
                voice.note_off();
            }
            out[st + i] += voice.process() * 0.55;
        }
    }
    let mut l = out.clone();
    let mut r = out;
    normalize_phrase_rms(&mut l, &mut r, 0.14);
    (l, r)
}

fn render_law_modal_phrase(
    law: &ModalTimbreLaw,
    notes: &[(f32, u8, u8, f32)],
    total_s: f32,
    is_bowed: bool,
) -> (Vec<f32>, Vec<f32>) {
    let total = (total_s * SR) as usize;
    let mut l = vec![0.0_f32; total];
    let mut r = vec![0.0_f32; total];
    for &(start_s, midi, vel, dur_s) in notes {
        let st = (start_s * SR) as usize;
        let len = ((dur_s + 0.65) * SR) as usize;
        let off = (dur_s * SR) as usize;
        let mut voice = ModalInstrumentVoice::new();
        voice.note_on(SR, law, midi, vel);
        for i in 0..len {
            if st + i >= total {
                break;
            }
            if is_bowed && i == off {
                voice.note_off();
            }
            let (sl, sr) = voice.process_stereo();
            l[st + i] += sl * 0.55;
            r[st + i] += sr * 0.55;
        }
    }
    normalize_phrase_rms(&mut l, &mut r, 0.14);
    (l, r)
}

fn render_synth_phrase(
    genome: &SynthTimbreGenome,
    tables: &PolySynthTables,
    notes: &[(f32, u8, u8, f32)],
    total_s: f32,
    with_stage: bool,
) -> (Vec<f32>, Vec<f32>) {
    let total = (total_s * SR) as usize;
    let mut synth = PolySynth::<16>::new(SR_U32);
    synth.set_params(genome.to_polysynth_params(), tables);
    let mut mono = vec![0.0_f32; total];

    let mut events: Vec<(u64, u64, f32, f32)> = notes
        .iter()
        .map(|&(s, midi, vel, dur)| {
            let st = (s * SR) as u64;
            let ed = ((s + dur) * SR) as u64;
            let freq = 440.0 * 2.0_f32.powf((i32::from(midi) - 69) as f32 / 12.0);
            let gain = f32::from(vel) / 127.0;
            (st, ed, freq, gain)
        })
        .collect();
    events.sort_by_key(|e| e.0);

    let mut ev_idx = 0_usize;
    let mut pos = 0_u64;
    for chunk in mono.chunks_mut(128) {
        let end = pos + chunk.len() as u64;
        while ev_idx < events.len() && events[ev_idx].0 < end {
            let (st, ed, freq, gain) = events[ev_idx];
            synth.note_on(NoteEvent::new(st, ed, freq, gain), tables);
            ev_idx += 1;
        }
        synth.render(tables, pos, chunk);
        pos = end;
    }

    let (mut l, mut r) = if with_stage {
        let mut stage = SynthTimbreStage::new();
        stage.configure(SR, genome);
        let mut out_l = vec![0.0_f32; total];
        let mut out_r = vec![0.0_f32; total];
        stage.process_block_mono_to_stereo(&mono, &mut out_l, &mut out_r);
        (out_l, out_r)
    } else {
        (mono.clone(), mono)
    };
    normalize_phrase_rms(&mut l, &mut r, 0.15);
    (l, r)
}

fn main() {
    let out_dir = env::args().nth(1).unwrap_or_else(|| "/tmp".to_owned());
    let out_dir = Path::new(&out_dir);

    // =========================================================================
    // 1. 物理建模前后对比 WAV（5 件乐器 A/B 响度对齐对比 + 连续 Morph）
    // =========================================================================
    let mut ml = Vec::new();
    let mut mr = Vec::new();

    type NoteEvent = (f32, u8, u8, f32);
    type ModalAbCase<'a> = (&'a str, ModalParams, &'a [NoteEvent], f32, bool);
    type SynthAbCase<'a> = (&'a str, &'a [NoteEvent], f32);

    let modal_ab: [ModalAbCase<'_>; 5] = [
        (
            "concert_grand",
            ModalParams {
                damping: 0.0012,
                damping_slope: 0.0020,
                stiffness: 0.0004,
                excitation_x: 0.13,
                pickup_x: 0.25,
                coupling: 0.02,
                coupling_ratio: 1.002,
                ..ModalParams::default()
            },
            &[
                (0.00, 48, 52, 0.9),
                (0.20, 55, 68, 0.9),
                (0.40, 60, 86, 0.9),
                (0.60, 64, 102, 0.9),
                (0.80, 67, 116, 1.1),
                (1.00, 74, 118, 1.2),
            ],
            2.35,
            false,
        ),
        (
            "guzheng_silk",
            ModalParams {
                damping: 0.0015,
                damping_slope: 0.0025,
                stiffness: 0.0003,
                excitation_x: 0.11,
                pickup_x: 0.22,
                ..ModalParams::default()
            },
            &[
                (0.00, 50, 70, 0.8),
                (0.14, 57, 82, 0.8),
                (0.28, 62, 96, 0.8),
                (0.42, 64, 108, 0.8),
                (0.56, 69, 116, 0.9),
                (0.72, 74, 120, 1.1),
                (0.95, 69, 92, 1.0),
            ],
            2.15,
            false,
        ),
        (
            "rhodes_tine",
            ModalParams {
                damping: 0.0012,
                damping_slope: 0.0040,
                mix: 0.65,
                excitation_x: 0.24,
                pickup_x: 0.32,
                ..ModalParams::default()
            },
            &[
                (0.00, 53, 62, 1.0),
                (0.04, 60, 64, 1.0),
                (0.08, 64, 68, 1.0),
                (0.12, 67, 72, 1.0),
                (0.85, 55, 112, 1.1),
                (0.88, 62, 114, 1.1),
                (0.91, 65, 118, 1.1),
                (0.94, 69, 120, 1.1),
            ],
            2.25,
            false,
        ),
        (
            "chamber_cello",
            ModalParams {
                damping: 0.0022,
                damping_slope: 0.0030,
                stiffness: 0.00015,
                excitation_x: 0.12,
                pickup_x: 0.30,
                ..ModalParams::default()
            },
            &[
                (0.00, 43, 88, 0.62),
                (0.66, 48, 98, 0.62),
                (1.32, 50, 108, 0.72),
            ],
            2.35,
            true,
        ),
        (
            "concert_timpani",
            ModalParams {
                damping: 0.0025,
                damping_slope: 0.0045,
                excitation_x: 0.28,
                pickup_x: 0.65,
                ..ModalParams::default()
            },
            &[
                (0.00, 41, 66, 0.5),
                (0.28, 41, 86, 0.5),
                (0.56, 41, 106, 0.6),
                (0.86, 46, 122, 0.9),
            ],
            2.05,
            false,
        ),
    ];

    println!("=== Physical Modeling A/B Timecodes (Loudness-Matched) ===");
    for (name, base_p, phrase, dur, bowed) in &modal_ab {
        let law = modal_timbre_by_name(name).expect("modal preset");
        let t_a = ml.len() as f32 / SR;
        let (al, ar) = render_baseline_modal_phrase(&law, base_p, phrase, *dur, *bowed);
        ml.extend_from_slice(&al);
        mr.extend_from_slice(&ar);
        push_silence(&mut ml, &mut mr, 0.45);

        let t_b = ml.len() as f32 / SR;
        let (bl, br) = render_law_modal_phrase(&law, phrase, *dur, *bowed);
        ml.extend_from_slice(&bl);
        mr.extend_from_slice(&br);
        push_silence(&mut ml, &mut mr, 0.80);

        println!(
            "  {:<18}: A(Baseline) {:>5.2}s | B(72B MFCC-HL) {:>5.2}s",
            name, t_a, t_b
        );
    }

    // 连续 Morph：concert_grand -> guzheng_silk
    let t_morph = ml.len() as f32 / SR;
    let piano = modal_timbre_by_name("concert_grand").unwrap();
    let guzheng = modal_timbre_by_name("guzheng_silk").unwrap();
    let morph_len = (2.8 * SR) as usize;
    let mut m_l = vec![0.0_f32; morph_len];
    let mut m_r = vec![0.0_f32; morph_len];
    let morph_notes = [60u8, 62, 64, 67, 69, 72];
    for (k, &midi) in morph_notes.iter().enumerate() {
        let alpha = k as f32 / (morph_notes.len() - 1) as f32;
        let blended = ModalTimbreLaw::morph(&piano, &guzheng, alpha);
        let st = (k as f32 * 0.34 * SR) as usize;
        let mut voice = ModalInstrumentVoice::new();
        voice.note_on(SR, &blended, midi, 108);
        for i in 0..((1.1 * SR) as usize) {
            if st + i >= morph_len {
                break;
            }
            let (sl, sr) = voice.process_stereo();
            m_l[st + i] += sl * 0.55;
            m_r[st + i] += sr * 0.55;
        }
    }
    normalize_phrase_rms(&mut m_l, &mut m_r, 0.14);
    ml.extend_from_slice(&m_l);
    mr.extend_from_slice(&m_r);
    println!(
        "  {:<18}: Piano -> Guzheng Morph at {:>5.2}s",
        "continuous_morph", t_morph
    );

    write_wav_stereo_24(&out_dir.join("yeban_ab_physical_modeling.wav"), &ml, &mr);

    // =========================================================================
    // 2. 合成器前后对比 WAV（4 件音色 干单声道 A vs 66B 立体声母带级 B + 宏调 + Morph）
    // =========================================================================
    let recipes: Vec<_> = FACTORY_RECIPES.iter().map(|&(_, r)| r).collect();
    let tables = PolySynthTables::from_recipes(&recipes);
    let mut sl = Vec::new();
    let mut sr_vec = Vec::new();

    let synth_ab: [SynthAbCase<'_>; 4] = [
        (
            "warm_analog_brass",
            &[
                (0.00, 48, 96, 0.72),
                (0.00, 55, 96, 0.72),
                (0.00, 60, 104, 0.72),
                (0.00, 64, 108, 0.72),
                (0.85, 50, 104, 0.85),
                (0.85, 57, 104, 0.85),
                (0.85, 62, 112, 0.85),
                (0.85, 65, 116, 0.85),
            ],
            2.15,
        ),
        (
            "glass_fm_pluck",
            &[
                (0.00, 60, 82, 0.28),
                (0.18, 64, 92, 0.28),
                (0.36, 67, 102, 0.28),
                (0.54, 71, 112, 0.28),
                (0.72, 74, 118, 0.45),
                (0.95, 72, 108, 0.55),
            ],
            1.95,
        ),
        (
            "neo_soul_keys",
            &[
                (0.00, 53, 62, 0.75),
                (0.02, 60, 64, 0.75),
                (0.04, 64, 68, 0.75),
                (0.06, 67, 70, 0.75),
                (0.85, 55, 112, 0.85),
                (0.87, 62, 114, 0.85),
                (0.89, 65, 118, 0.85),
                (0.91, 69, 120, 0.85),
            ],
            2.15,
        ),
        (
            "cinematic_choir_pad",
            &[
                (0.00, 48, 96, 1.55),
                (0.00, 55, 96, 1.55),
                (0.00, 62, 104, 1.55),
                (0.00, 67, 104, 1.55),
            ],
            2.35,
        ),
    ];

    println!("\n=== Synth Genome A/B Timecodes (Loudness-Matched) ===");
    for (name, phrase, dur) in &synth_ab {
        let g = synth_genome_by_name(name).expect("synth preset");
        let t_a = sl.len() as f32 / SR;
        let (al, ar) = render_synth_phrase(&g, &tables, phrase, *dur, false);
        sl.extend_from_slice(&al);
        sr_vec.extend_from_slice(&ar);
        push_silence(&mut sl, &mut sr_vec, 0.45);

        let t_b = sl.len() as f32 / SR;
        let (bl, br) = render_synth_phrase(&g, &tables, phrase, *dur, true);
        sl.extend_from_slice(&bl);
        sr_vec.extend_from_slice(&br);
        push_silence(&mut sl, &mut sr_vec, 0.80);

        println!(
            "  {:<20}: A(Dry Mono) {:>5.2}s | B(66B Stereo Stage) {:>5.2}s",
            name, t_a, t_b
        );
    }

    // 4 宏快调 + Morph：warm_analog_brass -> crystal_shimmer_pad
    let t_smorph = sl.len() as f32 / SR;
    let brass = synth_genome_by_name("warm_analog_brass").unwrap();
    let shimmer = synth_genome_by_name("crystal_shimmer_pad").unwrap();
    let bright_brass = brass.adapt_macros(0.65, 0.35, 0.45, 0.65);
    let mid_morph = SynthTimbreGenome::morph(&bright_brass, &shimmer, 0.55);
    let chord = &[
        (0.00, 48, 104, 0.95),
        (0.00, 55, 104, 0.95),
        (0.00, 64, 110, 0.95),
        (0.00, 71, 110, 0.95),
    ];
    let (bl1, br1) = render_synth_phrase(&bright_brass, &tables, chord, 1.35, true);
    let (bl2, br2) = render_synth_phrase(&mid_morph, &tables, chord, 1.55, true);
    let (bl3, br3) = render_synth_phrase(&shimmer, &tables, chord, 1.75, true);
    sl.extend_from_slice(&bl1);
    sr_vec.extend_from_slice(&br1);
    sl.extend_from_slice(&bl2);
    sr_vec.extend_from_slice(&br2);
    sl.extend_from_slice(&bl3);
    sr_vec.extend_from_slice(&br3);
    println!(
        "  {:<20}: Macro Boost + Brass -> Shimmer Morph at {:>5.2}s",
        "macro_and_morph", t_smorph
    );

    write_wav_stereo_24(&out_dir.join("yeban_ab_synth_genomes.wav"), &sl, &sr_vec);
}
