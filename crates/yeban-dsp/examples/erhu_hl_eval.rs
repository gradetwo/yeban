//! 二胡《二泉映月》整曲 40 维表现力与谷底对齐换弓启发式学习（Expressive HL / CMA-ES）评估器。
//!
//! 升级至 40 维（与唢呐《百鸟朝凤》R4 / 竹笛 40 维对齐）：
//! - 0..3   引擎弓弦物理平滑与柔化参数（bow_vel/force_alpha, bow_change_soften, cross_damp_strength）
//! - 4..9   低/中/高音区弓速与弓压标定（bv/bf_scale_low/mid/high）
//! - 10..14 弓腹呼吸、起收弧线、高潮与换把卸压（swell_amp, att/rel_frac, climax_boost, shift_dip_depth）
//! - 15..17 谷底对齐换弓与气口（pre_turn_ms, pre_turn_vel_floor, gap_scale）
//! - 18..23 压揉/滑音/倚音/空弦（vib_rate/delay/depth_scale, glide_scale, grace_bv_scale, open_bf_scale）
//! - 24..32 40 维扩展 — 换弓对称卸压/再加速、起收底噪门限、弓速/弓压动态调制深度、乐句角色层级
//! - 33..39 40 维扩展 — 散板/高潮弹性速度、倚音时值、有机手腕微弓抖、换把窗口、弓腹倾斜与句尾渐弱
//!
//! 协议（小端序循环流，EOF 退出）：
//! 请求：params[40]: [f32; 40]
//! 响应：n_notes: u32, note_meta[n_notes] (36B each), n_samples: u32, samples[n_samples]

use std::io::{self, Read, Write};
use yeban_dsp::coupled_strings::CoupledErhuEngine;

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;
const N_PARAMS: usize = 40;

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    IntroSigh = 0,
    StrongSing = 1,
    WeakFlow = 2,
    HighClimax = 3,
    GraceNote = 4,
    BowGap = 5,
}

#[derive(Clone, Copy)]
struct ErhuNote {
    role: Role,
    dur_s: f32,
    freq: f32,
    bv: f32,
    bf: f32,
    glide_s: f32,
    vib_semi: f32,
    vib_rate: f32,
    vib_delay: f32,
    slur_in: bool,
    slur_out: bool,
    swell_peak: f32,
}

fn build_score() -> Vec<ErhuNote> {
    vec![
        // === 引子（散板叹息）：5, -> [6,] -> 1 -> (气口) -> [2] -> 6, -> 5, ===
        ErhuNote {
            role: Role::IntroSigh,
            dur_s: 1.48,
            freq: 293.66,
            bv: 0.22,
            bf: 0.21,
            glide_s: 0.02,
            vib_semi: 0.00,
            vib_rate: 4.5,
            vib_delay: 0.25,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.72,
        },
        ErhuNote {
            role: Role::GraceNote,
            dur_s: 0.13,
            freq: 329.63,
            bv: 0.24,
            bf: 0.19,
            glide_s: 0.07,
            vib_semi: 0.00,
            vib_rate: 4.5,
            vib_delay: 0.20,
            slur_in: true,
            slur_out: true,
            swell_peak: 0.50,
        },
        ErhuNote {
            role: Role::IntroSigh,
            dur_s: 1.38,
            freq: 392.00,
            bv: 0.27,
            bf: 0.21,
            glide_s: 0.14,
            vib_semi: 0.25,
            vib_rate: 4.6,
            vib_delay: 0.19,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.38,
        },
        ErhuNote {
            role: Role::BowGap,
            dur_s: 0.05,
            freq: 392.00,
            bv: 0.00,
            bf: 0.02,
            glide_s: 0.02,
            vib_semi: 0.00,
            vib_rate: 4.6,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: false,
            swell_peak: 0.50,
        },
        ErhuNote {
            role: Role::GraceNote,
            dur_s: 0.06,
            freq: 440.00,
            bv: -0.20,
            bf: 0.17,
            glide_s: 0.02,
            vib_semi: 0.00,
            vib_rate: 5.0,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.50,
        },
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 0.82,
            freq: 329.63,
            bv: -0.23,
            bf: 0.19,
            glide_s: 0.09,
            vib_semi: 0.21,
            vib_rate: 4.8,
            vib_delay: 0.16,
            slur_in: true,
            slur_out: true,
            swell_peak: 0.45,
        },
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 1.02,
            freq: 293.66,
            bv: -0.17,
            bf: 0.16,
            glide_s: 0.11,
            vib_semi: 0.00,
            vib_rate: 4.5,
            vib_delay: 0.25,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.30,
        },
        ErhuNote {
            role: Role::BowGap,
            dur_s: 0.16,
            freq: 293.66,
            bv: 0.00,
            bf: 0.00,
            glide_s: 0.03,
            vib_semi: 0.00,
            vib_rate: 4.5,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: false,
            swell_peak: 0.50,
        },
        // === 第一乐句（叙事展开）：5, 6, | 1 | 2 3 | 2 1 ===
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 0.40,
            freq: 293.66,
            bv: 0.21,
            bf: 0.18,
            glide_s: 0.02,
            vib_semi: 0.00,
            vib_rate: 5.2,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.55,
        },
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 0.44,
            freq: 329.63,
            bv: 0.24,
            bf: 0.20,
            glide_s: 0.06,
            vib_semi: 0.16,
            vib_rate: 5.2,
            vib_delay: 0.14,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.60,
        },
        ErhuNote {
            role: Role::StrongSing,
            dur_s: 0.78,
            freq: 392.00,
            bv: -0.25,
            bf: 0.20,
            glide_s: 0.08,
            vib_semi: 0.22,
            vib_rate: 5.3,
            vib_delay: 0.15,
            slur_in: false,
            slur_out: false,
            swell_peak: 0.45,
        },
        ErhuNote {
            role: Role::StrongSing,
            dur_s: 0.56,
            freq: 440.00,
            bv: 0.26,
            bf: 0.20,
            glide_s: 0.05,
            vib_semi: 0.00,
            vib_rate: 5.4,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.65,
        },
        ErhuNote {
            role: Role::StrongSing,
            dur_s: 1.24,
            freq: 493.88,
            bv: 0.29,
            bf: 0.21,
            glide_s: 0.13,
            vib_semi: 0.26,
            vib_rate: 5.1,
            vib_delay: 0.18,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.42,
        },
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 0.42,
            freq: 440.00,
            bv: -0.24,
            bf: 0.19,
            glide_s: 0.06,
            vib_semi: 0.00,
            vib_rate: 5.2,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.45,
        },
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 0.74,
            freq: 392.00,
            bv: -0.22,
            bf: 0.18,
            glide_s: 0.08,
            vib_semi: 0.19,
            vib_rate: 4.9,
            vib_delay: 0.16,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.35,
        },
        ErhuNote {
            role: Role::BowGap,
            dur_s: 0.07,
            freq: 392.00,
            bv: 0.00,
            bf: 0.01,
            glide_s: 0.02,
            vib_semi: 0.00,
            vib_rate: 4.9,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: false,
            swell_peak: 0.50,
        },
        // === 高潮换把段：2 3 -> 5(D5) -> 6(E5) 5 -> 3 2 -> 1 6, 5, ===
        ErhuNote {
            role: Role::StrongSing,
            dur_s: 0.38,
            freq: 440.00,
            bv: 0.25,
            bf: 0.19,
            glide_s: 0.03,
            vib_semi: 0.00,
            vib_rate: 5.5,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.65,
        },
        ErhuNote {
            role: Role::StrongSing,
            dur_s: 0.36,
            freq: 493.88,
            bv: 0.29,
            bf: 0.20,
            glide_s: 0.06,
            vib_semi: 0.15,
            vib_rate: 5.5,
            vib_delay: 0.14,
            slur_in: true,
            slur_out: true,
            swell_peak: 0.75,
        },
        ErhuNote {
            role: Role::HighClimax,
            dur_s: 1.28,
            freq: 587.33,
            bv: 0.29,
            bf: 0.24,
            glide_s: 0.15,
            vib_semi: 0.27,
            vib_rate: 4.8,
            vib_delay: 0.17,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.48,
        },
        ErhuNote {
            role: Role::BowGap,
            dur_s: 0.05,
            freq: 587.33,
            bv: 0.00,
            bf: 0.01,
            glide_s: 0.02,
            vib_semi: 0.00,
            vib_rate: 4.8,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: false,
            swell_peak: 0.50,
        },
        ErhuNote {
            role: Role::HighClimax,
            dur_s: 0.86,
            freq: 659.25,
            bv: -0.28,
            bf: 0.23,
            glide_s: 0.12,
            vib_semi: 0.24,
            vib_rate: 5.0,
            vib_delay: 0.16,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.42,
        },
        ErhuNote {
            role: Role::StrongSing,
            dur_s: 0.56,
            freq: 587.33,
            bv: -0.26,
            bf: 0.22,
            glide_s: 0.09,
            vib_semi: 0.21,
            vib_rate: 5.0,
            vib_delay: 0.14,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.40,
        },
        ErhuNote {
            role: Role::StrongSing,
            dur_s: 0.46,
            freq: 493.88,
            bv: 0.25,
            bf: 0.19,
            glide_s: 0.10,
            vib_semi: 0.18,
            vib_rate: 5.1,
            vib_delay: 0.15,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.45,
        },
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 0.44,
            freq: 440.00,
            bv: 0.22,
            bf: 0.18,
            glide_s: 0.07,
            vib_semi: 0.00,
            vib_rate: 5.0,
            vib_delay: 0.20,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.40,
        },
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 0.86,
            freq: 392.00,
            bv: -0.23,
            bf: 0.19,
            glide_s: 0.10,
            vib_semi: 0.21,
            vib_rate: 4.6,
            vib_delay: 0.18,
            slur_in: false,
            slur_out: true,
            swell_peak: 0.35,
        },
        ErhuNote {
            role: Role::WeakFlow,
            dur_s: 0.68,
            freq: 329.63,
            bv: -0.19,
            bf: 0.17,
            glide_s: 0.11,
            vib_semi: 0.15,
            vib_rate: 4.5,
            vib_delay: 0.18,
            slur_in: true,
            slur_out: false,
            swell_peak: 0.35,
        },
        ErhuNote {
            role: Role::IntroSigh,
            dur_s: 1.25,
            freq: 293.66,
            bv: 0.18,
            bf: 0.18,
            glide_s: 0.12,
            vib_semi: 0.00,
            vib_rate: 4.4,
            vib_delay: 0.25,
            slur_in: false,
            slur_out: false,
            swell_peak: 0.25,
        },
        ErhuNote {
            role: Role::BowGap,
            dur_s: 0.48,
            freq: 293.66,
            bv: 0.00,
            bf: 0.00,
            glide_s: 0.05,
            vib_semi: 0.00,
            vib_rate: 4.4,
            vib_delay: 0.20,
            slur_in: false,
            slur_out: false,
            swell_peak: 0.50,
        },
    ]
}

fn render_piece(p: &[f32; N_PARAMS]) -> (Vec<[u32; 9]>, Vec<f32>) {
    // 0..3: 引擎物理平滑与换弓/跨弦柔化
    let bow_vel_alpha = p[0];
    let bow_force_alpha = p[1];
    let bow_change_soften = p[2];
    let cross_damp_strength = p[3];

    // 4..9: 音区弓速/弓压
    let bv_scale_low = p[4];
    let bv_scale_mid = p[5];
    let bv_scale_high = p[6];
    let bf_scale_low = p[7];
    let bf_scale_mid = p[8];
    let bf_scale_high = p[9];

    // 10..14: 弓腹弧线、起收与高潮/换把
    let swell_amp = p[10];
    let att_frac = p[11];
    let rel_frac = p[12];
    let climax_boost = p[13];
    let shift_dip_depth = p[14];

    // 15..17: 谷底对齐换弓与气口
    let pre_turn_ms = p[15];
    let pre_turn_vel_floor = p[16];
    let gap_scale = p[17];

    // 18..23: 压揉、滑音、倚音、空弦
    let vib_rate_scale = p[18];
    let vib_delay_scale = p[19];
    let vib_depth_scale = p[20];
    let glide_scale = p[21];
    let grace_bv_scale = p[22];
    let open_bf_scale = p[23];

    // 24..32: 40 维扩展 — 对称手腕换弓、起收底噪与乐句动态分层
    let pre_turn_bf_drop = p[24].clamp(0.10, 0.65);
    let post_turn_s = (p[25] * 0.001).clamp(0.004, 0.032);
    let att_floor = p[26].clamp(0.08, 0.42);
    let rel_floor = p[27].clamp(0.08, 0.42);
    let bv_env_depth = p[28].clamp(0.32, 0.72);
    let bf_env_depth = p[29].clamp(0.24, 0.62);
    let intro_sigh_mul = p[30].clamp(0.75, 1.12);
    let strong_sing_mul = p[31].clamp(0.92, 1.22);
    let weak_flow_mul = p[32].clamp(0.72, 1.06);

    // 33..39: 40 维扩展 — 弹性速度、手腕有机微动、换把窗与句尾渐弱
    let intro_rubato = p[33].clamp(0.88, 1.22);
    let climax_rubato = p[34].clamp(0.90, 1.20);
    let grace_dur_scale = p[35].clamp(0.75, 1.35);
    let micro_bow_amp = p[36].clamp(0.0, 0.028);
    let shift_dip_u = p[37].clamp(0.10, 0.34);
    let swell_peak_shift = p[38].clamp(-0.14, 0.14);
    let tail_dim_depth = p[39].clamp(0.0, 0.42);

    let mut erhu = CoupledErhuEngine::new(FS_F);
    erhu.set_articulation(
        bow_vel_alpha,
        bow_force_alpha,
        bow_change_soften,
        cross_damp_strength,
    );

    let score = build_score();
    let mut out = Vec::with_capacity(FS * 20);
    let mut metas: Vec<[u32; 9]> = Vec::with_capacity(score.len());
    let pre_turn_s = (pre_turn_ms * 0.001).clamp(0.008, 0.040);
    let mut t_global = 0.0_f32;

    for (idx, note) in score.iter().enumerate() {
        let i0 = out.len() as u32;
        let dur_eff = match note.role {
            Role::BowGap => (note.dur_s * gap_scale).max(0.025),
            Role::IntroSigh => note.dur_s * intro_rubato,
            Role::HighClimax => note.dur_s * climax_rubato,
            Role::GraceNote => (note.dur_s * grace_dur_scale).max(0.045),
            _ => note.dur_s,
        };
        let seg_len = ((dur_eff * FS_F) as usize).max(1);

        let (bv_reg, bf_reg) = if note.freq < 400.0 {
            (bv_scale_low, bf_scale_low)
        } else if note.freq < 540.0 {
            (bv_scale_mid, bf_scale_mid)
        } else {
            (bv_scale_high, bf_scale_high)
        };
        let role_mul = match note.role {
            Role::HighClimax => climax_boost,
            Role::StrongSing => strong_sing_mul,
            Role::IntroSigh => intro_sigh_mul,
            Role::WeakFlow => weak_flow_mul,
            Role::GraceNote => grace_bv_scale,
            Role::BowGap => 1.0,
        };
        let is_open = (note.freq - 293.66).abs() < 2.5 || (note.freq - 440.0).abs() < 2.5;
        let open_bf = if is_open { open_bf_scale } else { 1.0 };

        let bv_target = note.bv * bv_reg * role_mul;
        let bf_target = note.bf * bf_reg * open_bf * (0.6 + 0.4 * role_mul);

        let next_is_gap = idx + 1 < score.len() && score[idx + 1].role == Role::BowGap;
        let next_needs_turn = if !note.slur_out && note.bv.abs() > 1e-4 && idx + 1 < score.len() {
            let nxt = &score[idx + 1];
            let bow_rev = nxt.bv * note.bv < -1e-6;
            let str_cross = (nxt.freq >= 435.0) != (note.freq >= 435.0);
            nxt.role != Role::BowGap && (bow_rev || str_cross)
        } else {
            false
        };
        let has_bow_turn_in = if !note.slur_in && note.bv.abs() > 1e-4 && idx > 0 {
            let prv = &score[idx - 1];
            prv.bv.abs() > 1e-4
                && (prv.bv * note.bv < -1e-6 || (prv.freq >= 435.0) != (note.freq >= 435.0))
        } else {
            false
        };

        erhu.set_vibrato_style(
            (note.vib_rate * vib_rate_scale).clamp(3.6, 6.8),
            (note.vib_delay * vib_delay_scale).clamp(0.06, 0.42),
        );
        let glide_eff = (note.glide_s * glide_scale).clamp(0.008, 0.24);
        let vib_eff = (note.vib_semi * vib_depth_scale).clamp(0.0, 0.42);

        for k in 0..seg_len {
            if k == 0 || k % 32 == 0 {
                let t = k as f32 / FS_F;
                let u = (k as f32 / seg_len as f32).clamp(0.0, 1.0);
                let t_rem = ((seg_len - k) as f32 / FS_F).max(0.0);
                let (bv_now, bf_now) = if note.bv.abs() < 1e-4 {
                    (0.0, note.bf)
                } else {
                    let att = if note.slur_in {
                        1.0
                    } else {
                        let a = (u / att_frac.max(0.04)).min(1.0);
                        att_floor + (1.0 - att_floor) * (a * a * (3.0 - 2.0 * a))
                    };
                    let rel = if note.slur_out {
                        1.0
                    } else {
                        let r = ((1.0 - u) / rel_frac.max(0.04)).min(1.0);
                        rel_floor + (1.0 - rel_floor) * (r * r * (3.0 - 2.0 * r))
                    };
                    let peak = (note.swell_peak + swell_peak_shift).clamp(0.15, 0.85);
                    let phase = if u < peak {
                        0.5 * u / peak
                    } else {
                        0.5 + 0.5 * (u - peak) / (1.0 - peak)
                    };
                    let belly = (1.0 - 0.55 * swell_amp)
                        + swell_amp * libm::sinf(core::f32::consts::PI * phase);
                    let tail_dim = if next_is_gap && u > 0.70 {
                        let tu = ((u - 0.70) / 0.30).clamp(0.0, 1.0);
                        1.0 - tail_dim_depth * tu * tu
                    } else {
                        1.0
                    };
                    let env = att * rel * belly * tail_dim;

                    let shift_dip = if note.glide_s >= 0.11 && u < shift_dip_u {
                        (1.0 - shift_dip_depth) + shift_dip_depth * (u / shift_dip_u)
                    } else {
                        1.0
                    };

                    // 对称谷底对齐换弓：换弓前 pre_turn_s 收手腕 + 换弓后 post_turn_s 顺滑再加速
                    let mut turn_v = 1.0_f32;
                    let mut turn_f = 1.0_f32;
                    if next_needs_turn && t_rem < pre_turn_s {
                        let tu = (1.0 - t_rem / pre_turn_s).clamp(0.0, 1.0);
                        let ts = 0.5 * (1.0 - libm::cosf(core::f32::consts::PI * tu));
                        turn_v = turn_v.min(1.0 - (1.0 - pre_turn_vel_floor) * ts);
                        turn_f = turn_f.min(1.0 - pre_turn_bf_drop * ts);
                    }
                    if has_bow_turn_in && t < post_turn_s {
                        let pu = (t / post_turn_s).clamp(0.0, 1.0);
                        let ps = 0.5 * (1.0 - libm::cosf(core::f32::consts::PI * pu));
                        turn_v = turn_v.min(pre_turn_vel_floor + (1.0 - pre_turn_vel_floor) * ps);
                        turn_f = turn_f.min((1.0 - pre_turn_bf_drop) + pre_turn_bf_drop * ps);
                    }

                    let micro = 1.0
                        + micro_bow_amp
                            * (0.6 * libm::sinf(2.0 * core::f32::consts::PI * 2.1 * t_global)
                                + 0.4
                                    * libm::sinf(
                                        2.0 * core::f32::consts::PI * 3.4 * t_global + 1.1,
                                    ));

                    let bv_floor = (1.02 - bv_env_depth).clamp(0.28, 0.72);
                    let bf_floor = (1.02 - bf_env_depth).clamp(0.36, 0.78);
                    (
                        bv_target * (bv_floor + bv_env_depth * env) * turn_v * micro,
                        bf_target * (bf_floor + bf_env_depth * env) * shift_dip * turn_f,
                    )
                };

                if k == 0 {
                    erhu.set_bow_state(note.freq, bv_now, bf_now, glide_eff, vib_eff);
                } else {
                    erhu.set_bow_expression(bv_now, bf_now);
                }
            }
            let (l, r) = erhu.process_sample();
            out.push(0.5 * (l + r));
            t_global += 1.0 / FS_F;
        }

        let i1 = out.len() as u32;
        let midi = 69.0 + 12.0 * libm::log2f(note.freq / 440.0);
        metas.push([
            note.role as u32,
            midi.to_bits(),
            i0,
            i1,
            i1,
            u32::from(has_bow_turn_in),
            u32::from(note.glide_s >= 0.11),
            u32::from(note.slur_in),
            u32::from(note.vib_semi >= 0.18),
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
