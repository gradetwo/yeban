//! 8 件新升级耦合民族乐器（马头琴、中阮、苗族大筒箫、葫芦丝、巴乌、芦笙、编钟、编磬）
//! 音准/裕度预检（`--audit`）与 40 维整曲表现力 HL CMA-ES 评估渲染器（默认 1-channel 单声道）。

use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_metallophone::{
    CalibratedBianqingParams, CalibratedBianzhongParams, CoupledBianqingEngine,
    CoupledBianzhongEngine,
};
use yeban_dsp::coupled_strings::{
    CalibratedPluckParams, CoupledMorinKhuurEngine, CoupledZhongruanEngine,
};
use yeban_dsp::coupled_winds::{
    CoupledBawuEngine, CoupledHulusiEngine, CoupledLushengEngine, CoupledMiaoDatongxiaoEngine,
    JetWindControl, SuonaControl,
};

const FS: f32 = 48_000.0;

fn midi_to_hz(midi: f32) -> f32 {
    440.0 * 2.0_f32.powf((midi - 69.0) / 12.0)
}

fn write_wav_mono(path: &Path, samples: &[f32]) {
    let mut f = BufWriter::new(File::create(path).expect("create wav"));
    let n = samples.len() as u32;
    let data_bytes = n * 2;
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    f.write_all(&1u16.to_le_bytes()).unwrap(); // Mono
    f.write_all(&(FS as u32).to_le_bytes()).unwrap();
    f.write_all(&(FS as u32 * 2).to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &s in samples {
        let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        f.write_all(&q.to_le_bytes()).unwrap();
    }
}

fn parse_flat_json(path: &Path) -> HashMap<String, f32> {
    let txt = fs::read_to_string(path).unwrap_or_default();
    let mut map = HashMap::new();
    let body = txt.trim().trim_start_matches('{').trim_end_matches('}');
    for entry in body.split(',') {
        let mut kv = entry.splitn(2, ':');
        if let (Some(k), Some(v)) = (kv.next(), kv.next()) {
            let key = k.trim().trim_matches('"').to_string();
            if let Ok(val) = v.trim().parse::<f32>() {
                map.insert(key, val);
            }
        }
    }
    map
}

fn gp(p: &HashMap<String, f32>, k: &str, d: f32) -> f32 {
    p.get(k).copied().unwrap_or(d)
}

/// 简易自相关基频估计算法（用于 `--audit` 全音域音准预检）。
fn estimate_pitch_hz(buf: &[f32], f_expected: f32) -> f32 {
    let n = buf.len();
    let lag_min = ((FS / (f_expected * 1.30)) as usize).max(12);
    let lag_max = ((FS / (f_expected * 0.75)) as usize).min(n / 2);
    let mut best_lag = lag_min;
    let mut best_val = f64::NEG_INFINITY;
    let win = (n / 2).min(4096);
    for lag in lag_min..=lag_max {
        let mut acc = 0.0_f64;
        for i in 0..win {
            acc += f64::from(buf[i]) * f64::from(buf[i + lag]);
        }
        if acc > best_val {
            best_val = acc;
            best_lag = lag;
        }
    }
    // 抛物线插值细化
    let corr = |l: usize| -> f64 {
        let mut acc = 0.0_f64;
        for i in 0..win {
            acc += f64::from(buf[i]) * f64::from(buf[i + l]);
        }
        acc
    };
    let y0 = corr(best_lag.saturating_sub(1));
    let y1 = best_val;
    let y2 = corr((best_lag + 1).min(lag_max));
    let denom = 2.0 * (y0 - 2.0 * y1 + y2);
    let delta = if denom.abs() > 1e-12 {
        ((y0 - y2) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    FS / (best_lag as f32 + delta as f32)
}

fn run_audit() {
    println!("=== Remaining 8 Coupled Instruments: Pitch (±5c) & Headroom Audit ===");

    // 1. Morin Khuur
    let mut mk = CoupledMorinKhuurEngine::new(FS);
    let mut mk_max_c = 0.0_f32;
    let mut mk_pk = 0.0_f32;
    for &f0 in &[116.54_f32, 174.61, 233.08, 349.23] {
        mk.reset();
        mk.set_bow_state(f0, 0.16, 0.30, 0.008, 0.0);
        let mut buf = Vec::with_capacity(32_000);
        for _ in 0..32_000 {
            let (l, r) = mk.process_sample();
            let m = 0.5 * (l + r);
            mk_pk = mk_pk.max(m.abs());
            buf.push(m);
        }
        let f_est = estimate_pitch_hz(&buf[16_000..], f0);
        let cents = 1200.0 * (f_est / f0).log2();
        mk_max_c = mk_max_c.max(cents.abs());
        println!("  MorinKhuur   f0={f0:6.2} -> est={f_est:6.2} ({cents:+5.1}c)");
    }
    println!("  -> MorinKhuur   max|c|={mk_max_c:.1}c | pk={mk_pk:.4}");

    // 2. Zhongruan
    let mut zr = CoupledZhongruanEngine::new(FS);
    let mut zr_max_c = 0.0_f32;
    let mut zr_pk = 0.0_f32;
    for &f0 in &[98.00_f32, 146.83, 196.00, 293.66, 440.0] {
        zr.reset();
        zr.pluck(f0, 0.95);
        let mut buf = Vec::with_capacity(24_000);
        for _ in 0..24_000 {
            let (l, r) = zr.process_sample();
            let m = 0.5 * (l + r);
            zr_pk = zr_pk.max(m.abs());
            buf.push(m);
        }
        let f_est = estimate_pitch_hz(&buf[4_000..16_000], f0);
        let cents = 1200.0 * (f_est / f0).log2();
        zr_max_c = zr_max_c.max(cents.abs());
        println!("  Zhongruan    f0={f0:6.2} -> est={f_est:6.2} ({cents:+5.1}c)");
    }
    println!("  -> Zhongruan    max|c|={zr_max_c:.1}c | pk={zr_pk:.4}");

    // 3. Miao Datongxiao
    let mut dx =
        CoupledMiaoDatongxiaoEngine::new(FS, CoupledMiaoDatongxiaoEngine::default_params());
    let mut dx_max_c = 0.0_f32;
    let mut dx_pk = 0.0_f32;
    for &f0 in &[196.00_f32, 261.63, 329.63, 440.0] {
        dx.reset();
        let ctrl = JetWindControl {
            breath_pressure: 0.72,
            target_hz: f0,
            embouchure_tightness: 0.46,
            tongue_valve: 0.0,
            flutter_depth: 0.0,
            finger_slap_impulse: 0.0,
            vib_ref_pressure: 0.72,
        };
        let mut buf = Vec::with_capacity(32_000);
        for _ in 0..32_000 {
            let (l, r) = dx.tick(&ctrl);
            let m = 0.5 * (l + r);
            dx_pk = dx_pk.max(m.abs());
            buf.push(m);
        }
        let f_est = estimate_pitch_hz(&buf[16_000..], f0);
        let cents = 1200.0 * (f_est / f0).log2();
        dx_max_c = dx_max_c.max(cents.abs());
        println!("  Datongxiao   f0={f0:6.2} -> est={f_est:6.2} ({cents:+5.1}c)");
    }
    println!("  -> Datongxiao   max|c|={dx_max_c:.1}c | pk={dx_pk:.4}");

    // 4. Hulusi, 5. Bawu, 6. Lusheng
    for (name, kind) in [("Hulusi", 0), ("Bawu", 1), ("Lusheng", 2)] {
        let mut max_c = 0.0_f32;
        let mut pk = 0.0_f32;
        let freqs: &[f32] = match kind {
            0 => &[293.66, 392.00, 440.00, 587.33],
            1 => &[220.00, 293.66, 392.00, 493.88],
            _ => &[261.63, 329.63, 440.00, 587.33],
        };
        for &f0 in freqs {
            let mut hu = CoupledHulusiEngine::new(FS);
            hu.set_drone(293.66, 0.0); // 测音准时临时关闭持续附管
            let mut bw = CoupledBawuEngine::new(FS);
            let mut ls = CoupledLushengEngine::new(FS);
            ls.set_sympathetic_mix(0.0);
            let ctrl = SuonaControl {
                breath_pressure: 0.72,
                fingering_hz: f0,
                open_holes: 3,
                lip_bend: 0.0,
                vocal_formant_hz: 820.0,
                flutter: 0.0,
                tongue_contact: 0.0,
            };
            let mut buf = Vec::with_capacity(32_000);
            for _ in 0..32_000 {
                let (l, r) = match kind {
                    0 => hu.tick(&ctrl),
                    1 => bw.tick(&ctrl),
                    _ => ls.tick(&ctrl),
                };
                let m = 0.5 * (l + r);
                pk = pk.max(m.abs());
                buf.push(m);
            }
            let f_est = estimate_pitch_hz(&buf[16_000..], f0);
            let cents = 1200.0 * (f_est / f0).log2();
            max_c = max_c.max(cents.abs());
            println!("  {name:12} f0={f0:6.2} -> est={f_est:6.2} ({cents:+5.1}c)");
        }
        println!("  -> {name:12} max|c|={max_c:.1}c | pk={pk:.4}");
    }

    // 7. Bianzhong & 8. Bianqing
    let mut bz = CoupledBianzhongEngine::new(FS);
    let mut bz_pk = 0.0_f32;
    for &f0 in &[130.81_f32, 261.63, 392.00, 523.25] {
        bz.reset();
        bz.strike_at(f0, 0.95, 0.0);
        let mut buf = Vec::with_capacity(24_000);
        for _ in 0..24_000 {
            let (l, r) = bz.process_sample();
            let m = 0.5 * (l + r);
            bz_pk = bz_pk.max(m.abs());
            buf.push(m);
        }
        let f_est = estimate_pitch_hz(&buf[4_000..18_000], f0);
        let cents = 1200.0 * (f_est / f0).log2();
        println!("  Bianzhong    f0={f0:6.2} -> est={f_est:6.2} ({cents:+5.1}c)");
    }
    println!("  -> Bianzhong    pk={bz_pk:.4}");

    let mut bq = CoupledBianqingEngine::new(FS);
    let mut bq_pk = 0.0_f32;
    for &f0 in &[392.00_f32, 523.25, 659.25, 880.00] {
        bq.reset();
        bq.strike(f0, 0.95);
        let mut buf = Vec::with_capacity(24_000);
        for _ in 0..24_000 {
            let (l, r) = bq.process_sample();
            let m = 0.5 * (l + r);
            bq_pk = bq_pk.max(m.abs());
            buf.push(m);
        }
        let f_est = estimate_pitch_hz(&buf[4_000..18_000], f0);
        let cents = 1200.0 * (f_est / f0).log2();
        println!("  Bianqing     f0={f0:6.2} -> est={f_est:6.2} ({cents:+5.1}c)");
    }
    println!("  -> Bianqing     pk={bq_pk:.4}");
}

struct MetaEv {
    t0: f32,
    dur: f32,
    role: u8,
    f0: f32,
}

fn write_meta(path: &Path, evs: &[MetaEv]) {
    let mut s = String::from("[\n");
    for (i, e) in evs.iter().enumerate() {
        s.push_str(&format!(
            "  {{\"t0\": {:.4}, \"dur\": {:.4}, \"role\": {}, \"f0\": {:.2}}}{}\n",
            e.t0,
            e.dur,
            e.role,
            e.f0,
            if i + 1 < evs.len() { "," } else { "" }
        ));
    }
    s.push_str("]\n");
    fs::write(path, s).expect("write meta");
}

fn render_morin(p: &HashMap<String, f32>) -> (Vec<f32>, Vec<MetaEv>) {
    let mut params = CoupledMorinKhuurEngine::DEFAULT_PARAMS;
    params.beta = (params.beta * gp(p, "beta_scale", 1.0)).clamp(0.10, 0.20);
    params.bow_force_scale = (params.bow_force_scale * gp(p, "bf_master", 1.0)).clamp(0.75, 1.55);
    params.seg_lp = (params.seg_lp * gp(p, "seg_lp_scale", 1.0)).clamp(0.015, 0.12);
    params.finger_lp_press =
        (params.finger_lp_press * gp(p, "finger_lp_scale", 1.0)).clamp(0.025, 0.16);
    params.body_lp_alpha = (params.body_lp_alpha * gp(p, "body_lp_scale", 1.0)).clamp(0.05, 0.28);

    let mut eng = CoupledMorinKhuurEngine::with_params(FS, params);
    eng.set_articulation(
        gp(p, "bow_vel_alpha", 0.0016),
        gp(p, "bow_force_alpha", 0.0020),
        gp(p, "bow_change_soften", 0.26),
        gp(p, "cross_damp_strength", 0.030),
    );
    eng.set_vibrato_style(gp(p, "vib_rate_hz", 4.6), gp(p, "vib_delay_s", 0.19));

    // 草原牧歌长调旋律 (F 宫五声: F2=41, Bb2=46, C3=48, D3=50, F3=53, G3=55, A3=57, C4=60, D4=62)
    // (midi, dur_s, role: 0=strong, 1=weak, 2=climax, bow_dir, glide_s)
    let score: &[(f32, f32, u8, f32, f32)] = &[
        (46.0, 1.10, 0, 1.0, 0.035),
        (53.0, 0.85, 0, -1.0, 0.085),
        (55.0, 0.55, 1, 1.0, 0.045),
        (57.0, 0.95, 0, -1.0, 0.065),
        (55.0, 0.45, 1, 1.0, 0.040),
        (53.0, 0.95, 0, -1.0, 0.060),
        (50.0, 0.65, 1, 1.0, 0.055),
        (48.0, 1.10, 0, -1.0, 0.070),
        (53.0, 0.70, 0, 1.0, 0.065),
        (57.0, 0.80, 2, -1.0, 0.075),
        (60.0, 1.15, 2, 1.0, 0.095),
        (57.0, 0.55, 1, -1.0, 0.050),
        (55.0, 0.65, 0, 1.0, 0.050),
        (53.0, 1.35, 0, -1.0, 0.085),
    ];

    let tempo = gp(p, "tempo_scale", 1.0).clamp(0.88, 1.14);
    let bv_master = gp(p, "bv_master", 0.16);
    let bf_base = gp(p, "bf_base", 0.28);
    let sw_contrast = gp(p, "strong_weak_contrast", 0.14);
    let climax_boost = gp(p, "climax_boost", 1.14);
    let swell_amp = gp(p, "swell_amp", 0.16);
    let swell_peak = gp(p, "swell_peak", 0.48);
    let vib_depth = gp(p, "vib_depth_semi", 0.18);
    let glide_scale = gp(p, "glide_scale", 1.0);
    let pre_turn_ms = gp(p, "pre_turn_ms", 26.0);
    let turn_floor = gp(p, "turn_floor", 0.42);
    let atk_frac = gp(p, "att_frac", 0.14);
    let rel_frac = gp(p, "rel_frac", 0.16);
    let low_mul = gp(p, "vel_low_mul", 1.02);
    let mid_mul = gp(p, "vel_mid_mul", 1.00);
    let high_mul = gp(p, "vel_high_mul", 0.98);
    let phrase_arch = gp(p, "phrase_arch_depth", 0.10);
    let tail_dim = gp(p, "tail_dim_depth", 0.18);
    let out_gain = gp(p, "out_gain", 1.0);

    let mut out = Vec::new();
    let mut meta = Vec::new();
    let mut t_cur = 0.0_f32;
    for (idx, &(midi, d0, role, dir, gl0)) in score.iter().enumerate() {
        let f0 = midi_to_hz(midi);
        let dur = d0 / tempo;
        let reg_m = if midi < 50.0 {
            low_mul
        } else if midi < 57.0 {
            mid_mul
        } else {
            high_mul
        };
        let role_m = match role {
            0 => 1.0 + sw_contrast * 0.5,
            1 => 1.0 - sw_contrast * 0.5,
            _ => climax_boost,
        };
        let ph_u = idx as f32 / (score.len() as f32 - 1.0).max(1.0);
        let arch = 1.0 + phrase_arch * (core::f32::consts::PI * ph_u).sin();
        let bv_n = bv_master * reg_m * role_m * arch;
        let bf_n = bf_base * reg_m * (0.85 + 0.15 * role_m);
        eng.set_bow_state(
            f0,
            dir * bv_n * 0.65,
            bf_n * 0.85,
            gl0 * glide_scale,
            vib_depth,
        );
        meta.push(MetaEv {
            t0: t_cur,
            dur,
            role,
            f0,
        });

        let n_samp = (dur * FS) as usize;
        let turn_s = ((pre_turn_ms * 0.001 * FS) as usize).min(n_samp / 4);
        for i in 0..n_samp {
            let u = i as f32 / (n_samp.max(1) as f32);
            let att = if u < atk_frac {
                0.45 + 0.55 * (u / atk_frac)
            } else {
                1.0
            };
            let rel = if u > (1.0 - rel_frac) {
                let ru = (u - (1.0 - rel_frac)) / rel_frac;
                1.0 - tail_dim * ru * ru
            } else {
                1.0
            };
            let swell = 1.0 + swell_amp * (-((u - swell_peak) / 0.28).powi(2)).exp();
            let turn = if i + turn_s >= n_samp && idx + 1 < score.len() {
                let tu = (i + turn_s - n_samp) as f32 / (turn_s.max(1) as f32);
                1.0 - (1.0 - turn_floor) * tu
            } else {
                1.0
            };
            let env = att * rel * swell * turn;
            eng.set_bow_expression(dir * bv_n * env, bf_n * (0.72 + 0.28 * env));
            let (l, r) = eng.process_sample();
            out.push(0.5 * (l + r) * out_gain);
        }
        t_cur += dur;
    }
    // 0.7s 自然余韵
    eng.set_bow_expression(0.0, 0.0);
    for _ in 0..(0.70 * FS) as usize {
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r) * out_gain);
    }
    (out, meta)
}

fn render_zhongruan(p: &HashMap<String, f32>) -> (Vec<f32>, Vec<MetaEv>) {
    let base = CoupledZhongruanEngine::DEFAULT_PARAMS;
    let params = CalibratedPluckParams {
        loop_gain: (base.loop_gain + gp(p, "loop_gain_delta", 0.0)).clamp(0.992, 0.9992),
        lp_alpha: (base.lp_alpha * gp(p, "lp_alpha_scale", 1.0)).clamp(0.025, 0.26),
        pluck_pos: (base.pluck_pos * gp(p, "pluck_pos_scale", 1.0)).clamp(0.10, 0.42),
        hardness: (base.hardness * gp(p, "hardness_scale", 1.0)).clamp(0.20, 0.90),
        body_lp_alpha: (base.body_lp_alpha * gp(p, "body_lp_scale", 1.0)).clamp(0.05, 0.35),
    };
    let mut eng = CoupledZhongruanEngine::with_params(FS, params);

    // 丝路/云南风格中阮旋律 + 轮拨长音 (role: 0=strong, 1=weak, 2=lunbo)
    let score: &[(f32, f32, u8)] = &[
        (43.0, 0.55, 0),
        (50.0, 0.40, 1),
        (55.0, 0.55, 0),
        (57.0, 0.35, 1),
        (59.0, 0.70, 0),
        (57.0, 0.40, 1),
        (55.0, 0.55, 0),
        (50.0, 0.45, 1),
        (62.0, 1.15, 2), // 轮拨长音
        (59.0, 0.45, 0),
        (57.0, 0.35, 1),
        (55.0, 0.55, 0),
        (52.0, 0.40, 1),
        (50.0, 0.65, 0),
        (47.0, 0.40, 1),
        (50.0, 1.10, 2), // 轮拨收尾
        (43.0, 0.95, 0),
    ];

    let tempo = gp(p, "tempo_scale", 1.0).clamp(0.88, 1.14);
    let vel_master = gp(p, "vel_master", 0.88);
    let sw = gp(p, "strong_weak_contrast", 0.14);
    let low_m = gp(p, "vel_low_mul", 1.00);
    let mid_m = gp(p, "vel_mid_mul", 1.00);
    let high_m = gp(p, "vel_high_mul", 1.00);
    let lunbo_hz = gp(p, "lunbo_rate_hz", 13.5).clamp(9.0, 18.0);
    let lunbo_vel = gp(p, "lunbo_vel_scale", 0.76);
    let lunbo_swell = gp(p, "lunbo_swell_amp", 0.34);
    let out_gain = gp(p, "out_gain", 1.0);

    let mut out = Vec::new();
    let mut meta = Vec::new();
    let mut t_cur = 0.0_f32;
    for &(midi, d0, role) in score {
        let f0 = midi_to_hz(midi);
        let dur = d0 / tempo;
        let reg_m = if midi < 50.0 {
            low_m
        } else if midi < 57.0 {
            mid_m
        } else {
            high_m
        };
        let role_m = match role {
            0 => 1.0 + sw * 0.55,
            1 => 1.0 - sw * 0.55,
            _ => 1.05,
        };
        let vel = (vel_master * reg_m * role_m).clamp(0.25, 0.98);
        meta.push(MetaEv {
            t0: t_cur,
            dur,
            role,
            f0,
        });
        let n_samp = (dur * FS) as usize;
        if role == 2 {
            let step = (FS / lunbo_hz) as usize;
            let mut next_p = 0usize;
            for i in 0..n_samp {
                if i == next_p {
                    let u = i as f32 / (n_samp.max(1) as f32);
                    let sw_env = 0.65 + lunbo_swell * (core::f32::consts::PI * u).sin();
                    eng.pluck(f0, (vel * lunbo_vel * sw_env).clamp(0.20, 0.95));
                    next_p += step.max(1200);
                }
                let (l, r) = eng.process_sample();
                out.push(0.5 * (l + r) * out_gain);
            }
        } else {
            eng.pluck(f0, vel);
            for _ in 0..n_samp {
                let (l, r) = eng.process_sample();
                out.push(0.5 * (l + r) * out_gain);
            }
        }
        t_cur += dur;
    }
    for _ in 0..(0.85 * FS) as usize {
        let (l, r) = eng.process_sample();
        out.push(0.5 * (l + r) * out_gain);
    }
    (out, meta)
}

fn render_datongxiao(p: &HashMap<String, f32>) -> (Vec<f32>, Vec<MetaEv>) {
    let mut params = CoupledMiaoDatongxiaoEngine::default_params();
    params.g_jet_0 = (params.g_jet_0 * gp(p, "g_jet_scale", 1.0)).clamp(0.25, 0.72);
    params.b_jet_ratio = (params.b_jet_ratio * gp(p, "b_jet_scale", 1.0)).clamp(0.28, 0.72);
    params.alpha_bamboo = (params.alpha_bamboo * gp(p, "alpha_scale", 1.0)).clamp(0.010, 0.055);
    params.f_c_holes = (params.f_c_holes * gp(p, "fc_holes_scale", 1.0)).clamp(850.0, 2200.0);
    params.kappa_velvet =
        (params.kappa_velvet * gp(p, "kappa_velvet_scale", 1.0)).clamp(0.008, 0.085);
    params.f_velvet_lp = (params.f_velvet_lp * gp(p, "velvet_lp_scale", 1.0)).clamp(950.0, 2800.0);

    let mut eng = CoupledMiaoDatongxiaoEngine::new(FS, params);
    eng.set_articulation(
        gp(p, "pm_atk_alpha", 0.007),
        gp(p, "pm_rel_alpha", 0.006),
        gp(p, "tongue_tau_s", 0.0032),
        gp(p, "f0_tongue_tau_s", 0.0030),
        gp(p, "f0_legato_tau_s", 0.0085),
        gp(p, "tongue_damp_coeff", 0.24),
    );

    // 苗岭古歌深沉大筒箫 (G3=55..G4=67)
    let score: &[(f32, f32, u8)] = &[
        (55.0, 1.10, 0),
        (57.0, 0.65, 1),
        (60.0, 0.95, 0),
        (62.0, 0.80, 0),
        (60.0, 0.55, 1),
        (57.0, 0.75, 1),
        (55.0, 1.05, 0),
        (62.0, 0.85, 0),
        (64.0, 0.90, 2),
        (67.0, 1.15, 2),
        (64.0, 0.55, 1),
        (62.0, 0.70, 0),
        (60.0, 1.25, 0),
    ];

    let tempo = gp(p, "tempo_scale", 1.0).clamp(0.88, 1.14);
    let breath_base = gp(p, "breath_base", 0.72);
    let sw = gp(p, "strong_weak_contrast", 0.12);
    let swell_amp = gp(p, "swell_amp", 0.12);
    let vib_rate = gp(p, "vib_rate_hz", 4.4);
    let vib_pm = gp(p, "vib_pm_depth", 0.045);
    let vib_cents = gp(p, "vib_pitch_cents", 9.0);
    let scoop_cents = gp(p, "scoop_cents", -16.0);
    let scoop_ms = gp(p, "scoop_ms", 48.0);
    let tight = gp(p, "emb_tight", 0.46);
    let out_gain = gp(p, "out_gain", 1.0);

    let mut out = Vec::new();
    let mut meta = Vec::new();
    let mut t_cur = 0.0_f32;
    let mut vib_ph = 0.0_f32;
    for (idx, &(midi, d0, role)) in score.iter().enumerate() {
        let f0 = midi_to_hz(midi);
        let dur = d0 / tempo;
        let role_m = match role {
            0 => 1.0 + sw * 0.5,
            1 => 1.0 - sw * 0.5,
            _ => 1.10,
        };
        meta.push(MetaEv {
            t0: t_cur,
            dur,
            role,
            f0,
        });
        let n_samp = (dur * FS) as usize;
        let atk_n = ((0.065 * FS) as usize).min(n_samp / 3);
        let rel_n = ((0.085 * FS) as usize).min(n_samp / 3);
        for i in 0..n_samp {
            let u = i as f32 / (n_samp.max(1) as f32);
            let t_note_ms = (i as f32 / FS) * 1000.0;
            let att = if i < atk_n {
                0.35 + 0.65 * (i as f32 / atk_n.max(1) as f32)
            } else {
                1.0
            };
            let rel = if i + rel_n >= n_samp && idx + 1 == score.len() {
                (n_samp - i) as f32 / rel_n.max(1) as f32
            } else {
                1.0
            };
            let swell = 1.0 + swell_amp * (core::f32::consts::PI * u).sin();
            vib_ph = (vib_ph + vib_rate / FS) % 1.0;
            let vib_env = ((u - 0.22) / 0.28).clamp(0.0, 1.0);
            let vs = (core::f32::consts::TAU * vib_ph).sin() * vib_env;
            let scoop = scoop_cents * (-t_note_ms / scoop_ms.max(12.0)).exp();
            let bp = (breath_base * role_m * att * rel * swell + vib_pm * vs).clamp(0.0, 1.05);
            let f_eff = f0 * 2.0_f32.powf((scoop + vib_cents * vs) / 1200.0);
            let ctrl = JetWindControl {
                breath_pressure: bp,
                target_hz: f_eff,
                embouchure_tightness: tight,
                tongue_valve: if i < 240 && idx > 0 && role == 0 {
                    0.35
                } else {
                    0.0
                },
                flutter_depth: 0.0,
                finger_slap_impulse: 0.0,
                vib_ref_pressure: breath_base * role_m,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r) * out_gain);
        }
        t_cur += dur;
    }
    let off = JetWindControl {
        breath_pressure: 0.0,
        target_hz: midi_to_hz(60.0),
        embouchure_tightness: tight,
        tongue_valve: 0.0,
        flutter_depth: 0.0,
        finger_slap_impulse: 0.0,
        vib_ref_pressure: 0.0,
    };
    for _ in 0..(0.60 * FS) as usize {
        let (l, r) = eng.tick(&off);
        out.push(0.5 * (l + r) * out_gain);
    }
    (out, meta)
}

fn render_free_reed(inst: &str, p: &HashMap<String, f32>) -> (Vec<f32>, Vec<MetaEv>) {
    let mut hu = CoupledHulusiEngine::new(FS);
    let mut bw = CoupledBawuEngine::new(FS);
    let mut ls = CoupledLushengEngine::new(FS);

    let f1_s = gp(p, "f1_gain_scale", 1.0);
    let f2_s = gp(p, "f2_gain_scale", 1.0);
    let lp_s = gp(p, "rad_lp_scale", 1.0);
    let rd_s = gp(p, "reed_drive_scale", 1.0);
    let wl_s = gp(p, "wall_scale", 1.0);

    match inst {
        "hulusi" => {
            hu.set_drone(293.66, gp(p, "drone_mix", 0.11));
            hu.set_hl_scales(f1_s, f2_s, lp_s, rd_s, wl_s);
        }
        "bawu" => {
            bw.set_hl_scales(f1_s, f2_s, lp_s, rd_s, wl_s);
        }
        _ => {
            ls.set_sympathetic_mix(gp(p, "symp_mix", 0.14));
            ls.set_hl_scales(f1_s, f2_s, lp_s, rd_s, wl_s);
        }
    }

    let score: &[(f32, f32, u8)] = match inst {
        // 葫芦丝：傣族抒情五声 (D4=62..G5=79)
        "hulusi" => &[
            (62.0, 0.90, 0),
            (64.0, 0.50, 1),
            (67.0, 0.85, 0),
            (69.0, 0.95, 2),
            (67.0, 0.50, 1),
            (64.0, 0.65, 1),
            (62.0, 0.90, 0),
            (69.0, 0.75, 0),
            (71.0, 0.60, 1),
            (74.0, 1.10, 2),
            (71.0, 0.50, 1),
            (69.0, 0.65, 0),
            (67.0, 0.65, 1),
            (62.0, 1.15, 0),
        ],
        // 巴乌：西南抒情醇厚 (A3=57..D5=74)
        "bawu" => &[
            (57.0, 0.95, 0),
            (60.0, 0.65, 1),
            (62.0, 0.85, 0),
            (64.0, 0.95, 2),
            (62.0, 0.55, 1),
            (60.0, 0.60, 1),
            (57.0, 0.95, 0),
            (64.0, 0.80, 0),
            (67.0, 0.95, 2),
            (69.0, 1.05, 2),
            (67.0, 0.55, 1),
            (64.0, 0.70, 0),
            (62.0, 1.15, 0),
        ],
        // 芦笙：苗寨爽朗舞曲 (C4=60..G5=79)
        _ => &[
            (60.0, 0.45, 0),
            (64.0, 0.35, 1),
            (67.0, 0.45, 0),
            (69.0, 0.35, 1),
            (72.0, 0.65, 2),
            (69.0, 0.35, 1),
            (67.0, 0.45, 0),
            (64.0, 0.35, 1),
            (67.0, 0.55, 0),
            (72.0, 0.45, 0),
            (74.0, 0.55, 2),
            (76.0, 0.80, 2),
            (74.0, 0.35, 1),
            (72.0, 0.55, 0),
            (67.0, 0.45, 1),
            (60.0, 0.90, 0),
        ],
    };

    let tempo = gp(p, "tempo_scale", 1.0).clamp(0.88, 1.14);
    let breath_base = gp(p, "breath_base", 0.72);
    let sw = gp(p, "strong_weak_contrast", 0.14);
    let swell_amp = gp(p, "swell_amp", 0.12);
    let vib_rate = gp(p, "vib_rate_hz", 5.0);
    let vib_depth = gp(p, "vib_lip_depth", 0.045);
    let scoop_lip = gp(p, "scoop_lip", -0.10);
    let scoop_ms = gp(p, "scoop_ms", 42.0);
    let vocal_hz = gp(p, "vocal_formant_hz", 820.0);
    let tongue_ms = gp(p, "tongue_ms", 14.0);
    let out_gain = gp(p, "out_gain", 1.0);

    let mut out = Vec::new();
    let mut meta = Vec::new();
    let mut t_cur = 0.0_f32;
    let mut vib_ph = 0.0_f32;
    let tongue_n = ((tongue_ms * 0.001 * FS) as usize).clamp(48, 2400);

    for (idx, &(midi, d0, role)) in score.iter().enumerate() {
        let f0 = midi_to_hz(midi);
        let dur = d0 / tempo;
        let role_m = match role {
            0 => 1.0 + sw * 0.5,
            1 => 1.0 - sw * 0.5,
            _ => 1.10,
        };
        meta.push(MetaEv {
            t0: t_cur,
            dur,
            role,
            f0,
        });
        let n_samp = (dur * FS) as usize;
        let atk_n = ((0.045 * FS) as usize).min(n_samp / 3);
        let rel_n = ((0.075 * FS) as usize).min(n_samp / 3);

        for i in 0..n_samp {
            let u = i as f32 / (n_samp.max(1) as f32);
            let t_ms = (i as f32 / FS) * 1000.0;
            let att = if i < atk_n {
                0.40 + 0.60 * (i as f32 / atk_n.max(1) as f32)
            } else {
                1.0
            };
            let rel = if i + rel_n >= n_samp && idx + 1 == score.len() {
                (n_samp - i) as f32 / rel_n.max(1) as f32
            } else {
                1.0
            };
            let swell = 1.0 + swell_amp * (core::f32::consts::PI * u).sin();
            vib_ph = (vib_ph + vib_rate / FS) % 1.0;
            let vib_env = ((u - 0.24) / 0.28).clamp(0.0, 1.0);
            let vs = (core::f32::consts::TAU * vib_ph).sin() * vib_env;
            let lip =
                (scoop_lip * (-t_ms / scoop_ms.max(10.0)).exp() + vib_depth * vs).clamp(-0.6, 0.25);
            let tongue = if i < tongue_n && (inst == "lusheng" || role == 0) && idx > 0 {
                0.55 * (1.0 - i as f32 / tongue_n as f32)
            } else {
                0.0
            };
            let ctrl = SuonaControl {
                breath_pressure: (breath_base * role_m * att * rel * swell).clamp(0.0, 1.02),
                fingering_hz: f0,
                open_holes: 3,
                lip_bend: lip,
                vocal_formant_hz: vocal_hz,
                flutter: 0.0,
                tongue_contact: tongue,
            };
            let (l, r) = match inst {
                "hulusi" => hu.tick(&ctrl),
                "bawu" => bw.tick(&ctrl),
                _ => ls.tick(&ctrl),
            };
            out.push(0.5 * (l + r) * out_gain);
        }
        t_cur += dur;
    }

    let off = SuonaControl {
        breath_pressure: 0.0,
        fingering_hz: 293.66,
        open_holes: 3,
        lip_bend: 0.0,
        vocal_formant_hz: vocal_hz,
        flutter: 0.0,
        tongue_contact: 0.0,
    };
    for _ in 0..(0.55 * FS) as usize {
        let (l, r) = match inst {
            "hulusi" => hu.tick(&off),
            "bawu" => bw.tick(&off),
            _ => ls.tick(&off),
        };
        out.push(0.5 * (l + r) * out_gain);
    }
    (out, meta)
}

fn render_metallophone(inst: &str, p: &HashMap<String, f32>) -> (Vec<f32>, Vec<MetaEv>) {
    let mut bz = CoupledBianzhongEngine::with_params(
        FS,
        CalibratedBianzhongParams {
            decay_scale: gp(p, "decay_scale", 1.0),
            mallet_hardness: gp(p, "mallet_hardness", 0.46),
            beat_depth: gp(p, "beat_depth", 0.85),
            hf_damp_scale: gp(p, "hf_damp_scale", 1.0),
            hum_gain: gp(p, "hum_gain", 1.05),
            out_lp_alpha: gp(p, "out_lp_alpha", 0.28),
        },
    );
    let mut bq = CoupledBianqingEngine::with_params(
        FS,
        CalibratedBianqingParams {
            decay_scale: gp(p, "decay_scale", 1.0),
            mallet_hardness: gp(p, "mallet_hardness", 0.62),
            click_mix: gp(p, "click_mix", 0.90),
            hf_damp_scale: gp(p, "hf_damp_scale", 1.0),
            shimmer_gain: gp(p, "shimmer_gain", 1.05),
            out_lp_alpha: gp(p, "out_lp_alpha", 0.42),
        },
    );

    // (midi, dur_s, role, strike_pos for bianzhong)
    let score: &[(f32, f32, u8, f32)] = if inst == "bianzhong" {
        &[
            (48.0, 1.05, 0, 0.0),
            (55.0, 0.75, 1, 0.0),
            (60.0, 0.90, 0, 0.0),
            (60.0, 0.75, 2, 1.0), // 侧鼓双音（小三度）
            (62.0, 0.70, 1, 0.0),
            (64.0, 0.95, 0, 0.0),
            (67.0, 1.05, 2, 0.0),
            (64.0, 0.65, 1, 0.0),
            (60.0, 0.85, 0, 0.0),
            (55.0, 0.75, 1, 0.0),
            (48.0, 1.35, 0, 0.0),
        ]
    } else {
        &[
            (67.0, 0.85, 0, 0.0),
            (69.0, 0.60, 1, 0.0),
            (72.0, 0.90, 0, 0.0),
            (74.0, 0.65, 1, 0.0),
            (76.0, 0.95, 2, 0.0),
            (79.0, 1.05, 2, 0.0),
            (76.0, 0.60, 1, 0.0),
            (74.0, 0.70, 0, 0.0),
            (72.0, 0.85, 0, 0.0),
            (69.0, 0.60, 1, 0.0),
            (67.0, 1.25, 0, 0.0),
        ]
    };

    let tempo = gp(p, "tempo_scale", 1.0).clamp(0.88, 1.14);
    let vel_master = gp(p, "vel_master", 0.86);
    let sw = gp(p, "strong_weak_contrast", 0.16);
    let low_m = gp(p, "vel_low_mul", 1.00);
    let mid_m = gp(p, "vel_mid_mul", 1.00);
    let high_m = gp(p, "vel_high_mul", 1.00);
    let out_gain = gp(p, "out_gain", 1.0);

    let mut out = Vec::new();
    let mut meta = Vec::new();
    let mut t_cur = 0.0_f32;
    for &(midi, d0, role, sp) in score {
        let f0 = midi_to_hz(midi);
        let dur = d0 / tempo;
        let reg_m = if midi < 58.0 {
            low_m
        } else if midi < 69.0 {
            mid_m
        } else {
            high_m
        };
        let role_m = match role {
            0 => 1.0 + sw * 0.55,
            1 => 1.0 - sw * 0.55,
            _ => 1.12,
        };
        let vel = (vel_master * reg_m * role_m).clamp(0.25, 0.98);
        meta.push(MetaEv {
            t0: t_cur,
            dur,
            role,
            f0,
        });
        if inst == "bianzhong" {
            bz.strike_at(f0, vel, sp);
        } else {
            bq.strike(f0, vel);
        }
        let n_samp = (dur * FS) as usize;
        for _ in 0..n_samp {
            let (l, r) = if inst == "bianzhong" {
                bz.process_sample()
            } else {
                bq.process_sample()
            };
            out.push(0.5 * (l + r) * out_gain);
        }
        t_cur += dur;
    }
    for _ in 0..(1.60 * FS) as usize {
        let (l, r) = if inst == "bianzhong" {
            bz.process_sample()
        } else {
            bq.process_sample()
        };
        out.push(0.5 * (l + r) * out_gain);
    }
    (out, meta)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--audit") {
        run_audit();
        return;
    }
    let mut inst = String::new();
    let mut params_path = String::new();
    let mut out_path = String::new();
    let mut meta_path = String::new();
    let mut i = 1;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--inst" => inst = args[i + 1].clone(),
            "--params" => params_path = args[i + 1].clone(),
            "--out" => out_path = args[i + 1].clone(),
            "--meta" => meta_path = args[i + 1].clone(),
            _ => {}
        }
        i += 2;
    }
    let p = if params_path.is_empty() {
        HashMap::new()
    } else {
        parse_flat_json(Path::new(&params_path))
    };
    let (wav, meta) = match inst.as_str() {
        "morin" => render_morin(&p),
        "zhongruan" => render_zhongruan(&p),
        "datongxiao" => render_datongxiao(&p),
        "hulusi" | "bawu" | "lusheng" => render_free_reed(&inst, &p),
        "bianzhong" | "bianqing" => render_metallophone(&inst, &p),
        _ => panic!("unknown --inst: {inst}"),
    };
    if !out_path.is_empty() {
        write_wav_mono(Path::new(&out_path), &wav);
    }
    if !meta_path.is_empty() {
        write_meta(Path::new(&meta_path), &meta);
    }
}
