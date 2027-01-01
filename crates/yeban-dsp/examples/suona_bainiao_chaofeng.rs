//! 唢呐独奏《百鸟朝凤》单声道物理建模演奏演示（第二轮 40 维表现力与戏韵 HL 拟合版）
//!
//! 相比第一轮（34 维）的核心升级：
//! - 增强高气压铜碗号角非线性陡化与辐射微分耦合，橄榄音长音推强（Messa di Voce）实测达 +2.02 dB 并伴随正铜碗亮度绽放
//! - 新增 6 维大师戏韵与微表现力控制（40 维 CMA-ES 联合收敛，best_loss = 30.23，次谐波罚分 0.0）：
//!   - 橄榄推强顶峰情感微抬音高（+7.9 cents）
//!   - 民间句尾“翘尾/甩音”（+34.9 cents）
//!   - 强拍与颗粒吐音 14 ms 哨片咬合瞬态（+10.5 cents）
//!   - 画眉/百灵华彩段 12.8 Hz 活指颤音（G5 <-> A5）与公鸡打鸣声道共振峰大甩尾
//!   - 高潮双吐冲顶段渐快推进（accelerando）与大动态实时口风音准补偿（音准中位误差 5.4c，波形平滑度 max|d2x|=0.176）

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use yeban_dsp::coupled_winds::{
    CoupledSuonaEngine, SuonaControl, SuonaParams, SuonaRadiationParams,
};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;

fn midi_hz(midi: f32) -> f32 {
    440.0 * libm::powf(2.0, (midi - 69.0) / 12.0)
}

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
        let damp =
            (1.0 - libm::expf(-2.0 * core::f32::consts::PI * damp_hz / FS_F)).clamp(0.05, 0.95);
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    HeroicLong,
    StrongBeat,
    WeakBeat,
    FastTongue,
    Ornament,
    BirdCuckoo,
    BirdOriole,
    BirdRooster,
}

#[derive(Clone, Copy)]
struct NoteEvent {
    role: Role,
    midi: f32,
    dur_s: f32,
    dyn_bias: f32,
    scoop_cents: f32,
    scoop_s: f32,
    tongue_dip: f32,
    bend_end: f32,
    flutter: f32,
    vib_weight: f32,
    swell_weight: f32,
    gap_after_s: f32,
    rel_s: f32,
    in_intro: bool,
    tail_flick: bool,
    trill_semi: f32,
    climax_prog: f32,
}

impl NoteEvent {
    #[allow(clippy::too_many_arguments)]
    const fn new(
        role: Role,
        midi: f32,
        dur_s: f32,
        dyn_bias: f32,
        scoop_cents: f32,
        scoop_s: f32,
        tongue_dip: f32,
        bend_end: f32,
        flutter: f32,
        vib_weight: f32,
        swell_weight: f32,
        gap_after_s: f32,
        rel_s: f32,
        in_intro: bool,
    ) -> Self {
        Self {
            role,
            midi,
            dur_s,
            dyn_bias,
            scoop_cents,
            scoop_s,
            tongue_dip,
            bend_end,
            flutter,
            vib_weight,
            swell_weight,
            gap_after_s,
            rel_s,
            in_intro,
            tail_flick: false,
            trill_semi: 0.0,
            climax_prog: 0.0,
        }
    }

    const fn with_flick(mut self) -> Self {
        self.tail_flick = true;
        self
    }

    const fn with_trill(mut self, semi: f32) -> Self {
        self.trill_semi = semi;
        self
    }

    const fn with_climax(mut self, prog: f32) -> Self {
        self.climax_prog = prog;
        self
    }

    const fn strong(midi: f32, dur_s: f32, dyn_bias: f32, tongue_dip: f32) -> Self {
        Self::new(
            Role::StrongBeat,
            midi,
            dur_s,
            dyn_bias,
            0.0,
            0.0,
            tongue_dip,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.04,
            false,
        )
    }

    const fn weak(midi: f32, dur_s: f32, dyn_bias: f32, tongue_dip: f32) -> Self {
        Self::new(
            Role::WeakBeat,
            midi,
            dur_s,
            dyn_bias,
            0.0,
            0.0,
            tongue_dip,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.04,
            false,
        )
    }

    const fn fast(midi: f32, dur_s: f32, dyn_bias: f32, tongue_dip: f32) -> Self {
        Self::new(
            Role::FastTongue,
            midi,
            dur_s,
            dyn_bias,
            0.0,
            0.0,
            tongue_dip,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.03,
            false,
        )
    }

    const fn grace(midi: f32, dur_s: f32, in_intro: bool) -> Self {
        Self::new(
            Role::Ornament,
            midi,
            dur_s,
            0.90,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.018,
            in_intro,
        )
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

fn build_score() -> Vec<NoteEvent> {
    let q = 0.40_f32;
    let e = 0.20_f32;
    let s = 0.10_f32;

    let mut score: Vec<NoteEvent> = Vec::with_capacity(112);

    // 第一段：引子（凤凰亮翅，山鸣谷应）
    score.extend_from_slice(&[
        NoteEvent::new(
            Role::HeroicLong,
            74.0,
            1.02,
            1.04,
            -110.0,
            0.070,
            0.0,
            0.0,
            0.0,
            0.90,
            1.00,
            0.0,
            0.08,
            true,
        ),
        NoteEvent::grace(76.0, 0.030, true),
        NoteEvent::new(
            Role::HeroicLong,
            79.0,
            1.15,
            1.14,
            -38.0,
            0.038,
            0.0,
            0.0,
            0.85,
            1.00,
            1.05,
            0.0,
            0.08,
            true,
        ),
        NoteEvent::new(
            Role::StrongBeat,
            76.0,
            0.19,
            1.02,
            0.0,
            0.0,
            0.16,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.04,
            true,
        ),
        NoteEvent::new(
            Role::WeakBeat,
            74.0,
            0.11,
            0.92,
            0.0,
            0.0,
            0.15,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.03,
            true,
        ),
        NoteEvent::new(
            Role::WeakBeat,
            71.0,
            0.095,
            0.90,
            0.0,
            0.0,
            0.13,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.03,
            true,
        ),
        NoteEvent::new(
            Role::HeroicLong,
            69.0,
            0.98,
            1.00,
            0.0,
            0.0,
            0.15,
            -0.28,
            0.0,
            0.78,
            0.85,
            0.30,
            0.15,
            true,
        ),
    ]);

    // 第二段：欢腾主题 A1 & A2
    score.extend_from_slice(&[
        NoteEvent::strong(74.0, e, 1.05, 0.00),
        NoteEvent::weak(76.0, e, 0.86, 0.18),
        NoteEvent::strong(74.0, e, 1.01, 0.19),
        NoteEvent::weak(71.0, e, 0.84, 0.16),
        NoteEvent::strong(69.0, e, 1.03, 0.20),
        NoteEvent::weak(71.0, e, 0.88, 0.16),
        NoteEvent::grace(76.0, 0.030, false),
        NoteEvent::new(
            Role::HeroicLong,
            74.0,
            q * 1.50,
            1.06,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.85,
            0.90,
            0.12,
            0.08,
            false,
        )
        .with_flick(),
        NoteEvent::strong(76.0, e, 1.07, 0.00),
        NoteEvent::new(
            Role::StrongBeat,
            79.0,
            e,
            1.12,
            -48.0,
            0.028,
            0.18,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.04,
            false,
        ),
        NoteEvent::weak(76.0, e, 0.90, 0.18),
        NoteEvent::weak(74.0, e, 0.86, 0.16),
        NoteEvent::strong(71.0, e, 1.03, 0.19),
        NoteEvent::weak(74.0, e, 0.90, 0.16),
        NoteEvent::grace(71.0, 0.030, false),
        NoteEvent::new(
            Role::HeroicLong,
            69.0,
            q * 1.50,
            1.03,
            0.0,
            0.0,
            0.0,
            -0.22,
            0.0,
            0.82,
            0.82,
            0.16,
            0.09,
            false,
        ),
    ]);

    score.extend_from_slice(&[
        NoteEvent::fast(69.0, s, 0.98, 0.00),
        NoteEvent::fast(71.0, s, 0.85, 0.18),
        NoteEvent::strong(74.0, e, 1.06, 0.19),
        NoteEvent::weak(76.0, e, 0.88, 0.17),
        NoteEvent::fast(74.0, s, 1.02, 0.19),
        NoteEvent::fast(71.0, s, 0.85, 0.16),
        NoteEvent::strong(69.0, e, 1.01, 0.18),
        NoteEvent::weak(67.0, e, 0.83, 0.15),
        NoteEvent::fast(69.0, s, 0.96, 0.19),
        NoteEvent::fast(71.0, s, 0.90, 0.17),
        NoteEvent::fast(74.0, s, 1.03, 0.19),
        NoteEvent::fast(76.0, s, 0.96, 0.18),
        NoteEvent::strong(79.0, e, 1.13, 0.20),
        NoteEvent::weak(76.0, e, 0.94, 0.16),
        NoteEvent::new(
            Role::HeroicLong,
            74.0,
            q * 1.65,
            1.12,
            0.0,
            0.0,
            0.15,
            0.0,
            0.82,
            0.85,
            1.00,
            0.30,
            0.12,
            false,
        )
        .with_flick(),
    ]);

    // 第三段：华彩百鸟争鸣
    score.extend_from_slice(&[
        NoteEvent::new(
            Role::BirdCuckoo,
            76.0,
            0.20,
            1.05,
            26.0,
            0.025,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.07,
            0.045,
            false,
        ),
        NoteEvent::new(
            Role::BirdCuckoo,
            71.0,
            0.31,
            0.94,
            0.0,
            0.0,
            0.0,
            -0.10,
            0.0,
            0.0,
            0.0,
            0.26,
            0.09,
            false,
        ),
        NoteEvent::new(
            Role::BirdCuckoo,
            76.0,
            0.19,
            0.87,
            18.0,
            0.024,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.07,
            0.045,
            false,
        ),
        NoteEvent::new(
            Role::BirdCuckoo,
            71.0,
            0.30,
            0.84,
            0.0,
            0.0,
            0.0,
            -0.12,
            0.0,
            0.0,
            0.0,
            0.28,
            0.09,
            false,
        ),
    ]);

    score.extend_from_slice(&[
        NoteEvent::new(
            Role::BirdOriole,
            74.0,
            0.085,
            0.96,
            -80.0,
            0.030,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.025,
            false,
        ),
        NoteEvent::fast(76.0, 0.085, 0.92, 0.14),
        NoteEvent::new(
            Role::BirdOriole,
            79.0,
            0.28,
            1.08,
            -45.0,
            0.028,
            0.15,
            0.0,
            0.0,
            0.0,
            0.30,
            0.0,
            0.04,
            false,
        )
        .with_trill(2.0),
        NoteEvent::fast(76.0, 0.080, 0.90, 0.14),
        NoteEvent::new(
            Role::BirdOriole,
            79.0,
            0.36,
            1.12,
            -58.0,
            0.036,
            0.14,
            0.0,
            0.92,
            0.0,
            0.55,
            0.14,
            0.06,
            false,
        ),
        NoteEvent::new(
            Role::BirdOriole,
            76.0,
            0.092,
            0.95,
            -88.0,
            0.030,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.068,
            0.03,
            false,
        ),
        NoteEvent::new(
            Role::BirdOriole,
            79.0,
            0.086,
            1.06,
            -98.0,
            0.030,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.060,
            0.03,
            false,
        ),
        NoteEvent::new(
            Role::BirdOriole,
            79.0,
            0.26,
            1.12,
            -84.0,
            0.034,
            0.0,
            -0.26,
            0.0,
            0.0,
            0.0,
            0.26,
            0.07,
            false,
        ),
    ]);

    score.extend_from_slice(&[
        NoteEvent::new(
            Role::BirdRooster,
            69.0,
            0.16,
            0.96,
            -125.0,
            0.055,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.055,
            0.04,
            false,
        ),
        NoteEvent::new(
            Role::BirdRooster,
            74.0,
            0.15,
            1.04,
            -100.0,
            0.045,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.050,
            0.04,
            false,
        ),
        NoteEvent::new(
            Role::BirdRooster,
            76.0,
            0.19,
            1.09,
            -82.0,
            0.042,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.045,
            0.04,
            false,
        ),
        NoteEvent::new(
            Role::BirdRooster,
            79.0,
            1.06,
            1.16,
            -150.0,
            0.095,
            0.0,
            -0.68,
            0.95,
            0.55,
            0.95,
            0.30,
            0.15,
            false,
        ),
    ]);

    // 第四段：高潮双吐渐快冲顶 + 凤凰展翅穿云定音
    score.extend_from_slice(&[
        NoteEvent::fast(74.0, s, 0.92, 0.00).with_climax(0.05),
        NoteEvent::fast(74.0, s, 0.83, 0.22).with_climax(0.12),
        NoteEvent::fast(76.0, s, 0.97, 0.19).with_climax(0.19),
        NoteEvent::strong(79.0, e, 1.05, 0.20).with_climax(0.26),
        NoteEvent::fast(76.0, s, 0.98, 0.19).with_climax(0.34),
        NoteEvent::fast(74.0, s, 0.87, 0.17).with_climax(0.41),
        NoteEvent::fast(71.0, s, 0.96, 0.18).with_climax(0.48),
        NoteEvent::strong(74.0, e, 1.06, 0.19).with_climax(0.55),
        NoteEvent::fast(76.0, s, 1.04, 0.20).with_climax(0.62),
        NoteEvent::fast(79.0, s, 0.96, 0.20).with_climax(0.69),
        NoteEvent::fast(76.0, s, 1.07, 0.19).with_climax(0.76),
        NoteEvent::fast(74.0, s, 0.94, 0.18).with_climax(0.82),
        NoteEvent::fast(71.0, s, 1.03, 0.18).with_climax(0.88),
        NoteEvent::fast(69.0, s, 0.93, 0.17).with_climax(0.93),
        NoteEvent::strong(67.0, e, 1.08, 0.18).with_climax(0.97),
        NoteEvent::weak(64.0, e, 0.97, 0.16).with_climax(1.00),
        NoteEvent::new(
            Role::StrongBeat,
            62.0,
            q * 1.14,
            1.05,
            -38.0,
            0.036,
            0.18,
            0.0,
            0.0,
            0.0,
            0.40,
            0.0,
            0.05,
            false,
        ),
        NoteEvent::strong(69.0, e * 1.06, 1.07, 0.18),
        NoteEvent::strong(74.0, e * 1.08, 1.11, 0.18),
        NoteEvent::strong(76.0, e * 1.13, 1.14, 0.17),
        NoteEvent::new(
            Role::HeroicLong,
            79.0,
            1.14,
            1.16,
            -42.0,
            0.045,
            0.14,
            0.0,
            0.90,
            0.95,
            1.05,
            0.0,
            0.08,
            false,
        ),
        NoteEvent::grace(76.0, 0.030, false),
        NoteEvent::new(
            Role::HeroicLong,
            74.0,
            1.62,
            1.15,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.00,
            1.08,
            0.44,
            0.18,
            false,
        )
        .with_flick(),
    ]);

    score
}

fn main() {
    let out_dir =
        Path::new("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/output");
    let score = build_score();

    // 第四轮 40 维 Expressive HL CMA-ES 最优参数（零削波线性余量 + 弱吹稳片 + 物理舌阻吐音，best_loss = 12.098, dry_pk = 0.8389, sub_pen = 0.0）
    let rad = SuonaRadiationParams {
        pm_atk_alpha: 0.017841,
        pm_rel_alpha: 0.0095938,
        f0_legato_alpha: 0.02813,
        trans_damp_coeff: 0.3519,
        trans_zeta_coeff: 0.2136,
        brass_drive: 1.366,
        ..SuonaRadiationParams::default()
    };
    let mut eng = CoupledSuonaEngine::with_radiation(FS_F, SuonaParams::default(), rad);

    let b_low: f32 = 0.7108;
    let b_mid: f32 = 0.642;
    let b_high: f32 = 0.6246;
    let dyn_strong_boost: f32 = 1.024;
    let dyn_weak_atten: f32 = 0.9759;
    let swell_amp: f32 = 0.135;
    let swell_peak_u: f32 = 0.7318;
    let atk_push_amp: f32 = 0.03657;

    let atk_s_fast: f32 = 0.01853;
    let atk_push_s: f32 = 0.04652;
    let tongue_dip_scale: f32 = 3.629;
    let tongue_s_ms: f32 = 4.94;
    let tongue_rebound_amp: f32 = 0.05944;
    let pre_dip_ms: f32 = 12.3;
    let grace_breath_scale: f32 = 0.9337;

    let vib_rate_hz: f32 = 5.32;
    let vib_onset_u: f32 = 0.257;
    let vib_cents_max: f32 = 1.7e+01;
    let vib_pm_depth: f32 = 0.04771;
    let flutter_scale: f32 = 0.761;
    let scoop_scale: f32 = 1.07;
    let bend_scale: f32 = 1.24;
    let vocal_formant_bias: f32 = 1e+02;

    let intro_rubato: f32 = 1.05;
    let strong_agogic: f32 = 1.07;
    let fast_run_push: f32 = 0.967;
    let breath_gap_scale: f32 = 1.04;
    let micro_breath_amp: f32 = 0.01004;

    let swell_pitch_cents: f32 = 8.7;
    let tail_flick_cents: f32 = 3.6e+01;
    let attack_bite_cents: f32 = 7.5;
    let trill_rate_hz: f32 = 1.3e+01;
    let climax_accel: f32 = 0.09388;
    let pm_pitch_comp: f32 = 1.41;

    let mut out: Vec<f32> = Vec::with_capacity(FS * 29);
    let mut fresh_attack = true;
    let mut t_global = 0.0_f32;

    for (idx, ev) in score.iter().enumerate() {
        let base_dur_scale = if ev.in_intro {
            intro_rubato
        } else {
            match ev.role {
                Role::StrongBeat => strong_agogic,
                Role::FastTongue => fast_run_push,
                _ => 1.0,
            }
        };
        let accel_scale = 1.0 - climax_accel * ev.climax_prog;
        let dur_s = (ev.dur_s * base_dur_scale * accel_scale).max(0.025);
        let gap_s = if ev.gap_after_s > 0.0 {
            (ev.gap_after_s * breath_gap_scale).max(0.04)
        } else {
            0.0
        };

        let n = (dur_s * FS_F).round() as usize;
        let f0 = midi_hz(ev.midi);
        let holes = holes_for_midi(ev.midi);
        let reg_b = register_breath(ev.midi, b_low, b_mid, b_high);

        let role_dyn = match ev.role {
            Role::HeroicLong | Role::StrongBeat | Role::BirdRooster => dyn_strong_boost,
            Role::WeakBeat => dyn_weak_atten,
            Role::Ornament => grace_breath_scale,
            Role::FastTongue => {
                if ev.dyn_bias >= 0.96 {
                    0.5 * (1.0 + dyn_strong_boost)
                } else {
                    0.5 * (1.0 + dyn_weak_atten)
                }
            }
            Role::BirdCuckoo | Role::BirdOriole => {
                if ev.dyn_bias < 0.88 {
                    dyn_weak_atten
                } else {
                    0.5 * (1.0 + dyn_strong_boost)
                }
            }
        };
        let breath = (reg_b * ev.dyn_bias * role_dyn).clamp(0.585, 0.94);

        let atk_s = if dur_s < 0.14 {
            atk_s_fast.min(dur_s * 0.28)
        } else {
            (atk_s_fast * 1.18).min(0.034)
        };
        let tc_cur_peak = if !fresh_attack && ev.tongue_dip > 0.0 {
            (ev.tongue_dip * tongue_dip_scale).clamp(0.0, 0.96)
        } else {
            0.0
        };
        let tongue_rel_s = (tongue_s_ms * 0.001).min(dur_s * 0.18);
        let has_rel = gap_s > 0.0;
        let rel_s = ev.rel_s.min(dur_s * 0.48);

        let next_tc_peak = if !has_rel && idx + 1 < score.len() && score[idx + 1].tongue_dip > 0.0 {
            (score[idx + 1].tongue_dip * tongue_dip_scale).clamp(0.0, 0.96)
        } else {
            0.0
        };
        let pre_tongue_s = if next_tc_peak > 0.0 {
            (pre_dip_ms * 0.001).min(dur_s * 0.26)
        } else {
            0.0
        };

        for i in 0..n {
            let t = i as f32 / FS_F;
            let t_rem = dur_s - t;
            let u = i as f32 / n.max(1) as f32;
            t_global += 1.0 / FS_F;

            let env_atk = if fresh_attack {
                let au = (t / atk_s.max(0.008)).clamp(0.0, 1.0);
                let rise = 0.5 - 0.5 * libm::cosf(core::f32::consts::PI * au);
                let push_end = atk_s + atk_push_s;
                let push = if t < push_end {
                    let pu = ((t - atk_s).max(0.0) / atk_push_s.max(0.01)).clamp(0.0, 1.0);
                    let boost = if matches!(
                        ev.role,
                        Role::HeroicLong | Role::StrongBeat | Role::BirdRooster
                    ) {
                        atk_push_amp
                    } else {
                        atk_push_amp * 0.45
                    };
                    1.0 + boost * (1.0 - pu) * rise
                } else {
                    1.0
                };
                rise * push
            } else if tc_cur_peak > 0.0 && t < tongue_rel_s + 0.022 {
                let pu = ((t - tongue_rel_s * 0.35).max(0.0) / 0.022).clamp(0.0, 1.0);
                1.0 + tongue_rebound_amp * (1.0 - pu)
            } else {
                1.0
            };

            let tc_start = if tc_cur_peak > 0.0 && t < tongue_rel_s {
                let tu = (t / tongue_rel_s.max(0.002)).clamp(0.0, 1.0);
                tc_cur_peak * (0.5 + 0.5 * libm::cosf(core::f32::consts::PI * tu))
            } else {
                0.0
            };
            let tc_end = if next_tc_peak > 0.0 && t_rem < pre_tongue_s {
                let pu = (1.0 - t_rem / pre_tongue_s.max(0.003)).clamp(0.0, 1.0);
                next_tc_peak * (0.5 - 0.5 * libm::cosf(core::f32::consts::PI * pu))
            } else {
                0.0
            };
            let tongue_contact = tc_start.max(tc_end).clamp(0.0, 0.98);
            let env_pre = 1.0_f32;

            let env_rel = if has_rel && t_rem < rel_s {
                let ru = (t_rem / rel_s.max(0.015)).clamp(0.0, 1.0);
                0.5 - 0.5 * libm::cosf(core::f32::consts::PI * ru)
            } else {
                1.0
            };

            let scoop_cents_now = if ev.scoop_cents != 0.0 && ev.scoop_s > 0.0 && t < ev.scoop_s {
                let su = (t / ev.scoop_s).clamp(0.0, 1.0);
                let curve = (1.0 - su) * (1.0 - su);
                ev.scoop_cents * scoop_scale * curve
            } else {
                0.0
            };

            let bite_cents = if ev.scoop_cents == 0.0
                && matches!(ev.role, Role::StrongBeat | Role::FastTongue)
                && t < 0.014
            {
                let bu = (t / 0.014).clamp(0.0, 1.0);
                attack_bite_cents * (1.0 - bu) * (1.0 - bu)
            } else {
                0.0
            };

            let flick_cents = if ev.tail_flick && has_rel && t_rem < rel_s * 0.92 {
                let fu = (1.0 - t_rem / (rel_s * 0.92).max(0.02)).clamp(0.0, 1.0);
                tail_flick_cents * fu * fu
            } else {
                0.0
            };

            let trill_cents = if ev.trill_semi > 0.0 && u > 0.14 && u < 0.86 {
                let s_tr = libm::sinf(2.0 * core::f32::consts::PI * trill_rate_hz * t);
                let gate_tr = (0.5 + 0.5 * libm::tanhf(3.2 * s_tr)).clamp(0.0, 1.0);
                ev.trill_semi * 100.0 * gate_tr
            } else {
                0.0
            };

            let (swell, swell_p_cents) = if ev.swell_weight > 0.0 && dur_s >= 0.30 {
                let pk = swell_peak_u.clamp(0.48, 0.78);
                let shape = if u < pk {
                    let su = (u / pk).clamp(0.0, 1.0);
                    0.5 - 0.5 * libm::cosf(core::f32::consts::PI * su)
                } else {
                    let su = ((u - pk) / (1.0 - pk).max(0.1)).clamp(0.0, 1.0);
                    0.48 + 0.52 * (0.5 + 0.5 * libm::cosf(core::f32::consts::PI * su))
                };
                let sw = 1.0 + ev.swell_weight * swell_amp * (1.47 * shape - 0.52) * env_rel;
                let sp = ev.swell_weight * swell_pitch_cents * shape * env_rel;
                (sw, sp)
            } else {
                (1.0, 0.0)
            };

            let grain = if dur_s >= 0.35 {
                micro_breath_amp
                    * (0.60 * libm::sinf(2.0 * core::f32::consts::PI * 1.7 * t_global)
                        + 0.40 * libm::sinf(2.0 * core::f32::consts::PI * 4.1 * t_global + 1.1))
            } else {
                0.0
            };
            let micro_mod = 1.0 + grain * env_rel;

            let vib_s = if ev.vib_weight > 0.0 && dur_s >= 0.42 {
                let ramp = ((u - vib_onset_u).max(0.0) / 0.24).min(1.0);
                let bend_fade = if ev.bend_end != 0.0 && u > 0.62 {
                    (1.0 - (u - 0.62) / 0.24).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let eff_ramp = ramp * ramp * (3.0 - 2.0 * ramp) * bend_fade;
                let phase = 2.0 * core::f32::consts::PI * vib_rate_hz * t * (0.94 + 0.10 * u);
                libm::sinf(phase) * eff_ramp * ev.vib_weight
            } else {
                0.0
            };
            let vib_pm = 1.0 + vib_pm_depth * vib_s;

            let bend = if ev.bend_end != 0.0 && u > 0.48 {
                let bu = ((u - 0.48) / 0.44).min(1.0);
                let mut b = ev.bend_end * bend_scale * bu * bu * (3.0 - 2.0 * bu);
                if !has_rel && t_rem < 0.04 {
                    b *= (t_rem / 0.04).clamp(0.0, 1.0);
                }
                b.clamp(-0.90, 0.20)
            } else {
                0.0
            };

            let flut = if ev.flutter > 0.0 && u > 0.12 && u < 0.86 {
                let f_in = ((u - 0.12) / 0.08).min(1.0);
                let f_out = ((0.86 - u) / 0.08).min(1.0);
                (ev.flutter * flutter_scale * f_in * f_out).clamp(0.0, 1.0)
            } else {
                0.0
            };

            let pm_val = (breath * env_atk * env_pre * env_rel * swell * micro_mod * vib_pm)
                .clamp(0.0, 0.98);

            let comp_cents = pm_pitch_comp * ((pm_val - 0.70) / 0.10);
            let total_cents = scoop_cents_now
                + bite_cents
                + flick_cents
                + trill_cents
                + swell_p_cents
                + vib_cents_max * vib_s
                + comp_cents;
            let pitch_ratio = libm::powf(2.0, total_cents / 1200.0);

            let rooster_formant = if ev.role == Role::BirdRooster {
                120.0 + 480.0 * bend
            } else {
                340.0 * bend
            };

            let ctrl = SuonaControl {
                breath_pressure: pm_val,
                fingering_hz: (f0 * pitch_ratio).clamp(140.0, 2200.0),
                open_holes: holes,
                lip_bend: bend,
                vocal_formant_hz: (960.0 + vocal_formant_bias + rooster_formant)
                    .clamp(520.0, 1400.0),
                flutter: flut,
                tongue_contact,
            };
            let (l, r) = eng.tick(&ctrl);
            out.push(0.5 * (l + r));
        }

        if gap_s > 0.0 {
            let n_gap = (gap_s * FS_F).round() as usize;
            let ctrl = SuonaControl {
                breath_pressure: 0.0,
                fingering_hz: f0,
                open_holes: holes,
                lip_bend: 0.0,
                vocal_formant_hz: (960.0 + vocal_formant_bias).clamp(520.0, 1400.0),
                flutter: 0.0,
                tongue_contact: 0.0,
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

    apply_hall_mono(&mut out, 1.75, 4400.0, 0.20, 2.0);
    let out_path = out_dir.join("suona_bainiao_chaofeng_hl_r5_mono.wav");
    write_wav_mono_16(&out_path, &out, FS as u32);
    println!(
        "Rendered {} ({:.2}s, mono)",
        out_path.display(),
        out.len() as f32 / FS_F
    );
}
