//! 竹笛《姑苏行》整曲 40 维表现力与谷底对齐吐音启发式学习（Expressive HL / CMA-ES）评估器。
//!
//! 升级至 40 维（与唢呐《百鸟朝凤》R4 对齐）：
//! - 0..5   引擎吐音与口风物理平滑参数（pm_atk/rel, tongue_tau, f0_tongue/legato, tongue_damp）
//! - 6..12  音区气息架构与强弱/橄榄弧线（breath_base_low/mid/high, strong/weak, swell_amp/peak）
//! - 13..17 谷底对齐吐音与打音（pre_tongue_ms, tongue_peak, tongue_rel_ms, rebound_amp, slap_gain）
//! - 18..25 风门紧度、延迟气震音、花舌与上滑音（tight_base/slope, vib_*, flutter_scale, scoop_scale）
//! - 26..33 乐句起音、短音/快吐层次、音区风门斜率与笛膜耦合（atk_s_phrase, first_swell_boost, fast_tongue_dyn, orn_dyn, reg_tight_slope, scoop_dur_ms, rebound_dur_ms, dimo_chi_scale）
//! - 34..39 弹性速度、有机微气息与江南韵味音高弧线（lyrical_rubato, fast_run_push, breath_gap_scale, micro_breath_amp, swell_pitch_cents, tail_fall_cents）
//!
//! 协议（小端序循环流，EOF 退出）：
//! 请求：params[40]: [f32; 40]
//! 响应：n_notes: u32, note_meta[n_notes] (36B each), n_samples: u32, samples[n_samples]

use std::io::{self, Read, Write};
use yeban_dsp::coupled_winds::{CoupledDiziEngine, DiziParams, JetWindControl};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;
const N_PARAMS: usize = 40;

fn midi_hz(midi: f32) -> f32 {
    440.0 * libm::powf(2.0, (midi - 69.0) / 12.0)
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    LongLyrical = 0,
    StrongBeat = 1,
    WeakBeat = 2,
    FastTongue = 3,
    Ornament = 4,
    FlutterClimax = 5,
}

#[derive(Clone, Copy)]
struct DiziNote {
    role: Role,
    midi: f32,
    dur_s: f32,
    dyn_bias: f32,
    tongue_dip: f32,
    slap_u: f32,
    flutter: f32,
    vib_weight: f32,
    swell_weight: f32,
    scoop_cents: f32,
    gap_after_s: f32,
    rel_s: f32,
}

fn build_score() -> Vec<DiziNote> {
    vec![
        // === 第一乐句：江南晨雾，pp->ff 笛膜绽放 + 活指打音 + 花舌高潮 ===
        DiziNote {
            role: Role::LongLyrical,
            midi: 74.0,
            dur_s: 1.38,
            dyn_bias: 0.96,
            tongue_dip: 0.0,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 1.0,
            swell_weight: 1.0,
            scoop_cents: -22.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::StrongBeat,
            midi: 76.0,
            dur_s: 0.50,
            dyn_bias: 1.00,
            tongue_dip: 0.72,
            slap_u: 0.10,
            flutter: 0.0,
            vib_weight: 0.4,
            swell_weight: 0.2,
            scoop_cents: -12.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::WeakBeat,
            midi: 79.0,
            dur_s: 0.56,
            dyn_bias: 0.86,
            tongue_dip: 0.65,
            slap_u: 0.08,
            flutter: 0.0,
            vib_weight: 0.5,
            swell_weight: 0.2,
            scoop_cents: -14.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::FlutterClimax,
            midi: 81.0,
            dur_s: 0.92,
            dyn_bias: 1.05,
            tongue_dip: 0.78,
            slap_u: -1.0,
            flutter: 0.65,
            vib_weight: 0.0,
            swell_weight: 0.6,
            scoop_cents: -18.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::StrongBeat,
            midi: 79.0,
            dur_s: 0.46,
            dyn_bias: 0.98,
            tongue_dip: 0.75,
            slap_u: 0.10,
            flutter: 0.0,
            vib_weight: 0.3,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::WeakBeat,
            midi: 76.0,
            dur_s: 0.42,
            dyn_bias: 0.82,
            tongue_dip: 0.60,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.2,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::LongLyrical,
            midi: 74.0,
            dur_s: 0.82,
            dyn_bias: 0.94,
            tongue_dip: 0.68,
            slap_u: 0.08,
            flutter: 0.0,
            vib_weight: 0.9,
            swell_weight: 0.7,
            scoop_cents: 0.0,
            gap_after_s: 0.14,
            rel_s: 0.11,
        },
        // === 第二乐句：轻快吐音颗粒（姑苏园林步履） ===
        DiziNote {
            role: Role::FastTongue,
            midi: 74.0,
            dur_s: 0.24,
            dyn_bias: 0.96,
            tongue_dip: 0.0,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.0,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::FastTongue,
            midi: 76.0,
            dur_s: 0.22,
            dyn_bias: 0.88,
            tongue_dip: 0.85,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.0,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::FastTongue,
            midi: 79.0,
            dur_s: 0.22,
            dyn_bias: 0.98,
            tongue_dip: 0.88,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.0,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::FastTongue,
            midi: 81.0,
            dur_s: 0.24,
            dyn_bias: 1.02,
            tongue_dip: 0.88,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.0,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::FastTongue,
            midi: 79.0,
            dur_s: 0.22,
            dyn_bias: 0.88,
            tongue_dip: 0.85,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.0,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::FastTongue,
            midi: 76.0,
            dur_s: 0.22,
            dyn_bias: 0.84,
            tongue_dip: 0.82,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.0,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::StrongBeat,
            midi: 74.0,
            dur_s: 0.56,
            dyn_bias: 0.98,
            tongue_dip: 0.78,
            slap_u: 0.08,
            flutter: 0.0,
            vib_weight: 0.5,
            swell_weight: 0.3,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        // === 第三乐句：中低音温润回转 + D5 悠扬落韵 ===
        DiziNote {
            role: Role::WeakBeat,
            midi: 71.0,
            dur_s: 0.50,
            dyn_bias: 0.82,
            tongue_dip: 0.65,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.4,
            swell_weight: 0.2,
            scoop_cents: 12.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::WeakBeat,
            midi: 69.0,
            dur_s: 0.58,
            dyn_bias: 0.80,
            tongue_dip: 0.62,
            slap_u: 0.09,
            flutter: 0.0,
            vib_weight: 0.6,
            swell_weight: 0.3,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::Ornament,
            midi: 76.0,
            dur_s: 0.055,
            dyn_bias: 0.92,
            tongue_dip: 0.0,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 0.0,
            swell_weight: 0.0,
            scoop_cents: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.0,
        },
        DiziNote {
            role: Role::LongLyrical,
            midi: 74.0,
            dur_s: 1.48,
            dyn_bias: 0.96,
            tongue_dip: 0.0,
            slap_u: -1.0,
            flutter: 0.0,
            vib_weight: 1.0,
            swell_weight: 0.95,
            scoop_cents: -16.0,
            gap_after_s: 0.25,
            rel_s: 0.22,
        },
    ]
}

fn render_piece(p: &[f32; N_PARAMS]) -> (Vec<[u32; 9]>, Vec<f32>) {
    // 0..5: 引擎物理平滑与舌阻
    let pm_atk_alpha = p[0];
    let pm_rel_alpha = p[1];
    let tongue_tau_s = p[2];
    let f0_tongue_tau_s = p[3];
    let f0_legato_tau_s = p[4];
    let tongue_damp_coeff = p[5];

    // 6..12: 气息架构与动态弧线
    let breath_base_low = p[6];
    let breath_base_mid = p[7];
    let breath_base_high = p[8];
    let dyn_strong_boost = p[9];
    let dyn_weak_atten = p[10];
    let swell_amp = p[11];
    let swell_peak_u = p[12];

    // 13..17: 谷底对齐吐音与打音
    let pre_tongue_ms = p[13];
    let tongue_peak = p[14];
    let tongue_rel_ms = p[15];
    let tongue_rebound_amp = p[16];
    let slap_gain = p[17];

    // 18..25: 风门、震音、花舌、滑音
    let tight_base = p[18];
    let tight_dyn_slope = p[19];
    let vib_rate_hz = p[20];
    let vib_onset_u = p[21];
    let vib_pm_depth = p[22];
    let vib_pitch_cents = p[23];
    let flutter_scale = p[24];
    let scoop_scale = p[25];

    // 26..33: 40 维扩展 — 乐句起音、颗粒层次、音区风门与笛膜耦合
    let atk_s_phrase = p[26].clamp(0.014, 0.080);
    let first_swell_boost = p[27].clamp(1.05, 2.20);
    let fast_tongue_dyn = p[28].clamp(0.78, 1.15);
    let orn_dyn = p[29].clamp(0.72, 1.10);
    let reg_tight_slope = p[30].clamp(0.10, 0.38);
    let scoop_dur_s = (p[31] * 0.001).clamp(0.018, 0.085);
    let rebound_dur_s = (p[32] * 0.001).clamp(0.014, 0.055);
    let dimo_chi_scale = p[33].clamp(0.70, 1.40);

    // 34..39: 40 维扩展 — 弹性速度、有机微气息与江南音高韵味
    let lyrical_rubato = p[34].clamp(0.90, 1.20);
    let fast_run_push = p[35].clamp(0.84, 1.08);
    let breath_gap_scale = p[36].clamp(0.75, 1.40);
    let micro_breath_amp = p[37].clamp(0.0, 0.018);
    let swell_pitch_cents = p[38].clamp(-2.0, 12.0);
    let tail_fall_cents = p[39].clamp(-22.0, 12.0);

    let mut dp = DiziParams::default();
    dp.chi_dimo = (dp.chi_dimo * dimo_chi_scale).clamp(0.05, 0.45);
    let mut eng = CoupledDiziEngine::new(FS_F, dp);
    eng.set_articulation(
        pm_atk_alpha,
        pm_rel_alpha,
        tongue_tau_s,
        f0_tongue_tau_s,
        f0_legato_tau_s,
        tongue_damp_coeff,
    );

    let score = build_score();
    let mut out = Vec::with_capacity(FS * 13);
    let mut metas: Vec<[u32; 9]> = Vec::with_capacity(score.len());
    let mut after_gap = true;
    let mut t_global = 0.0_f32;

    for (idx, note) in score.iter().enumerate() {
        let i0 = out.len() as u32;
        let f0 = midi_hz(note.midi);
        let dur_scale = match note.role {
            Role::LongLyrical => lyrical_rubato,
            Role::FastTongue => fast_run_push,
            _ => 1.0,
        };
        let dur_eff = (note.dur_s * dur_scale).max(0.035);
        let n = ((dur_eff * FS_F) as usize).max(1);

        let reg_base = if note.midi < 72.5 {
            breath_base_low
        } else if note.midi < 78.5 {
            breath_base_mid
        } else {
            breath_base_high
        };
        let role_dyn = match note.role {
            Role::LongLyrical | Role::StrongBeat | Role::FlutterClimax => dyn_strong_boost,
            Role::WeakBeat => dyn_weak_atten,
            Role::FastTongue => fast_tongue_dyn,
            Role::Ornament => orn_dyn,
        };
        let p_nom = (reg_base * note.dyn_bias * role_dyn).clamp(0.36, 1.18);

        let next_pre_tongue = if note.gap_after_s <= 0.001 && idx + 1 < score.len() {
            score[idx + 1].tongue_dip
        } else {
            0.0
        };
        let pre_tongue_s = (pre_tongue_ms * 0.001).clamp(0.004, 0.022);
        let tongue_rel_s = (tongue_rel_ms * 0.001).clamp(0.002, 0.012);

        let reg_tight = tight_base + reg_tight_slope * ((note.midi - 69.0) / 14.0).clamp(0.0, 1.0);

        for i in 0..n {
            let t = i as f32 / FS_F;
            let u = i as f32 / n as f32;
            let t_rem = (dur_eff - t).max(0.0);

            // 1. 谷底对齐舌吐阀门
            let mut tongue = 0.0_f32;
            if note.tongue_dip > 0.01 && !after_gap && t < tongue_rel_s {
                let ru = (t / tongue_rel_s).clamp(0.0, 1.0);
                let env = 0.5 * (1.0 + libm::cosf(core::f32::consts::PI * ru));
                tongue = tongue.max((note.tongue_dip * tongue_peak * env).clamp(0.0, 0.95));
            }
            if next_pre_tongue > 0.01 && t_rem < pre_tongue_s {
                let pu = (1.0 - t_rem / pre_tongue_s).clamp(0.0, 1.0);
                let env = 0.5 * (1.0 - libm::cosf(core::f32::consts::PI * pu));
                tongue = tongue.max((next_pre_tongue * tongue_peak * env).clamp(0.0, 0.95));
            }

            // 2. 起音、吐音回弹、橄榄渐强、乐句收尾 + 有机微气息
            let atk = if after_gap {
                let au = (t / atk_s_phrase).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au)
            } else {
                1.0
            };
            let rebound = if note.tongue_dip > 0.01
                && !after_gap
                && t >= tongue_rel_s
                && t < tongue_rel_s + rebound_dur_s
            {
                let bu = ((t - tongue_rel_s) / rebound_dur_s).clamp(0.0, 1.0);
                1.0 + tongue_rebound_amp * libm::sinf(core::f32::consts::PI * bu)
            } else {
                1.0
            };
            let mut swell_shape = 0.0_f32;
            let swell = if note.swell_weight > 0.01 {
                let pk = swell_peak_u.clamp(0.42, 0.80);
                let ph = if u < pk {
                    0.5 * u / pk
                } else {
                    0.5 + 0.5 * (u - pk) / (1.0 - pk)
                };
                let amp_eff = if idx == 0 {
                    (swell_amp * first_swell_boost).min(0.66)
                } else {
                    (swell_amp * note.swell_weight).min(0.58)
                };
                swell_shape = libm::sinf(core::f32::consts::PI * ph);
                (1.0 - 0.58 * amp_eff) + amp_eff * swell_shape
            } else {
                1.0
            };
            let rel = if note.rel_s > 0.005 && t_rem < note.rel_s {
                let ru = (t_rem / note.rel_s).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };
            let micro_b = 1.0
                + micro_breath_amp
                    * (0.62 * libm::sinf(2.0 * core::f32::consts::PI * 2.3 * t_global)
                        + 0.38 * libm::sinf(2.0 * core::f32::consts::PI * 3.7 * t_global + 0.9));

            // 3. 延迟渐入气震音（腹气 + 微音高同步）
            let vib_ramp = ((u - vib_onset_u).max(0.0) / 0.26).min(1.0);
            let vib_env = vib_ramp * vib_ramp * (3.0 - 2.0 * vib_ramp) * note.vib_weight;
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * vib_rate_hz * t) * vib_env;
            let vib_pm = 1.0 + vib_pm_depth * vib_s;

            // 4. 上滑音 + 橄榄峰微扬音高 + 乐句气口落韵
            let scoop_c = if note.scoop_cents.abs() > 0.5 && t < scoop_dur_s {
                let su = (t / scoop_dur_s).clamp(0.0, 1.0);
                note.scoop_cents * scoop_scale * (1.0 - su) * (1.0 - su)
            } else {
                0.0
            };
            let swell_c = swell_pitch_cents * swell_shape * note.swell_weight;
            let tail_c = if note.rel_s > 0.005 && t_rem < note.rel_s {
                let ru = (1.0 - t_rem / note.rel_s).clamp(0.0, 1.0);
                tail_fall_cents * ru * ru
            } else {
                0.0
            };
            let pitch_mul = libm::powf(
                2.0,
                (vib_pitch_cents * vib_s + scoop_c + swell_c + tail_c) / 1200.0,
            );

            // 5. 指孔打音（平滑高斯包络）
            let slap = if note.slap_u > 0.0 {
                let du = (u - note.slap_u) / 0.010;
                if du.abs() < 2.5 {
                    slap_gain * libm::expf(-0.5 * du * du)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            let p_now = (p_nom * atk * rebound * swell * rel * vib_pm * micro_b).clamp(0.0, 1.24);
            let tight_now = (reg_tight + tight_dyn_slope * (p_now - 0.78)).clamp(0.28, 0.88);
            let flut_now = if note.flutter > 0.01 && u > 0.16 && u < 0.86 {
                (note.flutter * flutter_scale).clamp(0.0, 0.95)
            } else {
                0.0
            };

            let ctrl = JetWindControl {
                breath_pressure: p_now,
                target_hz: (f0 * pitch_mul).clamp(220.0, 2200.0),
                embouchure_tightness: tight_now,
                tongue_valve: tongue,
                flutter_depth: flut_now,
                finger_slap_impulse: slap,
                vib_ref_pressure: 0.0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }

        let i1 = out.len() as u32;
        let gap_n = (note.gap_after_s * breath_gap_scale * FS_F) as usize;
        for _ in 0..gap_n {
            let (l, r) = eng.tick(&JetWindControl {
                breath_pressure: 0.0,
                target_hz: f0,
                embouchure_tightness: reg_tight,
                ..Default::default()
            });
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }
        let g1 = out.len() as u32;
        after_gap = gap_n > 0;

        metas.push([
            note.role as u32,
            note.midi.to_bits(),
            i0,
            i1,
            g1,
            u32::from(note.tongue_dip > 0.01),
            u32::from(note.flutter > 0.01),
            u32::from(note.slap_u > 0.0),
            u32::from(note.vib_weight >= 0.8),
        ]);
    }

    (metas, out)
}

fn main() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = io::BufWriter::new(stdout.lock());
    let mut buf = [0u8; N_PARAMS * 4];

    loop {
        match reader.read_exact(&mut buf) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
        let mut p = [0.0f32; N_PARAMS];
        for (i, slot) in p.iter_mut().enumerate() {
            let o = i * 4;
            *slot = f32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
        }
        let (metas, samples) = render_piece(&p);
        writer.write_all(&(metas.len() as u32).to_le_bytes())?;
        for m in &metas {
            for &w in m {
                writer.write_all(&w.to_le_bytes())?;
            }
        }
        writer.write_all(&(samples.len() as u32).to_le_bytes())?;
        for &s in &samples {
            writer.write_all(&s.to_le_bytes())?;
        }
        writer.flush()?;
    }
    Ok(())
}
