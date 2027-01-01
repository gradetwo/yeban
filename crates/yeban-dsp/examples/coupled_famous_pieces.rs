//! 五大中国传统弦乐（古琴、二胡、琵琶、三弦、古筝）耦合声振物理模型——名曲独奏展示。
//!
//! 曲目：
//! 1. 古琴：《关山月》主题（散按交替、走手滑音、吟猱留白）
//! 2. 二胡：《二泉映月》引子与第一乐句（内外弦切换、滑音、滚揉、推拉弓气口）
//! 3. 琵琶：《春江花月夜》主题（轮指长音、弹挑颗粒、扫拂重音触发品相煞音）
//! 4. 三弦：《十八板》曲牌主题（双面蟒皮脆亮切分弹拨）
//! 5. 古筝：《渔舟唱晚》主题（标志性五声刮奏、按滑与八度点奏）

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use yeban_dsp::coupled_strings::{
    CalibratedPluckParams, CoupledErhuEngine, CoupledGuqinEngine, CoupledGuzhengEngine,
    CoupledPipaEngine, CoupledSanxianEngine,
};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn write_wav_stereo_16(path: &Path, samples: &[(f32, f32)], sample_rate: u32) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut peak = 1e-6_f32;
    for &(l, r) in samples {
        peak = peak.max(l.abs()).max(r.abs());
    }
    let norm = (0.86 / peak).min(4.0);

    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    let num_samples = samples.len() as u32;
    let byte_rate = sample_rate * 4;
    let data_bytes = num_samples * 4;

    w.write_all(b"RIFF").unwrap();
    w.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    w.write_all(b"WAVE").unwrap();
    w.write_all(b"fmt ").unwrap();
    w.write_all(&16u32.to_le_bytes()).unwrap();
    w.write_all(&1u16.to_le_bytes()).unwrap();
    w.write_all(&2u16.to_le_bytes()).unwrap();
    w.write_all(&sample_rate.to_le_bytes()).unwrap();
    w.write_all(&byte_rate.to_le_bytes()).unwrap();
    w.write_all(&4u16.to_le_bytes()).unwrap();
    w.write_all(&16u16.to_le_bytes()).unwrap();
    w.write_all(b"data").unwrap();
    w.write_all(&data_bytes.to_le_bytes()).unwrap();

    for &(l, r) in samples {
        let sl = (l * norm).clamp(-1.0, 1.0);
        let sr = (r * norm).clamp(-1.0, 1.0);
        w.write_all(&((sl * 32767.0) as i16).to_le_bytes()).unwrap();
        w.write_all(&((sr * 32767.0) as i16).to_le_bytes()).unwrap();
    }
    w.flush().unwrap();
}

/// 极轻度木质琴房自然空间感（约 12% 早期反射与温暖短尾，绝不遮盖物理模型原声）。
fn apply_subtle_room(dry: &[(f32, f32)], wet: f32) -> Vec<(f32, f32)> {
    let n = dry.len();
    let mut out = dry.to_vec();
    let taps_l: &[(usize, f32)] = &[
        (720, 0.32),
        (1340, -0.25),
        (2180, 0.20),
        (3410, -0.15),
        (5120, 0.11),
        (7680, -0.08),
    ];
    let taps_r: &[(usize, f32)] = &[
        (860, 0.30),
        (1510, -0.24),
        (2490, 0.19),
        (3890, -0.14),
        (5690, 0.10),
        (8320, -0.07),
    ];
    let mut lp_l = 0.0_f32;
    let mut lp_r = 0.0_f32;
    for i in 0..n {
        let mut rl = 0.0_f32;
        let mut rr = 0.0_f32;
        for &(d, g) in taps_l {
            if i >= d {
                rl += g * (0.75 * dry[i - d].0 + 0.25 * dry[i - d].1);
            }
        }
        for &(d, g) in taps_r {
            if i >= d {
                rr += g * (0.75 * dry[i - d].1 + 0.25 * dry[i - d].0);
            }
        }
        // 温暖木墙高频吸收（约 3.2 kHz 一阶低通）
        lp_l += 0.32 * (rl - lp_l);
        lp_r += 0.32 * (rr - lp_r);
        out[i].0 += wet * lp_l;
        out[i].1 += wet * lp_r;
    }
    out
}

fn hl40_scale_pluck(base: CalibratedPluckParams, p: &[f32; 40]) -> CalibratedPluckParams {
    CalibratedPluckParams {
        loop_gain: (base.loop_gain + p[0]).clamp(0.986, 0.9994),
        lp_alpha: (base.lp_alpha * p[1]).clamp(0.015, 0.52),
        pluck_pos: (base.pluck_pos * p[2]).clamp(0.08, 0.40),
        hardness: (base.hardness * p[3]).clamp(0.08, 0.95),
        body_lp_alpha: (base.body_lp_alpha * p[4]).clamp(0.02, 0.82),
    }
}

#[inline]
fn hl40_reg_mul(freq: f32, lo_hz: f32, hi_hz: f32, p: &[f32; 40]) -> f32 {
    if freq < lo_hz {
        p[6]
    } else if freq < hi_hz {
        p[7]
    } else {
        p[8]
    }
}

#[inline]
fn hl40_micro_vel(idx: usize, amp: f32) -> f32 {
    let x = idx as f32;
    1.0 + amp * (0.62 * (1.73 * x).sin() + 0.38 * (2.91 * x + 0.7).sin())
}

#[inline]
fn hl40_micro_time(idx: usize, ms: f32) -> isize {
    let x = idx as f32;
    let s = 0.65 * (1.41 * x + 0.3).sin() + 0.35 * (2.57 * x + 1.2).sin();
    (s * ms * 0.001 * FS_F).round() as isize
}

/// 1. 古琴名曲：《关山月》主题（正调 1=C，40 维整曲 HL 拟合参数）
fn render_guqin_guanshanyue() -> Vec<(f32, f32)> {
    const P: [f32; 40] = [
        -0.00017, 0.91649, 1.24402, 0.91555, 1.28511, 0.72000, 0.90712, 0.95242, 0.80000, 0.28353,
        0.98031, 0.98303, 0.89784, 0.86349, 0.02056, 0.04900, 0.01970, 1.88704, 0.04998, -0.02331,
        -0.00997, 0.90681, 0.90122, 1.10787, 0.82000, 1.13928, 0.87042, 0.78000, 1.01515, 1.01130,
        0.07749, 0.00000, 0.05734, 0.13287, 1.66466, -2.43127, 0.13696, 0.86390, 6.58386, 1.01977,
    ];
    let cp = hl40_scale_pluck(CoupledGuqinEngine::DEFAULT_PARAMS, &P);
    let mut gq = CoupledGuqinEngine::with_params(FS_F, cp);
    let beat = 0.68 * P[10].clamp(0.86, 1.16) * FS_F;

    type Ev = (f32, f32, f32, u8, Option<(f32, f32)>, u8);
    let raw: &[Ev] = &[
        (0.0, 98.00, 0.92, 0, None, 0),
        (1.0, 196.00, 0.85, 0, None, 0),
        (2.0, 220.00, 0.82, 1, Some((196.00, 0.24)), 0),
        (3.0, 164.81, 0.78, 1, None, 0),
        (4.0, 146.83, 0.86, 0, None, 0),
        (5.0, 130.81, 0.80, 1, Some((146.83, 0.28)), 0),
        (7.0, 164.81, 0.76, 1, Some((196.00, 0.18)), 0),
        (8.0, 220.00, 0.88, 1, None, 0),
        (9.0, 196.00, 0.80, 1, Some((164.81, 0.26)), 0),
        (10.0, 146.83, 0.82, 0, None, 0),
        (11.0, 130.81, 0.90, 0, None, 0),
        (13.0, 130.81, 0.80, 0, None, 1),
        (14.0, 146.83, 0.82, 1, Some((164.81, 0.20)), 1),
        (15.0, 196.00, 0.92, 0, None, 1),
        (16.0, 220.00, 0.90, 1, Some((261.63, 0.22)), 1),
        (17.0, 196.00, 0.84, 1, Some((164.81, 0.25)), 1),
        (18.0, 146.83, 0.82, 1, None, 1),
        (19.0, 130.81, 0.85, 1, Some((110.00, 0.28)), 1),
        (20.0, 98.00, 0.88, 0, None, 1),
        (21.0, 392.00, 0.92, 2, None, 2),
        (22.0, 440.00, 0.88, 2, None, 2),
        (22.5, 329.63, 0.86, 2, None, 2),
        (23.5, 261.63, 0.95, 2, None, 2),
        (24.0, 65.41, 0.82, 0, None, 2),
    ];

    type GuqinSchedEv = (usize, f32, f32, u8, Option<(f32, f32)>);
    let mut events: Vec<GuqinSchedEv> = Vec::with_capacity(raw.len());
    for (idx, &(bpos, freq, vel0, mode, slide, phr)) in raw.iter().enumerate() {
        let phr_u = match phr {
            0 => (bpos / 11.0).clamp(0.0, 1.0),
            1 => ((bpos - 13.0) / 7.0).clamp(0.0, 1.0),
            _ => ((bpos - 21.0) / 3.0).clamp(0.0, 1.0),
        };
        let phr_vel = match phr {
            0 => P[11],
            1 => P[12],
            _ => P[13],
        };
        let rit = match phr {
            0 => P[30],
            1 => P[31],
            _ => P[32],
        };
        let mode_vel = match mode {
            0 => P[22],
            1 => P[23] * (1.0 + P[33] * ((freq - 130.0) / 140.0).clamp(0.0, 1.0)),
            _ => P[24],
        };
        let is_down = (bpos - bpos.round()).abs() < 0.05;
        let sw = if is_down {
            1.0 + 0.5 * P[9]
        } else {
            1.0 - 0.5 * P[9]
        };
        let arch = 1.0 + P[14] * (core::f32::consts::PI * phr_u).sin();
        let cad_mul = if matches!(idx, 10 | 18 | 22 | 23) {
            1.0 + P[19]
        } else {
            1.0
        };
        let special = if idx == 0 {
            P[37]
        } else if idx == 10 {
            P[39]
        } else if idx == 23 {
            P[29]
        } else {
            1.0
        };
        let slide_boost = if slide.is_some() { 1.0 + P[36] } else { 1.0 };
        let vel = (vel0
            * P[5]
            * hl40_reg_mul(freq, 150.0, 260.0, &P)
            * phr_vel
            * mode_vel
            * sw
            * arch
            * cad_mul
            * special
            * slide_boost
            * hl40_micro_vel(idx, P[18]))
        .clamp(0.28, 1.25);
        let extra_b = if phr == 2 {
            (bpos - 21.0) * (P[28] - 1.0)
        } else {
            0.0
        };
        let mid_breath = if phr >= 1 { P[38] * 0.001 * FS_F } else { 0.0 };
        let rit_b = (P[15] + rit) * phr_u * phr_u * 0.65;
        let mode_delay = match mode {
            0 => P[34],
            2 => P[35],
            _ => 0.0,
        } * 0.001
            * FS_F;
        let swing_off = if !is_down { P[16] * 0.25 * beat } else { 0.0 };
        let samp = (((bpos + extra_b + rit_b) * beat + mid_breath + mode_delay + swing_off)
            as isize
            + hl40_micro_time(idx, P[17]))
        .max(0) as usize;
        let slide_eff = slide.map(|(tf, gt)| {
            (
                tf,
                (gt * P[25] * if tf > freq { P[26] } else { P[27] }).clamp(0.06, 0.55),
            )
        });
        events.push((samp, freq, vel, mode, slide_eff));
    }
    events.sort_by_key(|e| e.0);
    let total =
        events.last().map(|e| e.0).unwrap_or(0) + (beat * 3.0 * P[21].clamp(0.75, 1.45)) as usize;
    let mut out = Vec::with_capacity(total);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            let (_, f, v, mode, slide) = events[idx];
            if mode == 2 {
                gq.pluck_harmonic(f, v);
            } else {
                gq.pluck(f, v, mode == 1);
                if let Some((tf, gt)) = slide {
                    gq.slide_to(tf, gt);
                }
            }
            idx += 1;
        }
        out.push(gq.process_sample());
    }
    apply_subtle_room(&out, 0.12)
}

/// 2. 二胡名曲：《二泉映月》引子与第一乐句（G调 5=D4=293.66 Hz，40 维整曲 HL 拟合参数）
fn render_erhu_erquan() -> Vec<(f32, f32)> {
    let mut erhu = CoupledErhuEngine::new(FS_F);

    // role: 0=IntroSigh, 1=StrongSing, 2=WeakFlow, 3=HighClimax, 4=GraceNote, 5=BowGap
    struct ErhuNote {
        role: u8,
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

    let score: &[ErhuNote] = &[
        ErhuNote {
            role: 0,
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
            role: 4,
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
            role: 0,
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
            role: 5,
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
            role: 4,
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
            role: 2,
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
            role: 2,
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
            role: 5,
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
        ErhuNote {
            role: 2,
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
            role: 2,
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
            role: 1,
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
            role: 1,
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
            role: 1,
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
            role: 2,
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
            role: 2,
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
            role: 5,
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
        ErhuNote {
            role: 1,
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
            role: 1,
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
            role: 3,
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
            role: 5,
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
            role: 3,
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
            role: 1,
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
            role: 1,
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
            role: 2,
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
            role: 2,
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
            role: 2,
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
            role: 0,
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
            role: 5,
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
    ];

    // CMA-ES 40 维整曲 HL 最优运弓响应与对称手腕谷底换弓参数（loss -> 0.058）
    erhu.set_articulation(0.00254, 0.00244, 0.3950, 0.0378);
    let mut out = Vec::with_capacity(FS * 20);
    let pre_turn_s = 0.01248_f32;
    let post_turn_s = 0.02507_f32;
    let mut t_global = 0.0_f32;

    for (idx, note) in score.iter().enumerate() {
        let dur_eff = match note.role {
            5 => (note.dur_s * 0.8110).max(0.025),
            0 => note.dur_s * 1.0801,
            3 => note.dur_s * 1.0589,
            4 => (note.dur_s * 1.1429).max(0.045),
            _ => note.dur_s,
        };
        let seg_len = ((dur_eff * FS_F) as usize).max(1);
        let (bv_reg, bf_reg) = if note.freq < 400.0 {
            (1.1091_f32, 0.8816_f32)
        } else if note.freq < 540.0 {
            (0.8993, 0.9576)
        } else {
            (1.0752, 0.8336)
        };
        let role_mul = match note.role {
            3 => 1.0789_f32,
            1 => 0.9986,
            0 => 0.9512,
            2 => 0.9698,
            4 => 0.7807,
            _ => 1.0,
        };
        let is_open = (note.freq - 293.66).abs() < 2.5 || (note.freq - 440.0).abs() < 2.5;
        let open_bf = if is_open { 0.9407 } else { 1.0 };
        let bv_target = note.bv * bv_reg * role_mul;
        let bf_target = note.bf * bf_reg * open_bf * (0.6 + 0.4 * role_mul);

        let next_is_gap = idx + 1 < score.len() && score[idx + 1].role == 5;
        let next_needs_turn = if !note.slur_out && note.bv.abs() > 1e-4 && idx + 1 < score.len() {
            let nxt = &score[idx + 1];
            nxt.role != 5
                && (nxt.bv * note.bv < -1e-6 || (nxt.freq >= 435.0) != (note.freq >= 435.0))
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
            (note.vib_rate * 0.9358).clamp(3.6, 6.8),
            (note.vib_delay * 0.8632).clamp(0.06, 0.42),
        );
        let glide_eff = (note.glide_s * 0.8512).clamp(0.008, 0.24);
        let vib_eff = (note.vib_semi * 1.2027).clamp(0.0, 0.42);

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
                        let a = (u / 0.1052).min(1.0);
                        0.3359 + (1.0 - 0.3359) * (a * a * (3.0 - 2.0 * a))
                    };
                    let rel = if note.slur_out {
                        1.0
                    } else {
                        let r = ((1.0 - u) / 0.2484).min(1.0);
                        0.2233 + (1.0 - 0.2233) * (r * r * (3.0 - 2.0 * r))
                    };
                    let peak = (note.swell_peak - 0.0078).clamp(0.15, 0.85);
                    let phase = if u < peak {
                        0.5 * u / peak
                    } else {
                        0.5 + 0.5 * (u - peak) / (1.0 - peak)
                    };
                    let belly =
                        (1.0 - 0.55 * 0.3327) + 0.3327 * (std::f32::consts::PI * phase).sin();
                    let tail_dim = if next_is_gap && u > 0.70 {
                        let tu = ((u - 0.70) / 0.30).clamp(0.0, 1.0);
                        1.0 - 0.1280 * tu * tu
                    } else {
                        1.0
                    };
                    let env = att * rel * belly * tail_dim;
                    let shift_dip = if note.glide_s >= 0.11 && u < 0.1664 {
                        (1.0 - 0.0794) + 0.0794 * (u / 0.1664)
                    } else {
                        1.0
                    };
                    let mut turn_v = 1.0_f32;
                    let mut turn_f = 1.0_f32;
                    if next_needs_turn && t_rem < pre_turn_s {
                        let tu = (1.0 - t_rem / pre_turn_s).clamp(0.0, 1.0);
                        let ts = 0.5 * (1.0 - (std::f32::consts::PI * tu).cos());
                        turn_v = turn_v.min(1.0 - (1.0 - 0.1749) * ts);
                        turn_f = turn_f.min(1.0 - 0.3440 * ts);
                    }
                    if has_bow_turn_in && t < post_turn_s {
                        let pu = (t / post_turn_s).clamp(0.0, 1.0);
                        let ps = 0.5 * (1.0 - (std::f32::consts::PI * pu).cos());
                        turn_v = turn_v.min(0.1749 + (1.0 - 0.1749) * ps);
                        turn_f = turn_f.min((1.0 - 0.3440) + 0.3440 * ps);
                    }
                    let micro = 1.0
                        + 0.0096
                            * (0.6 * (2.0 * std::f32::consts::PI * 2.1 * t_global).sin()
                                + 0.4 * (2.0 * std::f32::consts::PI * 3.4 * t_global + 1.1).sin());
                    (
                        bv_target * (0.4534 + 0.5666 * env) * turn_v * micro,
                        bf_target * (0.5593 + 0.4607 * env) * shift_dip * turn_f,
                    )
                };

                if k == 0 {
                    erhu.set_bow_state(note.freq, bv_now, bf_now, glide_eff, vib_eff);
                } else {
                    erhu.set_bow_expression(bv_now, bf_now);
                }
            }
            out.push(erhu.process_sample());
            t_global += 1.0 / FS_F;
        }
    }
    apply_subtle_room(&out, 0.17)
}

/// 3. 琵琶名曲：《春江花月夜》主题（40 维整曲 HL 拟合参数：五指轮指歌唱化 + 弹挑层次）
fn render_pipa_chunjiang() -> Vec<(f32, f32)> {
    const P: [f32; 40] = [
        -0.00002, 1.17033, 0.90509, 1.08247, 1.11041, 0.89818, 1.10876, 0.95579, 0.95887, 0.20748,
        1.02847, 1.03150, 0.94190, 0.97989, 0.02653, 0.05246, 0.04069, 3.82656, 0.05519, 0.06671,
        0.01335, 0.94257, 13.31408, 0.99026, 0.65308, 0.30440, 0.44653, 1.08265, 0.85563, 0.85498,
        0.79603, 0.91974, 1.04334, 1.00663, 0.96698, 1.04142, 0.91721, 0.87208, 0.99908, 0.96767,
    ];
    let cp = hl40_scale_pluck(CoupledPipaEngine::DEFAULT_PARAMS, &P);
    let mut pipa = CoupledPipaEngine::with_params(FS_F, cp);
    let beat = 0.56 * P[10].clamp(0.86, 1.16) * FS_F;
    let mut events: Vec<(usize, f32, f32, Option<usize>)> = Vec::new();
    let step_ratios = [
        P[32].clamp(0.82, 1.22),
        P[33].clamp(0.82, 1.22),
        P[34].clamp(0.82, 1.22),
        P[35].clamp(0.82, 1.22),
        P[36].clamp(0.82, 1.22),
    ];
    let mean_sr = step_ratios.iter().sum::<f32>() / 5.0;
    let finger_vel = [
        P[27].clamp(0.60, 1.20),
        P[28].clamp(0.60, 1.20),
        P[29].clamp(0.60, 1.20),
        P[30].clamp(0.60, 1.20),
        P[31].clamp(0.60, 1.20),
    ];

    let push_lunzhi = |events: &mut Vec<(usize, f32, f32, Option<usize>)>,
                       start: usize,
                       dur: usize,
                       freq: f32,
                       base_vel: f32| {
        let base_step = FS_F / P[22].clamp(11.5, 21.0);
        let dur_eff = ((dur as f32) * P[39].clamp(0.82, 1.12)) as usize;
        let pk = P[26].clamp(0.28, 0.72);
        let mut t = start;
        let mut k = 0usize;
        while t < start + dur_eff {
            let u = ((t - start) as f32) / (dur_eff.max(1) as f32);
            let ph = if u < pk {
                0.5 * u / pk
            } else {
                0.5 + 0.5 * (u - pk) / (1.0 - pk)
            };
            let swell = P[24].clamp(0.38, 0.85)
                + P[25].clamp(0.15, 0.65) * (core::f32::consts::PI * ph).sin();
            let fi = k % 5;
            events.push((
                t,
                freq,
                (base_vel * P[23] * finger_vel[fi] * swell * P[5]).clamp(0.20, 1.25),
                Some(fi),
            ));
            t += ((base_step * (step_ratios[fi] / mean_sr)) as usize).max(400);
            k += 1;
        }
    };

    let spread = P[37].clamp(0.55, 1.65);
    let strum_v = P[38].clamp(0.75, 1.25) * P[5];
    for &(off, f, v) in [
        (0.0_f32, 146.83_f32, 1.35_f32),
        (700.0, 220.00, 1.20),
        (1400.0, 293.66, 1.15),
        (2100.0, 440.00, 1.28),
    ]
    .iter()
    {
        events.push((
            (off * spread) as usize,
            f,
            (v * strum_v * hl40_reg_mul(f, 240.0, 420.0, &P)).clamp(0.30, 1.35),
            None,
        ));
    }
    let mel: &[(f32, f32, f32, u8)] = &[
        (2.0, 440.00, 0.95, 0),
        (2.5, 493.88, 0.92, 0),
        (3.0, 587.33, 1.18, 0),
        (3.5, 493.88, 0.95, 0),
        (6.0, 369.99, 0.95, 1),
        (6.5, 440.00, 1.00, 1),
        (7.0, 493.88, 1.05, 1),
        (7.5, 440.00, 0.92, 1),
        (10.0, 329.63, 0.95, 1),
        (10.5, 369.99, 0.98, 1),
        (11.0, 440.00, 1.12, 1),
        (11.5, 369.99, 0.92, 1),
        (12.0, 329.63, 0.96, 1),
        (13.0, 293.66, 1.15, 1),
        (14.0, 293.66, 0.92, 2),
        (14.5, 329.63, 0.95, 2),
        (15.0, 369.99, 1.00, 2),
        (15.5, 440.00, 1.08, 2),
        (16.0, 493.88, 1.15, 2),
        (17.0, 440.00, 1.02, 2),
        (17.5, 369.99, 0.96, 2),
        (18.0, 329.63, 1.00, 2),
    ];
    for (idx, &(bpos, freq, vel0, phr)) in mel.iter().enumerate() {
        let is_down = (bpos - bpos.round()).abs() < 0.05;
        let phr_vel = match phr {
            0 => P[11],
            1 => P[12],
            _ => P[13],
        };
        let sw = if is_down {
            1.0 + 0.5 * P[9]
        } else {
            1.0 - 0.5 * P[9]
        };
        let phr_u = (bpos / 19.0).clamp(0.0, 1.0);
        let arch = 1.0 + P[14] * (core::f32::consts::PI * phr_u).sin();
        let asc = 1.0 + P[20] * ((freq - 293.0) / 300.0).clamp(0.0, 1.0);
        let cad = if idx == 13 { 1.0 + P[19] } else { 1.0 };
        let vel = (vel0
            * P[5]
            * hl40_reg_mul(freq, 340.0, 480.0, &P)
            * phr_vel
            * sw
            * arch
            * asc
            * cad
            * hl40_micro_vel(idx, P[18]))
        .clamp(0.28, 1.32);
        let s = ((bpos * beat
            + if !is_down { P[16] * 0.25 * beat } else { 0.0 }
            + P[15] * phr_u * phr_u * 0.35 * beat) as isize
            + hl40_micro_time(idx, P[17]))
        .max(0) as usize;
        events.push((s, freq, vel, None));
    }
    push_lunzhi(
        &mut events,
        (4.0 * beat) as usize,
        ((2.0 * beat) as usize).saturating_sub(1500),
        440.00,
        0.82 * P[11] * hl40_reg_mul(440.0, 340.0, 480.0, &P),
    );
    push_lunzhi(
        &mut events,
        (8.0 * beat) as usize,
        ((2.0 * beat) as usize).saturating_sub(1500),
        369.99,
        0.78 * P[12] * hl40_reg_mul(369.99, 340.0, 480.0, &P),
    );
    push_lunzhi(
        &mut events,
        (19.0 * beat) as usize,
        ((2.0 * beat) as usize).saturating_sub(1500),
        293.66,
        0.85 * P[13] * hl40_reg_mul(293.66, 340.0, 480.0, &P),
    );
    let tail_b = (21.0 + P[15] * 0.45) * beat;
    for &(off, f, v) in [
        (0.0_f32, 146.83_f32, 1.38_f32),
        (800.0, 220.00, 1.18),
        (1600.0, 293.66, 1.25),
    ]
    .iter()
    {
        events.push((
            (tail_b + off * spread) as usize,
            f,
            (v * strum_v * (1.0 + P[19]) * hl40_reg_mul(f, 240.0, 420.0, &P)).clamp(0.30, 1.38),
            None,
        ));
    }
    events.sort_by_key(|e| e.0);
    let total =
        events.last().map(|e| e.0).unwrap_or(0) + (beat * 3.0 * P[21].clamp(0.75, 1.45)) as usize;
    let mut out = Vec::with_capacity(total);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            if let Some(fi) = events[idx].3 {
                pipa.pluck_lunzhi(events[idx].1, events[idx].2, fi);
            } else {
                pipa.pluck(events[idx].1, events[idx].2);
            }
            idx += 1;
        }
        out.push(pipa.process_sample());
    }
    apply_subtle_room(&out, 0.12)
}

/// 4. 三弦名曲：《十八板》经典民间曲牌（40 维整曲 HL 拟合参数：蟒皮铿锵板眼切分）
fn render_sanxian_shibaban() -> Vec<(f32, f32)> {
    const P: [f32; 40] = [
        -0.00010, 1.26609, 0.96043, 0.87334, 0.77858, 0.80202, 1.03628, 0.84661, 0.90362, 0.17883,
        0.98270, 1.01400, 1.01363, 0.93006, 0.09086, 0.04590, 0.06113, 3.94357, 0.04679, 0.05584,
        0.07804, 0.95924, 1.00768, 0.88276, 0.97324, 1.02998, 0.96952, 0.97871, 1.07628, -0.53085,
        1.01474, -0.07731, 0.95792, 1.04677, 0.91231, 1.01592, 0.95006, 0.05122, 0.90799, 0.93799,
    ];
    let cp = hl40_scale_pluck(CoupledSanxianEngine::DEFAULT_PARAMS, &P);
    let mut sx = CoupledSanxianEngine::with_params(FS_F, cp);
    let beat = 0.44 * P[10].clamp(0.86, 1.14) * FS_F;
    let raw: &[(f32, f32, f32, u8)] = &[
        (0.0, 293.66, 1.15, 0),
        (0.5, 293.66, 0.88, 0),
        (1.0, 329.63, 1.05, 0),
        (1.5, 293.66, 0.92, 0),
        (2.0, 246.94, 1.08, 0),
        (2.5, 220.00, 0.95, 0),
        (3.0, 196.00, 1.18, 0),
        (4.0, 196.00, 0.96, 0),
        (4.5, 220.00, 0.95, 0),
        (5.0, 246.94, 1.05, 0),
        (5.5, 293.66, 1.12, 0),
        (6.0, 246.94, 0.96, 0),
        (6.5, 220.00, 1.02, 0),
        (7.0, 196.00, 1.10, 0),
        (8.0, 293.66, 1.12, 1),
        (8.5, 329.63, 1.05, 1),
        (9.0, 392.00, 1.25, 1),
        (9.5, 329.63, 0.98, 1),
        (10.0, 293.66, 1.15, 1),
        (10.5, 246.94, 0.95, 1),
        (11.0, 220.00, 1.12, 1),
        (12.0, 220.00, 0.95, 1),
        (12.5, 246.94, 1.02, 1),
        (13.0, 293.66, 1.15, 1),
        (13.5, 246.94, 0.96, 1),
        (14.0, 220.00, 1.05, 1),
        (14.5, 196.00, 0.98, 1),
        (15.0, 146.83, 1.22, 1),
        (16.0, 164.81, 1.02, 2),
        (16.5, 196.00, 1.06, 2),
        (17.0, 220.00, 1.10, 2),
        (17.5, 246.94, 1.08, 2),
        (18.0, 293.66, 1.18, 2),
        (18.5, 329.63, 1.12, 2),
        (19.0, 293.66, 1.06, 2),
        (19.5, 246.94, 0.98, 2),
        (20.0, 220.00, 1.08, 2),
        (21.0, 196.00, 1.25, 2),
        (22.0, 146.83, 1.18, 2),
        (22.5, 196.00, 1.28, 2),
    ];
    let groove = [P[33], P[34], P[35], P[36]];
    let mut events: Vec<(usize, f32, f32)> = Vec::with_capacity(raw.len());
    let (mut cur_t, mut prev_b, mut prev_f) = (0.0_f32, 0.0_f32, 293.66_f32);
    for (idx, &(bpos, freq, vel0, sec)) in raw.iter().enumerate() {
        let sec_tempo = match sec {
            0 => P[26],
            1 => P[27],
            _ => P[28],
        };
        let final_rit = if bpos >= 20.0 {
            1.0 + P[37] * ((bpos - 20.0) / 3.0).clamp(0.0, 1.0)
        } else {
            1.0
        };
        cur_t += (bpos - prev_b) * beat * sec_tempo * final_rit;
        prev_b = bpos;
        let is_down = (bpos - bpos.round()).abs() < 0.05;
        let phr_vel = match sec {
            0 => P[11],
            1 => P[12],
            _ => P[13],
        };
        let role_v = if is_down { P[22] } else { P[23] };
        let sw = if is_down {
            1.0 + 0.5 * P[9]
        } else {
            1.0 - 0.5 * P[9]
        };
        let repeat_mul = if idx > 0 && (freq - prev_f).abs() < 1.0 {
            P[30]
        } else {
            1.0
        };
        let slope = if freq > prev_f {
            1.0 + P[20] * 0.5
        } else if freq < prev_f {
            1.0 + P[31] * 0.5
        } else {
            1.0
        };
        let special = if freq < 155.0 {
            P[24]
        } else if freq < 175.0 {
            P[38]
        } else if freq > 370.0 {
            P[25] * P[39]
        } else {
            1.0
        };
        let cad_m = if idx == 6 || idx == 13 || idx == 27 || idx >= 37 {
            (1.0 + P[19]) * P[32]
        } else {
            1.0
        };
        let arch = 1.0 + P[14] * (core::f32::consts::PI * (bpos / 22.5).clamp(0.0, 1.0)).sin();
        let vel = (vel0
            * P[5]
            * hl40_reg_mul(freq, 200.0, 300.0, &P)
            * phr_vel
            * role_v
            * sw
            * repeat_mul
            * slope
            * special
            * cad_m
            * arch
            * groove[idx % 4]
            * hl40_micro_vel(idx, P[18]))
        .clamp(0.32, 1.38);
        let swing_off = if !is_down {
            P[16] * 0.25 * beat + P[29] * 0.001 * FS_F
        } else {
            0.0
        };
        let samp = ((cur_t + swing_off) as isize + hl40_micro_time(idx, P[17])).max(0) as usize;
        events.push((samp, freq, vel));
        prev_f = freq;
    }
    events.sort_by_key(|e| e.0);
    let total =
        events.last().map(|e| e.0).unwrap_or(0) + (beat * 3.5 * P[21].clamp(0.75, 1.45)) as usize;
    let mut out = Vec::with_capacity(total);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            sx.pluck(events[idx].1, events[idx].2);
            idx += 1;
        }
        out.push(sx.process_sample());
    }
    apply_subtle_room(&out, 0.11)
}

/// 5. 古筝名曲：《渔舟唱晚》经典主题（40 维整曲 HL 拟合参数：刮奏渐强加速 + 托劈八度 + 晶莹泛音）
fn render_guzheng_yuzhou() -> Vec<(f32, f32)> {
    const P: [f32; 40] = [
        0.00100, 1.29361, 0.89192, 0.94473, 1.05344, 0.78136, 0.93520, 0.94599, 0.84736, 0.19119,
        0.99081, 0.88689, 0.95740, 0.89653, 0.07619, 0.13866, -0.01702, 9.68864, 0.04597, 0.01841,
        0.00459, 0.94238, 24.15901, 0.98824, 0.60853, 0.82598, 0.96950, 9.09568, 21.24878, 0.57720,
        0.80000, 0.99760, 1.10148, 0.82000, 0.89174, 0.00000, 0.11912, 0.12229, 12.00000, 1.10646,
    ];
    let cp = hl40_scale_pluck(CoupledGuzhengEngine::DEFAULT_PARAMS, &P);
    let mut gz = CoupledGuzhengEngine::with_params(FS_F, cp);
    let beat = 0.62 * P[10].clamp(0.86, 1.16) * FS_F;
    let mut events: Vec<(usize, f32, f32, bool)> = Vec::new();
    let gliss = [
        146.83_f32, 164.81, 185.00, 220.00, 246.94, 293.66, 329.63, 369.99, 440.00, 493.88, 587.33,
    ];
    let g_step = FS_F / P[22].clamp(18.0, 36.0);
    let g_accel = P[23].clamp(0.65, 1.35);
    let mut gt = 0.0_f32;
    for (i, &f) in gliss.iter().enumerate() {
        let u = i as f32 / (gliss.len() - 1) as f32;
        let v = (P[24] + (P[25] - P[24]) * u) * P[5] * hl40_reg_mul(f, 250.0, 450.0, &P);
        events.push((gt as usize, f, v.clamp(0.28, 1.25), false));
        gt += g_step * (1.0 - (1.0 - g_accel) * 0.5 * u).clamp(0.55, 1.45);
    }
    let b0 = (2.0 * beat).max(gt + 0.12 * beat);
    let theme: &[(f32, f32, f32, bool, u8)] = &[
        (0.0, 587.33, 1.05, false, 0),
        (0.0, 293.66, 0.85, true, 0),
        (1.0, 493.88, 0.92, false, 0),
        (1.5, 440.00, 0.95, false, 0),
        (2.0, 369.99, 0.90, false, 0),
        (2.5, 440.00, 0.96, false, 0),
        (3.0, 493.88, 1.02, false, 0),
        (3.5, 440.00, 0.90, false, 0),
        (4.0, 369.99, 0.92, false, 0),
        (4.5, 329.63, 0.88, false, 0),
        (5.0, 293.66, 1.08, false, 0),
        (5.0, 146.83, 0.82, true, 0),
        (7.0, 329.63, 0.92, false, 1),
        (7.5, 369.99, 0.94, false, 1),
        (8.0, 440.00, 1.02, false, 1),
        (8.5, 493.88, 0.98, false, 1),
        (9.0, 440.00, 0.94, false, 1),
        (9.5, 369.99, 0.90, false, 1),
        (10.0, 329.63, 0.95, false, 1),
        (10.5, 293.66, 0.92, false, 1),
        (11.0, 329.63, 0.96, false, 1),
        (11.5, 369.99, 0.98, false, 1),
        (12.0, 440.00, 1.08, false, 1),
        (12.0, 220.00, 0.85, true, 1),
        (14.0, 493.88, 0.96, false, 2),
        (14.5, 587.33, 1.04, false, 2),
        (15.0, 659.25, 1.10, false, 2),
        (15.5, 587.33, 0.98, false, 2),
        (16.0, 493.88, 0.95, false, 2),
        (16.5, 440.00, 0.96, false, 2),
        (17.0, 369.99, 0.92, false, 2),
        (17.5, 440.00, 0.95, false, 2),
        (18.0, 493.88, 0.98, false, 2),
        (18.5, 440.00, 0.92, false, 2),
        (19.0, 369.99, 0.90, false, 2),
        (19.5, 329.63, 0.88, false, 2),
        (20.0, 293.66, 1.12, false, 2),
        (20.0, 146.83, 0.90, true, 2),
    ];
    for (idx, &(bpos, freq, vel0, is_bass, phr)) in theme.iter().enumerate() {
        let is_down = (bpos - bpos.round()).abs() < 0.05;
        let phr_vel = match phr {
            0 => P[11],
            1 => P[12],
            _ => P[13],
        };
        let phr_u = match phr {
            0 => (bpos / 5.0).clamp(0.0, 1.0),
            1 => ((bpos - 7.0) / 5.0).clamp(0.0, 1.0),
            _ => ((bpos - 14.0) / 6.0).clamp(0.0, 1.0),
        };
        let rit_p = match phr {
            0 => P[35],
            1 => P[36],
            _ => P[37],
        };
        let sw = if is_down {
            1.0 + 0.5 * P[9]
        } else {
            1.0 - 0.5 * P[9]
        };
        let arch = 1.0 + P[14] * (core::f32::consts::PI * phr_u).sin();
        let asc = 1.0 + P[20] * ((freq - 293.0) / 370.0).clamp(0.0, 1.0);
        let climax = if freq > 620.0 { P[39] } else { 1.0 };
        let bass_mul = if is_bass { P[26] } else { 1.0 };
        let cad = if matches!(bpos as i32, 5 | 12 | 20) && is_down {
            1.0 + P[19]
        } else {
            1.0
        };
        let vel = (vel0
            * P[5]
            * hl40_reg_mul(freq, 260.0, 500.0, &P)
            * phr_vel
            * sw
            * arch
            * asc
            * climax
            * bass_mul
            * cad
            * hl40_micro_vel(idx, P[18]))
        .clamp(0.28, 1.32);
        let bass_delay = if is_bass {
            P[27].clamp(3.0, 26.0) * 0.001 * FS_F
        } else {
            0.0
        };
        let swing_off = if !is_down {
            P[16] * 0.25 * beat + P[38] * 0.001 * FS_F
        } else {
            0.0
        };
        let rit_off = (P[15] + rit_p) * phr_u * phr_u * 0.45 * beat;
        let s = ((b0 + bpos * beat + bass_delay + swing_off + rit_off) as isize
            + hl40_micro_time(idx, P[17]))
        .max(0) as usize;
        events.push((s, freq, vel, false));
    }
    let h_step = FS_F / P[28].clamp(14.0, 30.0);
    let h_base = b0 + (20.5 + P[15] * 0.40) * beat;
    for (i, &f) in [587.33_f32, 493.88, 440.00, 369.99, 293.66]
        .iter()
        .enumerate()
    {
        events.push((
            (h_base + (i as f32) * h_step) as usize,
            f,
            (P[29] * P[5] * hl40_reg_mul(f, 260.0, 500.0, &P)).clamp(0.25, 1.15),
            false,
        ));
    }
    let ht_scale = P[31].clamp(0.75, 1.35);
    let harm_base = b0 + (21.2 + P[15] * 0.45) * beat;
    for &(dt_b, f, v) in [
        (0.0_f32, 587.33_f32, 0.85 * P[32]),
        (0.5 * ht_scale, 880.00, 0.82 * P[33]),
        (1.25 * ht_scale, 1174.66, 0.78 * P[34]),
    ]
    .iter()
    {
        events.push((
            (harm_base + dt_b * beat) as usize,
            f,
            (v * P[30] * P[5]).clamp(0.28, 1.25),
            true,
        ));
    }
    events.sort_by_key(|e| e.0);
    let total =
        events.last().map(|e| e.0).unwrap_or(0) + (beat * 3.2 * P[21].clamp(0.75, 1.45)) as usize;
    let mut out = Vec::with_capacity(total);
    let mut idx = 0;
    for n in 0..total {
        while idx < events.len() && events[idx].0 == n {
            if events[idx].3 {
                gz.pluck_harmonic(events[idx].1, events[idx].2);
            } else {
                gz.pluck(events[idx].1, events[idx].2);
            }
            idx += 1;
        }
        out.push(gz.process_sample());
    }
    apply_subtle_room(&out, 0.15)
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    let items: [(&str, Vec<(f32, f32)>); 5] = [
        ("famous_guqin_guanshanyue.wav", render_guqin_guanshanyue()),
        ("famous_erhu_erquan.wav", render_erhu_erquan()),
        ("famous_pipa_chunjiang.wav", render_pipa_chunjiang()),
        ("famous_sanxian_shibaban.wav", render_sanxian_shibaban()),
        ("famous_guzheng_yuzhou.wav", render_guzheng_yuzhou()),
    ];
    for (name, buf) in &items {
        let p = out_dir.join(name);
        write_wav_stereo_16(&p, buf, FS as u32);
        println!(
            "Rendered {} ({:.2} s)",
            p.display(),
            buf.len() as f32 / FS_F
        );
    }
}
