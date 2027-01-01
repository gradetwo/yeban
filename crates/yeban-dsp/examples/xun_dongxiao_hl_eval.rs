//! 40-dim Whole-Piece Expressive HL Evaluator for Xun (《楚歌》) and Dongxiao (《平沙落雁》).
//!
//! Usage:
//!   cargo run --release --example xun_dongxiao_hl_eval -- \
//!       --inst xun|dongxiao --params params.json --out out.wav

use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_winds::{
    CoupledDongxiaoEngine, CoupledXunEngine, DongxiaoParams, JetWindControl, XunControl,
    XunParams, XunRadiationParams,
};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

#[inline]
fn midi_hz(m: f32) -> f32 {
    440.0 * libm::powf(2.0, (m - 69.0) / 12.0)
}

fn parse_params(path: &str) -> Vec<f32> {
    let text = fs::read_to_string(path).expect("read params json");
    let trimmed = text.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed
        .split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().parse::<f32>().expect("parse float"))
        .collect()
}

fn write_wav_mono_f32_scaled(path: &Path, samples: &[f32], sr: u32) {
    let f = File::create(path).expect("create wav");
    let mut w = BufWriter::new(f);
    let n_samples = samples.len();
    let data_bytes = (n_samples * 2) as u32;
    let riff_size = 36 + data_bytes;
    w.write_all(b"RIFF").unwrap();
    w.write_all(&riff_size.to_le_bytes()).unwrap();
    w.write_all(b"WAVEfmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&sr.to_le_bytes()).unwrap();
    w.write_all(&(sr * 2).to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let q = (clamped * 32767.0).round() as i16;
        w.write_all(&q.to_le_bytes()).unwrap();
    }
}

type NoteMeta = (f32, f32, f32, u8);

fn render_xun(p: &[f32]) -> (Vec<f32>, Vec<NoteMeta>) {
    assert!(p.len() >= 40, "expected 40 params for xun");
    let mut xp = XunParams::default();
    xp.q_helm_0 = (xp.q_helm_0 * p[0]).clamp(28.0, 62.0);
    xp.b_jet_soft = (xp.b_jet_soft * p[1]).clamp(0.18, 0.52);
    xp.eta_bias_0 = (xp.eta_bias_0 + p[2]).clamp(-0.30, 0.15);
    xp.r_vortex_nl = (xp.r_vortex_nl * p[3]).clamp(0.25, 1.80);
    xp.kappa_turb = (xp.kappa_turb * p[4]).clamp(0.001, 0.025);
    xp.alpha_clay_hf = (xp.alpha_clay_hf * p[5]).clamp(0.40, 0.95);

    let mut xr = XunRadiationParams::default();
    xr.drive_gain_scale = (xr.drive_gain_scale * p[6]).clamp(0.22, 0.55);
    xr.pm_exp = (xr.pm_exp * p[7]).clamp(0.52, 0.95);
    xr.rad_lp_hz = (xr.rad_lp_hz * p[8]).clamp(1400.0, 4200.0);

    let mut eng = CoupledXunEngine::with_radiation(FS_F, 196.0, xp, xr);

    let breath_low = p[9];
    let breath_mid = p[10];
    let breath_high = p[11];
    let phrase_start_mul = p[12];
    let phrase_end_mul = p[13];

    let atk_s = p[14].clamp(0.025, 0.18);
    let rel_mid_s = p[15].clamp(0.18, 1.10);
    let rel_end_s = p[16].clamp(0.50, 1.80);
    let legato_dip_depth = p[17].clamp(0.0, 0.18);
    let legato_dip_s = (p[18] * 0.001).clamp(0.012, 0.090);
    let pre_legato_s = (p[19] * 0.001).clamp(0.008, 0.060);
    let gap_scale = p[20].clamp(0.55, 1.45);
    let tail_dim_depth = p[21].clamp(0.0, 0.35);

    let swell_amp = p[22].clamp(0.02, 0.28);
    let swell_peak = p[23].clamp(0.25, 0.78);
    let first_swell_boost = p[24].clamp(0.8, 2.2);
    let last_swell_boost = p[25].clamp(0.5, 1.8);
    let micro_breath_amp = p[26].clamp(0.0, 0.035);
    let micro_f1 = p[27].clamp(1.2, 3.8);
    let micro_f2 = p[28].clamp(2.2, 5.2);

    let vib_rate_hz = p[29].clamp(3.2, 5.8);
    let vib_delay_u = p[30].clamp(0.08, 0.42);
    let vib_ramp_u = p[31].clamp(0.12, 0.45);
    let vib_pm_depth = p[32].clamp(0.01, 0.12);
    let vib_pitch_cents = p[33].clamp(2.0, 22.0);
    let swell_pitch_cents = p[34].clamp(-6.0, 10.0);

    let scoop_cents = p[35].clamp(-35.0, 0.0);
    let scoop_s = (p[36] * 0.001).clamp(0.020, 0.120);
    let shade_scale = p[37].clamp(0.0, 1.8);
    let phrase_rubato = p[38].clamp(0.88, 1.14);
    let final_hold_scale = p[39].clamp(0.85, 1.25);

    // 《楚歌》风格悠远空灵长乐句：(midi, dur_s, breath_scale, shade_target, phrase_end)
    let notes: &[(f32, f32, f32, f32, bool)] = &[
        (55.0, 2.10, 0.98, 0.0, false),
        (57.0, 1.40, 1.00, 0.0, false),
        (60.0, 2.25, 1.01, 0.05, true),
        (57.0, 1.40, 0.99, 0.0, false),
        (62.0, 1.75, 1.01, 0.0, false),
        (64.0, 2.15, 1.01, 0.05, true),
        (62.0, 1.50, 1.00, 0.0, false),
        (60.0, 1.40, 0.98, 0.0, false),
        (57.0, 1.65, 0.98, 0.0, false),
        (55.0, 3.10, 0.98, 0.0, true),
    ];

    let mut out = Vec::with_capacity(FS * 24);
    let mut meta: Vec<(f32, f32, f32, u8)> = Vec::new();
    let mut first_in_phrase = true;
    let total_notes = notes.len();
    let mut t_global = 0.0_f32;

    for (idx, &(midi, dur_s, b_scale, shade_target, phrase_end)) in notes.iter().enumerate() {
        let is_last = idx + 1 == total_notes;
        let dur_eff = if is_last {
            dur_s * final_hold_scale
        } else if phrase_end {
            dur_s * phrase_rubato
        } else {
            dur_s
        };
        let n = (dur_eff * FS_F) as usize;
        let f0 = midi_hz(midi);
        let rel_dur = (if is_last { rel_end_s } else { rel_mid_s }).min(dur_eff * 0.72);

        let reg_base = if midi <= 57.5 {
            breath_low
        } else if midi <= 60.5 {
            breath_mid
        } else {
            breath_high
        };
        let role_mul = if first_in_phrase {
            phrase_start_mul
        } else if phrase_end {
            phrase_end_mul
        } else {
            1.0
        };
        let breath = (reg_base * b_scale * role_mul).clamp(0.48, 1.08);

        let t0 = t_global;
        let role_tag = if first_in_phrase {
            0u8
        } else if phrase_end {
            2u8
        } else {
            1u8
        };

        for i in 0..n {
            let t = i as f32 / FS_F;
            let u = i as f32 / n as f32;
            let t_rem = (dur_eff - t).max(0.0);

            let env_atk = if first_in_phrase {
                let au = (t / atk_s).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au)
            } else if t < legato_dip_s {
                let tu = (t / legato_dip_s).clamp(0.0, 1.0);
                1.0 - legato_dip_depth * libm::sinf(core::f32::consts::PI * tu)
            } else {
                1.0
            };

            let pre_leg = if !phrase_end && t_rem < pre_legato_s {
                let pu = (1.0 - t_rem / pre_legato_s).clamp(0.0, 1.0);
                1.0 - 0.5 * legato_dip_depth * (0.5 - 0.5 * libm::cosf(core::f32::consts::PI * pu))
            } else {
                1.0
            };

            let env_rel = if phrase_end && t_rem < rel_dur {
                let ru = (t_rem / rel_dur).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };

            let tail_dim = if phrase_end && u > 0.60 {
                let du = ((u - 0.60) / 0.40).clamp(0.0, 1.0);
                1.0 - tail_dim_depth * du * du
            } else {
                1.0
            };

            let ph = if u < swell_peak {
                0.5 * u / swell_peak
            } else {
                0.5 + 0.5 * (u - swell_peak) / (1.0 - swell_peak)
            };
            let swell_shape = libm::sinf(core::f32::consts::PI * ph);
            let amp_eff = if idx == 0 {
                (swell_amp * first_swell_boost).min(0.40)
            } else if is_last {
                (swell_amp * last_swell_boost).min(0.36)
            } else {
                swell_amp
            };
            let swell = (1.0 - 0.52 * amp_eff) + amp_eff * swell_shape;

            let micro_b = 1.0
                + micro_breath_amp
                    * (0.62 * libm::sinf(2.0 * core::f32::consts::PI * micro_f1 * t_global)
                        + 0.38
                            * libm::sinf(
                                2.0 * core::f32::consts::PI * micro_f2 * t_global + 0.8,
                            ));

            let vib_r = ((u - vib_delay_u).max(0.0) / vib_ramp_u).min(1.0);
            let vib_env = vib_r * vib_r * (3.0 - 2.0 * vib_r);
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * vib_rate_hz * t) * vib_env;
            let vib_pm = 1.0 + vib_pm_depth * vib_s;

            let scoop_c = if first_in_phrase && t < scoop_s {
                let su = (t / scoop_s).clamp(0.0, 1.0);
                scoop_cents * (1.0 - su) * (1.0 - su)
            } else {
                0.0
            };
            let total_cents = vib_pitch_cents * vib_s + scoop_c + swell_pitch_cents * swell_shape;
            let pitch_mul = libm::powf(2.0, total_cents / 1200.0);

            let shade = if shade_target > 0.0 && u > 0.65 {
                let su = ((u - 0.65) / 0.35).min(1.0);
                (shade_target * shade_scale * su * su * (3.0 - 2.0 * su)).clamp(0.0, 0.25)
            } else {
                0.0
            };

            let ctrl = XunControl {
                breath_pressure: (breath
                    * env_atk
                    * pre_leg
                    * env_rel
                    * tail_dim
                    * swell
                    * vib_pm
                    * micro_b)
                    .clamp(0.0, 1.15),
                target_hz: (f0 * pitch_mul).clamp(130.0, 1200.0),
                custom_holes: None,
                shade,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }
        meta.push((t0, t_global, f0, role_tag));

        if phrase_end {
            let gap_n = ((FS_F * 0.62 * gap_scale) as usize).max(1200);
            for _ in 0..gap_n {
                let (l, r) = eng.tick(&XunControl {
                    breath_pressure: 0.0,
                    target_hz: f0,
                    ..Default::default()
                });
                out.push(0.5 * (l + r));
                t_global += 1.0 / FS_F;
            }
            first_in_phrase = true;
        } else {
            first_in_phrase = false;
        }
    }
    (out, meta)
}

fn render_dongxiao(p: &[f32]) -> (Vec<f32>, Vec<NoteMeta>) {
    assert!(p.len() >= 40, "expected 40 params for dongxiao");
    let mut dp = DongxiaoParams::default();
    dp.g_jet_0 = (dp.g_jet_0 * p[6]).clamp(0.45, 1.35);
    dp.b_jet_ratio = (dp.b_jet_ratio * p[7]).clamp(0.32, 0.62);
    dp.f_emb_inertance = (dp.f_emb_inertance * p[8]).clamp(1200.0, 3200.0);
    dp.kappa_velvet = (dp.kappa_velvet * p[9]).clamp(0.015, 0.14);
    dp.f_velvet_lp = (dp.f_velvet_lp * p[10]).clamp(800.0, 2600.0);
    dp.kappa_lip = (dp.kappa_lip * p[11]).clamp(-0.08, 0.28);

    let mut eng = CoupledDongxiaoEngine::new(FS_F, dp);
    eng.set_articulation(p[0], p[1], p[2], p[3], p[4], p[5]);

    let breath_low = p[12];
    let breath_mid = p[13];
    let breath_high = p[14];
    let strong_mul = p[15];
    let weak_mul = p[16];

    let atk_phrase_s = p[17].clamp(0.025, 0.16);
    let legato_dip_depth = p[18].clamp(0.0, 0.22);
    let legato_dip_s = (p[19] * 0.001).clamp(0.015, 0.095);
    let rel_mid_s = p[20].clamp(0.10, 0.45);
    let rel_end_s = p[21].clamp(0.25, 0.85);
    let emb_base = p[22].clamp(0.22, 0.52);
    let emb_reg_slope = p[23].clamp(-0.12, 0.25);

    let emb_p_slope = p[24].clamp(-0.10, 0.22);
    let swell_amp = p[25].clamp(0.04, 0.34);
    let swell_peak = p[26].clamp(0.25, 0.78);
    let first_swell_boost = p[27].clamp(0.8, 2.0);
    let micro_breath_amp = p[28].clamp(0.0, 0.030);
    let gap_scale = p[29].clamp(0.55, 1.45);

    let vib_rate_hz = p[30].clamp(3.4, 5.8);
    let vib_delay_u = p[31].clamp(0.08, 0.42);
    let vib_ramp_u = p[32].clamp(0.14, 0.48);
    let vib_pm_depth = p[33].clamp(0.03, 0.22);
    let vib_pitch_cents = p[34].clamp(2.0, 20.0);
    let vib_ref_scale = p[35].clamp(0.75, 1.25);

    let scoop_cents = p[36].clamp(-32.0, 0.0);
    let scoop_s = (p[37] * 0.001).clamp(0.020, 0.110);
    let tail_fall_cents = p[38].clamp(-16.0, 2.0);
    let lyrical_rubato = p[39].clamp(0.88, 1.16);

    // 《平沙落雁》风格洞箫：(midi, dur_s, breath_bias, role: 0=PhraseStart, 1=Strong, 2=Weak, 3=PhraseEnd)
    let notes: &[(f32, f32, f32, u8)] = &[
        (62.0, 1.55, 0.96, 0),
        (64.0, 1.00, 0.98, 2),
        (67.0, 1.25, 1.00, 1),
        (69.0, 1.60, 1.05, 3),
        (67.0, 0.95, 0.98, 0),
        (64.0, 0.90, 0.94, 2),
        (62.0, 1.25, 0.92, 3),
        (69.0, 1.15, 1.02, 0),
        (71.0, 1.20, 1.05, 1),
        (69.0, 1.05, 0.98, 2),
        (62.0, 2.10, 0.94, 3),
    ];

    let mut out = Vec::with_capacity(FS * 18);
    let mut meta: Vec<(f32, f32, f32, u8)> = Vec::new();
    let mut first_in_phrase = true;
    let total_notes = notes.len();
    let mut t_global = 0.0_f32;

    for (idx, &(midi, dur_s, b_bias, role)) in notes.iter().enumerate() {
        let is_last = idx + 1 == total_notes;
        let phrase_end = role == 3;
        let dur_eff = if phrase_end || role == 0 {
            dur_s * lyrical_rubato
        } else {
            dur_s
        };
        let n = (dur_eff * FS_F) as usize;
        let f0 = midi_hz(midi);
        let reg_base = if midi <= 64.5 {
            breath_low
        } else if midi <= 67.5 {
            breath_mid
        } else {
            breath_high
        };
        let role_mul = match role {
            0 | 1 => strong_mul,
            2 => weak_mul,
            _ => 0.96,
        };
        let breath = (reg_base * b_bias * role_mul).clamp(0.45, 1.12);
        let rel_dur = (if is_last { rel_end_s } else { rel_mid_s }).min(dur_eff * 0.65);
        let reg_u = ((midi - 62.0) / 10.0).clamp(0.0, 1.0);
        let emb_reg = emb_base + emb_reg_slope * reg_u;

        let t0 = t_global;
        for i in 0..n {
            let t = i as f32 / FS_F;
            let u = i as f32 / n as f32;
            let t_rem = (dur_eff - t).max(0.0);

            let atk = if first_in_phrase {
                let au = (t / atk_phrase_s).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au)
            } else if t < legato_dip_s {
                let tu = (t / legato_dip_s).clamp(0.0, 1.0);
                1.0 - legato_dip_depth * libm::sinf(core::f32::consts::PI * tu)
            } else {
                1.0
            };

            let rel = if phrase_end && t_rem < rel_dur {
                let ru = (t_rem / rel_dur).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };

            let ph = if u < swell_peak {
                0.5 * u / swell_peak
            } else {
                0.5 + 0.5 * (u - swell_peak) / (1.0 - swell_peak)
            };
            let swell_shape = libm::sinf(core::f32::consts::PI * ph);
            let amp_eff = if idx == 0 {
                (swell_amp * first_swell_boost).min(0.45)
            } else {
                swell_amp
            };
            let swell = (1.0 - 0.54 * amp_eff) + amp_eff * swell_shape;

            let micro_b = 1.0
                + micro_breath_amp
                    * (0.60 * libm::sinf(2.0 * core::f32::consts::PI * 2.1 * t_global)
                        + 0.40 * libm::sinf(2.0 * core::f32::consts::PI * 3.5 * t_global + 1.1));

            let vib_r = ((u - vib_delay_u).max(0.0) / vib_ramp_u).min(1.0);
            let vib_env = vib_r * vib_r * (3.0 - 2.0 * vib_r);
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * vib_rate_hz * t) * vib_env;

            let scoop_c = if first_in_phrase && t < scoop_s {
                let su = (t / scoop_s).clamp(0.0, 1.0);
                scoop_cents * (1.0 - su) * (1.0 - su)
            } else {
                0.0
            };
            let tail_c = if phrase_end && t_rem < rel_dur {
                let ru = (1.0 - t_rem / rel_dur).clamp(0.0, 1.0);
                tail_fall_cents * ru * ru
            } else {
                0.0
            };
            let pitch_mul = libm::powf(2.0, (vib_pitch_cents * vib_s + scoop_c + tail_c) / 1200.0);

            let p_now = (breath * atk * rel * swell * (1.0 + vib_pm_depth * vib_s) * micro_b)
                .clamp(0.0, 1.18);
            let ctrl = JetWindControl {
                breath_pressure: p_now,
                target_hz: (f0 * pitch_mul).clamp(200.0, 1800.0),
                embouchure_tightness: (emb_reg + emb_p_slope * (p_now - 0.76)).clamp(0.18, 0.78),
                tongue_valve: 0.0,
                flutter_depth: 0.0,
                finger_slap_impulse: 0.0,
                vib_ref_pressure: (breath * vib_ref_scale).clamp(0.35, 1.15),
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }
        meta.push((t0, t_global, f0, role));

        if phrase_end {
            let gap_n = ((FS_F * 0.28 * gap_scale) as usize).max(800);
            for _ in 0..gap_n {
                let (l, r) = eng.tick(&JetWindControl {
                    breath_pressure: 0.0,
                    target_hz: f0,
                    embouchure_tightness: emb_reg,
                    ..Default::default()
                });
                out.push(0.5 * (l + r));
                t_global += 1.0 / FS_F;
            }
            first_in_phrase = true;
        } else {
            first_in_phrase = false;
        }
    }
    (out, meta)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut inst = String::new();
    let mut params_path = String::new();
    let mut out_path = String::new();
    let mut meta_path = String::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--inst" => {
                i += 1;
                inst = args[i].clone();
            }
            "--params" => {
                i += 1;
                params_path = args[i].clone();
            }
            "--out" => {
                i += 1;
                out_path = args[i].clone();
            }
            "--meta" => {
                i += 1;
                meta_path = args[i].clone();
            }
            _ => {}
        }
        i += 1;
    }
    let p = parse_params(&params_path);
    let (out, meta) = match inst.as_str() {
        "xun" => render_xun(&p),
        "dongxiao" => render_dongxiao(&p),
        _ => panic!("unknown --inst {inst}"),
    };
    write_wav_mono_f32_scaled(Path::new(&out_path), &out, FS as u32);
    if !meta_path.is_empty() {
        let mut s = String::from("[");
        for (idx, (t0, t1, f0, role)) in meta.iter().enumerate() {
            if idx > 0 {
                s.push(',');
            }
            s.push_str(&format!(
                "{{\"t0\":{:.5},\"t1\":{:.5},\"f0\":{:.3},\"role\":{}}}",
                t0, t1, f0, role
            ));
        }
        s.push(']');
        fs::write(&meta_path, s).expect("write meta");
    }
}
