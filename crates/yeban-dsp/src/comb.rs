//! 反馈梳状滤波器（合成器的"谐振器"滤波器类型）。[ARCH-RT-001]

use crate::math::finite_or_zero;
use crate::math::flush_denormal;

/// 允许的最低梳状频率，它决定缓冲区大小：96 kHz 下 30 Hz 的梳需要 3200 个样本。
pub const MIN_FREQ_HZ: f32 = 30.0;

/// 缓冲区按这个采样率上限预留。
pub const MAX_SR: f32 = 96_000.0;

/// 缓冲区样本数上限。
pub const MAX_LEN: usize = (MAX_SR / MIN_FREQ_HZ) as usize + 4;

/// 反馈梳状滤波器插入参数（RT/Offline 共用）[ARCH-DSP-001]。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CombParams {
    /// 梳状谐振基频（Hz，夹在 `30.0..=18_000.0`）。
    pub freq_hz: f32,
    /// 反馈谐振度（`0.0..=1.0`）。
    pub resonance: f32,
    /// 干湿比（`0.0..=1.0`，`0.0` 为直通）。
    pub mix: f32,
    /// 最终输出增益（dB，−24..=24，缺省 0）：干湿混合后统一微调。
    pub output_db: f32,
    /// 输出硬上限（dBFS，−24..=0，缺省 0）：干湿混合后按 ±ceiling 限幅。
    pub ceiling_db: f32,
}

impl Default for CombParams {
    fn default() -> Self {
        Self {
            freq_hz: 220.0,
            resonance: 0.6,
            mix: 0.5,
            output_db: 0.0,
            ceiling_db: 0.0,
        }
    }
}

impl CombParams {
    /// 清洗非有限数并夹紧到安全范围。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            freq_hz: if self.freq_hz.is_finite() {
                self.freq_hz.clamp(MIN_FREQ_HZ, 18_000.0)
            } else {
                220.0
            },
            resonance: if self.resonance.is_finite() {
                self.resonance.clamp(0.0, 1.0)
            } else {
                0.6
            },
            mix: if self.mix.is_finite() {
                self.mix.clamp(0.0, 1.0)
            } else {
                0.0
            },
            output_db: if self.output_db.is_finite() {
                self.output_db.clamp(-24.0, 24.0)
            } else {
                0.0
            },
            ceiling_db: if self.ceiling_db.is_finite() {
                self.ceiling_db.clamp(-24.0, 0.0)
            } else {
                0.0
            },
        }
    }

    /// 湿声为 0 时是否恒等直通。
    #[must_use]
    pub fn is_identity(self) -> bool {
        self.mix <= 1e-6
    }
}

/// 反馈梳状滤波器。
#[derive(Clone)]
pub struct CombFilter {
    /// 延迟线，长度 = 缓冲区**容量**（[`CombFilter::prepare`] 按采样率定，此后只增长）。
    buf: Vec<f32>,
    /// 当前整数延迟长度（帧），由 [`CombFilter::tune`] 设定。
    len: usize,
    /// 精确分数延迟长度（帧），用于四点 Hermite 插值消除高频音高量化失准。
    delay_exact: f32,
    /// 写头在 `buf` 里的位置。它按**缓冲容量**回绕（不是按 `len`）—— 见模块文档
    index: usize,
    /// 反馈路径里的一极点阻尼（防止高反馈时鸣响变成嗡嗡声）。
    damp_state: f32,
    damp: f32,
    feedback: f32,
    dc: f32,
    idle_silent: bool,
    cached_output_db_bits: u32,
    cached_out_gain: f32,
    cached_ceiling_db_bits: u32,
    cached_ceiling: f32,
}

impl CombFilter {
    /// 构造一个**未准备**的实例（直通）。缓冲区在 [`Self::prepare`] 里分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            len: 1,
            delay_exact: 1.0,
            index: 0,
            damp_state: 0.0,
            damp: 0.3,
            feedback: 0.7,
            dc: 0.0,
            idle_silent: true,
            cached_output_db_bits: 0.0_f32.to_bits(),
            cached_out_gain: 1.0,
            cached_ceiling_db_bits: 0.0_f32.to_bits(),
            cached_ceiling: 1.0,
        }
    }

    /// 按 `sample_rate` 分配延迟线 [ARCH-RT-001]。
    pub fn prepare(&mut self, sample_rate: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        let max = ((sample_rate.min(MAX_SR) / MIN_FREQ_HZ) as usize + 4).min(MAX_LEN);
        if self.buf.len() < max {
            self.buf = vec![0.0; max];
        }
        self.len = 1;
        self.delay_exact = 1.0;
        self.index = 0;
        self.buf.fill(0.0);
        self.damp_state = 0.0;
        self.dc = 0.0;
        self.idle_silent = true;
    }

    /// 清空延迟线与滤波器状态。
    pub fn reset(&mut self) {
        let len = self.buf.len();
        self.buf[..len].fill(0.0);
        self.index = 0;
        self.damp_state = 0.0;
        self.dc = 0.0;
        self.idle_silent = true;
    }

    /// 是否已经过 [`Self::prepare`]。
    #[must_use]
    pub fn is_prepared(&self) -> bool {
        !self.buf.is_empty()
    }

    /// 调音：`freq` 是梳的音高（Hz），`resonance`（0..1）是反馈量。
    pub fn tune(&mut self, sample_rate: f32, freq: f32, resonance: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        let freq = if freq.is_finite() {
            freq.clamp(MIN_FREQ_HZ, sample_rate * 0.45)
        } else {
            MIN_FREQ_HZ
        };
        let resonance = if resonance.is_finite() {
            resonance.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let damp = 0.15 + resonance * 0.5;
        let omega = core::f32::consts::TAU * freq / sample_rate;
        let damp_delay = if omega > 1.0e-5 {
            libm::atan2f(damp * libm::sinf(omega), 1.0 - damp * libm::cosf(omega)) / omega
        } else {
            damp / (1.0 - damp)
        };
        let period = sample_rate / freq;
        let len = period.round() as usize;
        self.len = len.clamp(2, self.buf.len().max(2));
        let max_exact = (self.buf.len().saturating_sub(3)).max(2) as f32;
        self.delay_exact = (period - damp_delay).clamp(2.0, max_exact);
        self.feedback = (resonance * 0.96).min(0.96);
        self.damp = damp;
    }

    /// 当前反馈量。
    #[must_use]
    pub const fn feedback(&self) -> f32 {
        self.feedback
    }

    /// 当前阻尼系数。
    #[must_use]
    pub const fn damp(&self) -> f32 {
        self.damp
    }

    /// 当前延迟长度（样本）。
    #[must_use]
    pub const fn delay_samples(&self) -> usize {
        self.len
    }

    /// 缓冲**容量**（样本）：写头按它回绕，读抽头距离 `len` 不得超过它。
    #[must_use]
    pub fn buffer_len(&self) -> usize {
        self.buf.len()
    }

    /// 原地处理一个块：延迟输出写入 `out`。
    #[inline]
    pub fn process(&mut self, input: &[f32], out: &mut [f32]) {
        if !self.is_prepared() {
            return;
        }
        let n = input.len().min(out.len());
        if n == 0 {
            return;
        }
        if self.idle_silent {
            if input[..n].iter().all(|&s| s.to_bits() == 0) {
                out[..n].fill(0.0);
                let cap = self.buf.len();
                self.index = (self.index + n) % cap;
                return;
            }
            self.idle_silent = false;
        }
        let len = self.len.max(2);
        let capacity = self.buf.len();
        debug_assert!(len <= capacity, "读抽头距离不得超过缓冲容量");
        let damp = self.damp;
        let one_minus_damp = 1.0 - damp;
        let feedback = self.feedback;
        let mut damp_state = self.damp_state;
        let mut dc = self.dc;
        let mut index = self.index;
        let exact = self
            .delay_exact
            .clamp(2.0, (capacity.saturating_sub(3)).max(2) as f32);
        let base_len = exact as usize;
        let frac = exact - base_len as f32;
        let use_frac = frac > 1.0e-5 && capacity >= 6;
        let tap_len = if use_frac { base_len } else { len };
        let mut read = if index >= tap_len {
            index - tap_len
        } else {
            index + capacity - tap_len
        };
        let buf = self.buf.as_mut_slice();
        for (&raw, slot) in input[..n].iter().zip(&mut out[..n]) {
            let sample = finite_or_zero(raw);
            let delayed = if use_frac {
                read_comb_hermite4(buf, capacity, read, frac)
            } else {
                buf[read]
            };
            let ds = delayed * one_minus_damp + damp_state * damp;
            damp_state = flush_denormal(ds);
            let next_dc = dc + (sample - dc) * 0.0005;
            dc = flush_denormal(next_dc);
            let x = sample - dc;
            let w = x + damp_state * feedback;
            buf[index] = flush_denormal(w);
            index += 1;
            if index >= capacity {
                index = 0;
            }
            read += 1;
            if read >= capacity {
                read = 0;
            }
            *slot = delayed;
        }
        self.damp_state = damp_state;
        self.dc = dc;
        self.index = index;
    }

    /// 原地干湿混合处理单声道块（零分配，供 RT/Offline 插入链复用）。
    #[inline]
    pub fn process_in_place_mix(
        &mut self,
        samples: &mut [f32],
        mix: f32,
        output_db: f32,
        ceiling_db: f32,
    ) {
        if !self.is_prepared() || samples.is_empty() || mix <= 1e-6 {
            return;
        }
        let mix = mix.clamp(0.0, 1.0);
        let dry = 1.0 - mix;
        let output_db = if output_db.is_finite() {
            output_db.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        let out_bits = output_db.to_bits();
        if out_bits != self.cached_output_db_bits {
            self.cached_output_db_bits = out_bits;
            self.cached_out_gain = if output_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, output_db * 0.05)
            };
        }
        let ceiling_db = if ceiling_db.is_finite() {
            ceiling_db.clamp(-24.0, 0.0)
        } else {
            0.0
        };
        let ceil_bits = ceiling_db.to_bits();
        if ceil_bits != self.cached_ceiling_db_bits {
            self.cached_ceiling_db_bits = ceil_bits;
            self.cached_ceiling = if ceiling_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, ceiling_db * 0.05)
            };
        }
        let out_gain = self.cached_out_gain;
        let ceiling = self.cached_ceiling;
        if self.idle_silent {
            if samples.iter().all(|&s| s.to_bits() == 0) {
                let cap = self.buf.len();
                self.index = (self.index + samples.len()) % cap;
                return;
            }
            self.idle_silent = false;
        }
        let len = self.len.max(2);
        let capacity = self.buf.len();
        debug_assert!(len <= capacity, "读抽头距离不得超过缓冲容量");
        let damp = self.damp;
        let one_minus_damp = 1.0 - damp;
        let feedback = self.feedback;
        let mut damp_state = self.damp_state;
        let mut dc = self.dc;
        let mut index = self.index;
        let exact = self
            .delay_exact
            .clamp(2.0, (capacity.saturating_sub(3)).max(2) as f32);
        let base_len = exact as usize;
        let frac = exact - base_len as f32;
        let use_frac = frac > 1.0e-5 && capacity >= 6;
        let tap_len = if use_frac { base_len } else { len };
        let mut read = if index >= tap_len {
            index - tap_len
        } else {
            index + capacity - tap_len
        };
        let buf = self.buf.as_mut_slice();
        for slot in samples.iter_mut() {
            let sample = finite_or_zero(*slot);
            let delayed = if use_frac {
                read_comb_hermite4(buf, capacity, read, frac)
            } else {
                buf[read]
            };
            let ds = delayed * one_minus_damp + damp_state * damp;
            damp_state = flush_denormal(ds);
            let next_dc = dc + (sample - dc) * 0.0005;
            dc = flush_denormal(next_dc);
            let x = sample - dc;
            let w = x + damp_state * feedback;
            buf[index] = flush_denormal(w);
            index += 1;
            if index >= capacity {
                index = 0;
            }
            read += 1;
            if read >= capacity {
                read = 0;
            }
            *slot = ((sample * dry + delayed * mix) * out_gain).clamp(-ceiling, ceiling);
        }
        self.damp_state = damp_state;
        self.dc = dc;
        self.index = index;
    }
}

impl Default for CombFilter {
    fn default() -> Self {
        Self::new()
    }
}

/// 四点 Catmull-Rom / Hermite 插值读取梳状延迟线（`read` 为 `index - floor(delay_exact)`）。
#[inline]
fn read_comb_hermite4(buf: &[f32], capacity: usize, read: usize, frac: f32) -> f32 {
    // 延迟向更旧样本偏移 frac：read 是 floor(delay)，read - 1 是 ceil(delay)
    let idx_p1 = if read + 1 >= capacity { 0 } else { read + 1 };
    let idx_m1 = if read == 0 { capacity - 1 } else { read - 1 };
    let idx_m2 = if idx_m1 == 0 {
        capacity - 1
    } else {
        idx_m1 - 1
    };
    crate::math::hermite4(buf[idx_p1], buf[read], buf[idx_m1], buf[idx_m2], frac)
}

#[cfg(test)]
mod fractional_tests {
    use super::*;

    #[test]
    fn fractional_comb_tracks_high_pitch_accurately() {
        // 1760 Hz @ 48 kHz = 27.2727 样本（若舍入到 27 样本则音高偏高 1777.8 Hz，+17.4 cents；
        // 2093 Hz @ 48 kHz = 22.9336 样本，若遇 2042 Hz = 23.506 样本则会偏差半个音分歧 ~37 cents）。
        let sr = 48_000.0_f32;
        let target_hz = 2042.0_f32; // 48000 / 2042 = 23.50637 样本
        let mut comb = CombFilter::new();
        comb.prepare(sr);
        comb.tune(sr, target_hz, 0.92);

        let n = 8192;
        let mut buf = vec![0.0_f32; n];
        // 白噪声/脉冲激励
        let mut rng: u32 = 0x9E37_79B9;
        for s in &mut buf[..64] {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            *s = (rng >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0;
        }
        comb.process_in_place_mix(&mut buf, 1.0, 0.0, 0.0);

        // 找尾部基频共振峰值最强的频率（扫 1980..2110 Hz，步长 2 Hz）
        let tail = &buf[96..600];
        let mut best_hz = 0.0_f32;
        let mut best_mag = -1.0_f32;
        for f in (1980..=2110).step_by(2) {
            let fh = f as f32;
            let (mut re, mut im) = (0.0_f32, 0.0_f32);
            for (i, &x) in tail.iter().enumerate() {
                let ph = core::f32::consts::TAU * fh * i as f32 / sr;
                re += x * ph.cos();
                im += x * ph.sin();
            }
            let mag = re * re + im * im;
            if mag > best_mag {
                best_mag = mag;
                best_hz = fh;
            }
        }
        // 注意反馈阻尼会略微拉低共振频率几个 Hz，但应远比整数舍入(2000 Hz or 2087 Hz)更接近 2042 Hz
        assert!(
            (best_hz - target_hz).abs() < 15.0,
            "分数延迟梳状滤波器音高应接近 {target_hz} Hz，实际峰值 {best_hz} Hz"
        );
    }
    #[test]
    fn comb_output_db_trims_and_ceiling_bounds_feedback() {
        let sr = 48_000.0_f32;
        let run = |output_db: f32, ceiling_db: f32, resonance: f32| {
            let mut c = CombFilter::new();
            c.prepare(sr);
            c.tune(sr, 440.0, resonance);
            let mut buf: Vec<f32> = (0..4096)
                .map(|i| (i as f32 * core::f32::consts::TAU * 440.0 / sr).sin() * 0.7)
                .collect();
            c.process_in_place_mix(&mut buf, 0.8, output_db, ceiling_db);
            let peak = buf[2000..].iter().fold(0.0f32, |a, &v| a.max(v.abs()));
            (buf, peak)
        };
        let (_, base) = run(0.0, 0.0, 0.4);
        let (_, trimmed) = run(-6.0, 0.0, 0.4);
        let ratio = trimmed / base;
        assert!(
            (ratio - 0.501).abs() < 0.05,
            "comb output_db=-6 应约 0.5x: {ratio}"
        );
        let (buf, _) = run(0.0, -12.0, 0.96);
        let ceil = 10f32.powf(-12.0 / 20.0);
        assert!(buf.iter().all(|v| v.abs() <= ceil + 1e-5));
    }
}
