//! 渲染修复前/后的对比审听音频（48kHz 单声道）：
//! 1. bili_vs_qiangdi_{tag}.wav : 唐筚篥与唐双管羌笛同一旋律交替对比，直观检验音色拉开程度
//! 2. winds_audit_{tag}.wav     : 唢呐、葫芦丝、巴乌、芦笙、陶埙（含尾音弯滑与自然收尾，检验音准/尾音/气短/噪点）
//! 3. strings_audit_{tag}.wav   : 二胡（含高音 E5 中等弓压）、古筝（弱/强力度对比）、中阮（弱/强力度对比）、马头琴（CC11 渐强渐弱）

use std::env;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_folk_voice::{CoupledFolkInstrument, CoupledFolkVoice};

const SR: f32 = 48_000.0;

fn write_wav_mono(path: &Path, samples: &[f32]) {
    let peak = samples.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    let gain = if peak > 1e-6 {
        (0.88 / peak).min(1.8)
    } else {
        1.0
    };
    let n = samples.len();
    let data_bytes = (n * 2) as u32;
    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    w.write_all(b"RIFF").unwrap();
    w.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&(SR as u32).to_le_bytes()).unwrap();
    w.write_all(&((SR as u32) * 2).to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &s in samples {
        let v = (s * gain).clamp(-1.0, 1.0);
        let q = (v * 32767.0).round() as i16;
        w.write_all(&q.to_le_bytes()).unwrap();
    }
}

fn push_silence(out: &mut Vec<f32>, dur_s: f32) {
    out.resize(out.len() + (dur_s * SR) as usize, 0.0);
}

fn render_wind_phrase(
    out: &mut Vec<f32>,
    inst: CoupledFolkInstrument,
    notes: &[(f32, f32, bool)], // (hz, dur_s, tail_turn)
    cc2: u8,
) {
    let mut v = CoupledFolkVoice::new();
    v.set_midi_cc(2, cc2);
    v.set_midi_cc(74, 68);
    for (idx, &(hz, dur_s, do_turn)) in notes.iter().enumerate() {
        let legato = idx > 0;
        v.note_on_hz(
            SR,
            inst,
            hz,
            0.82,
            legato,
            if legato { 45.0 } else { 0.0 },
            5.0,
            22.0,
            160.0,
        );
        let n = (dur_s * SR) as usize;
        let turn_at = if do_turn {
            (n as f32 * 0.72) as usize
        } else {
            usize::MAX
        };
        for i in 0..n {
            let u = i as f32 / n.max(1) as f32;
            // Olive swell CC11: 48 -> 114 -> 56
            let swell = (core::f32::consts::PI * u).sin();
            let cc11 = (48.0 + 66.0 * swell).round().clamp(1.0, 127.0) as u8;
            if i % 64 == 0 {
                v.set_midi_cc(11, cc11);
            }
            if i == turn_at {
                v.trigger_tail_turn(-0.38, 220.0);
            }
            let (l, r) = v.process_stereo();
            out.push(0.5 * (l + r));
        }
    }
    v.note_off();
    for _ in 0..(0.65 * SR) as usize {
        let (l, r) = v.process_stereo();
        out.push(0.5 * (l + r));
    }
}

fn render_plucked_dyn(out: &mut Vec<f32>, inst: CoupledFolkInstrument, freqs: &[f32]) {
    let mut v = CoupledFolkVoice::new();
    v.set_midi_cc(11, 108);
    v.set_midi_cc(74, 68);
    // Soft (0.35) then Strong (0.95) pairs
    for &vel in &[0.35_f32, 0.95_f32] {
        for &hz in freqs {
            v.note_on_hz(SR, inst, hz, vel, false, 0.0, 0.0, 0.0, 0.0);
            for _ in 0..(0.55 * SR) as usize {
                let (l, r) = v.process_stereo();
                out.push(0.5 * (l + r));
            }
        }
        v.note_off();
        for _ in 0..(0.45 * SR) as usize {
            let (l, r) = v.process_stereo();
            out.push(0.5 * (l + r));
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let tag = args.get(1).map(|s| s.as_str()).unwrap_or("before");
    let out_dir = args
        .get(2)
        .map(|s| s.as_str())
        .unwrap_or("/tmp/yeban_audit");
    std::fs::create_dir_all(out_dir).unwrap();

    // 1. Bili vs Qiangdi side-by-side on identical frontier melody
    let melody = [
        (293.66, 0.75, false), // D4
        (392.00, 0.65, false), // G4
        (440.00, 1.05, true),  // A4 + tail turn
        (587.33, 0.80, false), // D5
        (440.00, 0.65, false), // A4
        (392.00, 1.10, true),  // G4 + tail turn
    ];
    let mut bq = Vec::new();
    render_wind_phrase(&mut bq, CoupledFolkInstrument::TangBili, &melody, 127);
    push_silence(&mut bq, 0.75);
    render_wind_phrase(&mut bq, CoupledFolkInstrument::TangQiangdi, &melody, 127);
    write_wav_mono(
        Path::new(&format!("{out_dir}/bili_vs_qiangdi_{tag}.wav")),
        &bq,
    );

    // 2. Winds fixes showcase: Suona, Hulusi, Bawu, Lusheng, Xun
    let mut winds = Vec::new();
    render_wind_phrase(
        &mut winds,
        CoupledFolkInstrument::Suona,
        &[(392.0, 0.65, false), (587.33, 0.95, true)],
        127,
    );
    push_silence(&mut winds, 0.45);
    render_wind_phrase(
        &mut winds,
        CoupledFolkInstrument::Hulusi,
        &[(293.66, 0.65, false), (392.0, 0.95, true)],
        127,
    );
    push_silence(&mut winds, 0.45);
    render_wind_phrase(
        &mut winds,
        CoupledFolkInstrument::Bawu,
        &[(293.66, 0.65, false), (392.0, 0.95, true)],
        127,
    );
    push_silence(&mut winds, 0.45);
    render_wind_phrase(
        &mut winds,
        CoupledFolkInstrument::Lusheng,
        &[(293.66, 0.65, false), (440.0, 0.95, true)],
        127,
    );
    push_silence(&mut winds, 0.45);
    render_wind_phrase(
        &mut winds,
        CoupledFolkInstrument::Xun,
        &[(261.63, 0.75, false), (349.23, 0.95, true)],
        127,
    );
    write_wav_mono(
        Path::new(&format!("{out_dir}/winds_audit_{tag}.wav")),
        &winds,
    );

    // 3. Strings fixes showcase: Erhu (with CC2=100 E5), Guzheng (soft vs strong), Zhongruan (soft vs strong)
    let mut strings = Vec::new();
    render_wind_phrase(
        &mut strings,
        CoupledFolkInstrument::Erhu,
        &[
            (293.66, 0.75, false),
            (440.0, 0.75, false),
            (659.25, 1.05, false),
        ],
        100,
    );
    push_silence(&mut strings, 0.50);
    render_plucked_dyn(
        &mut strings,
        CoupledFolkInstrument::Guzheng,
        &[196.0, 329.63, 587.33],
    );
    push_silence(&mut strings, 0.50);
    render_plucked_dyn(
        &mut strings,
        CoupledFolkInstrument::Zhongruan,
        &[146.83, 220.0, 329.63],
    );
    write_wav_mono(
        Path::new(&format!("{out_dir}/strings_audit_{tag}.wav")),
        &strings,
    );

    println!("Rendered {tag} comparison WAVs into {out_dir}");
}
