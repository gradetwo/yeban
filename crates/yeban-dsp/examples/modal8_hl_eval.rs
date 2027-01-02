//! 8 件原模态乐器（大钢琴、尼龙吉他、古筝、紫檀马林巴、Rhodes 电钢琴、大提琴、青铜钟、定音鼓）
//! 耦合声学物理建模音准/余量审计、40 维 HL CMA-ES 拟合与新老声音单声道 A/B 对比渲染器。
//!
//! 用法：
//! - `--audit`：全音域音准与动态余量体检
//! - `--eval <inst> p0,p1,...`：单乐器 40 维 HL 目标函数评估
//! - `--compare-wav <path.wav>`：渲染 8 件乐器「旧 ModalVoice vs 新耦合+HL40」单声道 A/B 对比样本

use std::env;
use std::fs::File;
use std::io::{BufWriter, Write};

use yeban_dsp::coupled_strings::CoupledGuzhengEngine;
use yeban_dsp::coupled_western::{
    CoupledBronzeBellEngine, CoupledChamberCelloEngine, CoupledConcertGrandEngine,
    CoupledConcertTimpaniEngine, CoupledNylonGuitarEngine, CoupledRhodesTineEngine,
    CoupledRosewoodMarimbaEngine,
};
use yeban_dsp::timbre_law::{ModalInstrumentVoice, modal_timbre_by_name};

const SR: f32 = 48_000.0;

fn write_wav_mono(path: &str, samples: &[f32]) {
    let f = File::create(path).expect("create wav");
    let mut w = BufWriter::new(f);
    let n = samples.len() as u32;
    let data_bytes = n * 2;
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
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        w.write_all(&v.to_le_bytes()).unwrap();
    }
}

fn p_at(p: &[f32], i: usize, def: f32) -> f32 {
    p.get(i).copied().unwrap_or(def)
}

fn rms_db(xs: &[f32]) -> f32 {
    if xs.is_empty() {
        return -120.0;
    }
    let s: f64 = xs.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
    let r = (s / xs.len() as f64).sqrt().max(1e-7);
    (20.0 * r.log10()) as f32
}

fn estimate_pitch_autocorr(xs: &[f32], f_min: f32, f_max: f32) -> f32 {
    let lag_min = ((SR / f_max) as usize).max(8);
    let lag_max = ((SR / f_min) as usize).min(xs.len() / 2);
    if lag_max <= lag_min + 2 {
        return 0.0;
    }
    let mut best_lag = lag_min;
    let mut best_val = f64::NEG_INFINITY;
    let n = xs.len() - lag_max;
    for lag in lag_min..=lag_max {
        let mut num = 0.0_f64;
        let mut d1 = 0.0_f64;
        let mut d2 = 0.0_f64;
        for i in 0..n {
            let a = f64::from(xs[i]);
            let b = f64::from(xs[i + lag]);
            num += a * b;
            d1 += a * a;
            d2 += b * b;
        }
        let corr = num / (d1 * d2).sqrt().max(1e-12);
        if corr > best_val {
            best_val = corr;
            best_lag = lag;
        }
    }
    // 抛物线插值精化延迟
    let corr_at = |lag: usize| -> f64 {
        let mut num = 0.0_f64;
        let mut d1 = 0.0_f64;
        let mut d2 = 0.0_f64;
        for i in 0..n {
            let a = f64::from(xs[i]);
            let b = f64::from(xs[i + lag]);
            num += a * b;
            d1 += a * a;
            d2 += b * b;
        }
        num / (d1 * d2).sqrt().max(1e-12)
    };
    let mut lag_f = best_lag as f64;
    if best_lag > lag_min && best_lag < lag_max {
        let y0 = corr_at(best_lag - 1);
        let y1 = best_val;
        let y2 = corr_at(best_lag + 1);
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-12 {
            lag_f += (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5);
        }
    }
    (f64::from(SR) / lag_f) as f32
}

fn estimate_pitch_dft_near(xs: &[f32], target_hz: f32) -> f32 {
    let f_lo = target_hz * 0.955;
    let f_hi = target_hz * 1.047;
    let steps = 160usize;
    let mut best_f = target_hz;
    let mut best_mag = -1.0_f64;
    let n = xs.len().min(16_384);
    for s in 0..=steps {
        let f = f_lo + (f_hi - f_lo) * (s as f32 / steps as f32);
        let w = std::f64::consts::TAU * f64::from(f) / f64::from(SR);
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, &v) in xs.iter().take(n).enumerate() {
            let win = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
            let ang = w * i as f64;
            re += f64::from(v) * win * ang.cos();
            im -= f64::from(v) * win * ang.sin();
        }
        let mag = re * re + im * im;
        if mag > best_mag {
            best_mag = mag;
            best_f = f;
        }
    }
    best_f
}

struct EvalStats {
    pk: f32,
    pin: usize,
    dyn_db: f32,
    sw_db: f32,
    lo_db: f32,
    mid_db: f32,
    hi_db: f32,
    air_db: f32,
    tail_db: f32,
}

fn analyze_phrase(xs: &[f32], weak: (usize, usize), strong: (usize, usize)) -> EvalStats {
    let pk = xs.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
    let pin = xs.iter().filter(|&&v| v.abs() > 0.94).count();
    let w_db = rms_db(&xs[weak.0.min(xs.len())..weak.1.min(xs.len())]);
    let s_db = rms_db(&xs[strong.0.min(xs.len())..strong.1.min(xs.len())]);
    let sw_db = (s_db - w_db).max(0.0);
    let tail_s = (xs.len().saturating_sub((0.18 * SR) as usize))..xs.len();
    let tail_db = rms_db(&xs[tail_s]);

    // 4 频段能量估计（简易单极低通拆分）
    let band_energy = |seg: &[f32]| -> (f32, f32, f32, f32) {
        let mut lp1 = 0.0_f32;
        let mut lp2 = 0.0_f32;
        let mut lp3 = 0.0_f32;
        let a1 = (std::f32::consts::TAU * 600.0 / SR).min(0.8);
        let a2 = (std::f32::consts::TAU * 2200.0 / SR).min(0.8);
        let a3 = (std::f32::consts::TAU * 5500.0 / SR).min(0.8);
        let (mut e1, mut e2, mut e3, mut e4) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
        for &v in seg {
            lp1 += a1 * (v - lp1);
            lp2 += a2 * (v - lp2);
            lp3 += a3 * (v - lp3);
            let b1 = lp1;
            let b2 = lp2 - lp1;
            let b3 = lp3 - lp2;
            let b4 = v - lp3;
            e1 += f64::from(b1 * b1);
            e2 += f64::from(b2 * b2);
            e3 += f64::from(b3 * b3);
            e4 += f64::from(b4 * b4);
        }
        let tot = (e1 + e2 + e3 + e4).max(1e-12);
        let db = |e: f64| (10.0 * (e / tot).max(1e-7).log10()) as f32;
        (db(e1), db(e2), db(e3), db(e4))
    };
    let (lo_db, mid_db, hi_db, air_db) =
        band_energy(&xs[strong.0.min(xs.len())..strong.1.min(xs.len())]);
    EvalStats {
        pk,
        pin,
        dyn_db: sw_db,
        sw_db,
        lo_db,
        mid_db,
        hi_db,
        air_db,
        tail_db,
    }
}

/// 渲染旧版 `ModalInstrumentVoice` 乐句用于 A/B 对比（走 legacy ModalVoice 路径）。
fn render_legacy_modal(name: &str, notes: &[(f32, f32, u8, f32)], total_s: f32) -> Vec<f32> {
    let law = modal_timbre_by_name(name).expect("modal law");
    let total = (total_s * SR) as usize;
    let mut out = vec![0.0_f32; total];
    let mut voices: [ModalInstrumentVoice; 6] =
        core::array::from_fn(|_| ModalInstrumentVoice::new());
    let mut off_sample = [usize::MAX; 6];
    let mut next_v = 0usize;
    let mut next_n = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while next_n < notes.len() && t >= notes[next_n].0 {
            let (_, hz, vel, dur) = notes[next_n];
            let vi = next_v % voices.len();
            voices[vi].note_on_hz_legacy(SR, &law, hz, vel);
            off_sample[vi] = i + (dur * SR) as usize;
            next_v += 1;
            next_n += 1;
        }
        let mut s = 0.0_f32;
        for vi in 0..voices.len() {
            if i == off_sample[vi] {
                voices[vi].note_off_legacy();
            }
            let (l, r) = voices[vi].process_stereo_legacy();
            s += 0.5 * (l + r);
        }
        out[i] = s.clamp(-0.95, 0.95);
    }
    out
}

// ---------- 8 件新耦合乐器乐句渲染 ----------

fn render_concert_grand(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledConcertGrandEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
            p_at(p, 5, 1.0),
        );
    }
    // 弱奏分解和弦 -> 强奏饱满柱式和弦 -> 抒情高音旋律收束
    let notes: &[(f32, f32, f32)] = &[
        (0.05, 130.81, 0.36), // C3 弱
        (0.45, 196.00, 0.44), // G3
        (0.85, 261.63, 0.54), // C4
        (1.25, 329.63, 0.68), // E4
        (1.70, 130.81, 0.86), // 强柱式和弦 C3+G3+E4+C5
        (1.71, 196.00, 0.82),
        (1.72, 329.63, 0.88),
        (1.73, 523.25, 0.90),
        (2.85, 392.00, 0.72), // G4
        (3.30, 261.63, 0.78), // C4 收束
    ];
    let total = (4.6 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut ni = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            eng.note_on(notes[ni].1, notes[ni].2);
            ni += 1;
        }
        if i == (4.15 * SR) as usize {
            eng.note_off_all();
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.06 * SR) as usize, (0.42 * SR) as usize),
        ((1.74 * SR) as usize, (2.35 * SR) as usize),
    )
}

fn render_nylon_guitar(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledNylonGuitarEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
            p_at(p, 5, 1.0),
        );
    }
    // 古典吉他阿尔罕布拉风格分解琶音（低音 E2/A2 + 尼龙高音）
    let notes: &[(f32, f32, f32)] = &[
        (0.05, 110.00, 0.38), // A2 弱
        (0.42, 164.81, 0.48), // E3
        (0.75, 220.00, 0.58), // A3
        (1.08, 261.63, 0.68), // C4
        (1.42, 329.63, 0.84), // E4 强
        (1.80, 110.00, 0.86), // 满把位琶音
        (1.86, 164.81, 0.80),
        (1.92, 220.00, 0.82),
        (1.98, 261.63, 0.85),
        (2.04, 329.63, 0.88),
        (2.85, 220.00, 0.72),
    ];
    let total = (4.2 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut ni = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            eng.pluck(notes[ni].1, notes[ni].2);
            ni += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.06 * SR) as usize, (0.38 * SR) as usize),
        ((1.82 * SR) as usize, (2.45 * SR) as usize),
    )
}

fn render_guzheng_new() -> Vec<f32> {
    let law = modal_timbre_by_name("guzheng_silk").expect("guzheng_silk law");
    let mut voice = ModalInstrumentVoice::new();
    let notes: &[(f32, f32, u8)] = &[
        (0.05, 196.00, 51),
        (0.48, 220.00, 71),
        (0.88, 293.66, 94),
        (1.28, 329.63, 107),
        (1.70, 293.66, 91),
        (1.77, 329.63, 99),
        (1.84, 392.00, 107),
        (1.91, 440.00, 112),
        (1.98, 587.33, 117),
        (2.80, 293.66, 102),
    ];
    let total = (4.2 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut ni = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            voice.note_on_hz(SR, &law, notes[ni].1, notes[ni].2);
            ni += 1;
        }
        let (l, r) = voice.process_stereo();
        out.push(0.5 * (l + r));
    }
    out
}

fn render_rosewood_marimba(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledRosewoodMarimbaEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
            p_at(p, 5, 1.0),
        );
    }
    let notes: &[(f32, f32, f32)] = &[
        (0.05, 196.00, 0.36), // G3 弱
        (0.45, 246.94, 0.54), // B3
        (0.85, 293.66, 0.70), // D4
        (1.25, 392.00, 0.88), // G4 强
        (1.65, 493.88, 0.84), // B4
        (1.98, 587.33, 0.90), // D5
        (2.35, 392.00, 0.76), // G4
        (2.68, 293.66, 0.72), // D4
        (3.02, 196.00, 0.85), // G3 收束
    ];
    let total = (4.1 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut ni = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            eng.strike(notes[ni].1, notes[ni].2);
            ni += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.06 * SR) as usize, (0.38 * SR) as usize),
        ((1.26 * SR) as usize, (1.62 * SR) as usize),
    )
}

fn render_rhodes_tine(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledRhodesTineEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
            p_at(p, 5, 1.0),
        );
    }
    // 柔美 pp 铃声和弦 -> 强奏 ff 温暖 Rhodes bark 和弦
    let notes: &[(f32, f32, f32)] = &[
        (0.05, 174.61, 0.34), // Fmaj7 弱奏
        (0.07, 220.00, 0.32),
        (0.09, 261.63, 0.36),
        (0.11, 329.63, 0.38),
        (1.45, 146.83, 0.88), // Dm9 强奏（激出标志性 Rhodes bark + bell）
        (1.47, 220.00, 0.84),
        (1.49, 261.63, 0.86),
        (1.51, 329.63, 0.90),
        (2.85, 196.00, 0.66), // G13
        (2.87, 246.94, 0.64),
        (2.89, 329.63, 0.68),
    ];
    let total = (4.3 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut ni = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            eng.note_on(notes[ni].1, notes[ni].2);
            ni += 1;
        }
        if i == (3.95 * SR) as usize {
            eng.note_off_all();
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.12 * SR) as usize, (0.75 * SR) as usize),
        ((1.52 * SR) as usize, (2.25 * SR) as usize),
    )
}

fn render_chamber_cello(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledChamberCelloEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
        );
    }
    // 巴赫风格浑厚大提琴乐句：C3 弱起 -> G3 渐强 -> A3 歌唱 -> F3 -> C3 收弓
    let segs: &[(f32, f32, f32, f32)] = &[
        (0.95, 130.81, 0.42, 0.36),
        (0.95, 196.00, 0.72, 0.52),
        (1.05, 220.00, 0.80, 0.58),
        (0.90, 174.61, 0.64, 0.48),
        (0.95, 130.81, 0.52, 0.42),
        (0.45, 130.81, 0.0, 0.0),
    ];
    let total: usize = segs.iter().map(|s| (s.0 * SR) as usize).sum();
    let mut out = Vec::with_capacity(total);
    for (si, &(dur, hz, bv, bf)) in segs.iter().enumerate() {
        eng.set_target_note(hz, if si == 0 { 0.0 } else { 0.065 });
        eng.set_bow(bv, bf);
        let n = (dur * SR) as usize;
        for _ in 0..n {
            let (l, r) = eng.process_sample();
            out.push(0.5 * (l + r));
        }
    }
    (
        out,
        ((0.25 * SR) as usize, (0.78 * SR) as usize),
        ((2.10 * SR) as usize, (2.80 * SR) as usize),
    )
}

fn render_bronze_bell(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledBronzeBellEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
            p_at(p, 5, 1.0),
        );
    }
    let notes: &[(f32, f32, f32)] = &[
        (0.05, 293.66, 0.40), // D4 轻敲
        (1.35, 349.23, 0.86), // F4 强鸣（凸显小三度钟韵与慢拍频）
        (2.85, 293.66, 0.90), // D4 浑厚收尾
    ];
    let total = (4.8 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut ni = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            eng.strike(notes[ni].1, notes[ni].2);
            ni += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.08 * SR) as usize, (0.85 * SR) as usize),
        ((1.38 * SR) as usize, (2.25 * SR) as usize),
    )
}

fn render_concert_timpani(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledConcertTimpaniEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
            p_at(p, 5, 1.0),
        );
    }
    // 交响乐定音鼓经典 G2 -> C3 单击 + 渐强滚奏重落
    let mut notes: Vec<(f32, f32, f32)> = vec![
        (0.05, 98.00, 0.38),  // G2 弱击
        (0.80, 130.81, 0.88), // C3 强击
        (1.55, 98.00, 0.78),  // G2
    ];
    // 滚奏渐强（2.05s -> 3.05s）
    let mut t = 2.05_f32;
    while t < 3.05 {
        let vel = 0.35 + 0.55 * ((t - 2.05) / 1.00);
        notes.push((t, 98.00, vel));
        t += 0.068;
    }
    notes.push((3.12, 130.81, 0.94)); // C3 交响重落
    let total = (4.4 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut ni = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            eng.strike(notes[ni].1, notes[ni].2);
            ni += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.06 * SR) as usize, (0.55 * SR) as usize),
        ((0.81 * SR) as usize, (1.35 * SR) as usize),
    )
}

fn eval_instrument(inst: &str, params: &[f32]) -> (f32, EvalStats) {
    let (buf, weak, strong) = match inst {
        "concert_grand" => render_concert_grand(params),
        "nylon_guitar" => render_nylon_guitar(params),
        "rosewood_marimba" => render_rosewood_marimba(params),
        "rhodes_tine" => render_rhodes_tine(params),
        "chamber_cello" => render_chamber_cello(params),
        "bronze_bell" => render_bronze_bell(params),
        "concert_timpani" => render_concert_timpani(params),
        _ => panic!("unknown instrument: {inst}"),
    };
    let st = analyze_phrase(&buf, weak, strong);
    // 40 维 HL 物理声学目标（动态余量 + 弱强层次 + 乐器特定频谱平衡 + 零破音）
    let (tgt_pk, tgt_sw, tgt_lo, tgt_mid, tgt_hi) = match inst {
        "concert_grand" => (0.72, 10.5, -2.5, -5.5, -14.0),
        "nylon_guitar" => (0.68, 9.5, -2.2, -5.2, -14.8),
        "rosewood_marimba" => (0.72, 11.5, -1.8, -6.5, -18.0),
        "rhodes_tine" => (0.72, 11.0, -2.2, -5.8, -14.5),
        "chamber_cello" => (0.70, 7.5, -1.6, -6.2, -16.5),
        "bronze_bell" => (0.72, 10.5, -3.5, -4.5, -11.5),
        "concert_timpani" => (0.78, 12.0, -0.8, -12.0, -24.0),
        _ => (0.72, 10.0, -2.0, -6.0, -15.0),
    };
    let mut loss = 0.0_f32;
    if st.pin > 0 {
        loss += 25.0 + st.pin as f32 * 0.5;
    }
    if st.pk < 0.35 {
        loss += (0.35 - st.pk) * 30.0;
    } else if st.pk > 0.88 {
        loss += (st.pk - 0.88) * 45.0;
    } else {
        loss += (st.pk - tgt_pk).abs() * 3.5;
    }
    if st.sw_db < tgt_sw - 2.5 {
        loss += (tgt_sw - 2.5 - st.sw_db) * 1.4;
    }
    loss += (st.lo_db - tgt_lo).abs() * 0.45;
    loss += (st.mid_db - tgt_mid).abs() * 0.45;
    loss += (st.hi_db - tgt_hi).abs() * 0.35;
    if st.air_db > -18.0 {
        loss += (st.air_db + 18.0) * 1.2;
    }
    (loss, st)
}

fn run_audit() {
    println!("=== PRE-FIT PITCH & HEADROOM AUDIT (MODAL 7 NEW) ===");
    let pitch_checks: &[(&str, &[f32])] = &[
        ("concert_grand", &[130.81, 261.63, 440.0, 523.25]),
        ("nylon_guitar", &[110.0, 196.0, 293.66, 392.0]),
        ("rosewood_marimba", &[196.0, 293.66, 440.0, 587.33]),
        ("rhodes_tine", &[146.83, 261.63, 440.0, 523.25]),
        ("chamber_cello", &[98.0, 130.81, 196.0, 293.66]),
        ("bronze_bell", &[220.0, 293.66, 392.0]),
        ("concert_timpani", &[82.41, 98.0, 130.81, 164.81]),
    ];
    for &(inst, freqs) in pitch_checks {
        let mut max_c = 0.0_f32;
        for &f0 in freqs {
            let n = (0.75 * SR) as usize;
            let mut buf = Vec::with_capacity(n);
            match inst {
                "concert_grand" => {
                    let mut e = CoupledConcertGrandEngine::new(SR);
                    e.note_on(f0, 0.78);
                    for _ in 0..n {
                        let (l, r) = e.process_sample();
                        buf.push(0.5 * (l + r));
                    }
                }
                "nylon_guitar" => {
                    let mut e = CoupledNylonGuitarEngine::new(SR);
                    e.pluck(f0, 0.78);
                    for _ in 0..n {
                        let (l, r) = e.process_sample();
                        buf.push(0.5 * (l + r));
                    }
                }
                "rosewood_marimba" => {
                    let mut e = CoupledRosewoodMarimbaEngine::new(SR);
                    e.strike(f0, 0.80);
                    for _ in 0..n {
                        let (l, r) = e.process_sample();
                        buf.push(0.5 * (l + r));
                    }
                }
                "rhodes_tine" => {
                    let mut e = CoupledRhodesTineEngine::new(SR);
                    e.note_on(f0, 0.75);
                    for _ in 0..n {
                        let (l, r) = e.process_sample();
                        buf.push(0.5 * (l + r));
                    }
                }
                "chamber_cello" => {
                    let mut e = CoupledChamberCelloEngine::new(SR);
                    e.set_vibrato(0.0, 10.0, 0.0);
                    e.set_target_note(f0, 0.0);
                    e.set_bow(0.65, 0.48);
                    for _ in 0..n {
                        let (l, r) = e.process_sample();
                        buf.push(0.5 * (l + r));
                    }
                }
                "bronze_bell" => {
                    let mut e = CoupledBronzeBellEngine::new(SR);
                    e.strike(f0, 0.80);
                    for _ in 0..n {
                        let (l, r) = e.process_sample();
                        buf.push(0.5 * (l + r));
                    }
                }
                "concert_timpani" => {
                    let mut e = CoupledConcertTimpaniEngine::new(SR);
                    e.strike(f0, 0.80);
                    for _ in 0..n {
                        let (l, r) = e.process_sample();
                        buf.push(0.5 * (l + r));
                    }
                }
                _ => {}
            }
            let est = if inst == "bronze_bell" {
                estimate_pitch_dft_near(&buf[(0.18 * SR) as usize..(0.62 * SR) as usize], f0)
            } else {
                estimate_pitch_autocorr(
                    &buf[(0.18 * SR) as usize..(0.62 * SR) as usize],
                    f0 * 0.85,
                    f0 * 1.18,
                )
            };
            let cents = 1200.0 * (est / f0).max(0.1).log2();
            if cents.abs() > 4.0 {
                println!("   detail {inst:<16} target={f0:6.2} est={est:6.2} ({cents:+5.1}c)");
            }
            max_c = max_c.max(cents.abs());
        }
        let (loss, st) = eval_instrument(inst, &[]);
        println!(
            "AUDIT {inst:<16} | max|c|={max_c:5.1}c | pk={:.4} pin={} sw={:4.1}dB lo={:5.1} mid={:5.1} hi={:5.1} loss={loss:.3}",
            st.pk, st.pin, st.sw_db, st.lo_db, st.mid_db, st.hi_db
        );
    }
}

fn run_compare_wav(out_path: &str) {
    let mut full: Vec<f32> = Vec::new();
    let gap_ab = vec![0.0_f32; (0.55 * SR) as usize];
    let gap_inst = vec![0.0_f32; (0.95 * SR) as usize];

    let active_rms = |buf: &[f32]| -> f32 {
        let win = (0.020 * SR) as usize; // 20 ms 窗
        let gate_sq = 1e-5_f32; // -50 dBFS 有效发声门限
        let mut sum_sq = 0.0_f64;
        let mut cnt = 0usize;
        for chunk in buf.chunks(win) {
            if chunk.is_empty() {
                continue;
            }
            let mean_sq =
                chunk.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / (chunk.len() as f64);
            if mean_sq > gate_sq as f64 {
                sum_sq += mean_sq;
                cnt += 1;
            }
        }
        if cnt == 0 {
            1e-4
        } else {
            (sum_sq / cnt as f64).sqrt() as f32
        }
    };

    let append_pair = |full: &mut Vec<f32>, name: &str, old_buf: &[f32], new_buf: &[f32]| {
        const TARGET_RMS: f32 = 0.14; // ~ -17.1 dBFS 舒适等响度基准
        const MAX_PEAK: f32 = 0.89; // -1.0 dBFS 真峰值安全上限
        let rms_old = active_rms(old_buf);
        let rms_new = active_rms(new_buf);
        let pk_old_raw = old_buf.iter().fold(1e-6_f32, |a, b| a.max(b.abs()));
        let pk_new_raw = new_buf.iter().fold(1e-6_f32, |a, b| a.max(b.abs()));
        let mut g_old = TARGET_RMS / rms_old;
        let mut g_new = TARGET_RMS / rms_new;
        // 若任一方触及峰值上限，对同乐器 OLD/NEW 同比例回调，确保 A/B 严格 0.0 dB 等响度差
        let worst_pk = (pk_old_raw * g_old).max(pk_new_raw * g_new);
        if worst_pk > MAX_PEAK {
            let safe = MAX_PEAK / worst_pk;
            g_old *= safe;
            g_new *= safe;
        }
        let t0 = full.len() as f32 / SR;
        full.extend(old_buf.iter().map(|&x| x * g_old));
        let t1 = full.len() as f32 / SR;
        full.extend_from_slice(&gap_ab);
        let t2 = full.len() as f32 / SR;
        full.extend(new_buf.iter().map(|&x| x * g_new));
        let t3 = full.len() as f32 / SR;
        full.extend_from_slice(&gap_inst);
        let old_db = 20.0 * (rms_old * g_old).max(1e-6).log10();
        let new_db = 20.0 * (rms_new * g_new).max(1e-6).log10();
        println!(
            "COMPARE {name:<17} | OLD {t0:05.1}s..{t1:05.1}s (rms={old_db:+5.1}dB pk={:.3} g={:+.1}dB) | NEW {t2:05.1}s..{t3:05.1}s (rms={new_db:+5.1}dB pk={:.3} g={:+.1}dB)",
            pk_old_raw * g_old,
            20.0 * g_old.log10(),
            pk_new_raw * g_new,
            20.0 * g_new.log10()
        );
    };

    // 0. concert_grand
    let old_piano = render_legacy_modal(
        "concert_grand",
        &[
            (0.05, 130.81, 46, 3.6),
            (0.45, 196.00, 56, 3.2),
            (0.85, 261.63, 69, 2.8),
            (1.25, 329.63, 86, 2.4),
            (1.70, 130.81, 109, 2.4),
            (1.71, 196.00, 104, 2.4),
            (1.72, 329.63, 112, 2.4),
            (1.73, 523.25, 114, 2.4),
            (2.85, 392.00, 91, 1.3),
            (3.30, 261.63, 99, 0.9),
        ],
        4.6,
    );
    let (new_piano, _, _) = render_concert_grand(&[]);
    append_pair(&mut full, "concert_grand", &old_piano, &new_piano);

    // 1. nylon_guitar
    let old_gtr = render_legacy_modal(
        "nylon_guitar",
        &[
            (0.05, 110.00, 48, 2.0),
            (0.42, 164.81, 61, 2.0),
            (0.75, 220.00, 74, 2.0),
            (1.08, 261.63, 86, 2.0),
            (1.42, 329.63, 107, 2.0),
            (1.80, 110.00, 109, 2.0),
            (1.86, 164.81, 102, 2.0),
            (1.92, 220.00, 104, 2.0),
            (1.98, 261.63, 108, 2.0),
            (2.04, 329.63, 112, 2.0),
            (2.85, 220.00, 91, 1.3),
        ],
        4.2,
    );
    let (new_gtr, _, _) = render_nylon_guitar(&[]);
    append_pair(&mut full, "nylon_guitar", &old_gtr, &new_gtr);

    // 2. guzheng_silk (直接替换为 CoupledGuzhengEngine)
    let old_gz = render_legacy_modal(
        "guzheng_silk",
        &[
            (0.05, 196.00, 51, 2.0),
            (0.48, 220.00, 71, 2.0),
            (0.88, 293.66, 94, 2.0),
            (1.28, 329.63, 107, 2.0),
            (1.70, 293.66, 91, 2.0),
            (1.77, 329.63, 99, 2.0),
            (1.84, 392.00, 107, 2.0),
            (1.91, 440.00, 112, 2.0),
            (1.98, 587.33, 117, 2.0),
            (2.80, 293.66, 102, 1.4),
        ],
        4.2,
    );
    let new_gz = render_guzheng_new();
    append_pair(&mut full, "guzheng_silk", &old_gz, &new_gz);

    // 3. rosewood_marimba
    let old_mar = render_legacy_modal(
        "rosewood_marimba",
        &[
            (0.05, 196.00, 46, 1.5),
            (0.45, 246.94, 69, 1.5),
            (0.85, 293.66, 89, 1.5),
            (1.25, 392.00, 112, 1.5),
            (1.65, 493.88, 107, 1.5),
            (1.98, 587.33, 114, 1.5),
            (2.35, 392.00, 97, 1.5),
            (2.68, 293.66, 91, 1.5),
            (3.02, 196.00, 108, 1.1),
        ],
        4.1,
    );
    let (new_mar, _, _) = render_rosewood_marimba(&[]);
    append_pair(&mut full, "rosewood_marimba", &old_mar, &new_mar);

    // 4. rhodes_tine
    let old_rh = render_legacy_modal(
        "rhodes_tine",
        &[
            (0.05, 174.61, 43, 1.3),
            (0.07, 220.00, 41, 1.3),
            (0.09, 261.63, 46, 1.3),
            (0.11, 329.63, 48, 1.3),
            (1.45, 146.83, 112, 1.3),
            (1.47, 220.00, 107, 1.3),
            (1.49, 261.63, 109, 1.3),
            (1.51, 329.63, 114, 1.3),
            (2.85, 196.00, 84, 1.1),
            (2.87, 246.94, 81, 1.1),
            (2.89, 329.63, 86, 1.1),
        ],
        4.3,
    );
    let (new_rh, _, _) = render_rhodes_tine(&[]);
    append_pair(&mut full, "rhodes_tine", &old_rh, &new_rh);

    // 5. chamber_cello
    let old_cel = render_legacy_modal(
        "chamber_cello",
        &[
            (0.00, 130.81, 56, 0.94),
            (0.95, 196.00, 92, 0.94),
            (1.90, 220.00, 104, 1.04),
            (2.95, 174.61, 82, 0.89),
            (3.85, 130.81, 68, 0.94),
        ],
        5.25,
    );
    let (new_cel, _, _) = render_chamber_cello(&[]);
    append_pair(&mut full, "chamber_cello", &old_cel, &new_cel);

    // 6. bronze_bell
    let old_bell = render_legacy_modal(
        "bronze_bell",
        &[
            (0.05, 293.66, 51, 2.5),
            (1.35, 349.23, 109, 2.5),
            (2.85, 293.66, 114, 2.0),
        ],
        4.8,
    );
    let (new_bell, _, _) = render_bronze_bell(&[]);
    append_pair(&mut full, "bronze_bell", &old_bell, &new_bell);

    // 7. concert_timpani
    let mut timp_old_notes: Vec<(f32, f32, u8, f32)> = vec![
        (0.05, 98.00, 48, 1.8),
        (0.80, 130.81, 112, 1.8),
        (1.55, 98.00, 99, 1.8),
    ];
    let mut t = 2.05_f32;
    while t < 3.05 {
        let vel = ((0.35 + 0.55 * ((t - 2.05) / 1.00)) * 127.0) as u8;
        timp_old_notes.push((t, 98.00, vel, 0.5));
        t += 0.068;
    }
    timp_old_notes.push((3.12, 130.81, 119, 1.5));
    let old_timp = render_legacy_modal("concert_timpani", &timp_old_notes, 4.4);
    let (new_timp, _, _) = render_concert_timpani(&[]);
    append_pair(&mut full, "concert_timpani", &old_timp, &new_timp);

    write_wav_mono(out_path, &full);
    println!("WROTE {out_path} ({:.1}s mono)", full.len() as f32 / SR);
}

fn run_guzheng_3way(out_path: &str) {
    let old_gz = render_legacy_modal(
        "guzheng_silk",
        &[
            (0.05, 196.00, 51, 2.0),
            (0.48, 220.00, 71, 2.0),
            (0.88, 293.66, 94, 2.0),
            (1.28, 329.63, 107, 2.0),
            (1.70, 293.66, 91, 2.0),
            (1.77, 329.63, 99, 2.0),
            (1.84, 392.00, 107, 2.0),
            (1.91, 440.00, 112, 2.0),
            (1.98, 587.33, 117, 2.0),
            (2.80, 293.66, 102, 1.4),
        ],
        4.2,
    );
    let new_wrapped = render_guzheng_new();
    let direct_gz = {
        let mut eng = CoupledGuzhengEngine::new(SR);
        let notes: &[(f32, f32, f32)] = &[
            (0.05, 196.00, 51.0 / 127.0),
            (0.48, 220.00, 71.0 / 127.0),
            (0.88, 293.66, 94.0 / 127.0),
            (1.28, 329.63, 107.0 / 127.0),
            (1.70, 293.66, 91.0 / 127.0),
            (1.77, 329.63, 99.0 / 127.0),
            (1.84, 392.00, 107.0 / 127.0),
            (1.91, 440.00, 112.0 / 127.0),
            (1.98, 587.33, 117.0 / 127.0),
            (2.80, 293.66, 102.0 / 127.0),
        ];
        let total = (4.2 * SR) as usize;
        let mut out = Vec::with_capacity(total);
        let mut ni = 0usize;
        for i in 0..total {
            let t = i as f32 / SR;
            while ni < notes.len() && t >= notes[ni].0 {
                eng.pluck(notes[ni].1, notes[ni].2);
                ni += 1;
            }
            let (l, r) = eng.process_sample();
            out.push(0.5 * (l + r));
        }
        out
    };

    let active_rms = |buf: &[f32]| -> f32 {
        let win = (0.020 * SR) as usize;
        let gate_sq = 1e-5_f32;
        let mut sum_sq = 0.0_f64;
        let mut cnt = 0usize;
        for chunk in buf.chunks(win) {
            if chunk.is_empty() {
                continue;
            }
            let mean_sq =
                chunk.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / (chunk.len() as f64);
            if mean_sq > gate_sq as f64 {
                sum_sq += mean_sq;
                cnt += 1;
            }
        }
        if cnt == 0 {
            1e-4
        } else {
            (sum_sq / cnt as f64).sqrt() as f32
        }
    };

    let bufs: [(&str, &[f32]); 3] = [
        ("A_old_modal", &old_gz),
        ("B_new_wrapped", &new_wrapped),
        ("C_folk_direct", &direct_gz),
    ];
    const TARGET_RMS: f32 = 0.14;
    const MAX_PEAK: f32 = 0.89;
    let mut gains = [1.0_f32; 3];
    let mut worst_pk = 0.0_f32;
    for (i, &(_, b)) in bufs.iter().enumerate() {
        let r = active_rms(b);
        gains[i] = TARGET_RMS / r;
        let pk = b.iter().fold(1e-6_f32, |a, x| a.max(x.abs()));
        worst_pk = worst_pk.max(pk * gains[i]);
    }
    if worst_pk > MAX_PEAK {
        let safe = MAX_PEAK / worst_pk;
        for g in &mut gains {
            *g *= safe;
        }
    }
    let gap = vec![0.0_f32; (0.80 * SR) as usize];
    let mut full = Vec::new();
    for (i, &(label, b)) in bufs.iter().enumerate() {
        let t0 = full.len() as f32 / SR;
        let g = gains[i];
        full.extend(b.iter().map(|&x| x * g));
        let t1 = full.len() as f32 / SR;
        let rms_db = 20.0 * (active_rms(b) * g).max(1e-6).log10();
        let pk = b.iter().fold(0.0_f32, |a, x| a.max(x.abs())) * g;
        println!(
            "GUZHENG {label:<15} | {t0:04.1}s..{t1:04.1}s | rms={rms_db:+5.1}dB pk={pk:.3} g={:+.1}dB",
            20.0 * g.log10()
        );
        if i < 2 {
            full.extend_from_slice(&gap);
        }
    }
    write_wav_mono(out_path, &full);
    println!("WROTE {out_path} ({:.1}s mono)", full.len() as f32 / SR);
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--audit") {
        run_audit();
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--eval") {
        let inst = &args[pos + 1];
        let params: Vec<f32> = args
            .get(pos + 2)
            .map(|s| s.split(',').filter_map(|v| v.parse::<f32>().ok()).collect())
            .unwrap_or_default();
        let (loss, st) = eval_instrument(inst, &params);
        println!(
            "LOSS={loss:.6} pk={:.4} pin={} sw={:.2} lo={:.2} mid={:.2} hi={:.2} air={:.2} tail={:.2}",
            st.pk, st.pin, st.sw_db, st.lo_db, st.mid_db, st.hi_db, st.air_db, st.tail_db
        );
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--guzheng-3way") {
        let out = args
            .get(pos + 1)
            .map(String::as_str)
            .unwrap_or("/tmp/guzheng_3way_compare.wav");
        run_guzheng_3way(out);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--compare-wav") {
        let out = args
            .get(pos + 1)
            .map(String::as_str)
            .unwrap_or("/tmp/modal8_old_vs_new_mono_ab.wav");
        run_compare_wav(out);
        return;
    }
    eprintln!("Usage: modal8_hl_eval [--audit | --eval <inst> p0,... | --compare-wav <out.wav>]");
}
