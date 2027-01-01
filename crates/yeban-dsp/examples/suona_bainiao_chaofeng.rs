//! 唢呐独奏《百鸟朝凤》单声道物理建模演奏演示（28 维整曲 HL 拟合版）
//!
//! 经 CMA-ES 整曲 28 维启发式学习（覆盖全部 79 个音符与 78 处音间过渡），自动习得：
//! - 音间换指-吐音协同（非对称吐音气谷 + 音尾预备微气谷 + 1.68 ms 落指协同偏移）
//! - 多尺度有机气息粒度（1.73 Hz / 4.17 Hz / 11.3 Hz 丹田气流微起伏 + 长音托气弧度）
//! - 低/中/高全音区自适应气息与起音气冲、颤音、哭腔压音、花舌参数
//!
//! 分四段呈现完整韵味：
//! 1. 引子（亮声起势，山鸣谷应）
//! 2. 经典欢腾主旋律（吐音、倚音打音、气滑音、花舌）
//! 3. 华彩百鸟争鸣（布谷、画眉/黄鹂、公鸡打鸣、蝉鸣花舌）
//! 4. 凤凰展翅尾声（高潮再现与穿云收束）

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use yeban_dsp::coupled_winds::{CoupledSuonaEngine, SuonaControl, SuonaParams};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn midi_hz(midi: f32) -> f32 {
    440.0 * libm::powf(2.0, (midi - 69.0) / 12.0)
}

/// 根据音高自动映射 D 调唢呐合理开孔数（D4=0 .. A5=8）
fn holes_for_midi(midi: f32) -> u8 {
    let semi = (midi - 62.0).round() as i32;
    match semi {
        ..=0 => 0,
        1..=2 => 1,
        3..=4 => 2,
        5..=6 => 3,
        7..=8 => 4,
        9..=10 => 5,
        11..=12 => 6,
        13..=15 => 7,
        _ => 8,
    }
}

/// 轻量化单声道混响（无左右相位差，保留清晰高频铜碗光彩）
struct MonoHallReverb {
    combs: Vec<(Vec<f32>, usize, f32, f32, f32)>,
    aps: Vec<(Vec<f32>, usize, f32)>,
}

impl MonoHallReverb {
    fn new(rt60_s: f32, damp_hz: f32) -> Self {
        let comb_lens = [1557usize, 1617, 1491, 1422, 1277, 1356];
        let damp = (1.0 - libm::expf(-2.0 * core::f32::consts::PI * damp_hz / FS_F)).clamp(0.05, 0.95);
        let combs = comb_lens
            .iter()
            .map(|&len| {
                let g = libm::powf(10.0, -3.0 * (len as f32 / FS_F) / rt60_s.max(0.2)).min(0.95);
                (vec![0.0; len], 0, g, 0.0, damp)
            })
            .collect();
        let aps = [225usize, 341, 441, 556]
            .iter()
            .map(|&len| (vec![0.0; len], 0, 0.5))
            .collect();
        Self { combs, aps }
    }

    fn process(&mut self, x: f32) -> f32 {
        let mut s = 0.0f32;
        for (buf, idx, g, lp, damp) in &mut self.combs {
            let y = buf[*idx];
            *lp += *damp * (y - *lp);
            buf[*idx] = x + *g * *lp;
            *idx = (*idx + 1) % buf.len();
            s += y;
        }
        let mut y = s / self.combs.len() as f32;
        for (buf, idx, g) in &mut self.aps {
            let b = buf[*idx];
            let v = y + *g * b;
            buf[*idx] = v;
            *idx = (*idx + 1) % buf.len();
            y = b - *g * v;
        }
        y
    }
}

fn apply_hall_mono(buf: &mut Vec<f32>, rt60_s: f32, damp_hz: f32, wet: f32, tail_s: f32) {
    let mut rev = MonoHallReverb::new(rt60_s, damp_hz);
    let orig_len = buf.len();
    let tail_len = (tail_s * FS_F) as usize;
    buf.resize(orig_len + tail_len, 0.0);
    for sample in buf.iter_mut() {
        let dry = *sample;
        let w = rev.process(dry);
        *sample = dry * (1.0 - 0.35 * wet) + wet * w;
    }
}

fn write_wav_mono_16(path: &Path, data: &[f32], sr: u32) {
    let mut peak = 1e-6_f32;
    for &x in data {
        peak = peak.max(x.abs());
    }
    let gain = 0.88 / peak;
    let file = File::create(path).expect("create wav");
    let mut w = BufWriter::new(file);
    let data_bytes = (data.len() * 2) as u32;
    w.write_all(b"RIFF").unwrap();
    w.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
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
    for &x in data {
        let s = (x * gain).clamp(-0.999, 0.999);
        w.write_all(&((s * 32767.0) as i16).to_le_bytes()).unwrap();
    }
    w.flush().unwrap();
}

/// 音符事件（支持真唢呐起音气冲、单吐/双吐、滑音、哭腔压音、花舌、休止换气）
#[derive(Clone, Copy)]
struct NoteEvent {
    midi: f32,
    dur_s: f32,
    breath_scale: f32,
    scoop_cents: f32,
    scoop_s: f32,
    tongue_dip: f32,
    bend_end: f32,
    flutter: f32,
    vib_depth: f32,
    gap_after_s: f32,
    rel_s: f32,
    is_grace: bool,
}

impl NoteEvent {
    #[allow(clippy::too_many_arguments)]
    const fn new(
        midi: f32,
        dur_s: f32,
        breath_scale: f32,
        scoop_cents: f32,
        scoop_s: f32,
        tongue_dip: f32,
        bend_end: f32,
        flutter: f32,
        vib_depth: f32,
        gap_after_s: f32,
        rel_s: f32,
    ) -> Self {
        Self {
            midi,
            dur_s,
            breath_scale,
            scoop_cents,
            scoop_s,
            tongue_dip,
            bend_end,
            flutter,
            vib_depth,
            gap_after_s,
            rel_s,
            is_grace: false,
        }
    }

    const fn fast(midi: f32, dur_s: f32, tongue_dip: f32, scoop_cents: f32) -> Self {
        Self::new(
            midi, dur_s, 1.00, scoop_cents, 0.026, tongue_dip, 0.0, 0.0, 0.0, 0.0, 0.05,
        )
    }

    const fn grace(midi: f32, dur_s: f32) -> Self {
        Self {
            midi,
            dur_s,
            breath_scale: 1.00,
            scoop_cents: 0.0,
            scoop_s: 0.0,
            tongue_dip: 0.0,
            bend_end: 0.0,
            flutter: 0.0,
            vib_depth: 0.0,
            gap_after_s: 0.0,
            rel_s: 0.02,
            is_grace: true,
        }
    }
}

fn register_breath(midi: f32, b_low: f32, b_mid: f32, b_high: f32) -> f32 {
    if midi <= 67.0 {
        b_low
    } else if midi <= 74.0 {
        let u = (midi - 67.0) / 7.0;
        b_low + u * (b_mid - b_low)
    } else {
        let u = ((midi - 74.0) / 5.0).clamp(0.0, 1.0);
        b_mid + u * (b_high - b_mid)
    }
}

fn main() {
    let out_dir = Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    let mut eng = CoupledSuonaEngine::new(FS_F, SuonaParams::default());

    let q = 0.44_f32;
    let e = 0.22_f32;
    let s = 0.11_f32;

    let mut score: Vec<NoteEvent> = Vec::with_capacity(96);

    // =========================================================================
    // 第一段：引子（凤凰亮翅，山鸣谷应）
    // =========================================================================
    score.extend_from_slice(&[
        NoteEvent::new(74.0, 0.85, 1.01, -45.0, 0.065, 0.00, 0.0, 0.0, 0.050, 0.0, 0.08),
        NoteEvent::grace(76.0, 0.045),
        NoteEvent::new(79.0, 0.95, 1.02, -25.0, 0.040, 0.00, 0.0, 0.35, 0.055, 0.0, 0.08),
        NoteEvent::fast(76.0, e, 0.12, 0.0),
        NoteEvent::fast(74.0, s, 0.10, 0.0),
        NoteEvent::fast(71.0, s, 0.08, 0.0),
        NoteEvent::new(69.0, 0.95, 1.02, 22.0, 0.040, 0.12, -0.20, 0.0, 0.040, 0.28, 0.14),
    ]);

    // =========================================================================
    // 第二段：《百鸟朝凤》欢腾主题（2/4 拍，干脆吐音 + 活指打音 + 滑音）
    // =========================================================================
    score.extend_from_slice(&[
        NoteEvent::fast(74.0, e, 0.00, -25.0),
        NoteEvent::fast(76.0, e, 0.14, 0.0),
        NoteEvent::fast(74.0, e, 0.15, 0.0),
        NoteEvent::fast(71.0, e, 0.12, 0.0),
        NoteEvent::fast(69.0, e, 0.16, 15.0),
        NoteEvent::fast(71.0, e, 0.10, -15.0),
        NoteEvent::grace(76.0, 0.038),
        NoteEvent::new(74.0, q * 1.45, 1.01, 0.0, 0.0, 0.00, 0.0, 0.0, 0.048, 0.08, 0.07),
        NoteEvent::fast(76.0, e, 0.00, -20.0),
        NoteEvent::fast(79.0, e, 0.14, -22.0),
        NoteEvent::fast(76.0, e, 0.14, 0.0),
        NoteEvent::fast(74.0, e, 0.12, 0.0),
        NoteEvent::fast(71.0, e, 0.15, 0.0),
        NoteEvent::fast(74.0, e, 0.12, -18.0),
        NoteEvent::grace(71.0, 0.038),
        NoteEvent::new(69.0, q * 1.45, 1.02, 0.0, 0.0, 0.00, -0.15, 0.0, 0.045, 0.10, 0.08),
    ]);

    score.extend_from_slice(&[
        NoteEvent::fast(69.0, s, 0.00, -18.0),
        NoteEvent::fast(71.0, s, 0.12, 0.0),
        NoteEvent::fast(74.0, e, 0.14, -20.0),
        NoteEvent::fast(76.0, e, 0.15, 0.0),
        NoteEvent::fast(74.0, s, 0.14, 0.0),
        NoteEvent::fast(71.0, s, 0.10, 0.0),
        NoteEvent::fast(69.0, e, 0.14, 0.0),
        NoteEvent::fast(67.0, e, 0.12, 15.0),
        NoteEvent::fast(69.0, s, 0.16, -15.0),
        NoteEvent::fast(71.0, s, 0.10, 0.0),
        NoteEvent::fast(74.0, s, 0.14, 0.0),
        NoteEvent::fast(76.0, s, 0.12, 0.0),
        NoteEvent::fast(79.0, e, 0.16, -24.0),
        NoteEvent::fast(76.0, e, 0.12, 0.0),
        NoteEvent::new(74.0, q * 1.55, 1.02, 0.0, 0.0, 0.12, 0.0, 0.42, 0.048, 0.26, 0.12),
    ]);

    // =========================================================================
    // 第三段：华彩百鸟争鸣（布谷、画眉/黄鹂、公鸡打鸣）
    // =========================================================================
    for _ in 0..2 {
        score.extend_from_slice(&[
            NoteEvent::new(76.0, 0.24, 1.00, 18.0, 0.030, 0.0, 0.0, 0.0, 0.0, 0.06, 0.05),
            NoteEvent::new(71.0, 0.36, 0.99, 12.0, 0.025, 0.0, -0.08, 0.0, 0.0, 0.28, 0.09),
        ]);
    }

    score.extend_from_slice(&[
        NoteEvent::fast(74.0, 0.09, 0.00, -40.0),
        NoteEvent::fast(76.0, 0.09, 0.08, 0.0),
        NoteEvent::fast(79.0, 0.16, 0.10, -25.0),
        NoteEvent::fast(76.0, 0.09, 0.08, 0.0),
        NoteEvent::fast(79.0, 0.09, 0.08, 0.0),
        NoteEvent::fast(76.0, 0.09, 0.08, 0.0),
        NoteEvent::new(79.0, 0.32, 1.02, -35.0, 0.045, 0.08, 0.0, 0.45, 0.0, 0.14, 0.06),
        NoteEvent::new(76.0, 0.10, 1.01, -50.0, 0.035, 0.0, 0.0, 0.0, 0.0, 0.07, 0.03),
        NoteEvent::new(79.0, 0.10, 1.02, -55.0, 0.035, 0.0, 0.0, 0.0, 0.0, 0.07, 0.03),
        NoteEvent::new(79.0, 0.24, 1.02, -45.0, 0.040, 0.0, -0.18, 0.0, 0.0, 0.24, 0.07),
    ]);

    score.extend_from_slice(&[
        NoteEvent::new(69.0, 0.16, 1.00, -65.0, 0.055, 0.0, 0.0, 0.0, 0.0, 0.05, 0.04),
        NoteEvent::new(74.0, 0.16, 1.01, -55.0, 0.045, 0.0, 0.0, 0.0, 0.0, 0.05, 0.04),
        NoteEvent::new(76.0, 0.22, 1.02, -45.0, 0.045, 0.0, 0.0, 0.0, 0.0, 0.04, 0.04),
        NoteEvent::new(79.0, 0.92, 1.03, -75.0, 0.085, 0.0, -0.45, 0.50, 0.04, 0.30, 0.14),
    ]);

    // =========================================================================
    // 第四段：百鸟朝凤高潮再现与穿云收尾
    // =========================================================================
    score.extend_from_slice(&[
        NoteEvent::fast(74.0, s, 0.00, -20.0),
        NoteEvent::fast(74.0, s, 0.20, 0.0),
        NoteEvent::fast(76.0, s, 0.16, 0.0),
        NoteEvent::fast(79.0, e, 0.16, -24.0),
        NoteEvent::fast(76.0, s, 0.14, 0.0),
        NoteEvent::fast(74.0, s, 0.14, 0.0),
        NoteEvent::fast(71.0, s, 0.12, 0.0),
        NoteEvent::fast(74.0, e, 0.15, -18.0),
        NoteEvent::fast(76.0, s, 0.16, 0.0),
        NoteEvent::fast(79.0, s, 0.16, -20.0),
        NoteEvent::fast(76.0, s, 0.14, 0.0),
        NoteEvent::fast(74.0, s, 0.14, 0.0),
        NoteEvent::fast(71.0, s, 0.12, 0.0),
        NoteEvent::fast(69.0, s, 0.12, 0.0),
        NoteEvent::fast(67.0, e, 0.14, 0.0),
        NoteEvent::fast(64.0, e, 0.12, 16.0),
        NoteEvent::fast(62.0, q, 0.16, -25.0),
        NoteEvent::fast(69.0, e, 0.16, -38.0),
        NoteEvent::fast(74.0, e, 0.16, -32.0),
        NoteEvent::fast(76.0, e, 0.14, -20.0),
        NoteEvent::new(79.0, 1.05, 1.03, -35.0, 0.055, 0.10, 0.0, 0.45, 0.055, 0.0, 0.08),
        NoteEvent::grace(76.0, 0.040),
        NoteEvent::new(74.0, 1.45, 1.03, 0.0, 0.0, 0.00, 0.0, 0.0, 0.055, 0.45, 0.18),
    ]);

    // 28 维 CMA-ES 整曲 HL 拟合最优演奏技巧与气息粒度参数（best_loss=16.08）
    let b_low: f32 = 0.66798;
    let b_mid: f32 = 0.66706;
    let b_high: f32 = 0.66215;
    let atk_s_fast: f32 = 0.01652;
    let atk_push_amp: f32 = 0.01468;
    let atk_push_s: f32 = 0.06274;
    let micro_breath_amp: f32 = 0.03736;
    let sustain_arch_amp: f32 = 0.02993;

    let tongue_dip_scale: f32 = 1.30648;
    let tongue_s_frac: f32 = 0.20866;
    let tongue_asym: f32 = 0.25860;
    let finger_lead_s: f32 = -0.00168;
    let pre_dip_s: f32 = 0.02115;
    let pre_dip_depth: f32 = 0.15640;
    let scoop_scale: f32 = 1.02830;
    let scoop_s_scale: f32 = 0.88023;
    let rel_s_scale: f32 = 1.16564;
    let grace_breath_scale: f32 = 0.98849;

    let vib_rate_hz: f32 = 6.36738;
    let vib_pm_scale: f32 = 1.05690;
    let vib_cents: f32 = 19.76;
    let flutter_scale: f32 = 1.00623;
    let bend_scale: f32 = 0.73020;

    let mut out: Vec<f32> = Vec::with_capacity(FS * 28);
    let mut fresh_attack = true;
    let mut t_global = 0.0_f32;
    let mut prev_f0 = midi_hz(score[0].midi);
    let mut prev_holes = holes_for_midi(score[0].midi);

    for (idx, ev) in score.iter().enumerate() {
        let n = (ev.dur_s * FS_F) as usize;
        let f0 = midi_hz(ev.midi);
        let holes = holes_for_midi(ev.midi);
        let next_ev = score.get(idx + 1);
        let next_f0 = next_ev.map(|ne| midi_hz(ne.midi)).unwrap_or(f0);
        let next_holes = next_ev.map(|ne| holes_for_midi(ne.midi)).unwrap_or(holes);
        let next_tongued = next_ev
            .map(|ne| ev.gap_after_s <= 0.0 && ne.tongue_dip > 0.0 && !ne.is_grace)
            .unwrap_or(false);

        let reg_b = register_breath(ev.midi, b_low, b_mid, b_high);
        let g_scale = if ev.is_grace { grace_breath_scale } else { 1.0 };
        let breath = (reg_b * ev.breath_scale * g_scale).clamp(0.60, 0.77);

        let atk_s = if ev.dur_s < 0.14 {
            atk_s_fast.min(ev.dur_s * 0.35)
        } else {
            (atk_s_fast * 1.15).min(0.055)
        };
        let t_dip = (ev.tongue_dip * tongue_dip_scale).clamp(0.0, 0.36);
        let tongue_s = (ev.dur_s * tongue_s_frac).clamp(0.010, 0.036);
        let has_rel = ev.gap_after_s > 0.0;
        let rel_s = (ev.rel_s * rel_s_scale).min(ev.dur_s * 0.55);
        let sc_cents = ev.scoop_cents * scoop_scale;
        let sc_s = (ev.scoop_s * scoop_s_scale).min(ev.dur_s * 0.55);

        for i in 0..n {
            let t = i as f32 / FS_F;
            let t_rem = ev.dur_s - t;
            let u = i as f32 / n.max(1) as f32;
            t_global += 1.0 / FS_F;

            let env_atk = if fresh_attack {
                let au = (t / atk_s.max(0.008)).clamp(0.0, 1.0);
                let rise = 0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au);
                let push_end = atk_s + atk_push_s;
                let push = if t < push_end && atk_push_amp > 0.0 {
                    let pu = ((t - atk_s).max(0.0) / atk_push_s.max(0.005)).clamp(0.0, 1.0);
                    1.0 + atk_push_amp * (1.0 - pu) * rise
                } else {
                    1.0
                };
                rise * push
            } else if t_dip > 0.0 && t < tongue_s {
                let tu = (t / tongue_s).clamp(0.0, 1.0);
                let peak = tongue_asym.clamp(0.20, 0.80);
                let dip_shape = if tu < peak {
                    libm::sinf(0.5 * core::f32::consts::PI * (tu / peak))
                } else {
                    libm::cosf(0.5 * core::f32::consts::PI * ((tu - peak) / (1.0 - peak)))
                };
                1.0 - t_dip * dip_shape
            } else if t_dip > 0.0 && t < tongue_s + 0.028 {
                let pu = ((t - tongue_s) / 0.028).clamp(0.0, 1.0);
                1.0 + 0.5 * atk_push_amp * (1.0 - pu)
            } else {
                1.0
            };

            let pre_dip = if next_tongued && t_rem < pre_dip_s && ev.dur_s > 0.06 {
                let pd_u = (1.0 - t_rem / pre_dip_s.max(0.003)).clamp(0.0, 1.0);
                1.0 - pre_dip_depth * (0.5 - 0.5 * libm::cosf(core::f32::consts::PI * pd_u))
            } else {
                1.0
            };

            let env_rel = if has_rel && t_rem < rel_s {
                let ru = (t_rem / rel_s.max(0.015)).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };

            let (f0_base, holes_eff) = if !fresh_attack && finger_lead_s < 0.0 && t < (-finger_lead_s) {
                (prev_f0, prev_holes)
            } else if next_tongued && finger_lead_s > 0.0 && t_rem < finger_lead_s {
                (next_f0, next_holes)
            } else {
                (f0, holes)
            };

            let scoop_ratio = if sc_cents != 0.0 && sc_s > 0.0 && t < sc_s {
                let su = (t / sc_s).clamp(0.0, 1.0);
                let curve = (1.0 - su) * (1.0 - su);
                libm::powf(2.0, (sc_cents * curve) / 1200.0)
            } else {
                1.0
            };

            let arch = if ev.dur_s >= 0.30 {
                1.0 + sustain_arch_amp * libm::sinf(core::f32::consts::PI * u) * env_rel
            } else {
                1.0
            };
            let grain = micro_breath_amp
                * (0.50 * libm::sinf(2.0 * core::f32::consts::PI * 1.73 * t_global)
                    + 0.33 * libm::sinf(2.0 * core::f32::consts::PI * 4.17 * t_global + 1.1)
                    + 0.17 * libm::sinf(2.0 * core::f32::consts::PI * 11.3 * t_global + 2.4));
            let micro_mod = 1.0 + grain * env_rel;

            let vib_s = if ev.vib_depth > 0.0 && ev.bend_end == 0.0 && ev.dur_s >= 0.45 {
                let vib_ramp = ((u - 0.18).max(0.0) / 0.24).min(1.0);
                libm::sinf(2.0 * core::f32::consts::PI * vib_rate_hz * t) * vib_ramp
            } else {
                0.0
            };
            let vib_pm = 1.0 + (ev.vib_depth * vib_pm_scale) * vib_s;
            let vib_pitch = libm::powf(2.0, (vib_cents * vib_s) / 1200.0);

            let bend = if ev.bend_end != 0.0 && u > 0.40 {
                let bu = ((u - 0.40) / 0.45).min(1.0);
                let mut b = (ev.bend_end * bend_scale) * bu * bu * (3.0 - 2.0 * bu);
                if !has_rel && t_rem < 0.04 {
                    b *= (t_rem / 0.04).clamp(0.0, 1.0);
                }
                b.clamp(-0.85, 0.25)
            } else {
                0.0
            };

            let flut = if ev.flutter > 0.0 && u > 0.12 && u < 0.88 {
                (ev.flutter * flutter_scale).clamp(0.0, 0.95)
            } else {
                0.0
            };

            let pm_val = (breath * env_atk * pre_dip * env_rel * arch * micro_mod * vib_pm)
                .clamp(0.0, 0.80);

            let ctrl = SuonaControl {
                breath_pressure: pm_val,
                fingering_hz: (f0_base * scoop_ratio * vib_pitch).clamp(140.0, 2200.0),
                open_holes: holes_eff,
                lip_bend: bend,
                vocal_formant_hz: 960.0 + 300.0 * bend,
                flutter: flut,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
        }

        prev_f0 = f0;
        prev_holes = holes;

        if ev.gap_after_s > 0.0 {
            let n_gap = (ev.gap_after_s * FS_F) as usize;
            let ctrl = SuonaControl {
                breath_pressure: 0.0,
                fingering_hz: f0,
                open_holes: holes,
                lip_bend: 0.0,
                vocal_formant_hz: 960.0,
                flutter: 0.0,
            };
            for _ in 0..n_gap {
                t_global += 1.0 / FS_F;
                let (l, r) = eng.tick(&ctrl);
                out.push(0.5 * (l + r));
            }
            fresh_attack = true;
        } else {
            fresh_attack = false;
        }
    }

    apply_hall_mono(&mut out, 1.85, 4200.0, 0.22, 2.0);
    let out_path = out_dir.join("suona_bainiao_chaofeng_hl_mono.wav");
    write_wav_mono_16(&out_path, &out, FS as u32);
    println!(
        "Rendered {} ({:.2}s, mono)",
        out_path.display(),
        out.len() as f32 / FS_F
    );
}
