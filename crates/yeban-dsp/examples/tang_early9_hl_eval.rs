//! 唐代早期 9 件乐器（曲项琵琶/五弦琵琶/唐横笛/拍板/歌板/古瑟/竖箜篌/唐筚篥/双管羌笛）
//! 音准与线性裕度预检（`--audit`）、40 维 HL 乐句表现力评估（`--eval`）、
//! 单声道示范渲染（`--showcase`）与单件独奏导出（`--solo`）。

use std::env;
use std::fs::File;
use std::io::Write;
use yeban_dsp::coupled_strings::{
    CalibratedPluckParams, CoupledTangKonghouEngine, CoupledTangQuxiangPipaEngine,
    CoupledTangSeEngine, CoupledTangWuxianPipaEngine,
};
use yeban_dsp::coupled_winds::{
    CoupledTangBiliEngine, CoupledTangHengdiEngine, CoupledTangQiangdiEngine, DiziParams,
    JetWindControl, SuonaControl,
};
use yeban_dsp::tang_percussion::{TangGebanEngine, TangPaibanEngine};

const SR: f32 = 48_000.0;

#[derive(Clone, Copy)]
struct Metrics {
    dry_pk: f32,
    pinned: usize,
    dc: f32,
    choke: usize,
    dyn_db: f32,
    sw_db: f32,
    lo_db: f32,
    mid_db: f32,
    hi_db: f32,
    air_db: f32,
    tail_db: f32,
}

fn est_pitch_autocorr(buf: &[f32], target: f32) -> f32 {
    if buf.len() < 4096 {
        return target;
    }
    let exp_lag = (SR / target).round() as usize;
    let lo = ((exp_lag as f32) * 0.80).max(8.0) as usize;
    let hi = ((exp_lag as f32) * 1.25).min((buf.len() / 2) as f32) as usize;
    let autocorr = |lag: usize| -> f32 {
        let mut acc = 0.0_f32;
        for i in 0..(buf.len() - lag) {
            acc += buf[i] * buf[i + lag];
        }
        acc
    };
    let mut best_lag = exp_lag.clamp(lo, hi);
    let mut best_r = -1.0e12_f32;
    for lag in lo..=hi {
        let r = autocorr(lag);
        if r > best_r {
            best_r = r;
            best_lag = lag;
        }
    }
    let ym = autocorr(best_lag.saturating_sub(1));
    let y0 = best_r;
    let yp = autocorr((best_lag + 1).min(hi));
    let denom = ym - 2.0 * y0 + yp;
    let delta = if denom.abs() > 1e-9 {
        (0.5 * (ym - yp) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    SR / (best_lag as f32 + delta)
}

fn analyze(buf: &[f32], weak_slice: (usize, usize), strong_slice: (usize, usize)) -> Metrics {
    let n = buf.len().max(1);
    let mut dry_pk = 0.0_f32;
    let mut pinned = 0usize;
    let mut sum = 0.0_f64;
    for &x in buf {
        let a = x.abs();
        if a > dry_pk {
            dry_pk = a;
        }
        if a >= 0.945 {
            pinned += 1;
        }
        sum += f64::from(x);
    }
    let dc = (sum / n as f64).abs() as f32;

    let rms_of = |s: &[f32]| -> f32 {
        if s.is_empty() {
            return 1e-7;
        }
        let e: f64 = s.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
        ((e / s.len() as f64).sqrt() as f32).max(1e-7)
    };
    let w0 = weak_slice.0.min(n);
    let w1 = weak_slice.1.min(n);
    let s0 = strong_slice.0.min(n);
    let s1 = strong_slice.1.min(n);
    let weak_rms = rms_of(&buf[w0..w1]);
    let strong_rms = rms_of(&buf[s0..s1]);
    let choke = usize::from(weak_rms < 0.008);
    let sw_db = 20.0 * (strong_rms / weak_rms).log10();

    let win = (0.10 * SR) as usize;
    let mut rms_vals = Vec::new();
    let mut pos = 0;
    while pos + win <= n {
        let r = rms_of(&buf[pos..pos + win]);
        if r > 0.004 {
            rms_vals.push(r);
        }
        pos += win / 2;
    }
    rms_vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let dyn_db = if rms_vals.len() >= 4 {
        let lo = rms_vals[rms_vals.len() / 8];
        let hi = rms_vals[(rms_vals.len() * 7) / 8];
        20.0 * (hi / lo.max(1e-7)).log10()
    } else {
        0.0
    };

    let mut lp600 = 0.0_f32;
    let mut lp2200 = 0.0_f32;
    let mut lp6000 = 0.0_f32;
    let a600 = (core::f32::consts::TAU * 600.0 / SR).min(0.9);
    let a2200 = (core::f32::consts::TAU * 2200.0 / SR).min(0.9);
    let a6000 = (core::f32::consts::TAU * 6000.0 / SR).min(0.9);
    let (mut e_tot, mut e_lo, mut e_mid, mut e_hi, mut e_air) =
        (1e-12_f64, 1e-12, 1e-12, 1e-12, 1e-12);
    for &x in buf {
        lp600 += a600 * (x - lp600);
        lp2200 += a2200 * (x - lp2200);
        lp6000 += a6000 * (x - lp6000);
        let lo = lp600;
        let mid = lp2200 - lp600;
        let hi = lp6000 - lp2200;
        let air = x - lp6000;
        e_tot += f64::from(x * x);
        e_lo += f64::from(lo * lo);
        e_mid += f64::from(mid * mid);
        e_hi += f64::from(hi * hi);
        e_air += f64::from(air * air);
    }
    let to_db = |e: f64| (10.0 * (e / e_tot).log10()) as f32;
    let tail_start = n.saturating_sub((0.35 * SR) as usize);
    let tail_rms = rms_of(&buf[tail_start..]);
    let full_rms = rms_of(buf);
    let tail_db = 20.0 * (tail_rms / full_rms.max(1e-7)).log10();

    Metrics {
        dry_pk,
        pinned,
        dc,
        choke,
        dyn_db,
        sw_db,
        lo_db: to_db(e_lo),
        mid_db: to_db(e_mid),
        hi_db: to_db(e_hi),
        air_db: to_db(e_air),
        tail_db,
    }
}

fn write_wav_mono(path: &str, samples: &[f32]) {
    let mut f = File::create(path).expect("create wav");
    let num_samples = samples.len() as u32;
    let data_bytes = num_samples * 2;
    let riff_size = 36 + data_bytes;
    f.write_all(b"RIFF").unwrap();
    f.write_all(&riff_size.to_le_bytes()).unwrap();
    f.write_all(b"WAVE").unwrap();
    f.write_all(b"fmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&(SR as u32).to_le_bytes()).unwrap();
    f.write_all(&((SR as u32) * 2).to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &x in samples {
        let s = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        f.write_all(&s.to_le_bytes()).unwrap();
    }
}

fn p_at(p: &[f32], i: usize, def: f32) -> f32 {
    p.get(i).copied().unwrap_or(def)
}

fn scale_pluck(base: CalibratedPluckParams, p: &[f32]) -> CalibratedPluckParams {
    if p.is_empty() {
        return base;
    }
    CalibratedPluckParams {
        loop_gain: (base.loop_gain + p_at(p, 0, 0.0)).clamp(0.988, 0.9994),
        lp_alpha: (base.lp_alpha * p_at(p, 1, 1.0)).clamp(0.02, 0.45),
        pluck_pos: (base.pluck_pos * p_at(p, 2, 1.0)).clamp(0.08, 0.40),
        hardness: (base.hardness * p_at(p, 3, 1.0)).clamp(0.14, 0.88),
        body_lp_alpha: (base.body_lp_alpha * p_at(p, 4, 1.0)).clamp(0.04, 0.48),
    }
}

fn render_tang_quxiang_pipa(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let params = scale_pluck(CoupledTangQuxiangPipaEngine::DEFAULT_PARAMS, p);
    let mut eng = CoupledTangQuxiangPipaEngine::with_params(SR, params);
    let notes: &[(f32, f32, f32, bool)] = &[
        (0.05, 220.00, 0.36, true),
        (0.65, 293.66, 0.62, false),
        (1.15, 329.63, 0.78, true),
        (1.65, 392.00, 0.88, false),
        (2.15, 440.00, 0.94, true),
        // 大拨子扫拂
        (2.75, 220.00, 0.74, true),
        (2.81, 293.66, 0.80, true),
        (2.87, 329.63, 0.86, true),
        (2.93, 440.00, 0.92, true),
        (3.55, 392.00, 0.72, false),
        (4.10, 293.66, 0.56, true),
        (4.65, 220.00, 0.68, true),
    ];
    let total = (5.80 * SR) as usize;
    let mut out = vec![0.0_f32; total];
    let mut ni = 0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            eng.pluck_bachi(notes[ni].1, notes[ni].2, notes[ni].3);
            ni += 1;
        }
        let (l, r) = eng.process_sample();
        *sample = 0.5 * (l + r);
    }
    (
        out,
        ((0.06 * SR) as usize, (0.55 * SR) as usize),
        ((2.16 * SR) as usize, (2.65 * SR) as usize),
    )
}

fn render_tang_wuxian_pipa(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let params = scale_pluck(CoupledTangWuxianPipaEngine::DEFAULT_PARAMS, p);
    let mut eng = CoupledTangWuxianPipaEngine::with_params(SR, params);
    let notes: &[(f32, f32, f32, usize)] = &[
        (0.05, 293.66, 0.35, 0),
        (0.65, 329.63, 0.58, 1),
        (1.15, 392.00, 0.76, 2),
        (1.65, 440.00, 0.88, 3),
        (2.15, 587.33, 0.92, 4),
        // 徒指五弦琶音
        (2.75, 293.66, 0.64, 0),
        (2.83, 392.00, 0.72, 1),
        (2.91, 440.00, 0.80, 2),
        (2.99, 587.33, 0.88, 3),
        (3.60, 440.00, 0.68, 2),
        (4.15, 329.63, 0.54, 1),
        (4.70, 293.66, 0.62, 0),
    ];
    let total = (5.80 * SR) as usize;
    let mut out = vec![0.0_f32; total];
    let mut ni = 0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            eng.pluck_finger(notes[ni].1, notes[ni].2, notes[ni].3);
            ni += 1;
        }
        let (l, r) = eng.process_sample();
        *sample = 0.5 * (l + r);
    }
    (
        out,
        ((0.06 * SR) as usize, (0.55 * SR) as usize),
        ((2.16 * SR) as usize, (2.65 * SR) as usize),
    )
}

fn render_tang_se(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let params = scale_pluck(CoupledTangSeEngine::DEFAULT_PARAMS, p);
    let mut eng = CoupledTangSeEngine::with_params(SR, params);
    let notes: &[(f32, f32, f32, bool)] = &[
        (0.05, 196.00, 0.36, false),
        (0.75, 220.00, 0.60, false),
        (1.35, 293.66, 0.78, true),
        (2.05, 329.63, 0.86, true),
        (2.75, 392.00, 0.90, true),
        (3.55, 293.66, 0.70, false),
        (4.25, 220.00, 0.58, true),
        (4.95, 196.00, 0.66, true),
    ];
    let total = (6.30 * SR) as usize;
    let mut out = vec![0.0_f32; total];
    let mut ni = 0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            if notes[ni].3 {
                eng.pluck_octave_pair(notes[ni].1, notes[ni].2);
            } else {
                eng.pluck(notes[ni].1, notes[ni].2);
            }
            ni += 1;
        }
        let (l, r) = eng.process_sample();
        *sample = 0.5 * (l + r);
    }
    (
        out,
        ((0.06 * SR) as usize, (0.65 * SR) as usize),
        ((2.76 * SR) as usize, (3.40 * SR) as usize),
    )
}

fn render_tang_konghou(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let params = scale_pluck(CoupledTangKonghouEngine::DEFAULT_PARAMS, p);
    let mut eng = CoupledTangKonghouEngine::with_params(SR, params);
    let notes: &[(f32, f32, f32, bool)] = &[
        (0.05, 293.66, 0.36, false),
        (0.65, 329.63, 0.56, false),
        (1.15, 392.00, 0.72, false),
        (1.65, 440.00, 0.84, false),
        (2.15, 587.33, 0.90, false),
        // 空灵泛音与分解和弦
        (2.85, 293.66, 0.64, false),
        (2.96, 392.00, 0.70, false),
        (3.07, 440.00, 0.76, false),
        (3.18, 587.33, 0.84, false),
        (3.80, 440.00, 0.68, true),
        (4.45, 329.63, 0.56, false),
        (5.05, 293.66, 0.64, false),
    ];
    let total = (6.30 * SR) as usize;
    let mut out = vec![0.0_f32; total];
    let mut ni = 0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        while ni < notes.len() && t >= notes[ni].0 {
            if notes[ni].3 {
                eng.pluck_harmonic(notes[ni].1, notes[ni].2);
            } else {
                eng.pluck(notes[ni].1, notes[ni].2);
            }
            ni += 1;
        }
        let (l, r) = eng.process_sample();
        *sample = 0.5 * (l + r);
    }
    (
        out,
        ((0.06 * SR) as usize, (0.55 * SR) as usize),
        ((2.16 * SR) as usize, (2.70 * SR) as usize),
    )
}

fn render_tang_hengdi(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut dp = DiziParams::tang_hengdi();
    if !p.is_empty() {
        dp.g_jet_0 = (dp.g_jet_0 * p_at(p, 0, 1.0)).clamp(0.45, 0.92);
        dp.b_jet_ratio = (dp.b_jet_ratio * p_at(p, 1, 1.0)).clamp(0.24, 0.52);
        dp.f_c_holes = (dp.f_c_holes * p_at(p, 2, 1.0)).clamp(1400.0, 3200.0);
        dp.alpha_bamboo = (dp.alpha_bamboo * p_at(p, 3, 1.0)).clamp(0.010, 0.045);
        dp.kappa_turb = (dp.kappa_turb * p_at(p, 4, 1.0)).clamp(0.002, 0.025);
        dp.r_cork = (dp.r_cork * p_at(p, 5, 1.0)).clamp(0.025, 0.065);
    }
    let mut eng = CoupledTangHengdiEngine::with_params(SR, dp);
    let segs: &[(f32, f32, f32)] = &[
        (0.85, 0.42, 440.00),
        (0.75, 0.68, 493.88),
        (0.85, 0.86, 587.33),
        (0.80, 0.82, 659.25),
        (0.85, 0.72, 587.33),
        (0.90, 0.54, 440.00),
        (0.55, 0.00, 440.00),
    ];
    let total: usize = segs.iter().map(|s| (s.0 * SR) as usize).sum();
    let mut out = Vec::with_capacity(total);
    let mut prev_hz = segs[0].2;
    let mut t_global = 0.0_f32;
    for &(dur, b, hz) in segs {
        let n = (dur * SR) as usize;
        let is_new = (hz - prev_hz).abs() > 1.0;
        prev_hz = hz;
        for i in 0..n {
            let loc = i as f32 / SR;
            let tongue = if is_new && b > 0.05 && loc < 0.022 {
                0.55
            } else {
                0.0
            };
            let vib = if b > 0.1 && loc > 0.22 {
                0.004 * libm::sinf(core::f32::consts::TAU * 5.2 * t_global)
            } else {
                0.0
            };
            let ctrl = JetWindControl {
                breath_pressure: b,
                target_hz: hz * (1.0 + vib),
                embouchure_tightness: 0.50,
                tongue_valve: tongue,
                flutter_depth: 0.0,
                finger_slap_impulse: 0.0,
                vib_ref_pressure: 0.0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / SR;
        }
    }
    (
        out,
        ((0.20 * SR) as usize, (0.75 * SR) as usize),
        ((1.80 * SR) as usize, (2.35 * SR) as usize),
    )
}

/// 唐代觱篥：真正一气呵成的连奏悲烈乐句（不断气换指、起弱渐强至高亢、长音揉吟、句尾松气哀落），
/// 兼顾低气弱奏不断音（修复“气短”）与强吹悲烈穿透感。
fn render_tang_bili(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangBiliEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
        );
    }
    // 悲烈连奏两乐句（仿渭城曲/边塞气韵）：
    // 句一（连奏不断气）: D4(弱起) -> E4 -> G4(渐强) -> A4(悲烈高潮) -> G4(哀转) -> E4(长气息收)
    // 换气气口 (0.18s)
    // 句二（高亢一气贯下）: A4 -> D5(高亢长音) -> A4 -> G4 -> E4 -> D4(悠长凄凉尾韵)
    // (dur_s, b_start, b_end, hz, tongue_ms, lip_bend)
    let segs: &[(f32, f32, f32, f32, f32, f32)] = &[
        (0.95, 0.56, 0.64, 293.66, 0.0, -0.01), // D4 饱满满气起吹
        (0.65, 0.66, 0.74, 329.63, 0.0, 0.0),   // E4 连奏渐推
        (0.80, 0.76, 0.84, 392.00, 0.0, 0.0),   // G4 气势抬头
        (1.15, 0.86, 0.94, 440.00, 0.0, 0.01),  // A4 悲烈高亢长音（不断气连奏）
        (0.65, 0.76, 0.56, 392.00, 0.0, -0.03), // G4 哀婉回落
        (0.85, 0.54, 0.34, 329.63, 0.0, -0.05), // E4 绵长叹气收句
        (0.28, 0.00, 0.00, 329.63, 0.0, 0.0),   // 换气余韵
        (0.65, 0.72, 0.84, 440.00, 0.016, 0.0), // A4 再起
        (1.25, 0.86, 0.92, 587.33, 0.0, 0.02),  // D5 悲烈极点长音
        (0.65, 0.80, 0.66, 440.00, 0.0, -0.02), // A4 连奏下行
        (0.65, 0.64, 0.52, 392.00, 0.0, -0.03), // G4
        (1.20, 0.50, 0.28, 293.66, 0.0, -0.06), // D4 悠长渐弱悲凉收尾
        (0.75, 0.00, 0.00, 293.66, 0.0, 0.0),   // 尾音自然余韵释放
    ];
    let total: usize = segs.iter().map(|s| (s.0 * SR) as usize).sum();
    let mut out = Vec::with_capacity(total);
    let mut t_global = 0.0_f32;
    for &(dur, b0, b1, hz, tongue_s, base_bend) in segs {
        let n = (dur * SR) as usize;
        for i in 0..n {
            let u = i as f32 / (n.max(1) as f32);
            let loc = i as f32 / SR;
            let b = b0 + (b1 - b0) * u;
            let tongue = if tongue_s > 0.0 && loc < tongue_s {
                0.42
            } else {
                0.0
            };
            // 长音自然缓吟（5.0 Hz，后半段缓缓浮出）
            let vib_env = ((loc - 0.25) / 0.35).clamp(0.0, 1.0);
            let vib = if b > 0.15 {
                0.0055 * vib_env * libm::sinf(core::f32::consts::TAU * 5.0 * t_global)
            } else {
                0.0
            };
            let ctrl = SuonaControl {
                breath_pressure: b,
                fingering_hz: hz * (1.0 + vib),
                lip_bend: base_bend,
                vocal_formant_hz: 980.0,
                tongue_contact: tongue,
                flutter: 0.0,
                open_holes: 0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / SR;
        }
    }
    (
        out,
        ((0.20 * SR) as usize, (0.85 * SR) as usize),
        ((6.30 * SR) as usize, (7.10 * SR) as usize),
    )
}

fn render_tang_qiangdi(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangQiangdiEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
        );
    }
    let segs: &[(f32, f32, f32, f32)] = &[
        (0.95, 0.38, 0.44, 329.63),
        (0.80, 0.56, 0.68, 392.00),
        (1.05, 0.74, 0.86, 440.00),
        (0.95, 0.84, 0.80, 523.25),
        (0.85, 0.70, 0.56, 440.00),
        (1.10, 0.54, 0.32, 329.63),
        (0.60, 0.00, 0.00, 329.63),
    ];
    let total: usize = segs.iter().map(|s| (s.0 * SR) as usize).sum();
    let mut out = Vec::with_capacity(total);
    let mut t_global = 0.0_f32;
    for &(dur, b0, b1, hz) in segs {
        let n = (dur * SR) as usize;
        for i in 0..n {
            let u = i as f32 / (n.max(1) as f32);
            let loc = i as f32 / SR;
            let b = b0 + (b1 - b0) * u;
            let vib = if b > 0.15 && loc > 0.25 {
                0.003 * libm::sinf(core::f32::consts::TAU * 4.6 * t_global)
            } else {
                0.0
            };
            let ctrl = SuonaControl {
                breath_pressure: b,
                fingering_hz: hz * (1.0 + vib),
                lip_bend: 0.0,
                vocal_formant_hz: 880.0,
                tongue_contact: 0.0,
                flutter: 0.0,
                open_holes: 0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / SR;
        }
    }
    (
        out,
        ((0.20 * SR) as usize, (0.85 * SR) as usize),
        ((2.00 * SR) as usize, (2.75 * SR) as usize),
    )
}

fn render_tang_paiban(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = TangPaibanEngine::new(SR);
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
    // 轻眼拍 -> 正板重击 -> 唐代散序/中序节拍型
    let hits: &[(f32, f32, bool)] = &[
        (0.05, 0.30, false),
        (0.55, 0.34, false),
        (1.05, 0.88, true),
        (1.55, 0.52, false),
        (2.05, 0.96, true),
        (2.45, 0.48, false),
        (2.85, 0.92, true),
        (3.35, 0.60, false),
        (3.80, 1.00, true),
    ];
    let total = (4.60 * SR) as usize;
    let mut out = vec![0.0_f32; total];
    let mut hi = 0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        while hi < hits.len() && t >= hits[hi].0 {
            eng.strike_accent(hits[hi].1, hits[hi].2);
            hi += 1;
        }
        let (l, r) = eng.process_sample();
        *sample = 0.5 * (l + r);
    }
    (
        out,
        ((0.05 * SR) as usize, (0.25 * SR) as usize),
        ((2.05 * SR) as usize, (2.25 * SR) as usize),
    )
}

fn render_tang_geban(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = TangGebanEngine::new(SR);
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
    // 轻点 -> 花板双点 -> 清脆歌节
    let hits: &[(f32, f32, bool)] = &[
        (0.05, 0.28, false),
        (0.55, 0.32, false),
        (1.05, 0.85, false),
        (1.55, 0.78, true),
        (2.15, 0.94, false),
        (2.65, 0.88, true),
        (3.25, 0.62, false),
        (3.75, 0.96, true),
    ];
    let total = (4.60 * SR) as usize;
    let mut out = vec![0.0_f32; total];
    let mut hi = 0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        while hi < hits.len() && t >= hits[hi].0 {
            if hits[hi].2 {
                eng.strike_double(hits[hi].1);
            } else {
                eng.strike(hits[hi].1);
            }
            hi += 1;
        }
        let (l, r) = eng.process_sample();
        *sample = 0.5 * (l + r);
    }
    (
        out,
        ((0.05 * SR) as usize, (0.25 * SR) as usize),
        ((2.15 * SR) as usize, (2.35 * SR) as usize),
    )
}

fn eval_inst(inst: &str, p: &[f32]) -> (Vec<f32>, Metrics) {
    let (buf, w, s) = match inst {
        "tang_quxiang_pipa" => render_tang_quxiang_pipa(p),
        "tang_wuxian_pipa" => render_tang_wuxian_pipa(p),
        "tang_hengdi" => render_tang_hengdi(p),
        "tang_paiban" => render_tang_paiban(p),
        "tang_geban" => render_tang_geban(p),
        "tang_se" => render_tang_se(p),
        "tang_konghou" => render_tang_konghou(p),
        "tang_bili" => render_tang_bili(p),
        "tang_qiangdi" => render_tang_qiangdi(p),
        _ => panic!("unknown instrument: {inst}"),
    };
    let m = analyze(&buf, w, s);
    (buf, m)
}

fn run_audit() {
    println!("=== Tang Early-9 Pitch & Headroom Pre-Audit ===");
    let pitched: &[(&str, f32)] = &[
        ("tang_quxiang_pipa", 293.66),
        ("tang_wuxian_pipa", 440.00),
        ("tang_se", 293.66),
        ("tang_konghou", 440.00),
        ("tang_hengdi", 587.33),
        ("tang_bili", 440.00),
        ("tang_qiangdi", 440.00),
    ];
    for &(name, tgt) in pitched {
        let mut buf = Vec::with_capacity((0.90 * SR) as usize);
        match name {
            "tang_quxiang_pipa" => {
                let mut e = CoupledTangQuxiangPipaEngine::new(SR);
                e.pluck_bachi(tgt, 0.80, true);
                for _ in 0..buf.capacity() {
                    let (l, r) = e.process_sample();
                    buf.push(0.5 * (l + r));
                }
            }
            "tang_wuxian_pipa" => {
                let mut e = CoupledTangWuxianPipaEngine::new(SR);
                e.pluck_finger(tgt, 0.80, 2);
                for _ in 0..buf.capacity() {
                    let (l, r) = e.process_sample();
                    buf.push(0.5 * (l + r));
                }
            }
            "tang_se" => {
                let mut e = CoupledTangSeEngine::new(SR);
                e.pluck(tgt, 0.80);
                for _ in 0..buf.capacity() {
                    let (l, r) = e.process_sample();
                    buf.push(0.5 * (l + r));
                }
            }
            "tang_konghou" => {
                let mut e = CoupledTangKonghouEngine::new(SR);
                e.pluck(tgt, 0.80);
                for _ in 0..buf.capacity() {
                    let (l, r) = e.process_sample();
                    buf.push(0.5 * (l + r));
                }
            }
            "tang_hengdi" => {
                let mut e = CoupledTangHengdiEngine::new(SR);
                let ctrl = JetWindControl {
                    breath_pressure: 0.72,
                    target_hz: tgt,
                    embouchure_tightness: 0.50,
                    tongue_valve: 0.0,
                    flutter_depth: 0.0,
                    finger_slap_impulse: 0.0,
                    vib_ref_pressure: 0.0,
                };
                for _ in 0..buf.capacity() {
                    let (l, r) = e.tick(&ctrl);
                    buf.push(0.5 * (l + r));
                }
            }
            "tang_bili" => {
                let mut e = CoupledTangBiliEngine::new(SR);
                let ctrl = SuonaControl {
                    breath_pressure: 0.78,
                    fingering_hz: tgt,
                    lip_bend: 0.0,
                    vocal_formant_hz: 980.0,
                    tongue_contact: 0.0,
                    flutter: 0.0,
                    open_holes: 0,
                };
                for _ in 0..buf.capacity() {
                    let (l, r) = e.tick(&ctrl);
                    buf.push(0.5 * (l + r));
                }
            }
            "tang_qiangdi" => {
                let mut e = CoupledTangQiangdiEngine::new(SR);
                let ctrl = SuonaControl {
                    breath_pressure: 0.74,
                    fingering_hz: tgt,
                    lip_bend: 0.0,
                    vocal_formant_hz: 880.0,
                    tongue_contact: 0.0,
                    flutter: 0.0,
                    open_holes: 0,
                };
                for _ in 0..buf.capacity() {
                    let (l, r) = e.tick(&ctrl);
                    buf.push(0.5 * (l + r));
                }
            }
            _ => {}
        }
        let est = est_pitch_autocorr(&buf[(0.20 * SR) as usize..(0.60 * SR) as usize], tgt);
        let cents = 1200.0 * (est / tgt).log2();
        let pk = buf.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
        println!(
            "  {:<18} target={:6.2} Hz  est={:6.2} Hz  err={:+6.1} c  pk={:.4}",
            name, tgt, est, cents, pk
        );
    }

    println!("\n=== Baseline Full-Phrase Metrics (All 9) ===");
    for inst in [
        "tang_quxiang_pipa",
        "tang_wuxian_pipa",
        "tang_hengdi",
        "tang_paiban",
        "tang_geban",
        "tang_se",
        "tang_konghou",
        "tang_bili",
        "tang_qiangdi",
    ] {
        let (_, m) = eval_inst(inst, &[]);
        println!(
            "  {:<18} pk={:.4} pin={:<4} dc={:.4} choke={} dyn={:4.1} sw={:4.1} | lo={:5.1} mid={:5.1} hi={:5.1} air={:5.1} tail={:5.1}",
            inst,
            m.dry_pk,
            m.pinned,
            m.dc,
            m.choke,
            m.dyn_db,
            m.sw_db,
            m.lo_db,
            m.mid_db,
            m.hi_db,
            m.air_db,
            m.tail_db
        );
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--audit") {
        run_audit();
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--eval") {
        let inst = &args[pos + 1];
        let params: Vec<f32> = if let Some(pp) = args.iter().position(|a| a == "--params") {
            args[pp + 1]
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| s.parse::<f32>().expect("float param"))
                .collect()
        } else {
            Vec::new()
        };
        let (_, m) = eval_inst(inst, &params);
        println!(
            "{{\"dry_pk\":{:.5},\"pinned\":{},\"dc\":{:.6},\"choke\":{},\"dyn_db\":{:.3},\"sw_db\":{:.3},\"lo_db\":{:.3},\"mid_db\":{:.3},\"hi_db\":{:.3},\"air_db\":{:.3},\"tail_db\":{:.3}}}",
            m.dry_pk,
            m.pinned,
            m.dc,
            m.choke,
            m.dyn_db,
            m.sw_db,
            m.lo_db,
            m.mid_db,
            m.hi_db,
            m.air_db,
            m.tail_db
        );
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--solo") {
        let inst = &args[pos + 1];
        let out_path = &args[pos + 2];
        let (buf, m) = eval_inst(inst, &[]);
        write_wav_mono(out_path, &buf);
        println!(
            "SOLO {} -> {} ({:.2}s, pk={:.4}, dyn={:.1}dB, sw={:.1}dB, lo={:.1}, mid={:.1}, hi={:.1}, air={:.1})",
            inst,
            out_path,
            buf.len() as f32 / SR,
            m.dry_pk,
            m.dyn_db,
            m.sw_db,
            m.lo_db,
            m.mid_db,
            m.hi_db,
            m.air_db
        );
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--showcase") {
        let out_path = args
            .get(pos + 1)
            .map(String::as_str)
            .unwrap_or("/tmp/tang_early9_showcase.wav");
        let order = [
            "tang_bili",
            "tang_qiangdi",
            "tang_se",
            "tang_konghou",
            "tang_quxiang_pipa",
            "tang_wuxian_pipa",
            "tang_hengdi",
            "tang_paiban",
            "tang_geban",
        ];
        let gap = vec![0.0_f32; (0.50 * SR) as usize];
        let mut all = Vec::new();
        for inst in order {
            let start_s = all.len() as f32 / SR;
            let (buf, m) = eval_inst(inst, &[]);
            all.extend_from_slice(&buf);
            let end_s = all.len() as f32 / SR;
            println!(
                "SHOWCASE {:<18} {:5.2}s..{:5.2}s  pk={:.4}  pin={}  dyn={:.1}dB",
                inst, start_s, end_s, m.dry_pk, m.pinned, m.dyn_db
            );
            all.extend_from_slice(&gap);
        }
        write_wav_mono(out_path, &all);
        println!("Wrote {} ({:.2}s)", out_path, all.len() as f32 / SR);
        return;
    }
    eprintln!(
        "Usage: tang_early9_hl_eval --audit | --eval <inst> [--params a,b,...] | --solo <inst> <out.wav> | --showcase <out.wav>"
    );
}
