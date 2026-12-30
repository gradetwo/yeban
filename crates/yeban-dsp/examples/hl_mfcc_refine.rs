//! 目标驱动启发式学习：多帧 MFCC + 24 段 Log-Mel 频谱包络匹配（Gen-3 精调）。
//!
//! 从现有 `MODAL_TIMBRE_LIBRARY`（72 字节参数律）出发，以真实声学物理参考干声的
//! 三帧（起振 Attack 0–64ms / 主体 Body 90–260ms / 余振 Tail 360–680ms）13 维 MFCC、
//! 24 段 Log-Mel 频谱包络与时变亮度轨迹为目标，通过自适应退火 + 精英交叉进一步精调
//! 8 件物理建模乐器的 72 字节参数律。
//!
//! 支持传入真实干声 WAV 文件覆盖内置物理参考：
//! `cargo run -p yeban-dsp --release --example hl_mfcc_refine -- --ref-wav concert_grand=/path/to/piano.wav`

#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::env;
use std::fs::File;
use std::io::Read;
use std::time::Instant;

use yeban_dsp::modal::{ModalExcitation, ModalModel, ModalParams, ModalVoice};
use yeban_dsp::timbre_law::{
    MODAL_LAW_BYTES, MODAL_TIMBRE_LIBRARY, ModalInstrumentVoice, ModalTimbreLaw,
};

const SR: f32 = 48_000.0;
const MEL_BANDS: usize = 24;
const MFCC_DIM: usize = 13;
const FFT_N: usize = 4096;

#[derive(Clone, Copy)]
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn f32_01(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn normal(&mut self) -> f32 {
        let u1 = self.f32_01().max(1e-7);
        let u2 = self.f32_01();
        (-2.0 * u1.ln()).sqrt() * (core::f32::consts::TAU * u2).cos()
    }
}

#[derive(Clone, Copy, Debug)]
struct FrameSpectrum {
    log_mel: [f32; MEL_BANDS],
    mfcc: [f32; MFCC_DIM],
    centroid_hz: f32,
    rms: f32,
}

#[derive(Clone, Copy, Debug)]
struct MultiFrameFeatures {
    frames: [FrameSpectrum; 3], // 0: Attack, 1: Body, 2: Tail
    peak: f32,
    dc: f32,
    rms: f32,
    tail_ratio: f32,
    max_d2: f32,
    non_finite: usize,
}

fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(mel: f32) -> f32 {
    700.0 * (10.0_f32.powf(mel / 2595.0) - 1.0)
}

struct MelBank {
    centers_hz: [f32; MEL_BANDS + 2],
    dct: [[f32; MEL_BANDS]; MFCC_DIM],
}

impl MelBank {
    fn new(f_min: f32, f_max: f32) -> Self {
        let m_min = hz_to_mel(f_min);
        let m_max = hz_to_mel(f_max);
        let mut centers_hz = [0.0_f32; MEL_BANDS + 2];
        for (i, dst) in centers_hz.iter_mut().enumerate() {
            let frac = i as f32 / (MEL_BANDS + 1) as f32;
            *dst = mel_to_hz(m_min + frac * (m_max - m_min));
        }
        let mut dct = [[0.0_f32; MEL_BANDS]; MFCC_DIM];
        let scale = (2.0_f32 / MEL_BANDS as f32).sqrt();
        for (k, row) in dct.iter_mut().enumerate() {
            for (m, dst) in row.iter_mut().enumerate() {
                *dst = scale
                    * (core::f32::consts::PI * k as f32 * (m as f32 + 0.5) / MEL_BANDS as f32)
                        .cos();
            }
        }
        Self { centers_hz, dct }
    }

    fn analyze_frame(&self, samples: &[f32], start_s: f32, sr: f32) -> FrameSpectrum {
        let n = samples.len();
        let start = ((start_s * sr) as usize).min(n.saturating_sub(FFT_N));
        let avail = (n - start).min(FFT_N);
        let mut re = vec![0.0_f64; FFT_N];
        let mut im = vec![0.0_f64; FFT_N];
        let mut sq = 0.0_f64;
        for i in 0..avail {
            let s = samples[start + i];
            sq += f64::from(s) * f64::from(s);
            let w = 0.5 - 0.5 * (core::f32::consts::TAU * i as f32 / FFT_N as f32).cos();
            re[i] = f64::from(s * w);
        }
        let rms = (sq / avail.max(1) as f64).sqrt() as f32;
        yeban_dsp::math::fft(&mut re, &mut im, false);

        let bin_hz = sr / FFT_N as f32;
        let mut mel_e = [0.0_f64; MEL_BANDS];
        let mut num_c = 0.0_f64;
        let mut den_c = 0.0_f64;

        for k in 1..(FFT_N / 2) {
            let f = k as f32 * bin_hz;
            if f > 14_500.0 {
                break;
            }
            let p = re[k] * re[k] + im[k] * im[k];
            let mag = p.sqrt();
            num_c += f64::from(f) * mag;
            den_c += mag;
            for b in 0..MEL_BANDS {
                let fl = self.centers_hz[b];
                let fc = self.centers_hz[b + 1];
                let fh = self.centers_hz[b + 2];
                if f > fl && f < fh {
                    let w = if f <= fc {
                        (f - fl) / (fc - fl).max(1e-6)
                    } else {
                        (fh - f) / (fh - fc).max(1e-6)
                    };
                    mel_e[b] += p * f64::from(w);
                }
            }
        }

        // 归一化每帧总能量，使 Log-Mel 与 MFCC 只聚焦“音色形状”而非绝对响度。
        let sum_e: f64 = mel_e.iter().sum::<f64>().max(1e-18);
        let mut log_mel = [0.0_f32; MEL_BANDS];
        for b in 0..MEL_BANDS {
            let norm = (mel_e[b] / sum_e).max(1e-8);
            log_mel[b] = norm.ln() as f32;
        }

        let mut mfcc = [0.0_f32; MFCC_DIM];
        for k in 0..MFCC_DIM {
            let mut acc = 0.0_f32;
            for m in 0..MEL_BANDS {
                acc += self.dct[k][m] * log_mel[m];
            }
            mfcc[k] = acc;
        }

        let centroid_hz = if den_c > 1e-12 {
            (num_c / den_c) as f32
        } else {
            0.0
        };
        FrameSpectrum {
            log_mel,
            mfcc,
            centroid_hz,
            rms,
        }
    }

    fn analyze_multiframe(&self, samples: &[f32], sr: f32) -> MultiFrameFeatures {
        let n = samples.len().max(1);
        let mut peak = 0.0_f32;
        let mut sum = 0.0_f64;
        let mut sum_sq = 0.0_f64;
        let mut max_d2 = 0.0_f32;
        let mut non_finite = 0_usize;
        for (i, &s) in samples.iter().enumerate() {
            if !s.is_finite() {
                non_finite += 1;
                continue;
            }
            peak = peak.max(s.abs());
            sum += f64::from(s);
            sum_sq += f64::from(s) * f64::from(s);
            if i >= 2 && samples[i - 1].is_finite() && samples[i - 2].is_finite() {
                let d2 = (s - 2.0 * samples[i - 1] + samples[i - 2]).abs();
                max_d2 = max_d2.max(d2);
            }
        }
        let f_atk = self.analyze_frame(samples, 0.004, sr);
        let f_body = self.analyze_frame(samples, 0.110, sr);
        let f_tail = self.analyze_frame(samples, 0.400, sr);
        let tail_ratio = if f_atk.rms > 1e-6 {
            (f_tail.rms / f_atk.rms).clamp(0.0, 2.0)
        } else {
            0.0
        };
        MultiFrameFeatures {
            frames: [f_atk, f_body, f_tail],
            peak,
            dc: (sum / n as f64) as f32,
            rms: (sum_sq / n as f64).sqrt() as f32,
            tail_ratio,
            max_d2,
            non_finite,
        }
    }
}

/// 计算两个多帧特征的感知 MFCC 距离（越小越逼近真实声学参考）。
fn multiframe_mfcc_distance(a: &MultiFrameFeatures, b: &MultiFrameFeatures) -> f32 {
    let frame_weights = [0.38_f32, 0.37, 0.25];
    let mut total = 0.0_f32;
    for (fi, &fw) in frame_weights.iter().enumerate() {
        let mut sq = 0.0_f32;
        // 跳过 c0（总能量），对 c1..c12 做轻微升维加权以平衡低/高阶倒谱系数。
        for k in 1..MFCC_DIM {
            let lifter = 1.0 + 0.12 * (k as f32);
            let d = (a.frames[fi].mfcc[k] - b.frames[fi].mfcc[k]) * lifter;
            sq += d * d;
        }
        total += fw * (sq / (MFCC_DIM - 1) as f32).sqrt();
    }
    total
}

/// 计算 24 段 Log-Mel 多帧包络平均 L1 误差。
fn multiframe_mel_l1(a: &MultiFrameFeatures, b: &MultiFrameFeatures) -> f32 {
    let frame_weights = [0.38_f32, 0.37, 0.25];
    let mut total = 0.0_f32;
    for (fi, &fw) in frame_weights.iter().enumerate() {
        let mut l1 = 0.0_f32;
        for m in 0..MEL_BANDS {
            l1 += (a.frames[fi].log_mel[m] - b.frames[fi].log_mel[m]).abs();
        }
        total += fw * (l1 / MEL_BANDS as f32);
    }
    total
}

/// 读取外部单声道/立体声 16/24-bit PCM WAV 作为真实干声参考（可选 CLI 覆盖）。
fn load_wav_mono(path: &str) -> Result<Vec<f32>, String> {
    let mut file = File::open(path).map_err(|e| format!("open {path}: {e}"))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| format!("read {path}: {e}"))?;
    if buf.len() < 44 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WAVE" {
        return Err(format!("{path}: not a RIFF/WAVE file"));
    }
    let mut pos = 12_usize;
    let mut channels = 1_u16;
    let mut bits = 16_u16;
    let mut data_slice: Option<&[u8]> = None;
    while pos + 8 <= buf.len() {
        let id = &buf[pos..pos + 4];
        let sz =
            u32::from_le_bytes([buf[pos + 4], buf[pos + 5], buf[pos + 6], buf[pos + 7]]) as usize;
        let body = pos + 8;
        if body + sz > buf.len() {
            break;
        }
        if id == b"fmt " && sz >= 16 {
            channels = u16::from_le_bytes([buf[body + 2], buf[body + 3]]);
            bits = u16::from_le_bytes([buf[body + 14], buf[body + 15]]);
        } else if id == b"data" {
            data_slice = Some(&buf[body..body + sz]);
        }
        pos = body + sz + (sz & 1);
    }
    let data = data_slice.ok_or_else(|| format!("{path}: missing data chunk"))?;
    let ch = usize::from(channels.max(1));
    let bps = usize::from(bits / 8);
    if bps != 2 && bps != 3 {
        return Err(format!("{path}: unsupported bit depth {bits}"));
    }
    let frames = data.len() / (ch * bps);
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut acc = 0.0_f32;
        for c in 0..ch {
            let off = (f * ch + c) * bps;
            let sample = if bps == 2 {
                i16::from_le_bytes([data[off], data[off + 1]]) as f32 / 32768.0
            } else {
                let raw = (i32::from(data[off]))
                    | (i32::from(data[off + 1]) << 8)
                    | (i32::from(data[off + 2] as i8) << 16);
                raw as f32 / 8_388_608.0
            };
            acc += sample;
        }
        out.push(acc / ch as f32);
    }
    Ok(out)
}

/// 声学物理参考干声生成器（基于 Fletcher & Rossing 乐器声学实测泛音律、腔体共振峰与时变阻尼曲线）。
fn synthesize_acoustic_reference(name: &str, midi_note: u8) -> Vec<f32> {
    let frames = (0.95 * SR) as usize;
    let f0 = 440.0 * 2.0_f32.powf((i32::from(midi_note) - 69) as f32 / 12.0);
    let mut out = vec![0.0_f32; frames];
    let mut rng = Rng(0x517C_C1B7_2722_0A95 ^ u64::from(midi_note));

    // 二阶共振峰滤波器辅助（直接应用在参考波形上模拟真实木箱/音板辐射响应）。
    let apply_peak = |buf: &mut [f32], fc: f32, q: f32, gain_db: f32| {
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = core::f32::consts::TAU * (fc / SR).clamp(0.0005, 0.45);
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * q.max(0.4));
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * c;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * c;
        let a2 = 1.0 - alpha / a;
        let (mut z1, mut z2) = (0.0_f32, 0.0_f32);
        for x in buf.iter_mut() {
            let y = (b0 / a0) * *x + z1;
            z1 = (b1 / a0) * *x - (a1 / a0) * y + z2;
            z2 = (b2 / a0) * *x - (a2 / a0) * y;
            *x = y;
        }
    };

    match name {
        "concert_grand" => {
            // 施坦威 D 型中音区：B ≈ 3.8e-4 刚性拉伸、三弦微拍、毡槌 12ms 瞬态、210/850/2400 Hz 音板峰
            let b_inharm = 0.000_38_f32;
            for k in 1..=22 {
                let kf = k as f32;
                let fk = f0 * kf * (1.0 + b_inharm * kf * kf).sqrt();
                if fk >= SR * 0.44 {
                    break;
                }
                let amp = (1.0 / kf.powf(1.18)) * (1.0 + 0.12 * (kf * 0.7).sin());
                let decay_rate = 1.45 + 0.34 * kf.powf(1.32);
                let detune = 1.0 + 0.0009 * if k % 2 == 0 { 1.0 } else { -1.0 };
                let ph0 = rng.f32_01() * core::f32::consts::TAU;
                for (i, dst) in out.iter_mut().enumerate() {
                    let t = i as f32 / SR;
                    let atk = 1.0 - (-t / 0.0035).exp();
                    let env = atk * (-decay_rate * t).exp();
                    let s1 = (core::f32::consts::TAU * fk * t + ph0).sin();
                    let s2 = (core::f32::consts::TAU * fk * detune * t + ph0 + 0.4).sin();
                    *dst += amp * env * (0.62 * s1 + 0.38 * s2);
                }
            }
            // 毡槌敲击微瞬态
            for (i, dst) in out.iter_mut().enumerate() {
                let t = i as f32 / SR;
                if t < 0.025 {
                    *dst += 0.14 * (-t / 0.004).exp() * rng.normal();
                }
            }
            apply_peak(&mut out, 210.0, 1.8, 4.5);
            apply_peak(&mut out, 850.0, 2.2, 2.8);
            apply_peak(&mut out, 2400.0, 2.6, 1.8);
        }
        "nylon_guitar" => {
            // 古典尼龙吉他：低刚性柔和泛音、A0=102Hz 空气孔 + T1=205Hz 面板 + 480Hz 琴桥
            for k in 1..=16 {
                let kf = k as f32;
                let fk = f0 * kf * (1.0 + 0.000_08 * kf * kf).sqrt();
                if fk >= SR * 0.44 {
                    break;
                }
                let pluck_comb = (core::f32::consts::PI * kf * 0.18).sin().abs().max(0.18);
                let amp = pluck_comb / kf.powf(1.38);
                let decay_rate = 1.8 + 0.48 * kf.powf(1.42);
                let ph0 = rng.f32_01() * core::f32::consts::TAU;
                for (i, dst) in out.iter_mut().enumerate() {
                    let t = i as f32 / SR;
                    let pitch_drop = 1.0 + 0.005 * (-t / 0.022).exp();
                    let atk = 1.0 - (-t / 0.004).exp();
                    let env = atk * (-decay_rate * t).exp();
                    *dst += amp * env * (core::f32::consts::TAU * fk * pitch_drop * t + ph0).sin();
                }
            }
            apply_peak(&mut out, 108.0, 2.4, 5.0);
            apply_peak(&mut out, 215.0, 2.2, 4.2);
            apply_peak(&mut out, 490.0, 2.0, 2.2);
        }
        "guzheng_silk" => {
            // 古筝缠丝尼龙钢弦：明亮指甲拨弦、明显张力音高回弹、丰富高次泛音但高频衰减较快
            for k in 1..=26 {
                let kf = k as f32;
                let fk = f0 * kf * (1.0 + 0.000_22 * kf * kf).sqrt();
                if fk >= SR * 0.44 {
                    break;
                }
                let pluck_comb = (core::f32::consts::PI * kf * 0.11).sin().abs().max(0.22);
                let amp = pluck_comb / kf.powf(0.92);
                let decay_rate = 1.55 + 0.52 * kf.powf(1.38);
                let ph0 = rng.f32_01() * core::f32::consts::TAU;
                for (i, dst) in out.iter_mut().enumerate() {
                    let t = i as f32 / SR;
                    let pitch_drop = 1.0 + 0.011 * (-t / 0.028).exp();
                    let atk = 1.0 - (-t / 0.002).exp();
                    let env = atk * (-decay_rate * t).exp();
                    *dst += amp * env * (core::f32::consts::TAU * fk * pitch_drop * t + ph0).sin();
                }
            }
            for (i, dst) in out.iter_mut().enumerate() {
                let t = i as f32 / SR;
                if t < 0.018 {
                    *dst += 0.18 * (-t / 0.003).exp() * rng.normal();
                }
            }
            apply_peak(&mut out, 310.0, 2.0, 3.8);
            apply_peak(&mut out, 1650.0, 2.4, 3.6);
            apply_peak(&mut out, 3600.0, 2.2, 2.5);
        }
        "rosewood_marimba" => {
            // 玫瑰木马林巴：拱形调音音条 1 : 4.0 : 10.0，共鸣管强化基频，极快高次衰减
            let ratios = [1.0_f32, 3.98, 9.85, 17.5];
            let amps = [1.0_f32, 0.34, 0.12, 0.05];
            let decays = [3.2_f32, 11.0, 26.0, 48.0];
            for idx in 0..ratios.len() {
                let fk = f0 * ratios[idx];
                if fk >= SR * 0.44 {
                    continue;
                }
                for (i, dst) in out.iter_mut().enumerate() {
                    let t = i as f32 / SR;
                    let atk = 1.0 - (-t / 0.004).exp();
                    let env = atk * (-decays[idx] * t).exp();
                    *dst += amps[idx] * env * (core::f32::consts::TAU * fk * t).sin();
                }
            }
            for (i, dst) in out.iter_mut().enumerate() {
                let t = i as f32 / SR;
                if t < 0.016 {
                    *dst += 0.16 * (-t / 0.003).exp() * rng.normal();
                }
            }
            apply_peak(&mut out, f0.max(180.0), 3.2, 5.5);
            apply_peak(&mut out, 920.0, 2.0, 2.0);
        }
        "rhodes_tine" => {
            // Fender Rhodes 音叉：清脆金属钟音起振 + 温暖长基频 + 拾音器非对称 bark
            let ratios = [1.0_f32, 2.0, 3.0, 6.27, 17.55];
            let amps = [1.0_f32, 0.42, 0.18, 0.24, 0.08];
            let decays = [1.25_f32, 2.4, 4.2, 14.0, 32.0];
            for idx in 0..ratios.len() {
                let fk = f0 * ratios[idx];
                if fk >= SR * 0.44 {
                    continue;
                }
                for (i, dst) in out.iter_mut().enumerate() {
                    let t = i as f32 / SR;
                    let atk = 1.0 - (-t / 0.0025).exp();
                    let env = atk * (-decays[idx] * t).exp();
                    *dst += amps[idx] * env * (core::f32::consts::TAU * fk * t).sin();
                }
            }
            // 非对称电磁拾音器饱和
            for x in &mut out {
                let v = *x * 1.15;
                *x = (v + 0.18 * v * v.abs()).tanh();
            }
            apply_peak(&mut out, 420.0, 1.8, 3.2);
            apply_peak(&mut out, 2100.0, 2.5, 2.4);
        }
        "chamber_cello" => {
            // 室内乐大提琴：慢起弓包络、持续弓压谐波、Stradivarius 三共振峰 (275/510/2400 Hz) + 细腻弓毛声
            for k in 1..=18 {
                let kf = k as f32;
                let fk = f0 * kf;
                if fk >= SR * 0.44 {
                    break;
                }
                let amp = 1.0 / kf.powf(1.12);
                let ph0 = rng.f32_01() * core::f32::consts::TAU;
                for (i, dst) in out.iter_mut().enumerate() {
                    let t = i as f32 / SR;
                    let bow_env = if t < 0.65 {
                        (1.0 - (-t / 0.075).exp())
                            * (0.92 + 0.08 * (core::f32::consts::TAU * 5.2 * t).sin())
                    } else {
                        (-(t - 0.65) / 0.14).exp()
                    };
                    let vib = 1.0
                        + 0.004 * (core::f32::consts::TAU * 5.4 * t).sin() * (t / 0.25).min(1.0);
                    *dst += amp * bow_env * (core::f32::consts::TAU * fk * vib * t + ph0).sin();
                }
            }
            for (i, dst) in out.iter_mut().enumerate() {
                let t = i as f32 / SR;
                let env = if t < 0.65 {
                    (1.0 - (-t / 0.06).exp()) * 0.035
                } else {
                    (-(t - 0.65) / 0.10).exp() * 0.035
                };
                *dst += env * rng.normal();
            }
            apply_peak(&mut out, 275.0, 2.6, 5.2);
            apply_peak(&mut out, 520.0, 2.4, 3.8);
            apply_peak(&mut out, 2350.0, 2.8, 2.5);
        }
        "bronze_bell" => {
            // 教堂青铜钟：经典小三度钟律 0.5 (Hum), 1.0 (Prime), 1.20 (Tierce), 1.50 (Quint), 2.00 (Nominal), 2.51, 3.01
            let ratios = [0.5_f32, 1.0, 1.20, 1.50, 2.00, 2.51, 3.01, 4.02];
            let amps = [0.65_f32, 1.0, 0.72, 0.45, 0.80, 0.34, 0.26, 0.15];
            let decays = [0.75_f32, 1.05, 1.35, 1.9, 2.3, 3.6, 4.8, 7.5];
            for idx in 0..ratios.len() {
                let fk = f0 * ratios[idx];
                if fk >= SR * 0.44 {
                    continue;
                }
                for (i, dst) in out.iter_mut().enumerate() {
                    let t = i as f32 / SR;
                    let atk = 1.0 - (-t / 0.0018).exp();
                    let env = atk * (-decays[idx] * t).exp();
                    let beat = 1.0 + 0.0018 * if idx % 2 == 0 { 1.0 } else { -1.0 };
                    *dst += amps[idx]
                        * env
                        * (0.65 * (core::f32::consts::TAU * fk * t).sin()
                            + 0.35 * (core::f32::consts::TAU * fk * beat * t).sin());
                }
            }
            apply_peak(&mut out, 1050.0, 1.8, 2.5);
        }
        "concert_timpani" => {
            // 交响定音鼓：铜锅耦合膜模态 1.0 : 1.50 : 1.98 : 2.44 : 2.91 + 明显的鼓皮起振音高下潜
            let ratios = [1.0_f32, 1.50, 1.98, 2.44, 2.91, 3.45];
            let amps = [1.0_f32, 0.62, 0.38, 0.22, 0.12, 0.07];
            let decays = [1.9_f32, 3.1, 4.8, 7.2, 10.5, 15.0];
            for idx in 0..ratios.len() {
                let fk = f0 * ratios[idx];
                if fk >= SR * 0.44 {
                    continue;
                }
                for (i, dst) in out.iter_mut().enumerate() {
                    let t = i as f32 / SR;
                    let pitch_drop = 1.0 + 0.022 * (-t / 0.030).exp();
                    let atk = 1.0 - (-t / 0.004).exp();
                    let env = atk * (-decays[idx] * t).exp();
                    *dst += amps[idx] * env * (core::f32::consts::TAU * fk * pitch_drop * t).sin();
                }
            }
            for (i, dst) in out.iter_mut().enumerate() {
                let t = i as f32 / SR;
                if t < 0.022 {
                    *dst += 0.22 * (-t / 0.005).exp() * rng.normal();
                }
            }
            apply_peak(&mut out, f0.max(90.0), 2.5, 4.5);
            apply_peak(&mut out, 310.0, 1.8, 2.2);
        }
        _ => {}
    }

    // 峰值归一化到 -3 dBFS
    let peak = out.iter().fold(0.0_f32, |m, &s| m.max(s.abs())).max(1e-6);
    let g = 0.70 / peak;
    for s in &mut out {
        *s *= g;
    }
    out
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

fn render_baseline_mono(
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

struct RefineSpec {
    name: &'static str,
    midi_ref: u8,
    is_bowed: bool,
    target_vel_ratio: f32,
    target_reg_ratio: f32,
    baseline_params: ModalParams,
}

fn build_specs() -> Vec<RefineSpec> {
    vec![
        RefineSpec {
            name: "concert_grand",
            midi_ref: 60,
            is_bowed: false,
            target_vel_ratio: 1.35,
            target_reg_ratio: 0.48,
            baseline_params: ModalParams {
                damping: 0.0012,
                damping_slope: 0.0020,
                stiffness: 0.0004,
                excitation_x: 0.13,
                pickup_x: 0.25,
                coupling: 0.02,
                coupling_ratio: 1.002,
                ..ModalParams::default()
            },
        },
        RefineSpec {
            name: "nylon_guitar",
            midi_ref: 57,
            is_bowed: false,
            target_vel_ratio: 1.30,
            target_reg_ratio: 0.50,
            baseline_params: ModalParams {
                damping: 0.0018,
                damping_slope: 0.0035,
                stiffness: 0.0001,
                excitation_x: 0.18,
                pickup_x: 0.28,
                ..ModalParams::default()
            },
        },
        RefineSpec {
            name: "guzheng_silk",
            midi_ref: 62,
            is_bowed: false,
            target_vel_ratio: 1.35,
            target_reg_ratio: 0.45,
            baseline_params: ModalParams {
                damping: 0.0015,
                damping_slope: 0.0025,
                stiffness: 0.0003,
                excitation_x: 0.11,
                pickup_x: 0.22,
                ..ModalParams::default()
            },
        },
        RefineSpec {
            name: "rosewood_marimba",
            midi_ref: 60,
            is_bowed: false,
            target_vel_ratio: 1.25,
            target_reg_ratio: 0.45,
            baseline_params: ModalParams {
                damping: 0.0035,
                damping_slope: 0.0080,
                mix: 0.85,
                excitation_x: 0.50,
                pickup_x: 0.22,
                ..ModalParams::default()
            },
        },
        RefineSpec {
            name: "rhodes_tine",
            midi_ref: 60,
            is_bowed: false,
            target_vel_ratio: 1.38,
            target_reg_ratio: 0.55,
            baseline_params: ModalParams {
                damping: 0.0012,
                damping_slope: 0.0040,
                mix: 0.65,
                excitation_x: 0.24,
                pickup_x: 0.32,
                ..ModalParams::default()
            },
        },
        RefineSpec {
            name: "chamber_cello",
            midi_ref: 48,
            is_bowed: true,
            target_vel_ratio: 1.25,
            target_reg_ratio: 0.72,
            baseline_params: ModalParams {
                damping: 0.0022,
                damping_slope: 0.0030,
                stiffness: 0.00015,
                excitation_x: 0.12,
                pickup_x: 0.30,
                ..ModalParams::default()
            },
        },
        RefineSpec {
            name: "bronze_bell",
            midi_ref: 64,
            is_bowed: false,
            target_vel_ratio: 1.30,
            target_reg_ratio: 0.60,
            baseline_params: ModalParams {
                damping: 0.0008,
                damping_slope: 0.0020,
                aspect: 1.18,
                excitation_x: 0.22,
                excitation_y: 0.28,
                pickup_x: 0.68,
                pickup_y: 0.34,
                ..ModalParams::default()
            },
        },
        RefineSpec {
            name: "concert_timpani",
            midi_ref: 43,
            is_bowed: false,
            target_vel_ratio: 1.35,
            target_reg_ratio: 0.52,
            baseline_params: ModalParams {
                damping: 0.0025,
                damping_slope: 0.0045,
                excitation_x: 0.28,
                pickup_x: 0.65,
                ..ModalParams::default()
            },
        },
    ]
}

fn score_against_mfcc(
    law: &ModalTimbreLaw,
    spec: &RefineSpec,
    ref_feat: &MultiFrameFeatures,
    bank: &MelBank,
) -> (f32, f32, MultiFrameFeatures) {
    let encoded = law.encode_string();
    let q = ModalTimbreLaw::decode_ascii(&encoded).expect("roundtrip");

    let sig_ref = render_modal_mono(&q, spec.midi_ref, 96, spec.is_bowed);
    let mf = bank.analyze_multiframe(&sig_ref, SR);

    let sig_soft = render_modal_mono(&q, spec.midi_ref, 42, spec.is_bowed);
    let mf_soft = bank.analyze_multiframe(&sig_soft, SR);
    let sig_hard = render_modal_mono(&q, spec.midi_ref, 118, spec.is_bowed);
    let mf_hard = bank.analyze_multiframe(&sig_hard, SR);

    let low_note = spec.midi_ref.saturating_sub(12).max(36);
    let high_note = (spec.midi_ref + 12).min(88);
    let mf_low = bank.analyze_multiframe(&render_modal_mono(&q, low_note, 96, spec.is_bowed), SR);
    let mf_high = bank.analyze_multiframe(&render_modal_mono(&q, high_note, 96, spec.is_bowed), SR);

    let mfcc_dist = multiframe_mfcc_distance(&mf, ref_feat);
    let mel_l1 = multiframe_mel_l1(&mf, ref_feat);

    // 1. 多帧 MFCC 倒谱距离匹配（36 分）
    let s_mfcc = 36.0 * (-mfcc_dist * 0.42).exp();

    // 2. 多帧 24 段 Log-Mel 频谱包络匹配（20 分）
    let s_mel = 20.0 * (-mel_l1 * 0.45).exp();

    // 3. 时变亮度演化轨迹（Attack/Body 与 Tail/Body 质心比，14 分）
    let ref_ab = ref_feat.frames[0].centroid_hz / ref_feat.frames[1].centroid_hz.max(40.0);
    let cur_ab = mf.frames[0].centroid_hz / mf.frames[1].centroid_hz.max(40.0);
    let ref_tb = ref_feat.frames[2].centroid_hz / ref_feat.frames[1].centroid_hz.max(40.0);
    let cur_tb = mf.frames[2].centroid_hz / mf.frames[1].centroid_hz.max(40.0);
    let traj_err = (cur_ab.max(0.2) / ref_ab.max(0.2)).ln().abs()
        + (cur_tb.max(0.2) / ref_tb.max(0.2)).ln().abs();
    let s_traj = 14.0 * (-traj_err * 1.4).exp();

    // 4. 力度→亮度对比 + 音区阻尼对比（18 分）
    let vel_ratio =
        (mf_hard.frames[0].centroid_hz / mf_soft.frames[0].centroid_hz.max(30.0)).clamp(0.5, 4.0);
    let reg_ratio = (mf_high.tail_ratio / mf_low.tail_ratio.max(1e-4)).clamp(0.05, 2.0);
    let s_vel = 9.0 * (-(vel_ratio - spec.target_vel_ratio).abs() * 2.2).exp();
    let s_reg = 9.0 * (-(reg_ratio - spec.target_reg_ratio).abs() * 2.4).exp();

    // 5. 余振比例 + 主体谱质心锚定（12 分）
    let t_err = (mf.tail_ratio - ref_feat.tail_ratio).abs();
    let c_err = (mf.frames[1].centroid_hz.max(40.0) / ref_feat.frames[1].centroid_hz.max(40.0))
        .ln()
        .abs();
    let s_tail_c = 6.0 * (-t_err * 3.0).exp() + 6.0 * (-c_err * 2.0).exp();

    let mut total = s_mfcc + s_mel + s_traj + s_vel + s_reg + s_tail_c;

    // 防作弊约束
    if mf.non_finite > 0 || mf_hard.non_finite > 0 {
        total -= 80.0;
    }
    if mf_hard.peak > 0.96 {
        total -= (mf_hard.peak - 0.96) * 120.0;
    }
    if mf.rms < 0.025 {
        total -= (0.025 - mf.rms) * 600.0;
    }
    if mf.dc.abs() > 0.004 {
        total -= mf.dc.abs() * 300.0;
    }
    if mf_hard.max_d2 > 0.52 {
        total -= (mf_hard.max_d2 - 0.52) * 35.0;
    }

    (total.clamp(0.0, 100.0), mfcc_dist, mf)
}

fn mutate_modal(law: &ModalTimbreLaw, rng: &mut Rng, step: f32) -> ModalTimbreLaw {
    let mut c = *law;
    let mul =
        |v: f32, r: &mut Rng, s: f32, lo: f32, hi: f32| (v * (r.normal() * s).exp()).clamp(lo, hi);
    let add = |v: f32, r: &mut Rng, s: f32, lo: f32, hi: f32| (v + r.normal() * s).clamp(lo, hi);

    c.damping_base = mul(c.damping_base, rng, 0.25 * step, 0.0002, 0.025);
    c.damping_slope = mul(c.damping_slope, rng, 0.28 * step, 0.0002, 0.045);
    c.register_decay_exp = add(c.register_decay_exp, rng, 0.16 * step, 0.0, 1.5);
    c.shape_param = add(c.shape_param, rng, 0.12 * step, 0.0, 1.0);
    c.excitation_x = add(c.excitation_x, rng, 0.08 * step, 0.04, 0.96);
    c.pickup_x = add(c.pickup_x, rng, 0.08 * step, 0.04, 0.96);
    c.spectral_tilt = add(c.spectral_tilt, rng, 0.22 * step, 0.2, 2.4);
    c.vel_to_tilt = add(c.vel_to_tilt, rng, 0.18 * step, 0.0, 1.6);
    c.exciter_frames = mul(c.exciter_frames, rng, 0.22 * step, 8.0, 320.0);
    c.exciter_hardness = add(c.exciter_hardness, rng, 0.14 * step, 0.02, 0.98);
    c.vel_to_hardness = add(c.vel_to_hardness, rng, 0.14 * step, 0.0, 1.0);
    c.coupling = add(c.coupling, rng, 0.03 * step, 0.0, 0.20);
    c.body_f1_hz = mul(c.body_f1_hz, rng, 0.18 * step, 70.0, 1200.0);
    c.body_q1 = mul(c.body_q1, rng, 0.18 * step, 0.7, 7.0);
    c.body_g1_db = add(c.body_g1_db, rng, 1.8 * step, -6.0, 12.0);
    c.body_f2_hz = mul(c.body_f2_hz, rng, 0.18 * step, 350.0, 4800.0);
    c.body_q2 = mul(c.body_q2, rng, 0.18 * step, 0.7, 7.0);
    c.body_g2_db = add(c.body_g2_db, rng, 1.8 * step, -6.0, 12.0);
    c.high_shelf_hz = mul(c.high_shelf_hz, rng, 0.18 * step, 1500.0, 10000.0);
    c.high_shelf_db = add(c.high_shelf_db, rng, 2.0 * step, -12.0, 9.0);
    c.output_trim_db = add(c.output_trim_db, rng, 1.2 * step, -9.0, 9.0);
    c.attack_pitch_cents = add(c.attack_pitch_cents, rng, 8.0 * step, 0.0, 60.0);
    c.transient_mix = add(c.transient_mix, rng, 0.12 * step, 0.0, 1.0);
    c.transient_hz = mul(c.transient_hz, rng, 0.22 * step, 300.0, 8000.0);
    c.bark_drive = add(c.bark_drive, rng, 0.12 * step, 0.0, 1.0);
    c.body_air_mix = add(c.body_air_mix, rng, 0.10 * step, 0.0, 0.85);
    c.unison_shimmer = add(c.unison_shimmer, rng, 0.10 * step, 0.0, 0.90);
    c.body_f3_hz = mul(c.body_f3_hz, rng, 0.18 * step, 1200.0, 7500.0);
    c
}

fn main() {
    let t0 = Instant::now();
    let mut wav_overrides: BTreeMap<String, String> = BTreeMap::new();
    let args: Vec<String> = env::args().collect();
    let mut i = 1;
    while i + 1 < args.len() {
        if args[i] == "--ref-wav" {
            if let Some((k, v)) = args[i + 1].split_once('=') {
                wav_overrides.insert(k.to_owned(), v.to_owned());
            }
            i += 2;
        } else {
            i += 1;
        }
    }

    let bank = MelBank::new(60.0, 14_000.0);
    let specs = build_specs();

    println!("=== Gen-3 Multi-Frame MFCC + Log-Mel Reference-Driven Heuristic Learning ===");
    println!(
        "{:<18} | {:>5} -> {:>5} -> {:>5} | MFCC {:>4} -> {:>4} -> {:>4} | Law (72B)",
        "Instrument", "Base", "Gen2", "Gen3", "Base", "Gen2", "Gen3"
    );

    for (idx, spec) in specs.iter().enumerate() {
        let ref_sig = if let Some(path) = wav_overrides.get(spec.name) {
            load_wav_mono(path).expect("load reference wav")
        } else {
            synthesize_acoustic_reference(spec.name, spec.midi_ref)
        };
        let ref_feat = bank.analyze_multiframe(&ref_sig, SR);

        let gen2_code = MODAL_TIMBRE_LIBRARY
            .iter()
            .find(|&&(n, _)| n == spec.name)
            .expect("gen2 law present")
            .1;
        let gen2_law = ModalTimbreLaw::decode_ascii(gen2_code).expect("decode gen2");

        // 原始基线多帧评估
        let base_sig = render_baseline_mono(
            gen2_law.model,
            gen2_law.exciter,
            &spec.baseline_params,
            spec.midi_ref,
            96,
            spec.is_bowed,
        );
        let base_mf = bank.analyze_multiframe(&base_sig, SR);
        let base_mfcc_d = multiframe_mfcc_distance(&base_mf, &ref_feat);
        let base_mel_l1 = multiframe_mel_l1(&base_mf, &ref_feat);
        let base_score = (36.0 * (-base_mfcc_d * 0.42).exp()
            + 20.0 * (-base_mel_l1 * 0.45).exp()
            + 12.0 * (-(base_mf.tail_ratio - ref_feat.tail_ratio).abs() * 3.0).exp())
        .clamp(0.0, 100.0);

        let (gen2_score, gen2_mfcc_d, _) = score_against_mfcc(&gen2_law, spec, &ref_feat, &bank);

        let mut best = gen2_law;
        let mut best_score = gen2_score;
        let mut best_mfcc = gen2_mfcc_d;
        let mut runner_up = gen2_law;
        let mut rng = Rng(0xA5A5_1337_CAFE_BABE ^ ((idx as u64 + 1) * 31_337));

        let rounds = 10_usize;
        let pop = 24_usize;
        for round in 0..rounds {
            let step = 0.85 * 0.78_f32.powi(round as i32);
            let mut round_best = best;
            let mut round_best_score = best_score;
            let mut round_second = runner_up;
            let mut round_second_score = -1.0_f32;

            for c_idx in 0..pop {
                let cand = if c_idx < 4 && round > 0 {
                    let alpha = 0.25 + 0.15 * c_idx as f32;
                    let crossed = ModalTimbreLaw::morph(&best, &runner_up, alpha);
                    mutate_modal(&crossed, &mut rng, step * 0.55)
                } else {
                    mutate_modal(&best, &mut rng, step)
                };
                let (sc, md, _) = score_against_mfcc(&cand, spec, &ref_feat, &bank);
                if sc > round_best_score {
                    round_second = round_best;
                    round_second_score = round_best_score;
                    round_best = cand;
                    round_best_score = sc;
                    if sc > best_score {
                        best = cand;
                        best_score = sc;
                        best_mfcc = md;
                    }
                } else if sc > round_second_score {
                    round_second = cand;
                    round_second_score = sc;
                }
            }
            runner_up = round_second;
        }

        let code = best.encode_string();
        assert_eq!(code.len(), MODAL_LAW_BYTES);
        println!(
            "{:<18} | {:>5.1} -> {:>5.1} -> {:>5.1} | MFCC {:>4.2} -> {:>4.2} -> {:>4.2} | {}",
            spec.name,
            base_score,
            gen2_score,
            best_score,
            base_mfcc_d,
            gen2_mfcc_d,
            best_mfcc,
            code
        );
    }

    println!("\nDone in {:.2}s", t0.elapsed().as_secs_f32());
}
