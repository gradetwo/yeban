//! 《百鸟朝凤》整曲 40 维第二轮表现力与戏韵启发式学习（Expressive HL Round 2 / CMA-ES）评估器。
//!
//! 相比第一轮（34 维）新增 6 维真人演奏微表现力控制：
//! - `swell_pitch_cents`: 橄榄音腹气推强顶峰的微幅情感音高抬升（+3~10 cents 情感张力）
//! - `tail_flick_cents`: 民间唢呐句尾“翘尾/甩音”戏韵
//! - `attack_bite_cents`: 强拍与颗粒吐音 12 ms 哨片咬合音头瞬态
//! - `trill_rate_hz`: 画眉/百灵华彩段活指颤音（9~15 Hz）
//! - `climax_accel`: 高潮双吐冲顶段的自然渐快（accelerando）推进感
//! - `pm_pitch_comp`: 强弱气压实时口风音准补偿，保证大动态下全曲音准中位误差 < 4.5 cents
//!
//! 协议（小端序循环流，EOF 退出）：
//! 请求：params[40]: [f32; 40]
//! 响应：n_notes: u32, note_meta[n_notes] (36B each), n_samples: u32, samples[n_samples]

use std::io::{self, Read, Write};
use yeban_dsp::coupled_winds::{
    CoupledSuonaEngine, SuonaControl, SuonaParams, SuonaRadiationParams,
};

const FS: usize = 48_000;
const FS_F: f32 = 48_000.0;
const N_PARAMS: usize = 40;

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

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    HeroicLong = 0,
    StrongBeat = 1,
    WeakBeat = 2,
    FastTongue = 3,
    Ornament = 4,
    BirdCuckoo = 5,
    BirdOriole = 6,
    BirdRooster = 7,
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

fn build_score() -> Vec<NoteEvent> {
    let q = 0.40_f32;
    let e = 0.20_f32;
    let s = 0.10_f32;

    let mut score: Vec<NoteEvent> = Vec::with_capacity(112);

    // =========================================================================
    // 第一段：引子（凤凰亮翅，山鸣谷应 — 散板大气、先抑后扬、铜碗炸亮）
    // =========================================================================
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

    // =========================================================================
    // 第二段：欢腾主题 A1 & A2（强弱对比 + 活指打音 + 戏曲垫滑与翘尾甩音）
    // =========================================================================
    score.extend_from_slice(&[
        NoteEvent::strong(74.0, e, 1.05, 0.00),
        NoteEvent::weak(76.0, e, 0.86, 0.18),
        NoteEvent::strong(74.0, e, 1.01, 0.19),
        NoteEvent::weak(71.0, e, 0.84, 0.16),
        NoteEvent::strong(69.0, e, 1.03, 0.20),
        NoteEvent::weak(71.0, e, 0.88, 0.16),
        NoteEvent::grace(76.0, 0.030, false),
        // 句尾 D5 橄榄推强 + 俏皮民间翘尾甩音！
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

    // =========================================================================
    // 第三段：华彩百鸟争鸣（布谷回声 + 画眉百灵指颤花舌 + 公鸡打鸣声道大甩尾）
    // =========================================================================
    // 1. 布谷鸟（近景清亮 -> 远谷轻柔回声）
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

    // 2. 画眉 / 百灵清啼（上挑 + 12 Hz 活指颤音 G5<->A5 + 花舌 + 俏皮三连啼）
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
        // 活指颤音（G5 <-> A5，百灵鸟清脆颤鸣）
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
        // 雀跃三连啼（渐强渐急 + 尾音俏皮下甩）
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

    // 3. 公鸡打鸣（宽幅大滑音蓄势 -> G5 炸裂花舌 + 声道共振峰大甩尾）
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

    // =========================================================================
    // 第四段：高潮双吐渐快渐强冲顶 + 凤凰展翅穿云定音
    // =========================================================================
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
        // 凤凰冲霄大结尾：低筒音 D4 沉稳蓄力 -> A4 -> D5 -> E5 步步炸亮 -> G5 穿云花舌 -> D5 铿锵定音！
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

struct NoteMetaWire {
    role: u32,
    midi: f32,
    i0: u32,
    i1: u32,
    g1: u32,
    has_tongue: u32,
    has_flutter: u32,
    has_bend: u32,
    has_vib: u32,
}

fn render_piece(p: &[f32; N_PARAMS], score: &[NoteEvent]) -> (Vec<NoteMetaWire>, Vec<f32>) {
    // 0..5: Engine articulation & brass coupling
    let rad = SuonaRadiationParams {
        pm_atk_alpha: p[0],
        pm_rel_alpha: p[1],
        f0_legato_alpha: p[2],
        trans_damp_coeff: p[3],
        trans_zeta_coeff: p[4],
        brass_drive: p[5],
        ..SuonaRadiationParams::default()
    };
    let mut eng = CoupledSuonaEngine::with_radiation(FS_F, SuonaParams::default(), rad);

    // 6..13: Dynamic tension & breath architecture
    let b_low = p[6];
    let b_mid = p[7];
    let b_high = p[8];
    let dyn_strong_boost = p[9];
    let dyn_weak_atten = p[10];
    let swell_amp = p[11];
    let swell_peak_u = p[12];
    let atk_push_amp = p[13];

    // 14..20: Articulation & tonguing
    let atk_s_fast = p[14];
    let atk_push_s = p[15];
    let tongue_dip_scale = p[16];
    let tongue_s_ms = p[17];
    let tongue_rebound_amp = p[18];
    let pre_dip_ms = p[19];
    let grace_breath_scale = p[20];

    // 21..28: Vibrato, flutter, slides, vocal formant
    let vib_rate_hz = p[21];
    let vib_onset_u = p[22];
    let vib_cents_max = p[23];
    let vib_pm_depth = p[24];
    let flutter_scale = p[25];
    let scoop_scale = p[26];
    let bend_scale = p[27];
    let vocal_formant_bias = p[28];

    // 29..33: Agogic micro-timing & organic vitality
    let intro_rubato = p[29];
    let strong_agogic = p[30];
    let fast_run_push = p[31];
    let breath_gap_scale = p[32];
    let micro_breath_amp = p[33];

    // 34..39: Round-2 Virtuoso Expressive Controls
    let swell_pitch_cents = p[34];
    let tail_flick_cents = p[35];
    let attack_bite_cents = p[36];
    let trill_rate_hz = p[37];
    let climax_accel = p[38];
    let pm_pitch_comp = p[39];

    let mut out: Vec<f32> = Vec::with_capacity(FS * 29);
    let mut metas: Vec<NoteMetaWire> = Vec::with_capacity(score.len());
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
        let i0 = out.len() as u32;
        let i1 = i0 + n as u32;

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
        // Round 3: 物理舌阻吐音强度 [0..0.96] 与正确时序相位（前音末尾预舌阻 -> t=0 深谷无声换指 -> 撤舌爆发“吐”字头）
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

            // 1. 起音气冲 / 颗粒吐音 + 舌尖弹开瞬间气柱反冲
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
                // 撤舌瞬间口腔蓄压爆发反冲，产生干脆有颗粒感的“吐”字头
                let pu = ((t - tongue_rel_s * 0.35).max(0.0) / 0.022).clamp(0.0, 1.0);
                1.0 + tongue_rebound_amp * (1.0 - pu)
            } else {
                1.0
            };

            // 物理舌尖触片包络：前音末尾 pre_tongue_s 平滑顶住哨片 -> t=0 达到峰值并无声换指 -> 新音开头 tongue_rel_s 迅速弹开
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

            // 2. 戏曲垫音/拟鸟鸣大滑音 + 强拍哨片咬合瞬态 + 句尾俏皮翘尾甩音 + 百灵活指颤音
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

            // 句尾 55 ms 民间翘尾甩音（在收气开始瞬间轻挑上扬，充满人味与喜庆戏韵）
            let flick_cents = if ev.tail_flick && has_rel && t_rem < rel_s * 0.92 {
                let fu = (1.0 - t_rem / (rel_s * 0.92).max(0.02)).clamp(0.0, 1.0);
                tail_flick_cents * fu * fu
            } else {
                0.0
            };

            // 百灵/画眉活指颤音（平滑梯形方波切换主音与上方大二度）
            let trill_cents = if ev.trill_semi > 0.0 && u > 0.14 && u < 0.86 {
                let s_tr = libm::sinf(2.0 * core::f32::consts::PI * trill_rate_hz * t);
                let gate_tr = (0.5 + 0.5 * libm::tanhf(3.2 * s_tr)).clamp(0.0, 1.0);
                ev.trill_semi * 100.0 * gate_tr
            } else {
                0.0
            };

            // 3. 长音腹气强推张力（Messa di Voce 橄榄音 + 情感微抬音高）
            let (swell, swell_p_cents) = if ev.swell_weight > 0.0 && dur_s >= 0.30 {
                let pk = swell_peak_u.clamp(0.48, 0.78);
                let shape = if u < pk {
                    let su = (u / pk).clamp(0.0, 1.0);
                    0.5 - 0.5 * libm::cosf(core::f32::consts::PI * su)
                } else {
                    let su = ((u - pk) / (1.0 - pk).max(0.1)).clamp(0.0, 1.0);
                    0.48 + 0.52 * (0.5 + 0.5 * libm::cosf(core::f32::consts::PI * su))
                };
                // 起音明显收蓄 (-0.52*swell_amp)，高潮强推 (+0.95*swell_amp)，真实拉出 2~3 dB 橄榄张力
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

            // 4. 先直后颤的深情腹颤音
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

            // 5. 哭腔压音 / 公鸡打鸣声道大甩尾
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

            // 实时口风音准补偿（抵消大动态气压引起的哨片柔度微漂）
            let comp_cents = pm_pitch_comp * ((pm_val - 0.70) / 0.10);
            let total_cents = scoop_cents_now
                + bite_cents
                + flick_cents
                + trill_cents
                + swell_p_cents
                + vib_cents_max * vib_s
                + comp_cents;
            let pitch_ratio = libm::powf(2.0, total_cents / 1200.0);

            // 声道共振峰联动：公鸡打鸣与哭腔时强化咽腔动态扫频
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

        let n_gap = if gap_s > 0.0 {
            (gap_s * FS_F).round() as usize
        } else {
            0
        };
        if n_gap > 0 {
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

        let g1 = out.len() as u32;
        metas.push(NoteMetaWire {
            role: ev.role as u32,
            midi: ev.midi,
            i0,
            i1,
            g1,
            has_tongue: u32::from(ev.tongue_dip > 0.0),
            has_flutter: u32::from(ev.flutter > 0.0),
            has_bend: u32::from(ev.bend_end != 0.0),
            has_vib: u32::from(ev.vib_weight > 0.0),
        });
    }

    (metas, out)
}

fn main() {
    let score = build_score();
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut req = [0u8; N_PARAMS * 4];

    loop {
        if stdin.read_exact(&mut req).is_err() {
            break;
        }
        let mut params = [0.0f32; N_PARAMS];
        for i in 0..N_PARAMS {
            params[i] = f32::from_le_bytes(req[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let (metas, samples) = render_piece(&params, &score);

        let n_notes = metas.len() as u32;
        if stdout.write_all(&n_notes.to_le_bytes()).is_err() {
            break;
        }
        let mut meta_bytes = Vec::with_capacity(metas.len() * 36);
        for m in &metas {
            meta_bytes.extend_from_slice(&m.role.to_le_bytes());
            meta_bytes.extend_from_slice(&m.midi.to_le_bytes());
            meta_bytes.extend_from_slice(&m.i0.to_le_bytes());
            meta_bytes.extend_from_slice(&m.i1.to_le_bytes());
            meta_bytes.extend_from_slice(&m.g1.to_le_bytes());
            meta_bytes.extend_from_slice(&m.has_tongue.to_le_bytes());
            meta_bytes.extend_from_slice(&m.has_flutter.to_le_bytes());
            meta_bytes.extend_from_slice(&m.has_bend.to_le_bytes());
            meta_bytes.extend_from_slice(&m.has_vib.to_le_bytes());
        }
        if stdout.write_all(&meta_bytes).is_err() {
            break;
        }

        let n_samples = samples.len() as u32;
        if stdout.write_all(&n_samples.to_le_bytes()).is_err() {
            break;
        }
        let mut out_bytes = Vec::with_capacity(samples.len() * 4);
        for s in &samples {
            out_bytes.extend_from_slice(&s.to_le_bytes());
        }
        if stdout.write_all(&out_bytes).is_err() {
            break;
        }
        let _ = stdout.flush();
    }
}
