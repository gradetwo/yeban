//! 渲染唐筚篥与唐羌笛两首完整独奏乐段（经由 DAW 真实 CoupledFolkVoice 管线），
//! 加入中国古管乐特有的橄榄形气肚起伏（CC11 三点曲线）、滑音倚音、打音与渐入揉弦，
//! 输出 48kHz 单声道干声（供左移声学 QA 门禁检测）与带轻微对称单声道厅堂余韵的审听版。

use std::env;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_folk_voice::{CoupledFolkInstrument, CoupledFolkVoice};

const SR: f32 = 48_000.0;

#[derive(Clone, Copy)]
struct NoteEvent {
    dur_s: f32,
    hz: f32, // 0.0 = rest (note_off)
    vel: f32,
    cc11_start: u8,
    cc11_mid: u8,
    cc11_end: u8,
    cc11_peak_pos: f32, // 0.1..0.9 气肚峰值位置
    legato: bool,
    porta_ms: f32,
    vib_rate: f32,
    vib_cents: f32,
    vib_delay_ms: f32,
    grace_semis: f32,
    grace_ms: f32,
    tap_pos: f32, // 0.0 = disabled, else normalized position for 打音
    tap_semis: f32,
    tap_ms: f32,
}

#[allow(clippy::too_many_arguments)]
fn note(
    dur_s: f32,
    hz: f32,
    vel: f32,
    cc0: u8,
    cc_mid: u8,
    cc1: u8,
    legato: bool,
    porta_ms: f32,
    vib_rate: f32,
    vib_cents: f32,
    vib_delay_ms: f32,
) -> NoteEvent {
    NoteEvent {
        dur_s,
        hz,
        vel,
        cc11_start: cc0,
        cc11_mid: cc_mid,
        cc11_end: cc1,
        cc11_peak_pos: 0.45,
        legato,
        porta_ms,
        vib_rate,
        vib_cents,
        vib_delay_ms,
        grace_semis: 0.0,
        grace_ms: 0.0,
        tap_pos: 0.0,
        tap_semis: 0.0,
        tap_ms: 0.0,
    }
}

fn rest(dur_s: f32) -> NoteEvent {
    NoteEvent {
        dur_s,
        hz: 0.0,
        vel: 0.0,
        cc11_start: 80,
        cc11_mid: 80,
        cc11_end: 80,
        cc11_peak_pos: 0.5,
        legato: false,
        porta_ms: 0.0,
        vib_rate: 5.0,
        vib_cents: 0.0,
        vib_delay_ms: 200.0,
        grace_semis: 0.0,
        grace_ms: 0.0,
        tap_pos: 0.0,
        tap_semis: 0.0,
        tap_ms: 0.0,
    }
}

fn render_score(inst: CoupledFolkInstrument, events: &[NoteEvent]) -> Vec<f32> {
    let mut voice = CoupledFolkVoice::new();
    voice.set_midi_cc(74, 84);
    let total_samples: usize = events.iter().map(|e| (e.dur_s * SR) as usize).sum();
    let mut out = Vec::with_capacity(total_samples + (1.5 * SR) as usize);

    for ev in events {
        let n = (ev.dur_s * SR) as usize;
        if ev.hz <= 0.0 {
            voice.note_off();
            for _ in 0..n {
                let (l, r) = voice.process_stereo();
                out.push(0.5 * (l + r));
            }
            continue;
        }

        voice.set_midi_cc(11, ev.cc11_start);
        if ev.grace_semis.abs() > 0.05 && ev.grace_ms > 5.0 {
            voice.set_grace_slide(ev.grace_semis, ev.grace_ms);
        }
        voice.note_on_hz(
            SR,
            inst,
            ev.hz,
            ev.vel,
            ev.legato,
            ev.porta_ms,
            ev.vib_rate,
            ev.vib_cents,
            ev.vib_delay_ms,
        );

        let tap_sample = if ev.tap_pos > 0.05 && ev.tap_pos < 0.92 && ev.tap_ms > 10.0 {
            Some((ev.tap_pos * n as f32) as usize)
        } else {
            None
        };

        let mut last_cc11 = ev.cc11_start;
        let peak_p = ev.cc11_peak_pos.clamp(0.15, 0.85);
        for i in 0..n {
            if i % 32 == 0 {
                let u = i as f32 / (n.max(1) as f32);
                // 余弦平滑三点气肚包络（橄榄形气息推拉）
                let val = if u <= peak_p {
                    let s = 0.5 - 0.5 * (core::f32::consts::PI * (u / peak_p)).cos();
                    ev.cc11_start as f32 + (ev.cc11_mid as f32 - ev.cc11_start as f32) * s
                } else {
                    let s =
                        0.5 - 0.5 * (core::f32::consts::PI * ((u - peak_p) / (1.0 - peak_p))).cos();
                    ev.cc11_mid as f32 + (ev.cc11_end as f32 - ev.cc11_mid as f32) * s
                };
                let cc = val.round().clamp(1.0, 127.0) as u8;
                if cc != last_cc11 {
                    voice.set_midi_cc(11, cc);
                    last_cc11 = cc;
                }
            }
            if let Some(ts) = tap_sample
                && i == ts
            {
                voice.trigger_finger_tap(ev.tap_semis, ev.tap_ms);
            }
            let (l, r) = voice.process_stereo();
            out.push(0.5 * (l + r));
        }
    }

    voice.note_off();
    for _ in 0..((1.3 * SR) as usize) {
        let (l, r) = voice.process_stereo();
        out.push(0.5 * (l + r));
    }
    out
}

/// 极简干净的单声道对称厅堂混响（6条互质延迟梳状 + 2级全通）
fn add_mono_hall(dry: &[f32], wet_mix: f32) -> Vec<f32> {
    let comb_lens = [1553usize, 1811, 2089, 2377, 2683, 3011];
    let comb_fb = [0.76_f32, 0.78, 0.77, 0.79, 0.75, 0.74];
    let mut combs: Vec<Vec<f32>> = comb_lens.iter().map(|&l| vec![0.0_f32; l]).collect();
    let mut c_idx = [0usize; 6];
    let mut c_lp = [0.0_f32; 6];

    let ap_lens = [347usize, 509];
    let mut aps: Vec<Vec<f32>> = ap_lens.iter().map(|&l| vec![0.0_f32; l]).collect();
    let mut a_idx = [0usize; 2];

    let tail = (1.6 * SR) as usize;
    let total = dry.len() + tail;
    let mut out = Vec::with_capacity(total);

    for i in 0..total {
        let x = if i < dry.len() { dry[i] } else { 0.0 };
        let mut sum = 0.0_f32;
        for c in 0..6 {
            let y = combs[c][c_idx[c]];
            c_lp[c] = 0.38 * c_lp[c] + 0.62 * y;
            combs[c][c_idx[c]] = x + comb_fb[c] * c_lp[c];
            c_idx[c] += 1;
            if c_idx[c] >= combs[c].len() {
                c_idx[c] = 0;
            }
            sum += y;
        }
        let mut w = sum * (1.0 / 6.0);
        for a in 0..2 {
            let d = aps[a][a_idx[a]];
            let v = w + 0.52 * d;
            aps[a][a_idx[a]] = v;
            w = d - 0.52 * v;
            a_idx[a] += 1;
            if a_idx[a] >= aps[a].len() {
                a_idx[a] = 0;
            }
        }
        out.push(x + wet_mix * w);
    }
    out
}

fn normalize_peak(samples: &mut [f32], target_peak: f32) {
    let pk = samples.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
    if pk > 1e-6 {
        let g = target_peak / pk;
        for s in samples.iter_mut() {
            *s *= g;
        }
    }
}

fn write_wav_mono(path: &Path, samples: &[f32]) -> std::io::Result<()> {
    let f = File::create(path)?;
    let mut w = BufWriter::new(f);
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    w.write_all(b"RIFF")?;
    w.write_all(&riff_size.to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?; // PCM
    w.write_all(&1u16.to_le_bytes())?; // mono
    w.write_all(&(SR as u32).to_le_bytes())?;
    w.write_all(&((SR as u32) * 2).to_le_bytes())?;
    w.write_all(&2u16.to_le_bytes())?;
    w.write_all(&16u16.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data_bytes.to_le_bytes())?;
    for &s in samples {
        let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        w.write_all(&q.to_le_bytes())?;
    }
    w.flush()
}

fn bili_piece() -> Vec<NoteEvent> {
    // 唐筚篥独奏《渭城出塞意》：橄榄形气肚推拉 + 滑音倚音 + 婉转深揉弦 + 自然叹气收尾
    const D4: f32 = 293.66;
    const E4: f32 = 329.63;
    const G4: f32 = 392.00;
    const A4: f32 = 440.00;
    const B4: f32 = 493.88;
    const D5: f32 = 587.33;
    const E5: f32 = 659.25;

    let mut p1_start = note(1.25, D4, 0.72, 46, 86, 72, false, 45.0, 4.7, 20.0, 260.0);
    p1_start.grace_semis = -1.5;
    p1_start.grace_ms = 95.0;

    let mut p1_a4 = note(1.45, A4, 0.90, 82, 122, 92, true, 75.0, 5.1, 30.0, 200.0);
    p1_a4.grace_semis = -2.0;
    p1_a4.grace_ms = 80.0;
    p1_a4.tap_pos = 0.28;
    p1_a4.tap_semis = 2.0;
    p1_a4.tap_ms = 65.0;

    let mut p1_end = note(1.55, D4, 0.72, 74, 84, 24, true, 85.0, 4.4, 22.0, 240.0);
    p1_end.cc11_peak_pos = 0.30;

    let mut p2_d5 = note(1.75, D5, 0.96, 88, 127, 102, true, 80.0, 5.3, 34.0, 180.0);
    p2_d5.grace_semis = -2.0;
    p2_d5.grace_ms = 75.0;

    let mut p2_a4_hold = note(1.25, A4, 0.84, 86, 98, 42, true, 85.0, 4.8, 26.0, 200.0);
    p2_a4_hold.cc11_peak_pos = 0.35;

    let mut p3_a4 = note(1.05, A4, 0.84, 72, 108, 76, true, 75.0, 4.9, 26.0, 200.0);
    p3_a4.tap_pos = 0.32;
    p3_a4.tap_semis = 2.0;
    p3_a4.tap_ms = 65.0;

    let mut p3_end = note(2.25, D4, 0.74, 72, 86, 16, true, 95.0, 4.3, 24.0, 260.0);
    p3_end.cc11_peak_pos = 0.28;

    vec![
        // 第一乐句：由弱渐起，气肚推至 A4 悲鸣再柔缓回落
        p1_start,
        note(0.68, E4, 0.78, 72, 92, 80, true, 65.0, 4.8, 16.0, 220.0),
        note(0.78, G4, 0.84, 80, 106, 88, true, 70.0, 5.0, 22.0, 200.0),
        p1_a4,
        note(0.62, G4, 0.80, 90, 96, 76, true, 65.0, 4.8, 18.0, 200.0),
        note(0.78, E4, 0.76, 76, 86, 68, true, 75.0, 4.7, 20.0, 220.0),
        p1_end,
        rest(0.45),
        // 第二乐句：悲烈高亢，D5-E5 冲云长啸后蜿蜒而下
        note(0.62, A4, 0.86, 64, 104, 96, false, 45.0, 5.0, 18.0, 180.0),
        note(0.58, B4, 0.90, 94, 114, 104, true, 60.0, 5.1, 20.0, 180.0),
        p2_d5,
        note(0.78, E5, 0.95, 104, 126, 108, true, 68.0, 5.4, 28.0, 160.0),
        note(1.05, D5, 0.90, 108, 116, 84, true, 75.0, 5.1, 28.0, 180.0),
        note(0.62, B4, 0.84, 84, 96, 80, true, 68.0, 4.9, 20.0, 180.0),
        p2_a4_hold,
        rest(0.40),
        // 第三乐句：凄凉回望，悠长气韵散入风中
        note(0.68, G4, 0.80, 54, 92, 80, false, 50.0, 4.8, 18.0, 200.0),
        p3_a4,
        note(0.72, G4, 0.78, 76, 88, 68, true, 75.0, 4.7, 20.0, 220.0),
        note(0.88, E4, 0.74, 68, 80, 62, true, 82.0, 4.6, 22.0, 220.0),
        p3_end,
    ]
}

fn qiangdi_piece() -> Vec<NoteEvent> {
    // 唐羌笛独奏《折杨柳·边塞意》：清越婉转、双管微颤、柔滑倚音与悠远气肚
    const D4: f32 = 293.66;
    const E4: f32 = 329.63;
    const G4: f32 = 392.00;
    const A4: f32 = 440.00;
    const B4: f32 = 493.88;
    const D5: f32 = 587.33;
    const E5: f32 = 659.25;

    let mut q1_start = note(1.15, E4, 0.74, 48, 88, 72, false, 45.0, 4.5, 18.0, 240.0);
    q1_start.grace_semis = -2.0;
    q1_start.grace_ms = 85.0;

    let mut q1_b4 = note(1.30, B4, 0.86, 80, 118, 86, true, 72.0, 4.9, 28.0, 200.0);
    q1_b4.grace_semis = -2.0;
    q1_b4.grace_ms = 75.0;
    q1_b4.tap_pos = 0.30;
    q1_b4.tap_semis = 3.0;
    q1_b4.tap_ms = 62.0;

    let mut q1_end = note(1.35, E4, 0.72, 72, 82, 26, true, 82.0, 4.4, 20.0, 220.0);
    q1_end.cc11_peak_pos = 0.32;

    let mut q2_e5 = note(1.60, E5, 0.92, 88, 124, 96, true, 75.0, 5.2, 30.0, 180.0);
    q2_e5.grace_semis = -2.0;
    q2_e5.grace_ms = 70.0;

    let mut q2_a4_hold = note(1.20, A4, 0.82, 82, 94, 40, true, 80.0, 4.7, 24.0, 200.0);
    q2_a4_hold.cc11_peak_pos = 0.34;

    let mut q3_end = note(2.15, E4, 0.72, 68, 82, 16, true, 90.0, 4.3, 22.0, 240.0);
    q3_end.cc11_peak_pos = 0.28;

    vec![
        // 第一乐句：风沙远眺，柔起婉转
        q1_start,
        note(0.68, G4, 0.78, 72, 92, 80, true, 62.0, 4.7, 16.0, 200.0),
        note(0.76, A4, 0.82, 80, 102, 84, true, 68.0, 4.8, 20.0, 200.0),
        q1_b4,
        note(0.68, A4, 0.80, 84, 92, 74, true, 65.0, 4.7, 18.0, 200.0),
        note(0.76, G4, 0.76, 74, 84, 66, true, 72.0, 4.6, 18.0, 200.0),
        q1_end,
        rest(0.42),
        // 第二乐句：怨杨柳高潮，清越盘旋
        note(0.58, A4, 0.82, 62, 100, 90, false, 42.0, 4.9, 18.0, 180.0),
        note(0.62, B4, 0.86, 90, 110, 98, true, 58.0, 5.0, 20.0, 180.0),
        note(0.88, D5, 0.88, 98, 116, 102, true, 68.0, 5.1, 24.0, 180.0),
        q2_e5,
        note(0.85, D5, 0.86, 96, 108, 82, true, 72.0, 5.0, 24.0, 180.0),
        note(0.72, B4, 0.82, 82, 92, 78, true, 68.0, 4.8, 20.0, 180.0),
        q2_a4_hold,
        rest(0.38),
        // 第三乐句：苍凉余韵落定
        note(0.64, G4, 0.78, 52, 88, 76, false, 48.0, 4.7, 16.0, 200.0),
        note(0.80, A4, 0.80, 76, 98, 74, true, 68.0, 4.8, 22.0, 200.0),
        note(0.68, G4, 0.76, 74, 84, 66, true, 70.0, 4.6, 18.0, 200.0),
        note(0.68, E4, 0.74, 66, 78, 64, true, 72.0, 4.5, 18.0, 220.0),
        note(0.74, D4, 0.72, 64, 76, 62, true, 78.0, 4.4, 20.0, 220.0),
        q3_end,
    ]
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let out_dir = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    let out_path = Path::new(out_dir);
    std::fs::create_dir_all(out_path).expect("create output dir");

    let items = [
        (
            "tang_bili_piece",
            CoupledFolkInstrument::TangBili,
            bili_piece(),
        ),
        (
            "tang_qiangdi_piece",
            CoupledFolkInstrument::TangQiangdi,
            qiangdi_piece(),
        ),
    ];

    for (name, inst, score) in items {
        let mut dry = render_score(inst, &score);
        let dry_pk = dry.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        let mut wet = add_mono_hall(&dry, 0.24);
        normalize_peak(&mut dry, 0.82);
        normalize_peak(&mut wet, 0.84);

        let dry_file = out_path.join(format!("{}_dry_mono.wav", name));
        let wet_file = out_path.join(format!("{}_mono.wav", name));
        write_wav_mono(&dry_file, &dry).expect("write dry wav");
        write_wav_mono(&wet_file, &wet).expect("write wet wav");
        println!(
            "Rendered {}: dur={:.2}s raw_dry_pk={:.3} -> {}",
            name,
            wet.len() as f32 / SR,
            dry_pk,
            wet_file.display()
        );
    }
}
