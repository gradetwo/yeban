//! ⭐ **流式采样率转换**（T-FIX-72）：设备采样率 ≠ 引擎（工程）采样率时，在实时

use core::f64::consts::PI;

/// 多相表的相位行数（分数位置量化到 1/256 帧）。
pub const RESAMPLER_PHASES: usize = 256;
/// 窗化 sinc 的总抽头数（窗长，单位：输入帧）。
pub const RESAMPLER_TAPS: usize = 32;
/// 两次排空尝试之间允许追加的最大帧数（= 引擎渲染量子）。
pub const MAX_PUSH_BURST: usize = 128;
/// 环形历史深度（帧）：窗长 + 一个量子 + 余量（必须为 2 的幂，用于位掩码索引）。
pub const HISTORY_FRAMES: usize = RESAMPLER_TAPS + MAX_PUSH_BURST + 96;
const HISTORY_MASK: usize = HISTORY_FRAMES - 1;
const _: () = assert!(HISTORY_FRAMES.is_power_of_two());

/// 一台流式采样率转换器（单向：`in_rate` → `out_rate`，通道数不变）。
#[derive(Debug)]
pub struct RateConverter {
    /// 输入采样率 (Hz)。
    in_rate: u32,
    /// 输出采样率 (Hz)。
    out_rate: u32,
    /// 通道数（输入与输出相同；转换逐通道独立、用同一组系数）。
    channels: usize,
    /// 约分后的步长分子：每个输出帧前进 `step_num / step_den` 个输入帧。
    step_num: u64,
    /// 约分后的步长分母。
    step_den: u64,
    /// 多相系数表：`RESAMPLER_PHASES × RESAMPLER_TAPS`，行 = 分数相位，
    coeffs: Box<[f32]>,
    /// 环形历史：`HISTORY_FRAMES × channels` 交错；槽 = 绝对帧号 mod 深度。
    history: Box<[f32]>,
    /// 已推入的输入帧总数（绝对计数）。
    received: u64,
    /// 下一个输出帧的位置分子：其输入位置 = `next_out_num / step_den`。
    next_out_num: u64,
    /// 已发出的输出帧总数。
    emitted: u64,
}

/// `u64` 最大公约数（构造期用，非实时路径）。
const fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

impl RateConverter {
    /// 构造一台 `in_rate` → `out_rate` 的转换器。
    #[must_use]
    pub fn new(in_rate: u32, out_rate: u32, channels: u16) -> Option<Self> {
        if in_rate == 0 || out_rate == 0 || channels == 0 || in_rate == out_rate {
            return None;
        }
        let channels = usize::from(channels);
        let divisor = gcd(u64::from(in_rate), u64::from(out_rate));
        let step_num = u64::from(in_rate) / divisor;
        let step_den = u64::from(out_rate) / divisor;

        let cutoff = (f64::from(out_rate) / f64::from(in_rate)).min(1.0);
        let half = (RESAMPLER_TAPS / 2) as f64;
        let pi_cutoff = PI * cutoff;
        let pi_over_half = PI / half;
        let mut coeffs = vec![0.0f32; RESAMPLER_PHASES * RESAMPLER_TAPS];
        for phase in 0..RESAMPLER_PHASES {
            let frac = phase as f64 / RESAMPLER_PHASES as f64;
            let mut row = [0.0f64; RESAMPLER_TAPS];
            let mut sum = 0.0f64;
            for (tap, slot) in row.iter_mut().enumerate() {
                let d = tap as f64 - half + 1.0 - frac;
                let sinc = if d == 0.0 {
                    cutoff
                } else {
                    libm::sin(pi_cutoff * d) / (PI * d)
                };
                let w = if d.abs() < half {
                    let c = libm::cos(pi_over_half * d);
                    let c2 = 2.0 * c * c - 1.0;
                    0.42 + 0.5 * c + 0.08 * c2
                } else {
                    0.0
                };
                *slot = sinc * w;
                sum += *slot;
            }
            let inv_sum = 1.0 / sum;
            let base = phase * RESAMPLER_TAPS;
            for (tap, value) in row.iter().enumerate() {
                coeffs[base + tap] = (value * inv_sum) as f32;
            }
        }

        Some(Self {
            in_rate,
            out_rate,
            channels,
            step_num,
            step_den,
            coeffs: coeffs.into_boxed_slice(),
            history: vec![0.0f32; HISTORY_FRAMES * channels].into_boxed_slice(),
            received: 0,
            next_out_num: 0,
            emitted: 0,
        })
    }

    /// 输入采样率 (Hz)。
    #[must_use]
    pub const fn in_rate(&self) -> u32 {
        self.in_rate
    }

    /// 输出采样率 (Hz)。
    #[must_use]
    pub const fn out_rate(&self) -> u32 {
        self.out_rate
    }

    /// 通道数。
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels as u16
    }

    /// 恒定交付延迟（输入帧）：窗后半长。
    #[must_use]
    pub const fn latency_input_frames(&self) -> u64 {
        (RESAMPLER_TAPS / 2) as u64
    }

    /// 已推入的输入帧总数。
    #[must_use]
    pub const fn received(&self) -> u64 {
        self.received
    }

    /// 已发出的输出帧总数。
    #[must_use]
    pub const fn emitted(&self) -> u64 {
        self.emitted
    }

    /// 下一个输出帧是否已就绪（它的整个窗都已进历史）。
    fn next_ready(&self) -> bool {
        if self.received == 0 {
            return false;
        }
        let i0 = self.next_out_num / self.step_den;
        let frames_needed = i0 + (RESAMPLER_TAPS / 2) as u64 + 1;
        frames_needed <= self.received
    }

    /// 把已就绪的输出帧排进 `out`（从 `*filled` 帧处起），排到 `out` 满或
    fn drain_ready(&mut self, out: &mut [f32], filled: &mut usize) -> usize {
        const HALF_MINUS_ONE: u64 = (RESAMPLER_TAPS / 2 - 1) as u64;
        let channels = self.channels;
        let capacity = out.len() / channels;
        let mut drained = 0usize;
        while *filled < capacity && self.next_ready() {
            let i0 = self.next_out_num / self.step_den;
            let rem = self.next_out_num % self.step_den;
            let phase = (rem * RESAMPLER_PHASES as u64 / self.step_den) as usize;
            let row = &self.coeffs[phase * RESAMPLER_TAPS..(phase + 1) * RESAMPLER_TAPS];
            let base = *filled * channels;
            if i0 >= HALF_MINUS_ONE && channels == 2 {
                let start_slot = ((i0 - HALF_MINUS_ONE) as usize) & HISTORY_MASK;
                let mut acc_l = 0.0f32;
                let mut acc_r = 0.0f32;
                if start_slot + RESAMPLER_TAPS <= HISTORY_FRAMES {
                    let hist = &self.history[start_slot * 2..(start_slot + RESAMPLER_TAPS) * 2];
                    for (tap, &weight) in row.iter().enumerate() {
                        let pair = tap * 2;
                        acc_l += weight * hist[pair];
                        acc_r += weight * hist[pair + 1];
                    }
                } else {
                    let first_len = HISTORY_FRAMES - start_slot;
                    let hist_first = &self.history[start_slot * 2..HISTORY_FRAMES * 2];
                    for (tap, &weight) in row[..first_len].iter().enumerate() {
                        let pair = tap * 2;
                        acc_l += weight * hist_first[pair];
                        acc_r += weight * hist_first[pair + 1];
                    }
                    let second_len = RESAMPLER_TAPS - first_len;
                    let hist_second = &self.history[..second_len * 2];
                    for (tap, &weight) in row[first_len..].iter().enumerate() {
                        let pair = tap * 2;
                        acc_l += weight * hist_second[pair];
                        acc_r += weight * hist_second[pair + 1];
                    }
                }
                out[base] = acc_l;
                out[base + 1] = acc_r;
            } else if i0 >= HALF_MINUS_ONE && channels == 1 {
                let start_slot = ((i0 - HALF_MINUS_ONE) as usize) & HISTORY_MASK;
                let mut acc = 0.0f32;
                if start_slot + RESAMPLER_TAPS <= HISTORY_FRAMES {
                    let hist = &self.history[start_slot..start_slot + RESAMPLER_TAPS];
                    for (&weight, &sample) in row.iter().zip(hist.iter()) {
                        acc += weight * sample;
                    }
                } else {
                    let first_len = HISTORY_FRAMES - start_slot;
                    for (&weight, &sample) in row[..first_len]
                        .iter()
                        .zip(&self.history[start_slot..HISTORY_FRAMES])
                    {
                        acc += weight * sample;
                    }
                    let second_len = RESAMPLER_TAPS - first_len;
                    for (&weight, &sample) in
                        row[first_len..].iter().zip(&self.history[..second_len])
                    {
                        acc += weight * sample;
                    }
                }
                out[base] = acc;
            } else {
                for channel in 0..channels {
                    let mut acc = 0.0f32;
                    for (tap, weight) in row.iter().enumerate() {
                        let index = i0 as i64 - (RESAMPLER_TAPS / 2) as i64 + 1 + tap as i64;
                        let sample = if index < 0 {
                            0.0
                        } else {
                            let slot = (index as usize) & HISTORY_MASK;
                            self.history[slot * channels + channel]
                        };
                        acc += weight * sample;
                    }
                    out[base + channel] = acc;
                }
            }
            *filled += 1;
            drained += 1;
            self.emitted += 1;
            self.next_out_num += self.step_num;
        }
        drained
    }

    /// ⭐ **推进一帧**：先排空已就绪输出，再把 `frame`（`channels` 个交错样本）
    pub fn push_frame(&mut self, frame: &[f32], out: &mut [f32], filled: &mut usize) -> usize {
        debug_assert_eq!(
            frame.len(),
            self.channels,
            "推入帧的宽度必须等于构造时的通道数"
        );
        let mut drained = self.drain_ready(out, filled);
        let slot = (self.received as usize) & HISTORY_MASK;
        let base = slot * self.channels;
        self.history[base..base + self.channels].copy_from_slice(frame);
        self.received += 1;
        drained += self.drain_ready(out, filled);
        drained
    }

    /// 把一整块交错输入（`frames × channels`）逐帧推进，输出排进 `out`。
    pub fn push_block(&mut self, block: &[f32], out: &mut [f32], filled: &mut usize) -> usize {
        let channels = self.channels;
        let frames = block.len() / channels;
        let mut drained = self.drain_ready(out, filled);
        for index in 0..frames {
            let frame = &block[index * channels..(index + 1) * channels];
            let slot = (self.received as usize) & HISTORY_MASK;
            let base = slot * channels;
            self.history[base..base + channels].copy_from_slice(frame);
            self.received += 1;
            drained += self.drain_ready(out, filled);
        }
        drained
    }
}
