//! 全链路吹管启发式学习（HL）乐句+演奏技巧+包络+辐射端评估器。
//!
//! 协议（小端序循环流，EOF 退出）：
//! 请求：
//!   mode: u32 (0 = Suona full-phrase Zhong+Gao, 1 = Xun full-phrase Real+LowG3)
//!   params[32]: [f32; 32]
//! 响应：
//!   prescreen_penalty: f32 (0.0 表示通过；>0.0 表示未通过，后续样本长度为 0)
//!   n_samples: u32
//!   samples: [f32; n_samples] (单声道 0.5*(L+R))

use std::io::{self, Read, Write};
use yeban_dsp::coupled_winds::{
    prescreen_suona, prescreen_xun, CoupledSuonaEngine, CoupledXunEngine, SuonaControl,
    SuonaParams, SuonaRadiationParams, XunControl, XunParams, XunRadiationParams,
};

const FS: f32 = 48_000.0;
const FS_USIZE: usize = 48_000;

fn read_u32<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_params32<R: Read>(r: &mut R) -> io::Result<[f32; 32]> {
    let mut bytes = [0u8; 128];
    r.read_exact(&mut bytes)?;
    let mut out = [0.0f32; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let o = i * 4;
        *slot = f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn render_suona_phrase(
    eng: &mut CoupledSuonaEngine,
    notes: &[(f32, f32, u8, bool)],
    breath_base: f32,
    atk_s: f32,
    rel_s: f32,
    tongue_dip_depth: f32,
    tongue_dip_s: f32,
    scoop_cents: f32,
    scoop_s: f32,
    vib_rate_hz: f32,
    vib_pm_depth: f32,
    vib_cents: f32,
    out: &mut Vec<f32>,
) {
    let mut first_in_phrase = true;
    for &(f0, dur_s, holes, phrase_end) in notes {
        let n = (dur_s * FS) as usize;
        for i in 0..n {
            let t = i as f32 / FS;
            let u = i as f32 / n.max(1) as f32;

            let env_atk = if first_in_phrase {
                let au = (t / atk_s.max(0.005)).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au)
            } else if t < tongue_dip_s {
                let tu = (t / tongue_dip_s.max(0.005)).clamp(0.0, 1.0);
                let dip = libm::sinf(core::f32::consts::PI * tu);
                1.0 - tongue_dip_depth * dip
            } else {
                1.0
            };

            let env_rel = if phrase_end && (dur_s - t) < rel_s {
                let ru = ((dur_s - t) / rel_s.max(0.02)).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };

            let scoop_ratio = if t < scoop_s {
                let su = (t / scoop_s.max(0.005)).clamp(0.0, 1.0);
                let c = scoop_cents * (1.0 - su) * (1.0 - su);
                libm::powf(2.0, c / 1200.0)
            } else {
                1.0
            };

            let vib_ramp = ((u - 0.22).max(0.0) / 0.25).min(1.0);
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * vib_rate_hz * t) * vib_ramp;
            let vib_pm = 1.0 + vib_pm_depth * vib_s;
            let vib_pitch = libm::powf(2.0, (vib_cents * vib_s) / 1200.0);

            let ctrl = SuonaControl {
                breath_pressure: (breath_base * env_atk * env_rel * vib_pm).clamp(0.0, 1.25),
                fingering_hz: (f0 * scoop_ratio * vib_pitch).clamp(140.0, 2200.0),
                open_holes: holes,
                lip_bend: 0.0,
                vocal_formant_hz: 960.0,
                flutter: 0.0,
                tongue_contact: 0.0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
        }
        first_in_phrase = phrase_end;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_xun_phrase(
    eng: &mut CoupledXunEngine,
    notes: &[(f32, f32, f32, bool)], // (f0_hz, dur_s, breath_scale, is_phrase_end)
    breath_base: f32,
    atk_s: f32,
    rel_s: f32,
    legato_dip_depth: f32,
    legato_dip_s: f32,
    scoop_cents: f32,
    scoop_s: f32,
    vib_rate_hz: f32,
    vib_pm_depth: f32,
    out: &mut Vec<f32>,
) {
    let mut first_in_phrase = true;
    for &(f0, dur_s, b_scale, phrase_end) in notes {
        let n = (dur_s * FS) as usize;
        for i in 0..n {
            let t = i as f32 / FS;
            let u = i as f32 / n.max(1) as f32;

            let env_atk = if first_in_phrase {
                let au = (t / atk_s.max(0.01)).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au)
            } else if t < legato_dip_s {
                let tu = (t / legato_dip_s.max(0.01)).clamp(0.0, 1.0);
                let dip = libm::sinf(core::f32::consts::PI * tu);
                1.0 - legato_dip_depth * dip
            } else {
                1.0
            };

            let env_rel = if phrase_end && (dur_s - t) < rel_s {
                let ru = ((dur_s - t) / rel_s.max(0.03)).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };

            let scoop_ratio = if t < scoop_s {
                let su = (t / scoop_s.max(0.008)).clamp(0.0, 1.0);
                let c = scoop_cents * (1.0 - su) * (1.0 - su);
                libm::powf(2.0, c / 1200.0)
            } else {
                1.0
            };

            let swell = 0.94 + 0.08 * libm::sinf(core::f32::consts::PI * u);
            let vib_ramp = ((u - 0.16).max(0.0) / 0.28).min(1.0);
            let vib_s = libm::sinf(2.0 * core::f32::consts::PI * vib_rate_hz * t) * vib_ramp;
            let vib_pm = 1.0 + vib_pm_depth * vib_s;
            let vib_pitch = libm::powf(2.0, (12.0 * vib_s) / 1200.0);

            let ctrl = XunControl {
                breath_pressure: (breath_base * b_scale * env_atk * env_rel * swell * vib_pm)
                    .clamp(0.0, 1.25),
                target_hz: (f0 * scoop_ratio * vib_pitch).clamp(130.0, 1200.0),
                custom_holes: None,
                shade: 0.0,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
        }
        first_in_phrase = phrase_end;
    }
}

fn main() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = io::BufWriter::new(stdout.lock());

    loop {
        let mode = match read_u32(&mut reader) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
        let p = read_params32(&mut reader)?;

        if mode == 0 {
            let sp = SuonaParams {
                kappa_apex: p[0],
                r_staple: p[1],
                tau_staple_ratio: p[2],
                g_reed_0: p[3],
                f_reed: p[4],
                zeta_reed: p[5],
                eps_beat: p[6],
                f_c_base: p[7],
                f_bell: p[8],
                q_bell: p[9],
                alpha_wall: p[10],
            };
            let rad = SuonaRadiationParams {
                bell_res_gain: p[11],
                bell_hi_ratio: p[12],
                bell_hi_q: 2.6,
                brass_drive: p[13],
                bell_hi_gain: p[14],
                hole_rad_gain: p[15],
                body_lp_gain: p[16],
                horn_hp_hz: p[17],
                horn_hp_q: p[18],
                rad_lp_hz: p[19],
                pm_atk_alpha: p[20],
                pm_rel_alpha: p[21],
                f0_legato_alpha: p[22],
                ..SuonaRadiationParams::default()
            };
            let breath_base = p[23];
            let atk_s = p[24];
            let rel_s = p[25];
            let tongue_dip_depth = p[26];
            let tongue_dip_s = p[27];
            let scoop_cents = p[28];
            let scoop_s = p[29];
            let vib_rate_hz = p[30];
            let vib_pm_depth = p[31];

            let ps = prescreen_suona(&sp, 293.66, FS);
            if !ps.passed {
                writer.write_all(&ps.penalty.max(1.0).to_le_bytes())?;
                writer.write_all(&0u32.to_le_bytes())?;
                writer.flush()?;
                continue;
            }

            let mut eng = CoupledSuonaEngine::with_radiation(FS, sp, rad);
            let mut out = Vec::with_capacity(FS_USIZE * 6 + 4096);

            out.resize(FS_USIZE * 8 / 100, 0.0);
            let zhong_notes: &[(f32, f32, u8, bool)] = &[
                (293.66, 1.14, 0, false),
                (331.40, 0.92, 1, false),
                (220.00, 0.34, 0, false),
                (293.20, 1.77, 0, true),
            ];
            render_suona_phrase(
                &mut eng,
                zhong_notes,
                breath_base,
                atk_s,
                rel_s,
                tongue_dip_depth,
                tongue_dip_s,
                scoop_cents,
                scoop_s,
                vib_rate_hz,
                vib_pm_depth,
                14.0,
                &mut out,
            );
            let target_a = (4.60 * FS) as usize;
            let tail_ctrl = SuonaControl {
                breath_pressure: 0.0,
                fingering_hz: 293.2,
                open_holes: 0,
                lip_bend: 0.0,
                vocal_formant_hz: 960.0,
                flutter: 0.0,
                tongue_contact: 0.0,
            };
            while out.len() < target_a {
                let (l, r) = eng.tick(&tail_ctrl);
                out.push(0.5 * (l + r));
            }
            out.truncate(target_a);

            eng.reset();
            let gao_notes: &[(f32, f32, u8, bool)] = &[
                (669.0, 0.60, 6, false),
                (502.0, 0.60, 4, true),
            ];
            render_suona_phrase(
                &mut eng,
                gao_notes,
                (breath_base * 1.04).min(0.85),
                atk_s,
                rel_s.min(0.22),
                tongue_dip_depth,
                tongue_dip_s,
                scoop_cents,
                scoop_s,
                vib_rate_hz,
                vib_pm_depth,
                18.0,
                &mut out,
            );

            writer.write_all(&0.0f32.to_le_bytes())?;
            writer.write_all(&(out.len() as u32).to_le_bytes())?;
            let mut bytes = Vec::with_capacity(out.len() * 4);
            for s in out {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            writer.write_all(&bytes)?;
            writer.flush()?;
        } else if mode == 1 {
            let xp = XunParams {
                q_helm_0: p[0],
                r_emb_area: p[1],
                b_jet_soft: p[2],
                eta_bias_0: p[3],
                r_vortex_nl: p[4],
                kappa_turb: p[5],
                fc1_ratio: p[6],
                fc2_ratio: p[7],
                alpha_clay_hf: p[8],
            };
            let xrad = XunRadiationParams {
                drive_gain_scale: p[9],
                pm_exp: p[10],
                mode_fb_gain: p[11],
                clay_rad_gain: p[12],
                du_dt_gain: p[13],
                p_cav_gain: p[14],
                reg_bal_exp: p[15],
                air_band_hz: p[16],
                air_band_q: p[17],
                air_halo_gain: p[18],
                rad_lp_hz: p[19],
                pm_atk_alpha: p[20],
                pm_rel_alpha: p[21],
                hole_legato_alpha: p[22],
            };
            let breath_base = p[23];
            let atk_s = p[24];
            let rel_s = p[25];
            let legato_dip_depth = p[26];
            let legato_dip_s = p[27];
            let scoop_cents = p[28];
            let scoop_s = p[29];
            let vib_rate_hz = p[30];
            let vib_pm_depth = p[31];

            let ps = prescreen_xun(&xp, 261.63, FS);
            if !ps.passed {
                writer.write_all(&ps.penalty.max(1.0).to_le_bytes())?;
                writer.write_all(&0u32.to_le_bytes())?;
                writer.flush()?;
                continue;
            }

            let mut out = Vec::with_capacity(FS_USIZE * 9 + 4096);

            // Phrase A: 精确对齐真人 xun_0.wav (5.96s, 基准筒音 ~330 Hz)
            let mut eng_a = CoupledXunEngine::with_radiation(FS, 330.0, xp, xrad);
            out.resize(FS_USIZE * 6 / 100, 0.0); // 0.06s 前导静音
            let real_notes: &[(f32, f32, f32, bool)] = &[
                (505.0, 0.84, 0.86, false), // 0.06..0.90s
                (530.0, 0.45, 1.00, false), // 0.90..1.35s
                (465.0, 0.77, 0.80, false), // 1.35..2.12s
                (440.0, 1.06, 1.02, false), // 2.12..3.18s
                (528.0, 1.70, 1.04, false), // 3.18..4.88s
                (390.0, 0.98, 0.98, true),  // 4.88..5.86s
            ];
            render_xun_phrase(
                &mut eng_a,
                real_notes,
                breath_base,
                atk_s,
                rel_s,
                legato_dip_depth,
                legato_dip_s,
                scoop_cents,
                scoop_s,
                vib_rate_hz,
                vib_pm_depth,
                &mut out,
            );
            let target_a = (5.96 * FS) as usize;
            let tail_ctrl = XunControl {
                breath_pressure: 0.0,
                target_hz: 390.0,
                ..Default::default()
            };
            while out.len() < target_a {
                let (l, r) = eng_a.tick(&tail_ctrl);
                out.push(0.5 * (l + r));
            }
            out.truncate(target_a);

            // Phrase B: 低音 G 调大埙全音区响度与纯净度均衡测试 (2.40s: G3 -> C4 -> D4 -> E4)
            let mut eng_b = CoupledXunEngine::with_radiation(FS, 196.0, xp, xrad);
            let low_notes: &[(f32, f32, f32, bool)] = &[
                (196.00, 0.60, 1.00, false), // G3 筒音
                (261.63, 0.60, 1.00, false), // C4
                (293.66, 0.60, 1.00, false), // D4
                (329.63, 0.60, 1.00, true),  // E4
            ];
            render_xun_phrase(
                &mut eng_b,
                low_notes,
                breath_base,
                atk_s.min(0.14),
                rel_s.min(0.25),
                legato_dip_depth,
                legato_dip_s,
                scoop_cents,
                scoop_s,
                vib_rate_hz,
                vib_pm_depth,
                &mut out,
            );

            writer.write_all(&0.0f32.to_le_bytes())?;
            writer.write_all(&(out.len() as u32).to_le_bytes())?;
            let mut bytes = Vec::with_capacity(out.len() * 4);
            for s in out {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            writer.write_all(&bytes)?;
            writer.flush()?;
        } else {
            break;
        }
    }
    Ok(())
}
