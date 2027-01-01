//! 竹笛《姑苏行》整曲 26 维表现力与谷底对齐吐音启发式学习（Expressive HL / CMA-ES）评估器。
//!
//! 移植自唢呐《百鸟朝凤》HL 方法论：
//! - 谷底对齐吐音换指（`pre_tongue_ms` 在前一音末尾预闭合舌阻，换指与音高跳变落在低气压谷底，消除多普勒爆音与粘连）
//! - 强弱-亮度联动（风门紧度 `tight_dyn_slope` 随气息强弱微调，实现 pp 温润 -> ff 笛膜清脆绽放）
//! - 延迟渐入气震音（先稳音头，再由腹气+微音高联动渐入）
//! - 打音（指孔拍打脉冲）、花舌与上滑音戏韵
//!
//! 协议（小端序循环流，EOF 退出）：
//! 请求：params[26]: [f32; 26]
//! 响应：n_notes: u32, note_meta[n_notes] (36B each), n_samples: u32, samples[n_samples]

use std::io::{self, Read, Write};
use yeban_dsp::coupled_winds::{CoupledDiziEngine, DiziParams, JetWindControl};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;
const N_PARAMS: usize = 26;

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
            role: Role::LongLyrical, midi: 74.0, dur_s: 1.38, dyn_bias: 0.96,
            tongue_dip: 0.0, slap_u: -1.0, flutter: 0.0, vib_weight: 1.0,
            swell_weight: 1.0, scoop_cents: -22.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // D5 标志性 pp->ff 橄榄长音
        DiziNote {
            role: Role::StrongBeat, midi: 76.0, dur_s: 0.50, dyn_bias: 1.00,
            tongue_dip: 0.72, slap_u: 0.10, flutter: 0.0, vib_weight: 0.4,
            swell_weight: 0.2, scoop_cents: -12.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // E5 打音颗粒
        DiziNote {
            role: Role::WeakBeat, midi: 79.0, dur_s: 0.56, dyn_bias: 0.86,
            tongue_dip: 0.65, slap_u: 0.08, flutter: 0.0, vib_weight: 0.5,
            swell_weight: 0.2, scoop_cents: -14.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // G5 轻盈上行
        DiziNote {
            role: Role::FlutterClimax, midi: 81.0, dur_s: 0.92, dyn_bias: 1.05,
            tongue_dip: 0.78, slap_u: -1.0, flutter: 0.65, vib_weight: 0.0,
            swell_weight: 0.6, scoop_cents: -18.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // A5 高潮花舌
        DiziNote {
            role: Role::StrongBeat, midi: 79.0, dur_s: 0.46, dyn_bias: 0.98,
            tongue_dip: 0.75, slap_u: 0.10, flutter: 0.0, vib_weight: 0.3,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // G5
        DiziNote {
            role: Role::WeakBeat, midi: 76.0, dur_s: 0.42, dyn_bias: 0.82,
            tongue_dip: 0.60, slap_u: -1.0, flutter: 0.0, vib_weight: 0.2,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // E5
        DiziNote {
            role: Role::LongLyrical, midi: 74.0, dur_s: 0.82, dyn_bias: 0.94,
            tongue_dip: 0.68, slap_u: 0.08, flutter: 0.0, vib_weight: 0.9,
            swell_weight: 0.7, scoop_cents: 0.0, gap_after_s: 0.14, rel_s: 0.11,
        }, // D5 乐句呼吸收束

        // === 第二乐句：轻快吐音颗粒（姑苏园林步履） ===
        DiziNote {
            role: Role::FastTongue, midi: 74.0, dur_s: 0.24, dyn_bias: 0.96,
            tongue_dip: 0.0, slap_u: -1.0, flutter: 0.0, vib_weight: 0.0,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // D5 起吐
        DiziNote {
            role: Role::FastTongue, midi: 76.0, dur_s: 0.22, dyn_bias: 0.88,
            tongue_dip: 0.85, slap_u: -1.0, flutter: 0.0, vib_weight: 0.0,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // E5
        DiziNote {
            role: Role::FastTongue, midi: 79.0, dur_s: 0.22, dyn_bias: 0.98,
            tongue_dip: 0.88, slap_u: -1.0, flutter: 0.0, vib_weight: 0.0,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // G5
        DiziNote {
            role: Role::FastTongue, midi: 81.0, dur_s: 0.24, dyn_bias: 1.02,
            tongue_dip: 0.88, slap_u: -1.0, flutter: 0.0, vib_weight: 0.0,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // A5
        DiziNote {
            role: Role::FastTongue, midi: 79.0, dur_s: 0.22, dyn_bias: 0.88,
            tongue_dip: 0.85, slap_u: -1.0, flutter: 0.0, vib_weight: 0.0,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // G5
        DiziNote {
            role: Role::FastTongue, midi: 76.0, dur_s: 0.22, dyn_bias: 0.84,
            tongue_dip: 0.82, slap_u: -1.0, flutter: 0.0, vib_weight: 0.0,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // E5
        DiziNote {
            role: Role::StrongBeat, midi: 74.0, dur_s: 0.56, dyn_bias: 0.98,
            tongue_dip: 0.78, slap_u: 0.08, flutter: 0.0, vib_weight: 0.5,
            swell_weight: 0.3, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // D5 落拍

        // === 第三乐句：中低音温润回转 + D5 悠扬落韵 ===
        DiziNote {
            role: Role::WeakBeat, midi: 71.0, dur_s: 0.50, dyn_bias: 0.82,
            tongue_dip: 0.65, slap_u: -1.0, flutter: 0.0, vib_weight: 0.4,
            swell_weight: 0.2, scoop_cents: 12.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // B4
        DiziNote {
            role: Role::WeakBeat, midi: 69.0, dur_s: 0.58, dyn_bias: 0.80,
            tongue_dip: 0.62, slap_u: 0.09, flutter: 0.0, vib_weight: 0.6,
            swell_weight: 0.3, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // A4
        DiziNote {
            role: Role::Ornament, midi: 76.0, dur_s: 0.055, dyn_bias: 0.92,
            tongue_dip: 0.0, slap_u: -1.0, flutter: 0.0, vib_weight: 0.0,
            swell_weight: 0.0, scoop_cents: 0.0, gap_after_s: 0.0, rel_s: 0.0,
        }, // E5 短倚音活指打音
        DiziNote {
            role: Role::LongLyrical, midi: 74.0, dur_s: 1.48, dyn_bias: 0.96,
            tongue_dip: 0.0, slap_u: -1.0, flutter: 0.0, vib_weight: 1.0,
            swell_weight: 0.95, scoop_cents: -16.0, gap_after_s: 0.25, rel_s: 0.22,
        }, // D5 悠扬橄榄收尾
    ]
}

fn render_piece(p: &[f32; N_PARAMS]) -> (Vec<[u32; 9]>, Vec<f32>) {
    let pm_atk_alpha = p[0];
    let pm_rel_alpha = p[1];
    let tongue_tau_s = p[2];
    let f0_tongue_tau_s = p[3];
    let f0_legato_tau_s = p[4];
    let tongue_damp_coeff = p[5];

    let breath_base_low = p[6];
    let breath_base_mid = p[7];
    let breath_base_high = p[8];
    let dyn_strong_boost = p[9];
    let dyn_weak_atten = p[10];
    let swell_amp = p[11];
    let swell_peak_u = p[12];

    let pre_tongue_ms = p[13];
    let tongue_peak = p[14];
    let tongue_rel_ms = p[15];
    let tongue_rebound_amp = p[16];
    let slap_gain = p[17];

    let tight_base = p[18];
    let tight_dyn_slope = p[19];
    let vib_rate_hz = p[20];
    let vib_onset_u = p[21];
    let vib_pm_depth = p[22];
    let vib_pitch_cents = p[23];
    let flutter_scale = p[24];
    let scoop_scale = p[25];

    let mut eng = CoupledDiziEngine::new(FS_F, DiziParams::default());
    eng.set_articulation(
        pm_atk_alpha,
        pm_rel_alpha,
        tongue_tau_s,
        f0_tongue_tau_s,
        f0_legato_tau_s,
        tongue_damp_coeff,
    );

    let score = build_score();
    let mut out = Vec::with_capacity(FS * 12);
    let mut metas: Vec<[u32; 9]> = Vec::with_capacity(score.len());
    let mut after_gap = true;

    for (idx, note) in score.iter().enumerate() {
        let i0 = out.len() as u32;
        let f0 = midi_hz(note.midi);
        let n = ((note.dur_s * FS_F) as usize).max(1);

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
            Role::FastTongue => 0.98,
            Role::Ornament => 0.92,
        };
        let p_nom = (reg_base * note.dyn_bias * role_dyn).clamp(0.36, 1.18);

        // 检查下一音是否需要谷底对齐预吐音
        let next_pre_tongue = if note.gap_after_s <= 0.001 && idx + 1 < score.len() {
            score[idx + 1].tongue_dip
        } else {
            0.0
        };
        let pre_tongue_s = (pre_tongue_ms * 0.001).clamp(0.004, 0.020);
        let tongue_rel_s = (tongue_rel_ms * 0.001).clamp(0.002, 0.012);

        // 基准风门收紧度随音区平滑上升
        let reg_tight = tight_base + 0.24 * ((note.midi - 69.0) / 14.0).clamp(0.0, 1.0);

        for i in 0..n {
            let t = i as f32 / FS_F;
            let u = i as f32 / n as f32;
            let t_rem = (note.dur_s - t).max(0.0);

            // 1. 谷底对齐舌吐阀门（前一音尾段预闭合 -> 本音 t=0 谷底内换指 -> 快速干脆释放）
            let mut tongue = 0.0_f32;
            if note.tongue_dip > 0.01 && !after_gap && t < tongue_rel_s {
                let ru = (t / tongue_rel_s).clamp(0.0, 1.0);
                // 半余弦顺滑释放
                let env = 0.5 * (1.0 + libm::cosf(core::f32::consts::PI * ru));
                tongue = tongue.max((note.tongue_dip * tongue_peak * env).clamp(0.0, 0.95));
            }
            if next_pre_tongue > 0.01 && t_rem < pre_tongue_s {
                let pu = (1.0 - t_rem / pre_tongue_s).clamp(0.0, 1.0);
                let env = 0.5 * (1.0 - libm::cosf(core::f32::consts::PI * pu));
                tongue = tongue.max((next_pre_tongue * tongue_peak * env).clamp(0.0, 0.95));
            }

            // 2. 起音、吐音回弹、橄榄渐强、乐句收尾
            let atk = if after_gap {
                let au = (t / 0.032).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au)
            } else {
                1.0
            };
            let rebound = if note.tongue_dip > 0.01 && !after_gap && t >= tongue_rel_s && t < tongue_rel_s + 0.028 {
                let bu = ((t - tongue_rel_s) / 0.028).clamp(0.0, 1.0);
                1.0 + tongue_rebound_amp * libm::sinf(core::f32::consts::PI * bu)
            } else {
                1.0
            };
            let swell = if note.swell_weight > 0.01 {
                let pk = swell_peak_u.clamp(0.45, 0.78);
                let ph = if u < pk {
                    0.5 * u / pk
                } else {
                    0.5 + 0.5 * (u - pk) / (1.0 - pk)
                };
                // 首音 pp->ff 更大动态弧线
                let amp_eff = if idx == 0 {
                    (swell_amp * 1.65).min(0.56)
                } else {
                    swell_amp * note.swell_weight
                };
                (1.0 - 0.55 * amp_eff) + amp_eff * libm::sinf(core::f32::consts::PI * ph)
            } else {
                1.0
            };
            let rel = if note.rel_s > 0.005 && t_rem < note.rel_s {
                let ru = (t_rem / note.rel_s).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };

            // 3. 延迟渐入气震音（腹气 + 微音高同步）
            let vib_ramp = ((u - vib_onset_u).max(0.0) / 0.26).min(1.0);
            let vib_env = vib_ramp * vib_ramp * (3.0 - 2.0 * vib_ramp) * note.vib_weight;
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * vib_rate_hz * t) * vib_env;
            let vib_pm = 1.0 + vib_pm_depth * vib_s;
            let vib_pitch = libm::powf(2.0, (vib_pitch_cents * vib_s) / 1200.0);

            // 4. 上滑音（音头 45 ms）
            let scoop = if note.scoop_cents.abs() > 0.5 && t < 0.048 {
                let su = (t / 0.048).clamp(0.0, 1.0);
                libm::powf(2.0, (note.scoop_cents * scoop_scale * (1.0 - su) * (1.0 - su)) / 1200.0)
            } else {
                1.0
            };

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

            let p_now = (p_nom * atk * rebound * swell * rel * vib_pm).clamp(0.0, 1.24);
            let tight_now = (reg_tight + tight_dyn_slope * (p_now - 0.78)).clamp(0.28, 0.88);
            let flut_now = if note.flutter > 0.01 && u > 0.16 && u < 0.86 {
                (note.flutter * flutter_scale).clamp(0.0, 0.95)
            } else {
                0.0
            };

            let ctrl = JetWindControl {
                breath_pressure: p_now,
                target_hz: (f0 * scoop * vib_pitch).clamp(220.0, 2200.0),
                embouchure_tightness: tight_now,
                tongue_valve: tongue,
                flutter_depth: flut_now,
                finger_slap_impulse: slap,
                vib_ref_pressure: 0.0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
        }

        let i1 = out.len() as u32;
        let gap_n = (note.gap_after_s * FS_F) as usize;
        for _ in 0..gap_n {
            let (l, r) = eng.tick(&JetWindControl {
                breath_pressure: 0.0,
                target_hz: f0,
                embouchure_tightness: reg_tight,
                ..Default::default()
            });
            out.push(0.5 * (l + r));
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
