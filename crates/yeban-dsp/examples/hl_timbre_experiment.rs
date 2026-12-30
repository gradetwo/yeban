//! 启发式学习（Heuristic Learning）"几百字节参数律"音色发现与实耳 A/B 试听实验。
//!
//! 流程：
//! 1. 对 8 件物理建模原声乐器（60 字节 [`ModalTimbreLaw`]）与 8 件合成器音色（54 字节
//!    [`SynthTimbreGenome`]）运行多轮闭环启发式搜索（每轮并行生成候选 + 48 kHz 实声渲染
//!    + 多目标防作弊声学评分 + 60/54 字节 ASCII 编解码量化校验）；
//! 2. 打印每件乐器基线 vs 演化后声学指标、得分提升与发现的紧凑 ASCII 参数律；
//! 3. 渲染两份 48 kHz / 24-bit 立体声试听 WAV（`/tmp/hl_v2_ab_modal_instruments.wav` 与
//!    `/tmp/hl_v2_ab_synth_genomes.wav`）供实耳试听与频谱验收。

use std::fs::File;
use std::io::{BufWriter, Write};
use std::time::Instant;

use yeban_dsp::modal::{ModalExcitation, ModalModel, ModalParams, ModalVoice};
use yeban_dsp::oscillator::{FACTORY_RECIPES, LfoWave};
use yeban_dsp::polysynth::{LfoTarget, NoteEvent, PolySynth, PolySynthTables};
use yeban_dsp::timbre_law::{
    MODAL_LAW_BYTES, ModalInstrumentVoice, ModalTimbreLaw, SYNTH_GENOME_BYTES, SynthTimbreGenome,
    SynthTimbreStage,
};

const SR: f32 = 48_000.0;
const SR_U32: u32 = 48_000;

/// 确定性 xorshift64* 伪随机数生成器（可复现启发式搜索）。
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn uniform(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / 16_777_216.0
    }

    fn signed(&mut self) -> f32 {
        self.uniform() * 2.0 - 1.0
    }
}

/// 声学分析指标（多目标防作弊评估器输出）。
#[derive(Debug, Clone, Copy)]
struct AcousticMetrics {
    centroid_hz: f32,
    bands: [f32; 6], // <150, 150-400, 400-1k, 1k-2.8k, 2.8k-6k, 6k-14k
    rms: f32,
    peak: f32,
    dc: f32,
    tail_ratio: f32,
    max_d2: f32,
    non_finite: usize,
}

/// 6 频段 DFT 能量分布与谱质心（轻量确定性评估，无需外部 crate）。
fn analyze_signal(samples: &[f32], sr: f32) -> AcousticMetrics {
    let n = samples.len();
    if n == 0 {
        return AcousticMetrics {
            centroid_hz: 0.0,
            bands: [0.0; 6],
            rms: 0.0,
            peak: 0.0,
            dc: 0.0,
            tail_ratio: 0.0,
            max_d2: 0.0,
            non_finite: 0,
        };
    }

    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f32;
    let mut max_d2 = 0.0_f32;
    let mut non_finite = 0_usize;

    let n_early = ((0.180 * sr) as usize).min(n);
    let n_late_start = ((0.420 * sr) as usize).min(n);
    let n_late_end = ((0.850 * sr) as usize).min(n);

    let mut e_early = 0.0_f64;
    let mut e_late = 0.0_f64;

    for i in 0..n {
        let s = samples[i];
        if !s.is_finite() {
            non_finite += 1;
            continue;
        }
        let a = s.abs();
        if a > peak {
            peak = a;
        }
        let p = f64::from(s) * f64::from(s);
        sum += f64::from(s);
        sum_sq += p;
        if i < n_early {
            e_early += p;
        }
        if i >= n_late_start && i < n_late_end {
            e_late += p;
        }
        if i >= 2 && samples[i - 1].is_finite() && samples[i - 2].is_finite() {
            let d2 = (s - 2.0 * samples[i - 1] + samples[i - 2]).abs();
            if d2 > max_d2 {
                max_d2 = d2;
            }
        }
    }

    let rms = (sum_sq / n as f64).sqrt() as f32;
    let dc = (sum / n as f64) as f32;
    let rms_early = (e_early / n_early.max(1) as f64).sqrt() as f32;
    let rms_late = if n_late_end > n_late_start {
        (e_late / (n_late_end - n_late_start) as f64).sqrt() as f32
    } else {
        0.0
    };
    let tail_ratio = if rms_early > 1e-6 {
        (rms_late / rms_early).clamp(0.0, 2.0)
    } else {
        0.0
    };

    // 使用 4096 点 Hann 窗 FFT（从起音后 12 ms 处取窗以同时捕捉瞬态与主体频谱）。
    let fft_n = 4096_usize;
    let start = ((0.012 * sr) as usize).min(n.saturating_sub(fft_n));
    let mut re = vec![0.0_f64; fft_n];
    let mut im = vec![0.0_f64; fft_n];
    let avail = (n - start).min(fft_n);
    for i in 0..avail {
        let w = 0.5 - 0.5 * (core::f32::consts::TAU * i as f32 / fft_n as f32).cos();
        re[i] = f64::from(samples[start + i] * w);
    }
    yeban_dsp::math::fft(&mut re, &mut im, false);

    let mut bands = [0.0_f64; 6];
    let mut num_c = 0.0_f64;
    let mut den_c = 0.0_f64;
    let bin_hz = sr / fft_n as f32;
    for k in 1..(fft_n / 2) {
        let f = k as f32 * bin_hz;
        if f > 14_000.0 {
            break;
        }
        let mag2 = re[k] * re[k] + im[k] * im[k];
        let mag = mag2.sqrt();
        num_c += f64::from(f) * mag;
        den_c += mag;
        let b = if f < 150.0 {
            0
        } else if f < 400.0 {
            1
        } else if f < 1_000.0 {
            2
        } else if f < 2_800.0 {
            3
        } else if f < 6_000.0 {
            4
        } else {
            5
        };
        bands[b] += mag2;
    }
    let total_e: f64 = bands.iter().sum::<f64>().max(1e-18);
    let mut band_norm = [0.0_f32; 6];
    for i in 0..6 {
        band_norm[i] = (bands[i] / total_e) as f32;
    }
    let centroid_hz = if den_c > 1e-12 {
        (num_c / den_c) as f32
    } else {
        0.0
    };

    AcousticMetrics {
        centroid_hz,
        bands: band_norm,
        rms,
        peak,
        dc,
        tail_ratio,
        max_d2,
        non_finite,
    }
}

/// 物理建模乐器的声学目标画像。
struct ModalTarget {
    name: &'static str,
    midi_ref: u8,
    target_centroid_hz: f32,
    target_bands: [f32; 6],
    target_tail_ratio: f32,
    target_vel_centroid_gain: f32, // vel=118 / vel=42 的谱质心比值
    target_reg_decay_ratio: f32,   // 高八度 / 低八度 tail_ratio 比值 (<1)
    is_bowed: bool,
    seed: ModalTimbreLaw,
    baseline_params: ModalParams,
}

fn render_modal_mono(
    law: &ModalTimbreLaw,
    midi_note: u8,
    velocity: u8,
    is_bowed: bool,
) -> Vec<f32> {
    let frames = (0.95 * SR) as usize;
    let mut voice = ModalInstrumentVoice::new();
    voice.note_on(SR, law, midi_note, velocity);
    let mut out = vec![0.0_f32; frames];
    let note_off_frame = (0.65 * SR) as usize;
    for (i, dst) in out.iter_mut().enumerate() {
        if is_bowed && i == note_off_frame {
            voice.note_off();
        }
        let (l, r) = voice.process_stereo();
        *dst = 0.5 * (l + r);
    }
    out
}

fn render_baseline_modal_mono(
    model: ModalModel,
    exciter: ModalExcitation,
    params: &ModalParams,
    midi_note: u8,
    velocity: u8,
    is_bowed: bool,
) -> Vec<f32> {
    let frames = (0.95 * SR) as usize;
    let mut voice = ModalVoice::idle(exciter);
    voice.note_on(SR, model, midi_note, velocity, params);
    let mut out = vec![0.0_f32; frames];
    let note_off_frame = (0.65 * SR) as usize;
    for (i, dst) in out.iter_mut().enumerate() {
        if is_bowed && i == note_off_frame {
            voice.note_off();
        }
        *dst = voice.process();
    }
    out
}

/// 评估单个物理建模参数律的综合声学得分（0..=100，防作弊）。
fn score_modal_law(law: &ModalTimbreLaw, target: &ModalTarget) -> (f32, AcousticMetrics, f32, f32) {
    // 强制经过 60 字节 ASCII 编码/解码，保证搜索结果与存储律比特级一致。
    let encoded = law.encode_string();
    let quantized = ModalTimbreLaw::decode_ascii(&encoded).expect("roundtrip");

    let sig_ref = render_modal_mono(&quantized, target.midi_ref, 96, target.is_bowed);
    let m_ref = analyze_signal(&sig_ref, SR);

    let sig_soft = render_modal_mono(&quantized, target.midi_ref, 42, target.is_bowed);
    let m_soft = analyze_signal(&sig_soft, SR);

    let sig_hard = render_modal_mono(&quantized, target.midi_ref, 118, target.is_bowed);
    let m_hard = analyze_signal(&sig_hard, SR);

    let low_note = target.midi_ref.saturating_sub(12).max(36);
    let high_note = (target.midi_ref + 12).min(88);
    let sig_low = render_modal_mono(&quantized, low_note, 96, target.is_bowed);
    let sig_high = render_modal_mono(&quantized, high_note, 96, target.is_bowed);
    let m_low = analyze_signal(&sig_low, SR);
    let m_high = analyze_signal(&sig_high, SR);

    let vel_ratio = if m_soft.centroid_hz > 20.0 {
        (m_hard.centroid_hz / m_soft.centroid_hz).clamp(0.5, 4.0)
    } else {
        1.0
    };
    let reg_ratio = if m_low.tail_ratio > 1e-4 {
        (m_high.tail_ratio / m_low.tail_ratio).clamp(0.05, 2.0)
    } else {
        1.0
    };

    // 1. 谱质心匹配（28 分）
    let c_err = ((m_ref.centroid_hz.max(40.0) / target.target_centroid_hz).ln()).abs();
    let s_centroid = 28.0 * (-c_err * 2.2).exp();

    // 2. 6 频段频谱包络匹配（28 分）
    let mut b_l1 = 0.0_f32;
    for i in 0..6 {
        b_l1 += (m_ref.bands[i] - target.target_bands[i]).abs();
    }
    let s_bands = 28.0 * (-b_l1 * 1.4).exp();

    // 3. 余振自然度匹配（16 分）
    let t_err = (m_ref.tail_ratio - target.target_tail_ratio).abs();
    let s_tail = 16.0 * (-t_err * 3.2).exp();

    // 4. 力度→亮度动态对比（14 分）
    let v_err = (vel_ratio - target.target_vel_centroid_gain).abs();
    let s_vel = 14.0 * (-v_err * 2.5).exp();

    // 5. 音区阻尼对比（14 分）
    let r_err = (reg_ratio - target.target_reg_decay_ratio).abs();
    let s_reg = 14.0 * (-r_err * 2.6).exp();

    let mut total = s_centroid + s_bands + s_tail + s_vel + s_reg;

    // 防作弊约束：严惩削波、静音、直流漂移、刺耳脉冲或非有限值。
    if m_ref.non_finite > 0 || m_hard.non_finite > 0 {
        total -= 80.0;
    }
    if m_hard.peak > 0.96 {
        total -= (m_hard.peak - 0.96) * 120.0;
    }
    if m_ref.rms < 0.025 {
        total -= (0.025 - m_ref.rms) * 600.0;
    }
    if m_ref.dc.abs() > 0.004 {
        total -= m_ref.dc.abs() * 300.0;
    }
    if m_hard.max_d2 > 0.50 {
        total -= (m_hard.max_d2 - 0.50) * 40.0;
    }

    (total.clamp(0.0, 100.0), m_ref, vel_ratio, reg_ratio)
}

fn score_baseline_modal(target: &ModalTarget) -> (f32, AcousticMetrics, f32, f32) {
    let sig_ref = render_baseline_modal_mono(
        target.seed.model,
        target.seed.exciter,
        &target.baseline_params,
        target.midi_ref,
        96,
        target.is_bowed,
    );
    let m_ref = analyze_signal(&sig_ref, SR);
    let sig_soft = render_baseline_modal_mono(
        target.seed.model,
        target.seed.exciter,
        &target.baseline_params,
        target.midi_ref,
        42,
        target.is_bowed,
    );
    let m_soft = analyze_signal(&sig_soft, SR);
    let sig_hard = render_baseline_modal_mono(
        target.seed.model,
        target.seed.exciter,
        &target.baseline_params,
        target.midi_ref,
        118,
        target.is_bowed,
    );
    let m_hard = analyze_signal(&sig_hard, SR);

    let low_note = target.midi_ref.saturating_sub(12).max(36);
    let high_note = (target.midi_ref + 12).min(88);
    let m_low = analyze_signal(
        &render_baseline_modal_mono(
            target.seed.model,
            target.seed.exciter,
            &target.baseline_params,
            low_note,
            96,
            target.is_bowed,
        ),
        SR,
    );
    let m_high = analyze_signal(
        &render_baseline_modal_mono(
            target.seed.model,
            target.seed.exciter,
            &target.baseline_params,
            high_note,
            96,
            target.is_bowed,
        ),
        SR,
    );
    let vel_ratio = if m_soft.centroid_hz > 20.0 {
        (m_hard.centroid_hz / m_soft.centroid_hz).clamp(0.5, 4.0)
    } else {
        1.0
    };
    let reg_ratio = if m_low.tail_ratio > 1e-4 {
        (m_high.tail_ratio / m_low.tail_ratio).clamp(0.05, 2.0)
    } else {
        1.0
    };

    let c_err = ((m_ref.centroid_hz.max(40.0) / target.target_centroid_hz).ln()).abs();
    let s_centroid = 28.0 * (-c_err * 2.2).exp();
    let mut b_l1 = 0.0_f32;
    for i in 0..6 {
        b_l1 += (m_ref.bands[i] - target.target_bands[i]).abs();
    }
    let s_bands = 28.0 * (-b_l1 * 1.4).exp();
    let s_tail = 16.0 * (-(m_ref.tail_ratio - target.target_tail_ratio).abs() * 3.2).exp();
    let s_vel = 14.0 * (-(vel_ratio - target.target_vel_centroid_gain).abs() * 2.5).exp();
    let s_reg = 14.0 * (-(reg_ratio - target.target_reg_decay_ratio).abs() * 2.6).exp();
    let mut total = s_centroid + s_bands + s_tail + s_vel + s_reg;
    if m_ref.rms < 0.025 {
        total -= (0.025 - m_ref.rms) * 600.0;
    }
    if m_hard.peak > 0.96 {
        total -= (m_hard.peak - 0.96) * 120.0;
    }
    (total.clamp(0.0, 100.0), m_ref, vel_ratio, reg_ratio)
}

fn mutate_modal(law: &ModalTimbreLaw, rng: &mut Rng, scale: f32) -> ModalTimbreLaw {
    let mut m = *law;
    let mul = |v: f32, r: &mut Rng, lo: f32, hi: f32| -> f32 {
        (v * (2.0_f32).powf(r.signed() * scale * 0.55)).clamp(lo, hi)
    };
    let add = |v: f32, r: &mut Rng, span: f32, lo: f32, hi: f32| -> f32 {
        (v + r.signed() * scale * span).clamp(lo, hi)
    };
    m.damping_base = mul(m.damping_base, rng, 0.0002, 0.08);
    m.damping_slope = mul(m.damping_slope, rng, 0.00005, 0.06);
    m.register_decay_exp = add(m.register_decay_exp, rng, 0.45, 0.0, 1.45);
    m.shape_param = add(m.shape_param, rng, 0.25, 0.0, 1.0);
    m.excitation_x = add(m.excitation_x, rng, 0.12, 0.04, 0.48);
    m.pickup_x = add(m.pickup_x, rng, 0.12, 0.06, 0.48);
    m.spectral_tilt = add(m.spectral_tilt, rng, 0.55, 0.18, 2.55);
    m.vel_to_tilt = add(m.vel_to_tilt, rng, 0.45, 0.0, 1.38);
    m.exciter_frames = mul(m.exciter_frames, rng, 8.0, 1100.0);
    m.exciter_hardness = add(m.exciter_hardness, rng, 0.30, 0.04, 0.96);
    m.vel_to_hardness = add(m.vel_to_hardness, rng, 0.30, 0.0, 0.82);
    m.coupling = add(m.coupling, rng, 0.06, 0.0, 0.18);
    m.body_f1_hz = mul(m.body_f1_hz, rng, 85.0, 1150.0);
    m.body_q1 = add(m.body_q1, rng, 1.5, 0.6, 7.5);
    m.body_g1_db = add(m.body_g1_db, rng, 4.5, -10.0, 13.0);
    m.body_f2_hz = mul(m.body_f2_hz, rng, 420.0, 5200.0);
    m.body_q2 = add(m.body_q2, rng, 1.5, 0.6, 7.5);
    m.body_g2_db = add(m.body_g2_db, rng, 4.5, -10.0, 13.0);
    m.high_shelf_hz = mul(m.high_shelf_hz, rng, 1400.0, 11500.0);
    m.high_shelf_db = add(m.high_shelf_db, rng, 5.0, -16.0, 5.0);
    m.output_trim_db = add(m.output_trim_db, rng, 3.5, -10.0, 10.0);
    m.attack_pitch_cents = add(m.attack_pitch_cents, rng, 14.0, -25.0, 75.0);
    m.transient_mix = add(m.transient_mix, rng, 0.22, 0.02, 0.80);
    m.transient_hz = mul(m.transient_hz, rng, 280.0, 7200.0);
    m.bark_drive = add(m.bark_drive, rng, 0.24, 0.0, 0.92);
    m.body_air_mix = add(m.body_air_mix, rng, 0.20, 0.04, 0.68);
    m.unison_shimmer = add(m.unison_shimmer, rng, 0.24, 0.0, 0.85);
    m.body_f3_hz = mul(m.body_f3_hz, rng, 1600.0, 7200.0);
    m
}

/// 多轮启发式闭环搜索：5 轮 × 14 候选，自适应步长收敛最优 60 字节参数律。
fn evolve_modal(
    target: &ModalTarget,
    seed_u64: u64,
) -> (ModalTimbreLaw, f32, AcousticMetrics, f32, f32) {
    let mut rng = Rng::new(seed_u64);
    let mut best = target.seed;
    let (mut best_score, mut best_m, mut best_vr, mut best_rr) = score_modal_law(&best, target);

    let mut second = best;
    let rounds = [
        1.0_f32, 0.82, 0.64, 0.48, 0.36, 0.26, 0.18, 0.12, 0.08, 0.05,
    ];
    for &step in &rounds {
        let parent = best;
        let mate = second;
        for ci in 0..20 {
            let base = if ci % 5 == 4 {
                ModalTimbreLaw::morph(&parent, &mate, 0.3 + 0.4 * rng.uniform())
            } else {
                parent
            };
            let cand = mutate_modal(&base, &mut rng, step);
            let (s, m, vr, rr) = score_modal_law(&cand, target);
            if s > best_score {
                second = best;
                best = cand;
                best_score = s;
                best_m = m;
                best_vr = vr;
                best_rr = rr;
            }
        }
    }
    let encoded = best.encode_string();
    let final_law = ModalTimbreLaw::decode_ascii(&encoded).expect("valid");
    (final_law, best_score, best_m, best_vr, best_rr)
}

/// 合成器音色目标画像。
struct SynthTarget {
    name: &'static str,
    midi_ref: u8,
    target_centroid_hz: f32,
    target_bands: [f32; 6],
    target_tail_ratio: f32,
    target_vel_centroid_gain: f32,
    seed: SynthTimbreGenome,
}

fn render_synth_mono(
    genome: &SynthTimbreGenome,
    tables: &PolySynthTables,
    midi_note: u8,
    velocity: u8,
) -> Vec<f32> {
    let frames = (0.95 * SR) as usize;
    let mut synth = PolySynth::<16>::new(SR_U32);
    synth.set_params(genome.to_polysynth_params(), tables);
    let freq = 440.0 * (2.0_f32).powf((i32::from(midi_note) - 69) as f32 / 12.0);
    let gain = f32::from(velocity.clamp(1, 127)) / 127.0;
    let end_sample = (0.58 * SR) as u64;
    synth.note_on(NoteEvent::new(0, end_sample, freq, gain), tables);
    let mut out = vec![0.0_f32; frames];
    let mut pos = 0_u64;
    for chunk in out.chunks_mut(256) {
        synth.render(tables, pos, chunk);
        pos += chunk.len() as u64;
    }
    let mut stage = SynthTimbreStage::new();
    stage.configure(SR, genome);
    for s_val in &mut out {
        let (l, r) = stage.process_mono_to_stereo(*s_val);
        *s_val = 0.5 * (l + r);
    }
    out
}

fn score_synth_genome(
    genome: &SynthTimbreGenome,
    tables: &PolySynthTables,
    target: &SynthTarget,
) -> (f32, AcousticMetrics, f32) {
    let encoded = genome.encode_string();
    let q = SynthTimbreGenome::decode_ascii(&encoded).expect("roundtrip");

    let sig_ref = render_synth_mono(&q, tables, target.midi_ref, 96);
    let m_ref = analyze_signal(&sig_ref, SR);
    let sig_soft = render_synth_mono(&q, tables, target.midi_ref, 42);
    let m_soft = analyze_signal(&sig_soft, SR);
    let sig_hard = render_synth_mono(&q, tables, target.midi_ref, 118);
    let m_hard = analyze_signal(&sig_hard, SR);

    let vel_ratio = if m_soft.centroid_hz > 20.0 {
        (m_hard.centroid_hz / m_soft.centroid_hz).clamp(0.5, 4.0)
    } else {
        1.0
    };

    let c_err = ((m_ref.centroid_hz.max(40.0) / target.target_centroid_hz).ln()).abs();
    let s_centroid = 32.0 * (-c_err * 2.2).exp();

    let mut b_l1 = 0.0_f32;
    for i in 0..6 {
        b_l1 += (m_ref.bands[i] - target.target_bands[i]).abs();
    }
    let s_bands = 34.0 * (-b_l1 * 1.4).exp();

    let s_tail = 18.0 * (-(m_ref.tail_ratio - target.target_tail_ratio).abs() * 3.0).exp();
    let s_vel = 16.0 * (-(vel_ratio - target.target_vel_centroid_gain).abs() * 2.4).exp();

    let mut total = s_centroid + s_bands + s_tail + s_vel;
    if m_ref.non_finite > 0 || m_hard.non_finite > 0 {
        total -= 80.0;
    }
    if m_hard.peak > 0.96 {
        total -= (m_hard.peak - 0.96) * 100.0;
    }
    if m_ref.rms < 0.03 {
        total -= (0.03 - m_ref.rms) * 500.0;
    }
    if m_ref.dc.abs() > 0.005 {
        total -= m_ref.dc.abs() * 250.0;
    }
    (total.clamp(0.0, 100.0), m_ref, vel_ratio)
}

fn mutate_synth(g: &SynthTimbreGenome, rng: &mut Rng, scale: f32) -> SynthTimbreGenome {
    let mut m = *g;
    let mul = |v: f32, r: &mut Rng, lo: f32, hi: f32| -> f32 {
        (v * (2.0_f32).powf(r.signed() * scale * 0.65)).clamp(lo, hi)
    };
    let add = |v: f32, r: &mut Rng, span: f32, lo: f32, hi: f32| -> f32 {
        (v + r.signed() * scale * span).clamp(lo, hi)
    };
    m.osc1_level = add(m.osc1_level, rng, 0.25, 0.15, 1.0);
    m.osc2_level = add(m.osc2_level, rng, 0.25, 0.0, 1.0);
    m.cutoff_hz = mul(m.cutoff_hz, rng, 65.0, 16_000.0);
    m.resonance = add(m.resonance, rng, 0.22, 0.0, 0.85);
    m.drive = add(m.drive, rng, 0.25, 0.0, 0.95);
    m.attack_s = mul(m.attack_s, rng, 0.002, 1.8);
    m.decay_s = mul(m.decay_s, rng, 0.02, 2.5);
    m.sustain = add(m.sustain, rng, 0.25, 0.0, 1.0);
    m.release_s = mul(m.release_s, rng, 0.03, 3.0);
    m.filter_env_decay_s = mul(m.filter_env_decay_s, rng, 0.02, 2.5);
    m.filter_env_sustain = add(m.filter_env_sustain, rng, 0.25, 0.0, 1.0);
    m.filter_env_depth = add(m.filter_env_depth, rng, 0.9, 0.0, 3.8);
    m.lfo_rate_hz = mul(m.lfo_rate_hz, rng, 0.15, 12.0);
    m.lfo_depth_norm = add(m.lfo_depth_norm, rng, 0.20, 0.0, 0.85);
    if m.fm_amount > 0.05 {
        m.fm_amount = add(m.fm_amount, rng, 0.9, 0.0, 5.5);
    }
    m.vel_to_cutoff = add(m.vel_to_cutoff, rng, 0.8, 0.0, 3.2);
    m.key_track = add(m.key_track, rng, 0.25, 0.0, 1.0);
    m.chorus_mix = add(m.chorus_mix, rng, 0.22, 0.0, 0.80);
    m.chorus_rate_hz = mul(m.chorus_rate_hz, rng, 0.18, 3.8);
    m.chorus_depth = add(m.chorus_depth, rng, 0.25, 0.05, 0.95);
    m.warmth_drive = add(m.warmth_drive, rng, 0.24, 0.0, 0.92);
    m.air_db = add(m.air_db, rng, 3.5, -6.0, 9.0);
    m.space_mix = add(m.space_mix, rng, 0.18, 0.0, 0.60);
    m
}

fn evolve_synth(
    target: &SynthTarget,
    tables: &PolySynthTables,
    seed_u64: u64,
) -> (SynthTimbreGenome, f32, AcousticMetrics, f32) {
    let mut rng = Rng::new(seed_u64);
    let mut best = target.seed;
    let (mut best_score, mut best_m, mut best_vr) = score_synth_genome(&best, tables, target);

    let mut second = best;
    let rounds = [1.0_f32, 0.78, 0.58, 0.42, 0.30, 0.20, 0.12, 0.06];
    for &step in &rounds {
        let parent = best;
        let mate = second;
        for ci in 0..18 {
            let base = if ci % 5 == 4 {
                SynthTimbreGenome::morph(&parent, &mate, 0.3 + 0.4 * rng.uniform())
            } else {
                parent
            };
            let cand = mutate_synth(&base, &mut rng, step);
            let (s, m, vr) = score_synth_genome(&cand, tables, target);
            if s > best_score {
                second = best;
                best = cand;
                best_score = s;
                best_m = m;
                best_vr = vr;
            }
        }
    }
    let encoded = best.encode_string();
    let final_g = SynthTimbreGenome::decode_ascii(&encoded).expect("valid");
    (final_g, best_score, best_m, best_vr)
}

/// 写入 48 kHz / 24-bit 立体声 WAV 文件。
fn write_wav_24bit_stereo(path: &str, left: &[f32], right: &[f32]) -> std::io::Result<()> {
    let n = left.len().min(right.len());
    let data_bytes = (n * 2 * 3) as u32;
    let riff_size = 36 + data_bytes;
    let file = File::create(path)?;
    let mut w = BufWriter::new(file);
    w.write_all(b"RIFF")?;
    w.write_all(&riff_size.to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&16_u32.to_le_bytes())?;
    w.write_all(&1_u16.to_le_bytes())?; // PCM
    w.write_all(&2_u16.to_le_bytes())?; // stereo
    w.write_all(&SR_U32.to_le_bytes())?;
    w.write_all(&(SR_U32 * 6).to_le_bytes())?; // byte rate
    w.write_all(&6_u16.to_le_bytes())?; // block align
    w.write_all(&24_u16.to_le_bytes())?; // bits per sample
    w.write_all(b"data")?;
    w.write_all(&data_bytes.to_le_bytes())?;
    for i in 0..n {
        for &sample in &[left[i], right[i]] {
            let clamped = if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            let v = (clamped * 8_388_607.0).round() as i32;
            let bytes = v.to_le_bytes();
            w.write_all(&bytes[0..3])?;
        }
    }
    w.flush()
}

/// 简易 6 声部物理建模乐器渲染一段乐句并累加到立体声总线。
fn render_modal_phrase(
    law: &ModalTimbreLaw,
    events: &[(f32, u8, u8, f32)], // (start_s, midi, vel, dur_s)
    is_bowed: bool,
    total_s: f32,
    gain: f32,
    out_l: &mut Vec<f32>,
    out_r: &mut Vec<f32>,
) {
    let frames = (total_s * SR) as usize;
    let base = out_l.len();
    out_l.resize(base + frames, 0.0);
    out_r.resize(base + frames, 0.0);

    let mut voices: Vec<ModalInstrumentVoice> =
        (0..6).map(|_| ModalInstrumentVoice::new()).collect();
    let mut voice_off: Vec<usize> = vec![usize::MAX; 6];
    let mut next_v = 0_usize;

    let mut sorted: Vec<(usize, usize, u8, u8)> = events
        .iter()
        .map(|&(t, m, v, d)| ((t * SR) as usize, ((t + d) * SR) as usize, m, v))
        .collect();
    sorted.sort_by_key(|e| e.0);
    let mut ev_idx = 0_usize;

    for i in 0..frames {
        while ev_idx < sorted.len() && sorted[ev_idx].0 == i {
            let (_, off_f, midi, vel) = sorted[ev_idx];
            voices[next_v].note_on(SR, law, midi, vel);
            voice_off[next_v] = if is_bowed { off_f } else { usize::MAX };
            next_v = (next_v + 1) % voices.len();
            ev_idx += 1;
        }
        let mut sl = 0.0_f32;
        let mut sr_v = 0.0_f32;
        for (vi, v) in voices.iter_mut().enumerate() {
            if i == voice_off[vi] {
                v.note_off();
                voice_off[vi] = usize::MAX;
            }
            let (l, r) = v.process_stereo();
            sl += l;
            sr_v += r;
        }
        out_l[base + i] += sl * gain;
        out_r[base + i] += sr_v * gain;
    }
}

/// 基线原始 `ModalVoice` 渲染同样乐句（单声道居中，用于 A/B 直接对比）。
#[allow(clippy::too_many_arguments)]
fn render_baseline_phrase(
    model: ModalModel,
    exciter: ModalExcitation,
    params: &ModalParams,
    events: &[(f32, u8, u8, f32)],
    is_bowed: bool,
    total_s: f32,
    gain: f32,
    out_l: &mut Vec<f32>,
    out_r: &mut Vec<f32>,
) {
    let frames = (total_s * SR) as usize;
    let base = out_l.len();
    out_l.resize(base + frames, 0.0);
    out_r.resize(base + frames, 0.0);

    let mut voices: Vec<ModalVoice> = (0..6).map(|_| ModalVoice::idle(exciter)).collect();
    let mut voice_off: Vec<usize> = vec![usize::MAX; 6];
    let mut next_v = 0_usize;

    let mut sorted: Vec<(usize, usize, u8, u8)> = events
        .iter()
        .map(|&(t, m, v, d)| ((t * SR) as usize, ((t + d) * SR) as usize, m, v))
        .collect();
    sorted.sort_by_key(|e| e.0);
    let mut ev_idx = 0_usize;

    for i in 0..frames {
        while ev_idx < sorted.len() && sorted[ev_idx].0 == i {
            let (_, off_f, midi, vel) = sorted[ev_idx];
            voices[next_v].note_on(SR, model, midi, vel, params);
            voice_off[next_v] = if is_bowed { off_f } else { usize::MAX };
            next_v = (next_v + 1) % voices.len();
            ev_idx += 1;
        }
        let mut s = 0.0_f32;
        for (vi, v) in voices.iter_mut().enumerate() {
            if i == voice_off[vi] {
                v.note_off();
                voice_off[vi] = usize::MAX;
            }
            s += v.process();
        }
        let y = (s * gain).clamp(-0.98, 0.98);
        out_l[base + i] += y;
        out_r[base + i] += y;
    }
}

/// 渲染合成器乐句（轻微立体声微延迟增加试听层次）。
fn render_synth_phrase(
    genome: &SynthTimbreGenome,
    tables: &PolySynthTables,
    events: &[(f32, u8, u8, f32)],
    total_s: f32,
    gain: f32,
    out_l: &mut Vec<f32>,
    out_r: &mut Vec<f32>,
) {
    let frames = (total_s * SR) as usize;
    let base = out_l.len();
    out_l.resize(base + frames, 0.0);
    out_r.resize(base + frames, 0.0);

    let mut synth = PolySynth::<16>::new(SR_U32);
    synth.set_params(genome.to_polysynth_params(), tables);

    let mut sorted: Vec<(usize, usize, u8, u8)> = events
        .iter()
        .map(|&(t, m, v, d)| ((t * SR) as usize, ((t + d) * SR) as usize, m, v))
        .collect();
    sorted.sort_by_key(|e| e.0);
    let mut ev_idx = 0_usize;

    let mut mono = vec![0.0_f32; frames];
    let block = 128_usize;
    let mut pos = 0_usize;
    while pos < frames {
        let end = (pos + block).min(frames);
        while ev_idx < sorted.len() && sorted[ev_idx].0 < end {
            let (st, en, midi, vel) = sorted[ev_idx];
            let freq = 440.0 * (2.0_f32).powf((i32::from(midi) - 69) as f32 / 12.0);
            let g = f32::from(vel.clamp(1, 127)) / 127.0;
            synth.note_on(NoteEvent::new(st as u64, en as u64, freq, g), tables);
            ev_idx += 1;
        }
        synth.render(tables, pos as u64, &mut mono[pos..end]);
        pos = end;
    }

    let mut stage = SynthTimbreStage::new();
    stage.configure(SR, genome);
    for i in 0..frames {
        let (l, r) = stage.process_mono_to_stereo(mono[i] * gain);
        out_l[base + i] = l.clamp(-0.98, 0.98);
        out_r[base + i] = r.clamp(-0.98, 0.98);
    }
}

fn build_modal_targets() -> Vec<ModalTarget> {
    vec![
        ModalTarget {
            name: "concert_grand",
            midi_ref: 60,
            target_centroid_hz: 1_150.0,
            target_bands: [0.05, 0.28, 0.34, 0.23, 0.08, 0.02],
            target_tail_ratio: 0.38,
            target_vel_centroid_gain: 1.55,
            target_reg_decay_ratio: 0.58,
            is_bowed: false,
            baseline_params: ModalParams {
                damping: 0.0014,
                damping_slope: 0.0012,
                stiffness: 0.00025,
                excitation_x: 0.125,
                pickup_x: 0.24,
                ..ModalParams::default()
            },
            seed: ModalTimbreLaw {
                model: ModalModel::String,
                exciter: ModalExcitation::Mallet,
                damping_base: 0.0013,
                damping_slope: 0.0016,
                register_decay_exp: 0.72,
                shape_param: 0.35,
                excitation_x: 0.125,
                pickup_x: 0.24,
                excitation_y: 0.25,
                pickup_y: 0.30,
                spectral_tilt: 1.05,
                vel_to_tilt: 0.75,
                exciter_frames: 75.0,
                exciter_hardness: 0.45,
                vel_to_hardness: 0.48,
                coupling: 0.055,
                coupling_ratio: 1.003,
                body_f1_hz: 245.0,
                body_q1: 2.0,
                body_g1_db: 5.5,
                body_f2_hz: 1_350.0,
                body_q2: 2.4,
                body_g2_db: 3.0,
                high_shelf_hz: 4_400.0,
                high_shelf_db: -4.5,
                stereo_width: 0.48,
                output_trim_db: 1.5,
                attack_pitch_cents: 10.0,
                transient_mix: 0.34,
                transient_hz: 1650.0,
                bark_drive: 0.26,
                body_air_mix: 0.38,
                unison_shimmer: 0.42,
                body_f3_hz: 3100.0,
            },
        },
        ModalTarget {
            name: "nylon_guitar",
            midi_ref: 57,
            target_centroid_hz: 860.0,
            target_bands: [0.06, 0.34, 0.35, 0.19, 0.05, 0.01],
            target_tail_ratio: 0.30,
            target_vel_centroid_gain: 1.48,
            target_reg_decay_ratio: 0.55,
            is_bowed: false,
            baseline_params: ModalParams {
                damping: 0.0022,
                damping_slope: 0.0032,
                stiffness: 0.00004,
                excitation_x: 0.19,
                pickup_x: 0.29,
                ..ModalParams::default()
            },
            seed: ModalTimbreLaw {
                model: ModalModel::String,
                exciter: ModalExcitation::NoiseBurst,
                damping_base: 0.0020,
                damping_slope: 0.0038,
                register_decay_exp: 0.78,
                shape_param: 0.14,
                excitation_x: 0.19,
                pickup_x: 0.29,
                excitation_y: 0.25,
                pickup_y: 0.30,
                spectral_tilt: 1.35,
                vel_to_tilt: 0.72,
                exciter_frames: 150.0,
                exciter_hardness: 0.38,
                vel_to_hardness: 0.40,
                coupling: 0.04,
                coupling_ratio: 2.0,
                body_f1_hz: 195.0,
                body_q1: 2.8,
                body_g1_db: 7.0,
                body_f2_hz: 960.0,
                body_q2: 2.2,
                body_g2_db: 3.5,
                high_shelf_hz: 3_200.0,
                high_shelf_db: -7.5,
                stereo_width: 0.42,
                output_trim_db: 3.0,
                attack_pitch_cents: 26.0,
                transient_mix: 0.42,
                transient_hz: 2400.0,
                bark_drive: 0.18,
                body_air_mix: 0.46,
                unison_shimmer: 0.16,
                body_f3_hz: 2800.0,
            },
        },
        ModalTarget {
            name: "guzheng_silk",
            midi_ref: 62,
            target_centroid_hz: 1_850.0,
            target_bands: [0.02, 0.18, 0.28, 0.32, 0.15, 0.05],
            target_tail_ratio: 0.42,
            target_vel_centroid_gain: 1.62,
            target_reg_decay_ratio: 0.60,
            is_bowed: false,
            baseline_params: ModalParams {
                damping: 0.0012,
                damping_slope: 0.0010,
                stiffness: 0.00012,
                excitation_x: 0.09,
                pickup_x: 0.21,
                ..ModalParams::default()
            },
            seed: ModalTimbreLaw {
                model: ModalModel::String,
                exciter: ModalExcitation::NoiseBurst,
                damping_base: 0.0011,
                damping_slope: 0.0011,
                register_decay_exp: 0.65,
                shape_param: 0.26,
                excitation_x: 0.09,
                pickup_x: 0.21,
                excitation_y: 0.25,
                pickup_y: 0.30,
                spectral_tilt: 0.65,
                vel_to_tilt: 0.78,
                exciter_frames: 64.0,
                exciter_hardness: 0.74,
                vel_to_hardness: 0.38,
                coupling: 0.075,
                coupling_ratio: 1.005,
                body_f1_hz: 310.0,
                body_q1: 2.3,
                body_g1_db: 5.0,
                body_f2_hz: 2_350.0,
                body_q2: 3.0,
                body_g2_db: 5.5,
                high_shelf_hz: 6_500.0,
                high_shelf_db: -2.0,
                stereo_width: 0.55,
                output_trim_db: 2.5,
                attack_pitch_cents: 34.0,
                transient_mix: 0.48,
                transient_hz: 3800.0,
                bark_drive: 0.24,
                body_air_mix: 0.42,
                unison_shimmer: 0.32,
                body_f3_hz: 4200.0,
            },
        },
        ModalTarget {
            name: "rosewood_marimba",
            midi_ref: 60,
            target_centroid_hz: 680.0,
            target_bands: [0.04, 0.45, 0.34, 0.13, 0.03, 0.01],
            target_tail_ratio: 0.14,
            target_vel_centroid_gain: 1.45,
            target_reg_decay_ratio: 0.50,
            is_bowed: false,
            baseline_params: ModalParams {
                damping: 0.0042,
                damping_slope: 0.0065,
                mix: 0.68,
                excitation_x: 0.44,
                pickup_x: 0.28,
                ..ModalParams::default()
            },
            seed: ModalTimbreLaw {
                model: ModalModel::Beam,
                exciter: ModalExcitation::Mallet,
                damping_base: 0.0040,
                damping_slope: 0.0085,
                register_decay_exp: 0.85,
                shape_param: 0.68,
                excitation_x: 0.44,
                pickup_x: 0.28,
                excitation_y: 0.25,
                pickup_y: 0.30,
                spectral_tilt: 1.55,
                vel_to_tilt: 0.80,
                exciter_frames: 110.0,
                exciter_hardness: 0.30,
                vel_to_hardness: 0.50,
                coupling: 0.05,
                coupling_ratio: 2.0,
                body_f1_hz: 262.0,
                body_q1: 3.4,
                body_g1_db: 8.5,
                body_f2_hz: 1_050.0,
                body_q2: 2.6,
                body_g2_db: 2.5,
                high_shelf_hz: 2_600.0,
                high_shelf_db: -10.5,
                stereo_width: 0.38,
                output_trim_db: 2.5,
                attack_pitch_cents: 5.0,
                transient_mix: 0.30,
                transient_hz: 950.0,
                bark_drive: 0.14,
                body_air_mix: 0.44,
                unison_shimmer: 0.12,
                body_f3_hz: 2100.0,
            },
        },
        ModalTarget {
            name: "rhodes_tine",
            midi_ref: 60,
            target_centroid_hz: 940.0,
            target_bands: [0.05, 0.36, 0.33, 0.18, 0.06, 0.02],
            target_tail_ratio: 0.46,
            target_vel_centroid_gain: 1.65,
            target_reg_decay_ratio: 0.62,
            is_bowed: false,
            baseline_params: ModalParams {
                damping: 0.0011,
                damping_slope: 0.0024,
                mix: 0.28,
                excitation_x: 0.22,
                pickup_x: 0.34,
                ..ModalParams::default()
            },
            seed: ModalTimbreLaw {
                model: ModalModel::Beam,
                exciter: ModalExcitation::Mallet,
                damping_base: 0.0010,
                damping_slope: 0.0028,
                register_decay_exp: 0.62,
                shape_param: 0.24,
                excitation_x: 0.22,
                pickup_x: 0.34,
                excitation_y: 0.25,
                pickup_y: 0.30,
                spectral_tilt: 1.25,
                vel_to_tilt: 0.92,
                exciter_frames: 68.0,
                exciter_hardness: 0.42,
                vel_to_hardness: 0.58,
                coupling: 0.065,
                coupling_ratio: 2.004,
                body_f1_hz: 280.0,
                body_q1: 1.8,
                body_g1_db: 5.0,
                body_f2_hz: 2_100.0,
                body_q2: 2.8,
                body_g2_db: 4.0,
                high_shelf_hz: 4_200.0,
                high_shelf_db: -5.5,
                stereo_width: 0.58,
                output_trim_db: 1.5,
                attack_pitch_cents: 8.0,
                transient_mix: 0.24,
                transient_hz: 2800.0,
                bark_drive: 0.62,
                body_air_mix: 0.26,
                unison_shimmer: 0.48,
                body_f3_hz: 3600.0,
            },
        },
        ModalTarget {
            name: "chamber_cello",
            midi_ref: 48,
            target_centroid_hz: 720.0,
            target_bands: [0.16, 0.36, 0.28, 0.14, 0.05, 0.01],
            target_tail_ratio: 0.68,
            target_vel_centroid_gain: 1.28,
            target_reg_decay_ratio: 0.78,
            is_bowed: true,
            baseline_params: ModalParams {
                damping: 0.0018,
                damping_slope: 0.0018,
                stiffness: 0.00005,
                excitation_x: 0.13,
                pickup_x: 0.25,
                ..ModalParams::default()
            },
            seed: ModalTimbreLaw {
                model: ModalModel::String,
                exciter: ModalExcitation::Bowed,
                damping_base: 0.0017,
                damping_slope: 0.0022,
                register_decay_exp: 0.45,
                shape_param: 0.16,
                excitation_x: 0.13,
                pickup_x: 0.25,
                excitation_y: 0.25,
                pickup_y: 0.30,
                spectral_tilt: 1.15,
                vel_to_tilt: 0.58,
                exciter_frames: 96.0,
                exciter_hardness: 0.45,
                vel_to_hardness: 0.35,
                coupling: 0.06,
                coupling_ratio: 1.004,
                body_f1_hz: 165.0,
                body_q1: 2.8,
                body_g1_db: 7.5,
                body_f2_hz: 780.0,
                body_q2: 2.5,
                body_g2_db: 4.5,
                high_shelf_hz: 3_400.0,
                high_shelf_db: -6.5,
                stereo_width: 0.45,
                output_trim_db: 4.0,
                attack_pitch_cents: 2.0,
                transient_mix: 0.36,
                transient_hz: 2200.0,
                bark_drive: 0.34,
                body_air_mix: 0.48,
                unison_shimmer: 0.45,
                body_f3_hz: 2900.0,
            },
        },
        ModalTarget {
            name: "bronze_bell",
            midi_ref: 67,
            target_centroid_hz: 2_350.0,
            target_bands: [0.01, 0.10, 0.24, 0.34, 0.22, 0.09],
            target_tail_ratio: 0.54,
            target_vel_centroid_gain: 1.42,
            target_reg_decay_ratio: 0.68,
            is_bowed: false,
            baseline_params: ModalParams {
                damping: 0.0007,
                damping_slope: 0.0007,
                aspect: 1.28,
                excitation_x: 0.18,
                pickup_x: 0.33,
                excitation_y: 0.22,
                pickup_y: 0.37,
                ..ModalParams::default()
            },
            seed: ModalTimbreLaw {
                model: ModalModel::Plate,
                exciter: ModalExcitation::Mallet,
                damping_base: 0.00065,
                damping_slope: 0.0008,
                register_decay_exp: 0.55,
                shape_param: 0.34,
                excitation_x: 0.18,
                pickup_x: 0.33,
                excitation_y: 0.22,
                pickup_y: 0.37,
                spectral_tilt: 0.55,
                vel_to_tilt: 0.68,
                exciter_frames: 24.0,
                exciter_hardness: 0.78,
                vel_to_hardness: 0.35,
                coupling: 0.09,
                coupling_ratio: 1.498,
                body_f1_hz: 520.0,
                body_q1: 2.2,
                body_g1_db: 4.0,
                body_f2_hz: 2_600.0,
                body_q2: 2.5,
                body_g2_db: 4.5,
                high_shelf_hz: 7_500.0,
                high_shelf_db: -2.0,
                stereo_width: 0.68,
                output_trim_db: -1.5,
                attack_pitch_cents: 6.0,
                transient_mix: 0.32,
                transient_hz: 5200.0,
                bark_drive: 0.22,
                body_air_mix: 0.52,
                unison_shimmer: 0.65,
                body_f3_hz: 5400.0,
            },
        },
        ModalTarget {
            name: "concert_timpani",
            midi_ref: 43,
            target_centroid_hz: 310.0,
            target_bands: [0.36, 0.40, 0.16, 0.06, 0.015, 0.005],
            target_tail_ratio: 0.26,
            target_vel_centroid_gain: 1.50,
            target_reg_decay_ratio: 0.62,
            is_bowed: false,
            baseline_params: ModalParams {
                damping: 0.0065,
                damping_slope: 0.0075,
                aspect: 1.04,
                excitation_x: 0.26,
                pickup_x: 0.36,
                excitation_y: 0.26,
                pickup_y: 0.34,
                ..ModalParams::default()
            },
            seed: ModalTimbreLaw {
                model: ModalModel::Membrane,
                exciter: ModalExcitation::Mallet,
                damping_base: 0.0058,
                damping_slope: 0.0090,
                register_decay_exp: 0.70,
                shape_param: 0.25,
                excitation_x: 0.26,
                pickup_x: 0.36,
                excitation_y: 0.26,
                pickup_y: 0.34,
                spectral_tilt: 1.65,
                vel_to_tilt: 0.85,
                exciter_frames: 140.0,
                exciter_hardness: 0.26,
                vel_to_hardness: 0.52,
                coupling: 0.07,
                coupling_ratio: 1.5,
                body_f1_hz: 120.0,
                body_q1: 2.6,
                body_g1_db: 8.0,
                body_f2_hz: 480.0,
                body_q2: 2.0,
                body_g2_db: 2.0,
                high_shelf_hz: 1_800.0,
                high_shelf_db: -12.0,
                stereo_width: 0.40,
                output_trim_db: 2.0,
                attack_pitch_cents: 52.0,
                transient_mix: 0.45,
                transient_hz: 520.0,
                bark_drive: 0.32,
                body_air_mix: 0.44,
                unison_shimmer: 0.14,
                body_f3_hz: 1850.0,
            },
        },
    ]
}

fn build_synth_targets() -> Vec<SynthTarget> {
    vec![
        SynthTarget {
            name: "warm_analog_brass",
            midi_ref: 55,
            target_centroid_hz: 1_250.0,
            target_bands: [0.08, 0.28, 0.32, 0.22, 0.08, 0.02],
            target_tail_ratio: 0.72,
            target_vel_centroid_gain: 1.55,
            seed: SynthTimbreGenome {
                osc1_table: 6, // saw
                osc2_table: 6, // saw
                lfo_wave: LfoWave::Sine,
                lfo_target: LfoTarget::Pitch,
                filter_bypass: false,
                osc1_level: 0.80,
                osc2_level: 0.72,
                osc2_detune_cents: 11.0,
                cutoff_hz: 720.0,
                resonance: 0.24,
                drive: 0.42,
                attack_s: 0.045,
                decay_s: 0.32,
                sustain: 0.78,
                release_s: 0.26,
                filter_env_attack_s: 0.055,
                filter_env_decay_s: 0.42,
                filter_env_sustain: 0.48,
                filter_env_release_s: 0.25,
                filter_env_depth: 2.1,
                lfo_rate_hz: 4.8,
                lfo_depth_norm: 0.14,
                fm_amount: 0.0,
                fm_ratio: 2.0,
                vel_to_cutoff: 1.6,
                key_track: 0.45,
                glide_s: 0.02,
                chorus_mix: 0.48,
                chorus_rate_hz: 0.65,
                chorus_depth: 0.58,
                warmth_drive: 0.44,
                air_db: 2.5,
                space_mix: 0.28,
            },
        },
        SynthTarget {
            name: "glass_fm_pluck",
            midi_ref: 64,
            target_centroid_hz: 2_050.0,
            target_bands: [0.02, 0.16, 0.26, 0.32, 0.18, 0.06],
            target_tail_ratio: 0.22,
            target_vel_centroid_gain: 1.50,
            seed: SynthTimbreGenome {
                osc1_table: 5, // sine
                osc2_table: 4, // glass
                lfo_wave: LfoWave::Triangle,
                lfo_target: LfoTarget::Amplitude,
                filter_bypass: false,
                osc1_level: 0.85,
                osc2_level: 0.42,
                osc2_detune_cents: 1200.0,
                cutoff_hz: 1_800.0,
                resonance: 0.20,
                drive: 0.15,
                attack_s: 0.003,
                decay_s: 0.32,
                sustain: 0.12,
                release_s: 0.38,
                filter_env_attack_s: 0.002,
                filter_env_decay_s: 0.26,
                filter_env_sustain: 0.18,
                filter_env_release_s: 0.30,
                filter_env_depth: 2.2,
                lfo_rate_hz: 3.2,
                lfo_depth_norm: 0.10,
                fm_amount: 2.1,
                fm_ratio: 3.0,
                vel_to_cutoff: 1.7,
                key_track: 0.55,
                glide_s: 0.0,
                chorus_mix: 0.36,
                chorus_rate_hz: 0.95,
                chorus_depth: 0.42,
                warmth_drive: 0.18,
                air_db: 4.5,
                space_mix: 0.42,
            },
        },
        SynthTarget {
            name: "velvet_sub_bass",
            midi_ref: 40,
            target_centroid_hz: 290.0,
            target_bands: [0.46, 0.34, 0.14, 0.04, 0.015, 0.005],
            target_tail_ratio: 0.65,
            target_vel_centroid_gain: 1.45,
            seed: SynthTimbreGenome {
                osc1_table: 8, // triangle
                osc2_table: 6, // saw
                lfo_wave: LfoWave::Sine,
                lfo_target: LfoTarget::Cutoff,
                filter_bypass: false,
                osc1_level: 0.92,
                osc2_level: 0.45,
                osc2_detune_cents: -1200.0,
                cutoff_hz: 260.0,
                resonance: 0.22,
                drive: 0.50,
                attack_s: 0.006,
                decay_s: 0.25,
                sustain: 0.72,
                release_s: 0.14,
                filter_env_attack_s: 0.004,
                filter_env_decay_s: 0.22,
                filter_env_sustain: 0.25,
                filter_env_release_s: 0.12,
                filter_env_depth: 1.5,
                lfo_rate_hz: 0.6,
                lfo_depth_norm: 0.06,
                fm_amount: 0.0,
                fm_ratio: 2.0,
                vel_to_cutoff: 1.5,
                key_track: 0.25,
                glide_s: 0.04,
                chorus_mix: 0.10,
                chorus_rate_hz: 0.40,
                chorus_depth: 0.20,
                warmth_drive: 0.58,
                air_db: -2.0,
                space_mix: 0.06,
            },
        },
        SynthTarget {
            name: "cinematic_choir_pad",
            midi_ref: 60,
            target_centroid_hz: 1_050.0,
            target_bands: [0.06, 0.28, 0.36, 0.22, 0.06, 0.02],
            target_tail_ratio: 0.88,
            target_vel_centroid_gain: 1.35,
            seed: SynthTimbreGenome {
                osc1_table: 2, // vocal
                osc2_table: 6, // saw
                lfo_wave: LfoWave::Sine,
                lfo_target: LfoTarget::Cutoff,
                filter_bypass: false,
                osc1_level: 0.86,
                osc2_level: 0.52,
                osc2_detune_cents: 14.0,
                cutoff_hz: 980.0,
                resonance: 0.26,
                drive: 0.22,
                attack_s: 0.22,
                decay_s: 0.65,
                sustain: 0.85,
                release_s: 0.85,
                filter_env_attack_s: 0.28,
                filter_env_decay_s: 0.80,
                filter_env_sustain: 0.65,
                filter_env_release_s: 0.70,
                filter_env_depth: 1.3,
                lfo_rate_hz: 0.45,
                lfo_depth_norm: 0.22,
                fm_amount: 0.0,
                fm_ratio: 2.0,
                vel_to_cutoff: 1.2,
                key_track: 0.40,
                glide_s: 0.0,
                chorus_mix: 0.68,
                chorus_rate_hz: 0.48,
                chorus_depth: 0.72,
                warmth_drive: 0.34,
                air_db: 3.0,
                space_mix: 0.52,
            },
        },
        SynthTarget {
            name: "neo_soul_keys",
            midi_ref: 60,
            target_centroid_hz: 820.0,
            target_bands: [0.07, 0.36, 0.34, 0.17, 0.05, 0.01],
            target_tail_ratio: 0.48,
            target_vel_centroid_gain: 1.55,
            seed: SynthTimbreGenome {
                osc1_table: 0, // organ
                osc2_table: 1, // hollow
                lfo_wave: LfoWave::Sine,
                lfo_target: LfoTarget::Amplitude,
                filter_bypass: false,
                osc1_level: 0.78,
                osc2_level: 0.56,
                osc2_detune_cents: 6.0,
                cutoff_hz: 680.0,
                resonance: 0.18,
                drive: 0.28,
                attack_s: 0.004,
                decay_s: 0.55,
                sustain: 0.42,
                release_s: 0.32,
                filter_env_attack_s: 0.003,
                filter_env_decay_s: 0.42,
                filter_env_sustain: 0.28,
                filter_env_release_s: 0.25,
                filter_env_depth: 1.8,
                lfo_rate_hz: 3.8,
                lfo_depth_norm: 0.24,
                fm_amount: 0.65,
                fm_ratio: 2.0,
                vel_to_cutoff: 1.7,
                key_track: 0.42,
                glide_s: 0.0,
                chorus_mix: 0.44,
                chorus_rate_hz: 1.15,
                chorus_depth: 0.48,
                warmth_drive: 0.46,
                air_db: 1.8,
                space_mix: 0.26,
            },
        },
        SynthTarget {
            name: "liquid_acid_lead",
            midi_ref: 55,
            target_centroid_hz: 1_750.0,
            target_bands: [0.05, 0.18, 0.26, 0.30, 0.16, 0.05],
            target_tail_ratio: 0.45,
            target_vel_centroid_gain: 1.60,
            seed: SynthTimbreGenome {
                osc1_table: 6, // saw
                osc2_table: 7, // square
                lfo_wave: LfoWave::Triangle,
                lfo_target: LfoTarget::Cutoff,
                filter_bypass: false,
                osc1_level: 0.85,
                osc2_level: 0.48,
                osc2_detune_cents: 7.0,
                cutoff_hz: 640.0,
                resonance: 0.64,
                drive: 0.55,
                attack_s: 0.004,
                decay_s: 0.24,
                sustain: 0.46,
                release_s: 0.15,
                filter_env_attack_s: 0.003,
                filter_env_decay_s: 0.22,
                filter_env_sustain: 0.20,
                filter_env_release_s: 0.14,
                filter_env_depth: 2.9,
                lfo_rate_hz: 2.4,
                lfo_depth_norm: 0.16,
                fm_amount: 0.0,
                fm_ratio: 2.0,
                vel_to_cutoff: 1.8,
                key_track: 0.55,
                glide_s: 0.06,
                chorus_mix: 0.26,
                chorus_rate_hz: 1.40,
                chorus_depth: 0.35,
                warmth_drive: 0.52,
                air_db: 3.2,
                space_mix: 0.20,
            },
        },
        SynthTarget {
            name: "dream_tape_arp",
            midi_ref: 62,
            target_centroid_hz: 1_320.0,
            target_bands: [0.04, 0.24, 0.32, 0.26, 0.11, 0.03],
            target_tail_ratio: 0.28,
            target_vel_centroid_gain: 1.48,
            seed: SynthTimbreGenome {
                osc1_table: 7, // square
                osc2_table: 8, // triangle
                lfo_wave: LfoWave::Sine,
                lfo_target: LfoTarget::Pitch,
                filter_bypass: false,
                osc1_level: 0.72,
                osc2_level: 0.64,
                osc2_detune_cents: 1207.0,
                cutoff_hz: 1_050.0,
                resonance: 0.28,
                drive: 0.32,
                attack_s: 0.005,
                decay_s: 0.28,
                sustain: 0.24,
                release_s: 0.26,
                filter_env_attack_s: 0.004,
                filter_env_decay_s: 0.24,
                filter_env_sustain: 0.22,
                filter_env_release_s: 0.22,
                filter_env_depth: 2.0,
                lfo_rate_hz: 1.6,
                lfo_depth_norm: 0.18,
                fm_amount: 0.0,
                fm_ratio: 2.0,
                vel_to_cutoff: 1.5,
                key_track: 0.50,
                glide_s: 0.0,
                chorus_mix: 0.56,
                chorus_rate_hz: 0.85,
                chorus_depth: 0.62,
                warmth_drive: 0.42,
                air_db: 2.0,
                space_mix: 0.40,
            },
        },
        SynthTarget {
            name: "crystal_shimmer_pad",
            midi_ref: 67,
            target_centroid_hz: 2_200.0,
            target_bands: [0.02, 0.14, 0.24, 0.32, 0.20, 0.08],
            target_tail_ratio: 0.85,
            target_vel_centroid_gain: 1.40,
            seed: SynthTimbreGenome {
                osc1_table: 4, // glass
                osc2_table: 3, // metallic
                lfo_wave: LfoWave::Sine,
                lfo_target: LfoTarget::Cutoff,
                filter_bypass: false,
                osc1_level: 0.82,
                osc2_level: 0.55,
                osc2_detune_cents: 1205.0,
                cutoff_hz: 1_650.0,
                resonance: 0.32,
                drive: 0.18,
                attack_s: 0.18,
                decay_s: 0.70,
                sustain: 0.82,
                release_s: 0.90,
                filter_env_attack_s: 0.24,
                filter_env_decay_s: 0.85,
                filter_env_sustain: 0.62,
                filter_env_release_s: 0.75,
                filter_env_depth: 1.5,
                lfo_rate_hz: 0.65,
                lfo_depth_norm: 0.26,
                fm_amount: 1.1,
                fm_ratio: 2.0,
                vel_to_cutoff: 1.3,
                key_track: 0.50,
                glide_s: 0.0,
                chorus_mix: 0.64,
                chorus_rate_hz: 0.55,
                chorus_depth: 0.68,
                warmth_drive: 0.22,
                air_db: 5.5,
                space_mix: 0.54,
            },
        },
    ]
}

fn main() {
    let t0 = Instant::now();
    println!("=== Heuristic Learning Timbre Law Discovery (Modal 72B + Synth 66B) ===");

    // 1. 物理建模乐器 60 字节参数律搜索
    let modal_targets = build_modal_targets();
    let mut evolved_modals: Vec<(&'static str, ModalTimbreLaw, bool, ModalParams)> = Vec::new();

    println!("\n[Phase 1] Physical Modeling Instruments (60 bytes each):");
    println!(
        "{:<18} | {:>6} -> {:>6} | {:>7}Hz | {:>5}x | {:>5}x | {:>6}dB | Law (72B)",
        "Instrument", "Base", "HL72B", "Centr", "VelBr", "RegDc", "Peak"
    );
    for (idx, tgt) in modal_targets.iter().enumerate() {
        let (base_score, _bm, bvr, brr) = score_baseline_modal(tgt);
        let (law, hl_score, m, vr, rr) =
            evolve_modal(tgt, 0x9E37_79B9_7F4A_7C15 ^ ((idx as u64 + 1) * 7919));
        let code = law.encode_string();
        assert_eq!(code.len(), MODAL_LAW_BYTES);
        let peak_db = 20.0 * m.peak.max(1e-6).log10();
        println!(
            "{:<18} | {:>6.1} -> {:>6.1} | {:>7.0}Hz | {:>5.2}x | {:>5.2}x | {:>6.1}dB | {}  (base vel={:.2}x reg={:.2}x)",
            tgt.name, base_score, hl_score, m.centroid_hz, vr, rr, peak_db, code, bvr, brr
        );
        evolved_modals.push((tgt.name, law, tgt.is_bowed, tgt.baseline_params));
    }

    // 2. 合成器 54 字节音色基因组搜索
    let recipes: Vec<_> = FACTORY_RECIPES.iter().map(|&(_, r)| r).collect();
    let tables = PolySynthTables::from_recipes(&recipes);
    let synth_targets = build_synth_targets();
    let mut evolved_synths: Vec<(&'static str, SynthTimbreGenome)> = Vec::new();

    println!("\n[Phase 2] Synthesizer Timbre Genomes (54 bytes each):");
    println!(
        "{:<20} | {:>6} -> {:>6} | {:>7}Hz | {:>5}x | {:>6}dB | Genome (66B)",
        "Synth Patch", "Seed", "HL66B", "Centr", "VelBr", "Peak"
    );
    for (idx, tgt) in synth_targets.iter().enumerate() {
        let (seed_score, _, _) = score_synth_genome(&tgt.seed, &tables, tgt);
        let (genome, hl_score, m, vr) = evolve_synth(
            tgt,
            &tables,
            0xD1B5_4A32_D192_ED03 ^ ((idx as u64 + 1) * 104_729),
        );
        let code = genome.encode_string();
        assert_eq!(code.len(), SYNTH_GENOME_BYTES);
        let peak_db = 20.0 * m.peak.max(1e-6).log10();
        println!(
            "{:<20} | {:>6.1} -> {:>6.1} | {:>7.0}Hz | {:>5.2}x | {:>6.1}dB | {}",
            tgt.name, seed_score, hl_score, m.centroid_hz, vr, peak_db, code
        );
        evolved_synths.push((tgt.name, genome));
    }

    // 3. 渲染 A/B 实耳试听 WAV #1：物理建模（A=原始 ModalVoice vs B=72B HL 演化乐器 + 8乐器巡礼 + Morph）
    let mut mod_l = Vec::new();
    let mut mod_r = Vec::new();

    // 3a. 4 件代表乐器的 A/B 直接对比（每件先 A 原始基线，间隔 0.35s，再 B 72B 参数律）
    let ab_indices = [0_usize, 1, 3, 6]; // concert_grand, nylon_guitar, rosewood_marimba, bronze_bell
    let ab_phrases: [&[(f32, u8, u8, f32)]; 4] = [
        // Piano: p -> f arpeggiated Cmaj9
        &[
            (0.00, 48, 48, 0.9),
            (0.22, 55, 62, 0.9),
            (0.44, 60, 82, 0.9),
            (0.66, 64, 102, 0.9),
            (0.88, 67, 118, 1.1),
            (1.10, 74, 115, 1.2),
        ],
        // Nylon guitar: fingerstyle Em9
        &[
            (0.00, 52, 52, 0.9),
            (0.20, 59, 68, 0.9),
            (0.40, 64, 84, 0.9),
            (0.60, 67, 104, 0.9),
            (0.80, 71, 116, 1.0),
            (1.00, 66, 92, 1.1),
        ],
        // Rosewood marimba: woody rhythmic motif
        &[
            (0.00, 55, 50, 0.6),
            (0.18, 60, 72, 0.6),
            (0.36, 64, 92, 0.6),
            (0.54, 67, 112, 0.6),
            (0.72, 72, 118, 0.8),
            (0.92, 67, 86, 0.8),
        ],
        // Bronze bell: resonant fifths
        &[
            (0.00, 60, 55, 1.1),
            (0.45, 67, 88, 1.1),
            (0.90, 72, 118, 1.4),
        ],
    ];

    for (k, &idx) in ab_indices.iter().enumerate() {
        let (_, law, is_bowed, base_p) = evolved_modals[idx];
        render_baseline_phrase(
            law.model,
            law.exciter,
            &base_p,
            ab_phrases[k],
            is_bowed,
            2.35,
            0.34,
            &mut mod_l,
            &mut mod_r,
        );
        render_modal_phrase(
            &law,
            ab_phrases[k],
            is_bowed,
            2.55,
            0.34,
            &mut mod_l,
            &mut mod_r,
        );
    }

    // 3b. 其余 4 件特色乐器展示（guzheng_silk, rhodes_tine, chamber_cello, concert_timpani）
    type NoteSlice<'a> = &'a [(f32, u8, u8, f32)];
    let extra_phrases: [(usize, NoteSlice<'_>); 4] = [
        (
            2, // guzheng_silk: D major pentatonic cascade
            &[
                (0.00, 50, 62, 0.9),
                (0.15, 57, 78, 0.9),
                (0.30, 62, 92, 0.9),
                (0.45, 66, 108, 0.9),
                (0.60, 69, 116, 1.0),
                (0.75, 74, 120, 1.3),
            ],
        ),
        (
            4, // rhodes_tine: lush Dm9 chord
            &[
                (0.00, 50, 76, 1.5),
                (0.06, 57, 84, 1.5),
                (0.12, 60, 92, 1.5),
                (0.18, 64, 102, 1.5),
                (0.24, 69, 110, 1.5),
            ],
        ),
        (
            5, // chamber_cello: expressive bowed line
            &[
                (0.00, 48, 86, 0.85),
                (0.90, 52, 98, 0.70),
                (1.65, 55, 110, 0.95),
            ],
        ),
        (
            7, // concert_timpani: orchestral roll + accent
            &[
                (0.00, 43, 52, 0.7),
                (0.18, 43, 68, 0.7),
                (0.36, 43, 86, 0.7),
                (0.54, 48, 105, 0.8),
                (0.84, 43, 122, 1.2),
            ],
        ),
    ];
    for (idx, phrase) in extra_phrases {
        let (_, law, is_bowed, _) = evolved_modals[idx];
        render_modal_phrase(&law, phrase, is_bowed, 2.75, 0.34, &mut mod_l, &mut mod_r);
    }

    // 3c. 连续音色变形（nylon_guitar -> rosewood_marimba -> bronze_bell）
    let morph_notes = [57_u8, 60, 64, 67, 69, 72, 67, 64];
    for (step, &midi) in morph_notes.iter().enumerate() {
        let t = step as f32 / (morph_notes.len() - 1) as f32;
        let morphed = if t < 0.5 {
            ModalTimbreLaw::morph(&evolved_modals[1].1, &evolved_modals[3].1, t * 2.0)
        } else {
            ModalTimbreLaw::morph(&evolved_modals[3].1, &evolved_modals[6].1, (t - 0.5) * 2.0)
        };
        render_modal_phrase(
            &morphed,
            &[(0.0, midi, 100, 0.45)],
            false,
            0.38,
            0.36,
            &mut mod_l,
            &mut mod_r,
        );
    }

    // 轻微峰值归一化到 -1.5 dBFS，确保实耳试听响度均衡且零削波
    let norm_peak = |l: &mut [f32], r: &mut [f32]| -> (f32, f32) {
        let mut p = 0.0_f32;
        for (&a, &b) in l.iter().zip(r.iter()) {
            p = p.max(a.abs()).max(b.abs());
        }
        let scale = if p > 1e-6 { (0.84 / p).min(2.5) } else { 1.0 };
        let mut sum_sq = 0.0_f64;
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            *a *= scale;
            *b *= scale;
            sum_sq += f64::from(*a) * f64::from(*a) + f64::from(*b) * f64::from(*b);
        }
        let rms = (sum_sq / (2.0 * l.len().max(1) as f64)).sqrt() as f32;
        (p * scale, rms)
    };

    let (mp, mrms) = norm_peak(&mut mod_l, &mut mod_r);
    let modal_wav = "/tmp/hl_v2_ab_modal_instruments.wav";
    write_wav_24bit_stereo(modal_wav, &mod_l, &mod_r).expect("write modal wav");
    println!(
        "\nRendered {} ({:.1}s, Peak={:.1} dBFS, RMS={:.1} dBFS)",
        modal_wav,
        mod_l.len() as f32 / SR,
        20.0 * mp.max(1e-6).log10(),
        20.0 * mrms.max(1e-6).log10(),
    );

    // 4. 渲染试听 WAV #2：8 件 66B 合成器音色基因组 + 宏快调 + 连续 Morph
    let mut syn_l = Vec::new();
    let mut syn_r = Vec::new();
    let synth_phrases: [&[(f32, u8, u8, f32)]; 8] = [
        // warm_analog_brass
        &[
            (0.00, 53, 88, 0.9),
            (0.02, 57, 92, 0.9),
            (0.04, 60, 96, 0.9),
            (1.00, 55, 108, 1.0),
            (1.02, 59, 112, 1.0),
            (1.04, 62, 116, 1.0),
        ],
        // glass_fm_pluck
        &[
            (0.00, 64, 70, 0.35),
            (0.22, 67, 88, 0.35),
            (0.44, 71, 104, 0.35),
            (0.66, 76, 118, 0.55),
            (0.95, 74, 96, 0.55),
        ],
        // velvet_sub_bass
        &[
            (0.00, 40, 88, 0.55),
            (0.60, 43, 100, 0.55),
            (1.20, 45, 115, 0.70),
        ],
        // cinematic_choir_pad
        &[
            (0.00, 57, 86, 1.6),
            (0.05, 60, 90, 1.6),
            (0.10, 64, 94, 1.6),
            (0.15, 67, 98, 1.6),
        ],
        // neo_soul_keys
        &[
            (0.00, 53, 72, 1.1),
            (0.05, 57, 82, 1.1),
            (0.10, 60, 92, 1.1),
            (0.15, 64, 104, 1.1),
            (1.20, 55, 96, 1.0),
            (1.25, 62, 108, 1.0),
        ],
        // liquid_acid_lead
        &[
            (0.00, 48, 86, 0.24),
            (0.25, 51, 98, 0.24),
            (0.50, 55, 112, 0.24),
            (0.75, 60, 120, 0.40),
            (1.20, 58, 102, 0.45),
        ],
        // dream_tape_arp
        &[
            (0.00, 60, 74, 0.28),
            (0.20, 64, 86, 0.28),
            (0.40, 67, 98, 0.28),
            (0.60, 71, 112, 0.28),
            (0.80, 72, 116, 0.45),
        ],
        // crystal_shimmer_pad
        &[
            (0.00, 60, 82, 1.5),
            (0.06, 67, 90, 1.5),
            (0.12, 71, 98, 1.5),
            (0.18, 76, 106, 1.5),
        ],
    ];

    for (idx, (_, g)) in evolved_synths.iter().enumerate() {
        render_synth_phrase(
            g,
            &tables,
            synth_phrases[idx],
            2.25,
            0.34,
            &mut syn_l,
            &mut syn_r,
        );
    }

    // 4b. 4-Macro 快速自适应演示（warm_analog_brass：暗暖 -> 原音 -> 亮脆强冲击）
    let brass = evolved_synths[0].1;
    let macros = [
        (-0.7, 0.6, -0.4, 0.1),
        (0.0, 0.0, 0.0, 0.0),
        (0.8, -0.2, 0.8, 0.5),
    ];
    for (br, wa, pu, mo) in macros {
        let adapted = brass.adapt_macros(br, wa, pu, mo);
        render_synth_phrase(
            &adapted,
            &tables,
            &[(0.0, 55, 105, 0.75), (0.02, 62, 105, 0.75)],
            1.05,
            0.34,
            &mut syn_l,
            &mut syn_r,
        );
    }

    // 4c. 连续 Morph（velvet_sub_bass -> warm_analog_brass -> crystal_shimmer_pad）
    for step in 0..6 {
        let t = step as f32 / 5.0;
        let g = if t < 0.5 {
            SynthTimbreGenome::morph(&evolved_synths[2].1, &evolved_synths[0].1, t * 2.0)
        } else {
            SynthTimbreGenome::morph(&evolved_synths[0].1, &evolved_synths[7].1, (t - 0.5) * 2.0)
        };
        render_synth_phrase(
            &g,
            &tables,
            &[(0.0, 52 + step * 3, 100, 0.45)],
            0.60,
            0.34,
            &mut syn_l,
            &mut syn_r,
        );
    }

    let (sp, srms) = norm_peak(&mut syn_l, &mut syn_r);
    let synth_wav = "/tmp/hl_v2_ab_synth_genomes.wav";
    write_wav_24bit_stereo(synth_wav, &syn_l, &syn_r).expect("write synth wav");
    println!(
        "Rendered {} ({:.1}s, Peak={:.1} dBFS, RMS={:.1} dBFS)",
        synth_wav,
        syn_l.len() as f32 / SR,
        20.0 * sp.max(1e-6).log10(),
        20.0 * srms.max(1e-6).log10(),
    );

    println!(
        "\nTotal compact footprint: 8 modal (576 B) + 8 synth (528 B) = {} bytes (~1.08 KB) in {:.2}s",
        8 * MODAL_LAW_BYTES + 8 * SYNTH_GENOME_BYTES,
        t0.elapsed().as_secs_f32()
    );
}
