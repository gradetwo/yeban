//! 盛唐燕乐五件新衍生乐器审听验证（单声道 48 kHz WAV）：
//!
//! 1. `abc_modern_vs_tang_quxiang_vs_tang_wuxian_pipa_mono.wav`：
//!    - A (0.0–11.2s): 现代四弦琵琶（钢丝弦 + 硬义甲 + 五指轮指）
//!    - B (12.2–23.4s): 唐代四弦曲项琵琶（短阔深梨大共鸣箱 21cm + 粗蚕丝弦 + 横抱大拨子批伏/扫拂）
//!    - C (24.4–35.6s): 唐代五弦直项琵琶（狭长薄腔 9cm + 紫檀梣木半月孔 + 五根蚕丝弦 + 徒手指弹柔轮）
//! 2. `tang_hengdi_paiban_geban_mono.wav`：
//!    - Part 1 (0.0–8.5s): 唐代横笛（无笛膜厚壁竹管）独奏
//!    - Part 2 (9.2–13.5s): 唐代拍板（厚实多片檀木）vs 唐代歌板（清脆手持小板+双点）对比
//!    - Part 3 (14.2–25.0s): 盛唐燕乐微型合奏（横笛 + 五弦直项 + 四弦曲项 + 拍板/歌板）

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_strings::{
    CalibratedPluckParams, CoupledPipaEngine, CoupledTangQuxiangPipaEngine,
    CoupledTangWuxianPipaEngine, TANG_QUXIANG_OPEN_FREQS, TANG_WUXIAN_OPEN_FREQS,
};
use yeban_dsp::coupled_winds::{CoupledTangHengdiEngine, JetWindControl};
use yeban_dsp::tang_percussion::{TangGebanEngine, TangPaibanEngine};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn hl40_modern_pipa_params() -> CalibratedPluckParams {
    let base = CoupledPipaEngine::DEFAULT_PARAMS;
    CalibratedPluckParams {
        loop_gain: (base.loop_gain - 0.00002).clamp(0.985, 0.9996),
        lp_alpha: (base.lp_alpha * 1.17033).clamp(0.008, 0.58),
        pluck_pos: (base.pluck_pos * 0.90509).clamp(0.05, 0.45),
        hardness: (base.hardness * 1.08247).clamp(0.20, 0.98),
        body_lp_alpha: (base.body_lp_alpha * 1.11041).clamp(0.0, 0.88),
    }
}

fn apply_subtle_room_mono(dry: &[f32], wet: f32) -> Vec<f32> {
    let n = dry.len();
    let mut out = dry.to_vec();
    let taps: &[(usize, f32)] = &[
        (740, 0.30),
        (1390, -0.24),
        (2260, 0.19),
        (3520, -0.14),
        (5240, 0.10),
        (7810, -0.07),
    ];
    let mut lp = 0.0_f32;
    for i in 0..n {
        let mut r = 0.0_f32;
        for &(d, g) in taps {
            if i >= d {
                r += g * dry[i - d];
            }
        }
        lp += 0.30 * (r - lp);
        out[i] += wet * lp;
    }
    out
}

fn rms_db(buf: &[f32]) -> f32 {
    let mut s = 0.0_f64;
    for &x in buf {
        s += (x as f64) * (x as f64);
    }
    let r = (s / buf.len().max(1) as f64).sqrt().max(1e-9);
    (20.0 * r.log10()) as f32
}

fn normalize_rms(buf: &mut [f32], target_rms_db: f32) {
    let cur = rms_db(buf);
    let mut gain = 10.0_f32.powf((target_rms_db - cur) / 20.0);
    let peak = buf.iter().fold(1e-6_f32, |m, &x| m.max(x.abs()));
    if peak * gain > 0.88 {
        gain = 0.88 / peak;
    }
    for x in buf.iter_mut() {
        *x *= gain;
    }
}

fn analyze_bands(name: &str, buf: &[f32]) {
    let mut e_total = 0.0_f64;
    let mut e_low = 0.0_f64;
    let mut e_mid = 0.0_f64;
    let mut e_hi = 0.0_f64;
    let mut lp450 = 0.0_f32;
    let mut lp2200 = 0.0_f32;
    let a450 = 1.0 - (-2.0 * std::f32::consts::PI * 450.0 / FS_F).exp();
    let a2200 = 1.0 - (-2.0 * std::f32::consts::PI * 2200.0 / FS_F).exp();
    let mut peak = 0.0_f32;
    let mut zc = 0usize;
    let mut prev = 0.0_f32;
    for &x in buf {
        peak = peak.max(x.abs());
        if (x >= 0.0 && prev < 0.0) || (x < 0.0 && prev >= 0.0) {
            zc += 1;
        }
        prev = x;
        lp450 += a450 * (x - lp450);
        lp2200 += a2200 * (x - lp2200);
        let lo = lp450;
        let md = lp2200 - lp450;
        let hi = x - lp2200;
        e_total += (x as f64) * (x as f64);
        e_low += (lo as f64) * (lo as f64);
        e_mid += (md as f64) * (md as f64);
        e_hi += (hi as f64) * (hi as f64);
    }
    let et = e_total.max(1e-12);
    let dur_s = buf.len() as f64 / FS as f64;
    let zcr_hz = (zc as f64) / (2.0 * dur_s);
    println!(
        "[{name}] RMS={:.1} dBFS | Peak={:.3} | Low(<450Hz)={:.1}% | Mid(450-2.2kHz)={:.1}% | High(>2.2kHz)={:.1}% | ZCR~{:.0}Hz",
        rms_db(buf),
        peak,
        100.0 * e_low / et,
        100.0 * e_mid / et,
        100.0 * e_hi / et,
        zcr_hz
    );
}

fn write_wav_mono_16(path: &Path, samples: &[f32], sample_rate: u32) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    let num_samples = samples.len() as u32;
    let byte_rate = sample_rate * 2;
    let data_bytes = num_samples * 2;

    w.write_all(b"RIFF").unwrap();
    w.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&sample_rate.to_le_bytes()).unwrap();
    w.write_all(&byte_rate.to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();

    for &s in samples {
        let c = s.clamp(-1.0, 1.0);
        w.write_all(&((c * 32767.0) as i16).to_le_bytes()).unwrap();
    }
    w.flush().unwrap();
}

fn tang_melody_events() -> Vec<(f32, f32, f32)> {
    vec![
        (0.95, 293.66, 0.92), // D4
        (1.30, 329.63, 0.78), // E4
        (1.58, 392.00, 0.88), // G4
        (1.92, 440.00, 0.95), // A4
        (2.40, 392.00, 0.76), // G4
        (2.68, 329.63, 0.82), // E4
        (3.00, 293.66, 0.90), // D4
        (3.45, 220.00, 0.85), // A3
        (4.10, 329.63, 0.82), // E4
        (4.36, 440.00, 0.90), // A4
        (4.64, 493.88, 0.84), // B4
        (4.92, 587.33, 0.96), // D5
        (5.45, 493.88, 0.78), // B4
        (5.72, 440.00, 0.85), // A4
        (6.02, 392.00, 0.80), // G4
        (6.32, 329.63, 0.88), // E4
        (8.65, 293.66, 0.86), // D4
        (8.98, 220.00, 0.82), // A3
        (9.32, 196.00, 0.80), // G3
        (9.68, 146.83, 0.92), // D3
    ]
}

fn render_modern_pipa() -> Vec<f32> {
    let total = (11.2 * FS_F) as usize;
    let mut eng = CoupledPipaEngine::with_params(FS_F, hl40_modern_pipa_params());
    let mut out = Vec::with_capacity(total);
    #[derive(Clone, Copy)]
    enum Ev {
        Pluck(f32, f32),
        Lunzhi(f32, f32, usize),
    }
    let mut events = Vec::new();
    let chord = [110.0_f32, 146.83, 164.81, 220.0];
    for (i, &f) in chord.iter().enumerate() {
        events.push((
            ((0.10 + i as f32 * 0.016) * FS_F) as usize,
            Ev::Pluck(f, 1.05),
        ));
    }
    for (t, f, v) in tang_melody_events() {
        events.push(((t * FS_F) as usize, Ev::Pluck(f, v)));
    }
    for k in 0..16 {
        let t = 6.80 + k as f32 * 0.082;
        events.push(((t * FS_F) as usize, Ev::Lunzhi(440.0, 0.72, k)));
    }
    for (i, &f) in chord.iter().enumerate() {
        events.push((
            ((10.10 + i as f32 * 0.015) * FS_F) as usize,
            Ev::Pluck(f, 1.10),
        ));
    }
    events.sort_by_key(|e| e.0);
    let mut ei = 0;
    for n in 0..total {
        while ei < events.len() && events[ei].0 == n {
            match events[ei].1 {
                Ev::Pluck(f, v) => eng.pluck(f, v),
                Ev::Lunzhi(f, v, fi) => eng.pluck_lunzhi(f, v, fi),
            }
            ei += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    apply_subtle_room_mono(&out, 0.10)
}

fn render_tang_quxiang_pipa() -> Vec<f32> {
    let total = (11.2 * FS_F) as usize;
    let mut eng = CoupledTangQuxiangPipaEngine::new(FS_F);
    let mut out = Vec::with_capacity(total);
    #[derive(Clone, Copy)]
    enum Ev {
        Pluck(f32, f32),
        PluckBachi(f32, f32, bool),
        PluckStr(usize, f32, f32, bool),
    }
    let mut events = Vec::new();
    // 四弦大拨雄浑扫拂
    for (i, &f) in TANG_QUXIANG_OPEN_FREQS.iter().enumerate() {
        events.push((
            ((0.10 + i as f32 * 0.016) * FS_F) as usize,
            Ev::PluckStr(i, f, 1.05, true),
        ));
    }
    for (t, f, v) in tang_melody_events() {
        events.push(((t * FS_F) as usize, Ev::Pluck(f, v)));
    }
    // 唐代曲项四弦大拨“批伏滚拨”（批厚伏轻）
    for k in 0..14 {
        let t = 6.80 + k as f32 * 0.095;
        let down = k % 2 == 0;
        let vel = if down { 0.86 } else { 0.68 };
        events.push(((t * FS_F) as usize, Ev::PluckBachi(440.0, vel, down)));
    }
    for (i, &f) in TANG_QUXIANG_OPEN_FREQS.iter().enumerate() {
        events.push((
            ((10.10 + i as f32 * 0.015) * FS_F) as usize,
            Ev::PluckStr(i, f, 1.10, true),
        ));
    }
    events.sort_by_key(|e| e.0);
    let mut ei = 0;
    for n in 0..total {
        while ei < events.len() && events[ei].0 == n {
            match events[ei].1 {
                Ev::Pluck(f, v) => eng.pluck(f, v),
                Ev::PluckBachi(f, v, d) => eng.pluck_bachi(f, v, d),
                Ev::PluckStr(s, f, v, d) => eng.pluck_string(s, f, v, d),
            }
            ei += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    apply_subtle_room_mono(&out, 0.11)
}

fn render_tang_wuxian_pipa() -> Vec<f32> {
    let total = (11.2 * FS_F) as usize;
    let mut eng = CoupledTangWuxianPipaEngine::new(FS_F);
    let mut out = Vec::with_capacity(total);
    #[derive(Clone, Copy)]
    enum Ev {
        Pluck(f32, f32),
        PluckFinger(f32, f32, usize),
        PluckStr(usize, f32, f32, usize),
    }
    let mut events = Vec::new();
    // 五弦轻拂琶音（指弹）
    for (i, &f) in TANG_WUXIAN_OPEN_FREQS.iter().enumerate() {
        events.push((
            ((0.10 + i as f32 * 0.022) * FS_F) as usize,
            Ev::PluckStr(i, f, 0.94, i),
        ));
    }
    for (t, f, v) in tang_melody_events() {
        events.push(((t * FS_F) as usize, Ev::Pluck(f, v)));
    }
    // 徒手指弹柔轮
    for k in 0..16 {
        let t = 6.80 + k as f32 * 0.085;
        let vel = 0.68 + 0.07 * (k as f32 * 0.45).sin();
        events.push(((t * FS_F) as usize, Ev::PluckFinger(440.0, vel, k)));
    }
    for (i, &f) in TANG_WUXIAN_OPEN_FREQS.iter().enumerate() {
        events.push((
            ((10.10 + i as f32 * 0.020) * FS_F) as usize,
            Ev::PluckStr(i, f, 1.00, i),
        ));
    }
    events.sort_by_key(|e| e.0);
    let mut ei = 0;
    for n in 0..total {
        while ei < events.len() && events[ei].0 == n {
            match events[ei].1 {
                Ev::Pluck(f, v) => eng.pluck(f, v),
                Ev::PluckFinger(f, v, fi) => eng.pluck_finger(f, v, fi),
                Ev::PluckStr(s, f, v, fi) => eng.pluck_string(s, f, v, fi),
            }
            ei += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    apply_subtle_room_mono(&out, 0.11)
}

fn render_tang_hengdi_solo(dur_s: f32) -> Vec<f32> {
    let total = (dur_s * FS_F) as usize;
    let mut hd = CoupledTangHengdiEngine::new(FS_F);
    let mut out = Vec::with_capacity(total);
    // 唐风五声乐句 (start_s, end_s, hz, pressure)
    let notes: &[(f32, f32, f32, f32)] = &[
        (0.20, 1.35, 587.33, 0.56), // D5
        (1.38, 1.95, 659.25, 0.58), // E5
        (1.98, 2.75, 783.99, 0.62), // G5
        (2.80, 4.05, 880.00, 0.64), // A5
        (4.15, 4.75, 783.99, 0.58), // G5
        (4.78, 5.45, 659.25, 0.56), // E5
        (5.48, 6.20, 587.33, 0.55), // D5
        (6.26, 7.80, 440.00, 0.54), // A4 悠长收音
    ];

    for n in 0..total {
        let t = n as f32 / FS_F;
        let mut ctrl = JetWindControl::default();
        for &(s, e, hz, p) in notes {
            if t >= s && t <= e {
                let age = t - s;
                let rem = e - t;
                let env = (age / 0.09).min(1.0) * (rem / 0.12).min(1.0);
                // 轻柔唐横笛气震颤
                let vib = if age > 0.25 {
                    ((age - 0.25) / 0.35).min(1.0) * (2.0 * std::f32::consts::PI * 5.1 * age).sin()
                } else {
                    0.0
                };
                ctrl.breath_pressure = p * env * (1.0 + 0.045 * vib);
                ctrl.target_hz = hz * (1.0 + 0.0045 * vib);
                ctrl.embouchure_tightness = 0.48;
                ctrl.tongue_valve = if age < 0.015 { 0.65 } else { 0.0 };
                break;
            }
        }
        let (l, r) = hd.tick(&ctrl);
        out.push(0.5 * (l + r));
    }
    apply_subtle_room_mono(&out, 0.12)
}

fn render_paiban_geban_demo() -> Vec<f32> {
    let total = (4.4 * FS_F) as usize;
    let mut pb = TangPaibanEngine::new(FS_F);
    let mut gb = TangGebanEngine::new(FS_F);
    let mut out = Vec::with_capacity(total);

    // 0.15s - 2.0s: 唐代拍板四击（正板-眼-正板-重板）
    let pb_hits: &[(usize, f32, bool)] = &[
        ((0.15 * FS_F) as usize, 1.00, true),
        ((0.65 * FS_F) as usize, 0.72, false),
        ((1.15 * FS_F) as usize, 0.96, true),
        ((1.65 * FS_F) as usize, 1.15, true),
    ];
    // 2.35s - 4.1s: 唐代歌板四击（清脆单击 + 花板双点）
    let gb_hits: &[(usize, f32, bool)] = &[
        ((2.35 * FS_F) as usize, 0.95, false),
        ((2.80 * FS_F) as usize, 0.78, false),
        ((3.25 * FS_F) as usize, 0.98, true), // 双点花板
        ((3.75 * FS_F) as usize, 0.90, false),
    ];
    let mut pi = 0;
    let mut gi = 0;
    for n in 0..total {
        while pi < pb_hits.len() && pb_hits[pi].0 == n {
            pb.strike_accent(pb_hits[pi].1, pb_hits[pi].2);
            pi += 1;
        }
        while gi < gb_hits.len() && gb_hits[gi].0 == n {
            if gb_hits[gi].2 {
                gb.strike_double(gb_hits[gi].1);
            } else {
                gb.strike(gb_hits[gi].1);
            }
            gi += 1;
        }
        let (pl, pr) = pb.process_sample();
        let (gl, gr) = gb.process_sample();
        out.push(0.5 * (pl + pr) + 0.5 * (gl + gr));
    }
    apply_subtle_room_mono(&out, 0.10)
}

fn render_tang_mini_ensemble() -> Vec<f32> {
    let dur_s = 10.6_f32;
    let total = (dur_s * FS_F) as usize;
    let mut hd = CoupledTangHengdiEngine::new(FS_F);
    let mut wx = CoupledTangWuxianPipaEngine::new(FS_F);
    let mut qx = CoupledTangQuxiangPipaEngine::new(FS_F);
    let mut pb = TangPaibanEngine::new(FS_F);
    let mut gb = TangGebanEngine::new(FS_F);

    let mut out = Vec::with_capacity(total);

    // 拍子：96 BPM（一拍 0.625s，四拍一小节 = 2.5s，共 4 小节）
    let beat = 0.625_f32;
    let mut pb_ev: Vec<(usize, f32, bool)> = Vec::new();
    let mut gb_ev: Vec<(usize, f32, bool)> = Vec::new();
    let mut qx_ev: Vec<(usize, usize, f32, f32)> = Vec::new();
    let mut wx_ev: Vec<(usize, f32, f32)> = Vec::new();

    for bar in 0..4 {
        let t0 = 0.20 + bar as f32 * 4.0 * beat;
        // 拍板击每小节第 1 拍正板
        pb_ev.push(((t0 * FS_F) as usize, 0.85, true));
        // 歌板击第 3 拍（第 2、4 小节带轻巧双点）
        gb_ev.push((((t0 + 2.0 * beat) * FS_F) as usize, 0.72, bar % 2 == 1));
        // 曲项四弦大拨在第 1 拍做浑厚扫拂托底
        for (i, &f) in TANG_QUXIANG_OPEN_FREQS.iter().enumerate() {
            qx_ev.push((((t0 + i as f32 * 0.018) * FS_F) as usize, i, f, 0.82));
        }
        // 五弦直项指弹在每拍做柔美五声分解织体
        let arp = [
            293.66_f32, 329.63, 440.0, 293.66, 392.0, 440.0, 587.33, 440.0,
        ];
        for (k, &af) in arp.iter().enumerate() {
            let tk = t0 + k as f32 * (0.5 * beat);
            wx_ev.push(((tk * FS_F) as usize, af, 0.64));
        }
    }
    pb_ev.sort_by_key(|e| e.0);
    gb_ev.sort_by_key(|e| e.0);
    qx_ev.sort_by_key(|e| e.0);
    wx_ev.sort_by_key(|e| e.0);

    // 横笛主旋律（4 小节盛唐抒情乐句）
    let hd_notes: &[(f32, f32, f32, f32)] = &[
        (0.25, 1.40, 587.33, 0.56), // D5
        (1.45, 2.05, 659.25, 0.58), // E5
        (2.10, 2.65, 783.99, 0.60), // G5
        (2.70, 3.85, 880.00, 0.63), // A5
        (3.95, 4.55, 783.99, 0.58), // G5
        (4.60, 5.15, 659.25, 0.56), // E5
        (5.20, 6.35, 587.33, 0.58), // D5
        (6.45, 7.05, 659.25, 0.58), // E5
        (7.10, 7.65, 783.99, 0.60), // G5
        (7.70, 9.60, 587.33, 0.55), // D5 悠长收尾
    ];

    let (mut pi, mut gi, mut qi, mut wi) = (0, 0, 0, 0);
    for n in 0..total {
        let t = n as f32 / FS_F;
        while pi < pb_ev.len() && pb_ev[pi].0 == n {
            pb.strike_accent(pb_ev[pi].1, pb_ev[pi].2);
            pi += 1;
        }
        while gi < gb_ev.len() && gb_ev[gi].0 == n {
            if gb_ev[gi].2 {
                gb.strike_double(gb_ev[gi].1);
            } else {
                gb.strike(gb_ev[gi].1);
            }
            gi += 1;
        }
        while qi < qx_ev.len() && qx_ev[qi].0 == n {
            qx.pluck_string(qx_ev[qi].1, qx_ev[qi].2, qx_ev[qi].3, true);
            qi += 1;
        }
        while wi < wx_ev.len() && wx_ev[wi].0 == n {
            wx.pluck(wx_ev[wi].1, wx_ev[wi].2);
            wi += 1;
        }

        let mut ctrl = JetWindControl::default();
        for &(s, e, hz, p) in hd_notes {
            if t >= s && t <= e {
                let age = t - s;
                let rem = e - t;
                let env = (age / 0.08).min(1.0) * (rem / 0.14).min(1.0);
                let vib = if age > 0.22 {
                    ((age - 0.22) / 0.30).min(1.0) * (2.0 * std::f32::consts::PI * 5.2 * age).sin()
                } else {
                    0.0
                };
                ctrl.breath_pressure = p * env * (1.0 + 0.04 * vib);
                ctrl.target_hz = hz * (1.0 + 0.004 * vib);
                ctrl.embouchure_tightness = 0.48;
                ctrl.tongue_valve = if age < 0.015 { 0.60 } else { 0.0 };
                break;
            }
        }

        let (hl, hr) = hd.tick(&ctrl);
        let (wl, wr) = wx.process_sample();
        let (ql, qr) = qx.process_sample();
        let (pl, pr) = pb.process_sample();
        let (gl, gr) = gb.process_sample();

        let mix = 0.48 * 0.5 * (hl + hr)
            + 0.46 * 0.5 * (wl + wr)
            + 0.40 * 0.5 * (ql + qr)
            + 0.22 * 0.5 * (pl + pr)
            + 0.18 * 0.5 * (gl + gr);
        out.push(mix);
    }
    apply_subtle_room_mono(&out, 0.14)
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");

    // 1. 三段琵琶 A/B/C 对比
    let mut a = render_modern_pipa();
    let mut b = render_tang_quxiang_pipa();
    let mut c = render_tang_wuxian_pipa();
    normalize_rms(&mut a, -17.0);
    normalize_rms(&mut b, -17.0);
    normalize_rms(&mut c, -17.0);
    analyze_bands("A: Modern 4-Str Pipa (Steel+Nails)       ", &a);
    analyze_bands("B: Tang Quxiang 4-Str (BigPear+Bachi)    ", &b);
    analyze_bands("C: Tang Wuxian 5-Str (Slender+Finger)    ", &c);

    let mut abc = Vec::with_capacity(a.len() + b.len() + c.len() + 2 * FS);
    abc.extend_from_slice(&a);
    abc.extend(std::iter::repeat_n(0.0_f32, FS));
    abc.extend_from_slice(&b);
    abc.extend(std::iter::repeat_n(0.0_f32, FS));
    abc.extend_from_slice(&c);
    let p1 = out_dir.join("abc_modern_vs_tang_quxiang_vs_tang_wuxian_pipa_mono.wav");
    write_wav_mono_16(&p1, &abc, FS as u32);
    println!("Wrote {} ({:.2}s)", p1.display(), abc.len() as f32 / FS_F);

    // 2. 唐代横笛 + 拍板/歌板 + 盛唐微型合奏
    let mut p_hd = render_tang_hengdi_solo(8.4);
    let mut p_perc = render_paiban_geban_demo();
    let mut p_ens = render_tang_mini_ensemble();
    normalize_rms(&mut p_hd, -17.5);
    normalize_rms(&mut p_perc, -19.5);
    normalize_rms(&mut p_ens, -16.5);
    analyze_bands("Tang Hengdi (Zero-Membrane Flute)        ", &p_hd);
    analyze_bands("Tang Paiban + Geban (Wood Clappers)      ", &p_perc);
    analyze_bands("Tang Mini Ensemble (5 Tang Instruments)  ", &p_ens);

    let gap = (0.8 * FS_F) as usize;
    let mut tang_all = Vec::with_capacity(p_hd.len() + p_perc.len() + p_ens.len() + 2 * gap);
    tang_all.extend_from_slice(&p_hd);
    tang_all.extend(std::iter::repeat_n(0.0_f32, gap));
    tang_all.extend_from_slice(&p_perc);
    tang_all.extend(std::iter::repeat_n(0.0_f32, gap));
    tang_all.extend_from_slice(&p_ens);
    let p2 = out_dir.join("tang_hengdi_paiban_geban_mono.wav");
    write_wav_mono_16(&p2, &tang_all, FS as u32);
    println!(
        "Wrote {} ({:.2}s)",
        p2.display(),
        tang_all.len() as f32 / FS_F
    );
}
