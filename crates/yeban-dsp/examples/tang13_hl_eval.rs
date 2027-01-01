//! 唐代 13 件补齐乐器（P0: 笙/方响/羯鼓 + P1: 十三弦筝/阮咸/排箫/唐洞箫/铜钹/毛员鼓/都昙鼓/答腊鼓/鸡娄鼓/贝法螺）
//! 音准/线性裕度预检（`--audit`）、40 维 HL 乐句表现力评估（`--eval`）与单声道示范渲染（`--showcase`）。

use std::env;
use std::fs::File;
use std::io::Write;
use yeban_dsp::coupled_drums::{
    CoupledTangDalaguEngine, CoupledTangDutanguEngine, CoupledTangJieguEngine,
    CoupledTangJilouguEngine, CoupledTangMaoyuanguEngine,
};
use yeban_dsp::coupled_metallophone::{CoupledTangFangxiangEngine, CoupledTangTongboEngine};
use yeban_dsp::coupled_strings::{
    CalibratedPluckParams, CoupledTangRuanxianEngine, CoupledTangZhengEngine,
};
use yeban_dsp::coupled_winds::{
    CoupledTangBeiEngine, CoupledTangDongxiaoEngine, CoupledTangPaixiaoEngine,
    CoupledTangShengEngine, JetWindControl, SuonaControl,
};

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

    // 100ms 窗动态范围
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

    // 4-band 简易 1 阶滤波能量分析（lo < 600, mid 600..2200, hi 2200..6000, air > 6000）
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
    f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    f.write_all(&1u16.to_le_bytes()).unwrap(); // Mono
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

fn render_tang_sheng(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    // 真实唐笙为固定音高多苗自由簧管（按孔出音、松孔止音，绝不单管跨八度滑音或瞬时硬切）
    const PIPE_FREQS: [f32; 9] = [
        293.66, // 0: D4
        329.63, // 1: E4
        392.00, // 2: G4
        440.00, // 3: A4
        493.88, // 4: B4
        587.33, // 5: D5
        659.25, // 6: E5
        783.99, // 7: G5
        880.00, // 8: A5
    ];
    let mut pipes: Vec<CoupledTangShengEngine> = (0..PIPE_FREQS.len())
        .map(|_| {
            let mut e = CoupledTangShengEngine::new(SR);
            if !p.is_empty() {
                e.set_hl_scales(
                    p_at(p, 0, 1.0),
                    p_at(p, 1, 1.0),
                    p_at(p, 2, 1.0),
                    p_at(p, 3, 1.0),
                    p_at(p, 4, 1.0),
                );
            }
            e
        })
        .collect();
    let mut pipe_b = [0.0_f32; 9];

    // 段落: (duration_s, breath, &[pipe_indices]) —— 完整展示单管 + 纯五/纯四/八度合竹
    let segs: &[(f32, f32, &[usize])] = &[
        (0.80, 0.44, &[0]),       // 弱奏单管 D4
        (0.75, 0.72, &[1, 4]),    // 合竹纯五 E4+B4
        (0.85, 0.80, &[2, 5, 7]), // 合竹五+八 G4+D5+G5
        (0.75, 0.76, &[3, 5]),    // 合竹纯四 A4+D5
        (0.85, 0.82, &[0, 5, 8]), // 饱满三管合竹 D4+D5+A5
        (0.80, 0.56, &[3, 6]),    // 收句纯五 A4+E5
        (0.95, 0.68, &[0, 3, 5]), // 终结合竹 D4+A4+D5
        (0.55, 0.00, &[]),        // 尾音释放
    ];
    let total: usize = segs.iter().map(|s| (s.0 * SR) as usize).sum();
    let mut out = Vec::with_capacity(total);
    let mut norm_smooth = 1.0_f32;
    for &(dur, tgt_b, active_pipes) in segs {
        let n = (dur * SR) as usize;
        let tgt_norm = (active_pipes.len().max(1) as f32).powf(0.58);
        for _ in 0..n {
            norm_smooth += 0.0012 * (tgt_norm - norm_smooth);
            let mut sum = 0.0_f32;
            let _ = &mut pipe_b;
            for idx in 0..PIPE_FREQS.len() {
                let is_on = active_pipes.contains(&idx);
                let ctrl = SuonaControl {
                    breath_pressure: if is_on { tgt_b } else { 0.0 },
                    fingering_hz: PIPE_FREQS[idx],
                    open_holes: 3,
                    lip_bend: 0.0,
                    vocal_formant_hz: 960.0,
                    flutter: 0.0,
                    tongue_contact: 0.0,
                };
                let (l, r) = pipes[idx].tick(&ctrl);
                sum += 0.5 * (l + r);
            }
            let y = (sum / norm_smooth).clamp(-0.92, 0.92);
            out.push(y);
        }
    }
    (
        out,
        ((0.20 * SR) as usize, (0.70 * SR) as usize),
        ((1.75 * SR) as usize, (2.35 * SR) as usize),
    )
}

fn render_tang_fangxiang(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangFangxiangEngine::new(SR);
    if !p.is_empty() {
        eng.params.base_t60_s = (eng.params.base_t60_s * p_at(p, 0, 1.0)).clamp(0.6, 2.8);
        eng.params.hi_damp_exp = (eng.params.hi_damp_exp * p_at(p, 1, 1.0)).clamp(0.35, 1.5);
        eng.params.mallet_gain = (eng.params.mallet_gain * p_at(p, 2, 1.0)).clamp(0.2, 1.3);
        eng.params.shimmer_gain = (eng.params.shimmer_gain * p_at(p, 3, 1.0)).clamp(0.3, 1.6);
        eng.params.out_lp_alpha = (eng.params.out_lp_alpha * p_at(p, 4, 1.0)).clamp(0.25, 0.85);
        eng.params.output_drive = (eng.params.output_drive * p_at(p, 5, 1.0)).clamp(1.2, 6.5);
    }
    let notes: &[(f32, f32, f32)] = &[
        (0.00, 587.33, 0.42),  // D5 弱点睛
        (0.75, 659.25, 0.65),  // E5
        (1.40, 783.99, 0.85),  // G5
        (2.05, 880.00, 0.92),  // A5 强句首
        (2.70, 1174.66, 0.88), // D6
        (3.15, 880.00, 0.72),  // A5
        (3.50, 783.99, 0.76),  // G5
        (3.85, 659.25, 0.80),  // E5
        (4.25, 587.33, 0.90),  // D5 句尾收束
    ];
    let total = (6.0 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut next_i = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while next_i < notes.len() && t >= notes[next_i].0 {
            eng.strike(notes[next_i].1, notes[next_i].2);
            next_i += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.02 * SR) as usize, (0.45 * SR) as usize),
        ((2.06 * SR) as usize, (2.55 * SR) as usize),
    )
}

fn render_drum<E>(
    eng: &mut E,
    mut strike_fn: impl FnMut(&mut E, f32, f32),
    mut tick_fn: impl FnMut(&mut E) -> f32,
    pattern: &[(f32, f32, f32)],
    total_s: f32,
    weak_w: (f32, f32),
    strong_w: (f32, f32),
) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let total = (total_s * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut next_i = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while next_i < pattern.len() && t >= pattern[next_i].0 {
            strike_fn(eng, pattern[next_i].1, pattern[next_i].2);
            next_i += 1;
        }
        out.push(tick_fn(eng));
    }
    (
        out,
        ((weak_w.0 * SR) as usize, (weak_w.1 * SR) as usize),
        ((strong_w.0 * SR) as usize, (strong_w.1 * SR) as usize),
    )
}

fn render_tang_jiegu(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangJieguEngine::new(SR);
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
    // “头如青山峰，手如白雨点”：先单点轻重对比，再加速催拍滚奏收重音
    let mut pat: Vec<(f32, f32, f32)> = vec![
        (0.05, 200.0, 0.38),
        (0.45, 215.0, 0.52),
        (0.85, 205.0, 0.88),
        (1.25, 240.0, 0.72),
        (1.50, 200.0, 0.92),
    ];
    // 催拍加速滚奏（1.85s -> 3.65s）
    let mut t = 1.85_f32;
    let mut step = 0.14_f32;
    let mut k = 0usize;
    while t < 3.65 {
        let vel = (0.45 + 0.45 * ((t - 1.85) / 1.80)).min(0.92);
        let f = if k.is_multiple_of(2) { 205.0 } else { 222.0 };
        pat.push((t, f, vel));
        t += step;
        step = (step * 0.89).max(0.048);
        k += 1;
    }
    pat.push((3.72, 198.0, 0.96)); // 青山峰重落
    render_drum(
        &mut eng,
        |e, f, v| e.strike(f, v),
        |e| e.tick(),
        &pat,
        4.6,
        (0.05, 0.35),
        (0.85, 1.18),
    )
}

fn render_tang_maoyuangu(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangMaoyuanguEngine::new(SR);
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
    let pat = &[
        (0.05, 94.0, 0.40),
        (0.70, 96.0, 0.88),
        (1.30, 102.0, 0.68),
        (1.75, 92.0, 0.92),
        (2.35, 98.0, 0.78),
        (2.75, 94.0, 0.94),
    ];
    render_drum(
        &mut eng,
        |e, f, v| e.strike(f, v),
        |e| e.tick(),
        pat,
        3.8,
        (0.05, 0.48),
        (0.70, 1.18),
    )
}

fn render_tang_dutangu(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangDutanguEngine::new(SR);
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
    let pat = &[
        (0.05, 265.0, 0.38),
        (0.40, 272.0, 0.84),
        (0.68, 285.0, 0.66),
        (0.96, 268.0, 0.88),
        (1.24, 278.0, 0.72),
        (1.42, 270.0, 0.80),
        (1.60, 282.0, 0.90),
        (1.95, 265.0, 0.92),
    ];
    render_drum(
        &mut eng,
        |e, f, v| e.strike(f, v),
        |e| e.tick(),
        pat,
        2.8,
        (0.05, 0.30),
        (0.40, 0.66),
    )
}

fn render_tang_dalagu(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangDalaguEngine::new(SR);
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
    let pat = &[
        (0.05, 146.0, 0.40),
        (0.50, 148.0, 0.88),
        (0.92, 165.0, 0.72),
        (1.28, 144.0, 0.86),
        (1.62, 168.0, 0.78),
        (1.96, 150.0, 0.92),
        (2.40, 146.0, 0.90),
    ];
    render_drum(
        &mut eng,
        |e, f, v| e.strike(f, v),
        |e| e.tick(),
        pat,
        3.3,
        (0.05, 0.38),
        (0.50, 0.88),
    )
}

fn render_tang_jilougu(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangJilouguEngine::new(SR);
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
    let pat = &[
        (0.05, 330.0, 0.40),
        (0.35, 340.0, 0.86),
        (0.58, 355.0, 0.72),
        (0.80, 332.0, 0.90),
        (1.02, 348.0, 0.78),
        (1.18, 335.0, 0.85),
        (1.34, 352.0, 0.92),
        (1.65, 330.0, 0.94),
    ];
    render_drum(
        &mut eng,
        |e, f, v| e.strike(f, v),
        |e| e.tick(),
        pat,
        2.5,
        (0.05, 0.25),
        (0.35, 0.56),
    )
}

fn render_tang_zheng(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut params = CoupledTangZhengEngine::DEFAULT_PARAMS;
    if !p.is_empty() {
        params = CalibratedPluckParams {
            loop_gain: (params.loop_gain + p_at(p, 0, 0.0)).clamp(0.988, 0.9992),
            lp_alpha: (params.lp_alpha * p_at(p, 1, 1.0)).clamp(0.03, 0.45),
            pluck_pos: (params.pluck_pos * p_at(p, 2, 1.0)).clamp(0.09, 0.38),
            hardness: (params.hardness * p_at(p, 3, 1.0)).clamp(0.14, 0.88),
            body_lp_alpha: (params.body_lp_alpha * p_at(p, 4, 1.0)).clamp(0.05, 0.48),
        };
    }
    let mut eng = CoupledTangZhengEngine::with_params(SR, params);
    let notes: &[(f32, f32, f32)] = &[
        (0.05, 293.66, 0.35),
        (0.65, 329.63, 0.58),
        (1.15, 392.00, 0.76),
        (1.65, 440.00, 0.88),
        (2.15, 587.33, 0.92),
        // 五声琶音拂弦
        (2.75, 293.66, 0.65),
        (2.83, 329.63, 0.70),
        (2.91, 392.00, 0.75),
        (2.99, 440.00, 0.82),
        (3.07, 587.33, 0.90),
        (3.75, 440.00, 0.70),
        (4.25, 293.66, 0.85),
    ];
    let total = (5.8 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut next_i = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while next_i < notes.len() && t >= notes[next_i].0 {
            eng.pluck(notes[next_i].1, notes[next_i].2);
            next_i += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.08 * SR) as usize, (0.55 * SR) as usize),
        ((2.18 * SR) as usize, (2.68 * SR) as usize),
    )
}

fn render_tang_ruanxian(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut params = CoupledTangRuanxianEngine::DEFAULT_PARAMS;
    if !p.is_empty() {
        params = CalibratedPluckParams {
            loop_gain: (params.loop_gain + p_at(p, 0, 0.0)).clamp(0.988, 0.9992),
            lp_alpha: (params.lp_alpha * p_at(p, 1, 1.0)).clamp(0.03, 0.45),
            pluck_pos: (params.pluck_pos * p_at(p, 2, 1.0)).clamp(0.09, 0.40),
            hardness: (params.hardness * p_at(p, 3, 1.0)).clamp(0.15, 0.88),
            body_lp_alpha: (params.body_lp_alpha * p_at(p, 4, 1.0)).clamp(0.05, 0.46),
        };
    }
    let mut eng = CoupledTangRuanxianEngine::with_params(SR, params);
    let notes: &[(f32, f32, f32)] = &[
        (0.05, 196.00, 0.36),
        (0.65, 220.00, 0.60),
        (1.15, 261.63, 0.78),
        (1.65, 293.66, 0.88),
        (2.15, 392.00, 0.90),
        // 短轮弹
        (2.70, 329.63, 0.72),
        (2.82, 329.63, 0.76),
        (2.94, 329.63, 0.80),
        (3.06, 329.63, 0.84),
        (3.25, 293.66, 0.82),
        (3.80, 220.00, 0.88),
    ];
    let total = (5.2 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    let mut next_i = 0usize;
    for i in 0..total {
        let t = i as f32 / SR;
        while next_i < notes.len() && t >= notes[next_i].0 {
            eng.pluck(notes[next_i].1, notes[next_i].2);
            next_i += 1;
        }
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.08 * SR) as usize, (0.55 * SR) as usize),
        ((2.18 * SR) as usize, (2.62 * SR) as usize),
    )
}

fn render_jet_wind(
    is_paixiao: bool,
    p: &[f32],
    segs: &[(f32, f32, f32)],
) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut dp = if is_paixiao {
        CoupledTangPaixiaoEngine::default_params()
    } else {
        CoupledTangDongxiaoEngine::default_params()
    };
    if !p.is_empty() {
        dp.g_jet_0 = (dp.g_jet_0 * p_at(p, 0, 1.0)).clamp(0.42, 0.72);
        dp.b_jet_ratio = (dp.b_jet_ratio * p_at(p, 1, 1.0)).clamp(0.32, 0.68);
        dp.f_emb_inertance = (dp.f_emb_inertance * p_at(p, 2, 1.0)).clamp(1200.0, 4800.0);
        dp.f_c_holes = (dp.f_c_holes * p_at(p, 3, 1.0)).clamp(1200.0, 4600.0);
        dp.kappa_velvet = (dp.kappa_velvet * p_at(p, 4, 1.0)).clamp(0.04, 0.24);
        dp.f_velvet_lp = (dp.f_velvet_lp * p_at(p, 5, 1.0)).clamp(1100.0, 4600.0);
    }
    let mut px = CoupledTangPaixiaoEngine::new(SR, dp);
    let mut dx = CoupledTangDongxiaoEngine::new(SR, dp);
    let total: usize = segs.iter().map(|s| (s.0 * SR) as usize).sum();
    let mut out = Vec::with_capacity(total);
    let mut b_env = 0.0_f32;
    let mut f_cur = segs[0].2;
    for &(dur, tgt_b, freq) in segs {
        let n = (dur * SR) as usize;
        for i in 0..n {
            let tongue = if i < 900 && tgt_b > 0.05 { 0.45 } else { 0.0 };
            let a = if tgt_b > b_env { 0.0016 } else { 0.0011 };
            b_env += a * (tgt_b - b_env);
            f_cur += 0.005 * (freq - f_cur);
            let ctrl = JetWindControl {
                breath_pressure: b_env,
                target_hz: f_cur,
                embouchure_tightness: if is_paixiao { 0.56 } else { 0.42 },
                tongue_valve: tongue,
                flutter_depth: 0.0,
                vib_ref_pressure: 0.0,
                finger_slap_impulse: 0.0,
            };
            let (l, r) = if is_paixiao {
                px.tick(&ctrl)
            } else {
                dx.tick(&ctrl)
            };
            out.push(0.5 * (l + r));
        }
    }
    (
        out,
        ((0.25 * SR) as usize, (0.75 * SR) as usize),
        ((1.95 * SR) as usize, (2.55 * SR) as usize),
    )
}

fn render_tang_paixiao(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let segs = &[
        (0.85, 0.46, 440.00),
        (0.75, 0.68, 523.25),
        (0.85, 0.86, 587.33),
        (0.75, 0.82, 659.25),
        (0.85, 0.76, 783.99),
        (0.85, 0.62, 587.33),
        (0.55, 0.0, 587.33),
    ];
    render_jet_wind(true, p, segs)
}

fn render_tang_dongxiao(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let segs = &[
        (0.90, 0.46, 261.63),
        (0.80, 0.68, 293.66),
        (0.90, 0.86, 329.63),
        (0.85, 0.82, 392.00),
        (0.85, 0.74, 440.00),
        (0.90, 0.58, 293.66),
        (0.55, 0.0, 293.66),
    ];
    render_jet_wind(false, p, segs)
}

fn render_tang_tongbo(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangTongboEngine::new(SR);
    if !p.is_empty() {
        eng.params.base_t60_s = (eng.params.base_t60_s * p_at(p, 0, 1.0)).clamp(0.5, 2.6);
        eng.params.wash_t60_s = (eng.params.wash_t60_s * p_at(p, 1, 1.0)).clamp(0.25, 1.6);
        eng.params.wash_gain = (eng.params.wash_gain * p_at(p, 2, 1.0)).clamp(0.20, 1.2);
        eng.params.modal_gain = (eng.params.modal_gain * p_at(p, 3, 1.0)).clamp(0.30, 1.4);
        eng.params.out_lp_alpha = (eng.params.out_lp_alpha * p_at(p, 4, 1.0)).clamp(0.30, 0.90);
        eng.params.output_drive = (eng.params.output_drive * p_at(p, 5, 1.0)).clamp(2.0, 11.5);
    }
    // 轻击闷钹 -> 开钹强击 -> 连击 -> 闷钹收尾
    let total = (4.8 * SR) as usize;
    let mut out = Vec::with_capacity(total);
    for i in 0..total {
        let t = i as f32 / SR;
        if i == (0.05 * SR) as usize {
            eng.strike(520.0, 0.40);
        } else if i == (0.38 * SR) as usize {
            eng.choke();
        } else if i == (0.85 * SR) as usize {
            eng.strike(540.0, 0.90);
        } else if i == (2.35 * SR) as usize {
            eng.strike(560.0, 0.72);
        } else if i == (2.75 * SR) as usize {
            eng.choke();
        } else if i == (3.15 * SR) as usize {
            eng.strike(510.0, 0.88);
        }
        let _ = t;
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r));
    }
    (
        out,
        ((0.06 * SR) as usize, (0.34 * SR) as usize),
        ((0.87 * SR) as usize, (1.45 * SR) as usize),
    )
}

fn render_tang_bei(p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    let mut eng = CoupledTangBeiEngine::new(SR);
    if !p.is_empty() {
        eng.set_hl_scales(
            p_at(p, 0, 1.0),
            p_at(p, 1, 1.0),
            p_at(p, 2, 1.0),
            p_at(p, 3, 1.0),
            p_at(p, 4, 1.0),
        );
    }
    // 法螺（无指孔螺旋海螺号角）：固定自然基频庄严长鸣，换气间隔后再起一吹，无旋律性音高滑切
    let segs: &[(f32, f32, f32)] = &[
        (0.95, 0.46, 220.00), // 弱起势
        (1.25, 0.86, 220.00), // 渐强饱满长鸣
        (0.55, 0.00, 220.00), // 自然收气与换气停顿
        (1.35, 0.80, 220.00), // 第二声庄严长号
        (0.60, 0.00, 220.00), // 尾音自然淡出
    ];
    let total: usize = segs.iter().map(|s| (s.0 * SR) as usize).sum();
    let mut out = Vec::with_capacity(total);
    let mut b_env = 0.0_f32;
    let mut f_cur = 220.0_f32;
    for &(dur, tgt_b, freq) in segs {
        let n = (dur * SR) as usize;
        for _ in 0..n {
            let a = if tgt_b > b_env { 0.0009 } else { 0.0008 };
            b_env += a * (tgt_b - b_env);
            f_cur += 0.003 * (freq - f_cur);
            let ctrl = SuonaControl {
                breath_pressure: b_env,
                fingering_hz: f_cur,
                open_holes: 0,
                lip_bend: 0.0,
                vocal_formant_hz: 460.0,
                flutter: 0.0,
                tongue_contact: 0.0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
        }
    }
    (
        out,
        ((0.25 * SR) as usize, (0.85 * SR) as usize),
        ((1.20 * SR) as usize, (2.00 * SR) as usize),
    )
}

fn render_by_name(name: &str, p: &[f32]) -> (Vec<f32>, (usize, usize), (usize, usize)) {
    match name {
        "tang_sheng" => render_tang_sheng(p),
        "tang_fangxiang" => render_tang_fangxiang(p),
        "tang_jiegu" => render_tang_jiegu(p),
        "tang_zheng" => render_tang_zheng(p),
        "tang_ruanxian" => render_tang_ruanxian(p),
        "tang_paixiao" => render_tang_paixiao(p),
        "tang_dongxiao" => render_tang_dongxiao(p),
        "tang_tongbo" => render_tang_tongbo(p),
        "tang_maoyuangu" => render_tang_maoyuangu(p),
        "tang_dutangu" => render_tang_dutangu(p),
        "tang_dalagu" => render_tang_dalagu(p),
        "tang_jilougu" => render_tang_jilougu(p),
        "tang_bei" => render_tang_bei(p),
        _ => panic!("unknown instrument: {name}"),
    }
}

fn run_audit() {
    println!("=== PRE-FIT PITCH & HEADROOM AUDIT (TANG 13) ===");
    // 1. Pitched wind/string/bar intonation checks
    let test_wind_reed = |label: &str, freqs: &[f32], f: &mut dyn FnMut(f32) -> Vec<f32>| {
        let mut max_c = 0.0_f32;
        let mut pk = 0.0_f32;
        for &hz in freqs {
            let buf = f(hz);
            for &x in &buf {
                pk = pk.max(x.abs());
            }
            let est = est_pitch_autocorr(&buf[10_000..20_000], hz);
            let c = 1200.0 * (est / hz).log2();
            if c.abs() > 5.0 {
                println!("   detail {label:<14} target={hz:6.2} est={est:6.2} ({c:+6.1}c)");
            }
            max_c = max_c.max(c.abs());
        }
        println!("PITCH {label:<16} | max|c|={max_c:5.1}c | pk={pk:.4}");
    };

    test_wind_reed("tang_sheng", &[293.66, 392.00, 440.00, 587.33], &mut |hz| {
        let mut e = CoupledTangShengEngine::new(SR);
        let ctrl = SuonaControl {
            breath_pressure: 0.78,
            fingering_hz: hz,
            open_holes: 3,
            lip_bend: 0.0,
            vocal_formant_hz: 960.0,
            flutter: 0.0,
            tongue_contact: 0.0,
        };
        (0..24_000)
            .map(|_| {
                let (l, r) = e.tick(&ctrl);
                0.5 * (l + r)
            })
            .collect()
    });
    test_wind_reed("tang_bei", &[196.00, 220.00, 261.63, 293.66], &mut |hz| {
        let mut e = CoupledTangBeiEngine::new(SR);
        let ctrl = SuonaControl {
            breath_pressure: 0.80,
            fingering_hz: hz,
            open_holes: 0,
            lip_bend: 0.0,
            vocal_formant_hz: 460.0,
            flutter: 0.0,
            tongue_contact: 0.0,
        };
        (0..24_000)
            .map(|_| {
                let (l, r) = e.tick(&ctrl);
                0.5 * (l + r)
            })
            .collect()
    });
    test_wind_reed(
        "tang_paixiao",
        &[392.00, 440.00, 587.33, 783.99],
        &mut |hz| {
            let mut e =
                CoupledTangPaixiaoEngine::new(SR, CoupledTangPaixiaoEngine::default_params());
            let ctrl = JetWindControl {
                breath_pressure: 0.78,
                target_hz: hz,
                embouchure_tightness: 0.56,
                tongue_valve: 0.0,
                flutter_depth: 0.0,
                vib_ref_pressure: 0.0,
                finger_slap_impulse: 0.0,
            };
            (0..24_000)
                .map(|_| {
                    let (l, r) = e.tick(&ctrl);
                    0.5 * (l + r)
                })
                .collect()
        },
    );
    test_wind_reed(
        "tang_dongxiao",
        &[261.63, 293.66, 392.00, 523.25],
        &mut |hz| {
            let mut e =
                CoupledTangDongxiaoEngine::new(SR, CoupledTangDongxiaoEngine::default_params());
            let ctrl = JetWindControl {
                breath_pressure: 0.78,
                target_hz: hz,
                embouchure_tightness: 0.42,
                tongue_valve: 0.0,
                flutter_depth: 0.0,
                vib_ref_pressure: 0.0,
                finger_slap_impulse: 0.0,
            };
            (0..24_000)
                .map(|_| {
                    let (l, r) = e.tick(&ctrl);
                    0.5 * (l + r)
                })
                .collect()
        },
    );
    test_wind_reed("tang_zheng", &[196.00, 293.66, 440.00, 587.33], &mut |hz| {
        let mut e = CoupledTangZhengEngine::new(SR);
        e.pluck(hz, 0.85);
        (0..24_000)
            .map(|_| {
                let (l, r) = e.process_sample();
                0.5 * (l + r)
            })
            .collect()
    });
    test_wind_reed(
        "tang_ruanxian",
        &[146.83, 220.00, 329.63, 440.00],
        &mut |hz| {
            let mut e = CoupledTangRuanxianEngine::new(SR);
            e.pluck(hz, 0.85);
            (0..24_000)
                .map(|_| {
                    let (l, r) = e.process_sample();
                    0.5 * (l + r)
                })
                .collect()
        },
    );
    test_wind_reed(
        "tang_fangxiang",
        &[440.00, 587.33, 880.00, 1174.66],
        &mut |hz| {
            let mut e = CoupledTangFangxiangEngine::new(SR);
            e.strike(hz, 0.85);
            (0..24_000)
                .map(|_| {
                    let (l, r) = e.process_sample();
                    0.5 * (l + r)
                })
                .collect()
        },
    );

    // 2. Full phrase headroom & QA audit on all 13
    let all = [
        "tang_sheng",
        "tang_fangxiang",
        "tang_jiegu",
        "tang_zheng",
        "tang_ruanxian",
        "tang_paixiao",
        "tang_dongxiao",
        "tang_tongbo",
        "tang_maoyuangu",
        "tang_dutangu",
        "tang_dalagu",
        "tang_jilougu",
        "tang_bei",
    ];
    for name in all {
        let (buf, w, s) = render_by_name(name, &[]);
        let m = analyze(&buf, w, s);
        println!(
            "PHRASE {name:<15} | pk={:.4} pin={} choke={} dyn={:4.1}dB sw={:4.1}dB lo={:5.1} mid={:5.1} hi={:5.1} air={:5.1} tail={:5.1}",
            m.dry_pk,
            m.pinned,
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
    if args.iter().any(|a| a == "--encode-laws") {
        use yeban_dsp::folk_law::*;
        let items: &[(&str, FolkTimbreLaw)] = &[
            ("tang_sheng", default_tang_sheng_law()),
            ("tang_fangxiang", default_tang_fangxiang_law()),
            ("tang_jiegu", default_tang_jiegu_law()),
            ("tang_zheng", default_tang_zheng_law()),
            ("tang_ruanxian", default_tang_ruanxian_law()),
            ("tang_paixiao", default_tang_paixiao_law()),
            ("tang_dongxiao", default_tang_dongxiao_law()),
            ("tang_tongbo", default_tang_tongbo_law()),
            ("tang_maoyuangu", default_tang_maoyuangu_law()),
            ("tang_dutangu", default_tang_dutangu_law()),
            ("tang_dalagu", default_tang_dalagu_law()),
            ("tang_jilougu", default_tang_jilougu_law()),
            ("tang_bei", default_tang_bei_law()),
        ];
        for (name, law) in items {
            let enc = law.encode_ascii();
            let s = std::str::from_utf8(&enc).unwrap();
            println!("    (\n        \"{name}\",\n        \"{s}\",\n    ),");
        }
        return;
    }
    if args.iter().any(|a| a == "--audit") {
        run_audit();
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--eval") {
        let inst = &args[pos + 1];
        let params: Vec<f32> = if let Some(ppos) = args.iter().position(|a| a == "--params") {
            args[ppos + 1]
                .split(',')
                .filter_map(|s| s.trim().parse::<f32>().ok())
                .collect()
        } else {
            Vec::new()
        };
        let (buf, w, s) = render_by_name(inst, &params);
        let m = analyze(&buf, w, s);
        println!(
            "{{\"inst\":\"{}\",\"dry_pk\":{:.5},\"pinned\":{},\"dc\":{:.6},\"choke\":{},\"dyn_db\":{:.3},\"sw_db\":{:.3},\"lo_db\":{:.3},\"mid_db\":{:.3},\"hi_db\":{:.3},\"air_db\":{:.3},\"tail_db\":{:.3}}}",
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
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--showcase") {
        let out_path = &args[pos + 1];
        let all = [
            "tang_sheng",
            "tang_fangxiang",
            "tang_jiegu",
            "tang_zheng",
            "tang_ruanxian",
            "tang_paixiao",
            "tang_dongxiao",
            "tang_tongbo",
            "tang_maoyuangu",
            "tang_dutangu",
            "tang_dalagu",
            "tang_jilougu",
            "tang_bei",
        ];
        let gap = vec![0.0_f32; (0.55 * SR) as usize];
        let mut full = Vec::new();
        let mut cursor = 0.0_f32;
        for name in all {
            let (buf, w, s) = render_by_name(name, &[]);
            let m = analyze(&buf, w, s);
            let dur = buf.len() as f32 / SR;
            println!(
                "SHOWCASE {:<15} | {:05.1}s..{:05.1}s ({:4.1}s) | pk={:.4} pin={} choke={}",
                name,
                cursor,
                cursor + dur,
                dur,
                m.dry_pk,
                m.pinned,
                m.choke
            );
            full.extend_from_slice(&buf);
            full.extend_from_slice(&gap);
            cursor += dur + 0.55;
        }
        write_wav_mono(out_path, &full);
        println!("WROTE {out_path} ({:.1}s mono)", full.len() as f32 / SR);
    }
}
