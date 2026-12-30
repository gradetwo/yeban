//! ⭐ **流式采样率转换**（T-FIX-72）：设备采样率 ≠ 引擎（工程）采样率时，在实时

use core::f64::consts::PI;

/// 多相表的相位行数（分数位置量化到 1/256 帧）。
pub const RESAMPLER_PHASES: usize = 256;
/// 窗化 sinc 的总抽头数（窗长，单位：输入帧；64 抽头 Kaiser β=8.5 兼顾平坦通带与 >80 dB 阻带抑混叠）。
pub const RESAMPLER_TAPS: usize = 64;
/// 两次排空尝试之间允许追加的最大帧数（= 引擎渲染量子）。
pub const MAX_PUSH_BURST: usize = 128;
/// 环形历史深度（帧）：窗长 + 一个量子 + 余量（必须为 2 的幂，用于位掩码索引）。
pub const HISTORY_FRAMES: usize = RESAMPLER_TAPS + MAX_PUSH_BURST + 64;
const HISTORY_MASK: usize = HISTORY_FRAMES - 1;
const _: () = assert!(HISTORY_FRAMES.is_power_of_two());

/// Kaiser 窗整形参数 β = 8.5（对应 ~85 dB 阻带衰减，比 32 抽头 Blackman 过渡带更陡峭、旁瓣更低）。
const KAISER_BETA: f64 = 8.5;

/// 零阶第一类修正贝塞尔函数 `I_0(x)`（构造期计算 Kaiser 窗系数，纯 `f64` 级数收敛至机器精度）。
fn bessel_i0(x: f64) -> f64 {
    let half_x = 0.5 * x;
    let half_x_sq = half_x * half_x;
    let mut sum = 1.0_f64;
    let mut term = 1.0_f64;
    for k in 1..=32 {
        let kf = f64::from(k);
        term *= half_x_sq / (kf * kf);
        sum += term;
        if term < sum * 1.0e-16 {
            break;
        }
    }
    sum
}

/// 一台流式采样率转换器（单向：`in_rate` → `out_rate`，通道数不变）。
#[derive(Debug)]
pub struct RateConverter {
    /// 输入采样率 (Hz)。
    in_rate: u32,
    /// 输出采样率 (Hz)。
    out_rate: u32,
    /// 通道数（输入与输出相同；转换逐通道独立、用同一组系数）。
    channels: usize,
    /// 约分后的步长整数部分（`step_num / step_den`）。
    step_whole: u64,
    /// 约分后的步长余数部分（`step_num % step_den`）。
    step_rem: u64,
    /// 约分后的步长分母。
    step_den: u64,
    /// 多相系数表：`RESAMPLER_PHASES × RESAMPLER_TAPS`，行 = 分数相位，
    coeffs: Box<[f32]>,
    /// 环形历史：`HISTORY_FRAMES × channels` 交错；槽 = 绝对帧号 mod 深度。
    history: Box<[f32]>,
    /// 已推入的输入帧总数（绝对计数）。
    received: u64,
    /// 下一个输出帧的输入帧整数位置（免每帧 `u64` 除法）。
    next_out_i0: u64,
    /// 下一个输出帧的分数余数（严格 `< step_den`）。
    next_out_rem: u64,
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

        // 降采样时把 -6 dB 截止设在输出 Nyquist 的 0.905 倍处，为 64 抽头 Kaiser 过渡带留出空间，
        // 既保持 18 kHz 通带平坦，又把输出 Nyquist 以上的超带混叠压低到 -60 dB 以下。
        let ratio = f64::from(out_rate) / f64::from(in_rate);
        let cutoff = if ratio < 1.0 { ratio * 0.905 } else { 0.96 };
        let half = (RESAMPLER_TAPS / 2) as f64;
        let pi_cutoff = PI * cutoff;
        let inv_i0_beta = 1.0 / bessel_i0(KAISER_BETA);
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
                let norm = d / half;
                let w = if norm.abs() < 1.0 {
                    let arg = KAISER_BETA * libm::sqrt(1.0 - norm * norm);
                    bessel_i0(arg) * inv_i0_beta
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
            step_whole: step_num / step_den,
            step_rem: step_num % step_den,
            step_den,
            coeffs: coeffs.into_boxed_slice(),
            history: vec![0.0f32; HISTORY_FRAMES * channels].into_boxed_slice(),
            received: 0,
            next_out_i0: 0,
            next_out_rem: 0,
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
    #[inline]
    fn next_ready(&self) -> bool {
        self.next_out_i0 + ((RESAMPLER_TAPS / 2) as u64) < self.received
    }

    /// Drain any ready output frames into `out` starting at `*filled` until `out` is full or no more frames are ready.
    pub fn drain_ready(&mut self, out: &mut [f32], filled: &mut usize) -> usize {
        const HALF_MINUS_ONE: u64 = (RESAMPLER_TAPS / 2 - 1) as u64;
        let channels = self.channels;
        let capacity = out.len() / channels;
        let mut drained = 0usize;
        while *filled < capacity && self.next_ready() {
            let i0 = self.next_out_i0;
            let rem = self.next_out_rem;
            let phase = (rem * RESAMPLER_PHASES as u64 / self.step_den) as usize;
            let row = &self.coeffs[phase * RESAMPLER_TAPS..(phase + 1) * RESAMPLER_TAPS];
            let base = *filled * channels;
            if i0 >= HALF_MINUS_ONE && channels == 2 {
                let start_slot = ((i0 - HALF_MINUS_ONE) as usize) & HISTORY_MASK;
                let mut acc_l = 0.0f32;
                let mut acc_r = 0.0f32;
                if start_slot + RESAMPLER_TAPS <= HISTORY_FRAMES {
                    let (hist_pairs, _) = self.history
                        [start_slot * 2..(start_slot + RESAMPLER_TAPS) * 2]
                        .as_chunks::<2>();
                    for (&weight, &[hl, hr]) in row.iter().zip(hist_pairs.iter()) {
                        acc_l += weight * hl;
                        acc_r += weight * hr;
                    }
                } else {
                    let first_len = HISTORY_FRAMES - start_slot;
                    let (hist_first, _) =
                        self.history[start_slot * 2..HISTORY_FRAMES * 2].as_chunks::<2>();
                    for (&weight, &[hl, hr]) in row[..first_len].iter().zip(hist_first.iter()) {
                        acc_l += weight * hl;
                        acc_r += weight * hr;
                    }
                    let second_len = RESAMPLER_TAPS - first_len;
                    let (hist_second, _) = self.history[..second_len * 2].as_chunks::<2>();
                    for (&weight, &[hl, hr]) in row[first_len..].iter().zip(hist_second.iter()) {
                        acc_l += weight * hl;
                        acc_r += weight * hr;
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
            self.next_out_i0 += self.step_whole;
            self.next_out_rem += self.step_rem;
            if self.next_out_rem >= self.step_den {
                self.next_out_rem -= self.step_den;
                self.next_out_i0 += 1;
            }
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

    /// 把一整块交错输入（`frames × channels`）批量推进，输出排进 `out`。
    ///
    /// 单次批量写入上限 `HISTORY_FRAMES - RESAMPLER_TAPS`（192 帧）严格不覆盖当前窗历史，
    /// 常规 128 帧量子仅需 1~2 次 `copy_from_slice` + 1 次 `drain_ready`，逐位等价于逐帧推进。
    pub fn push_block(&mut self, block: &[f32], out: &mut [f32], filled: &mut usize) -> usize {
        const MAX_BULK_FRAMES: usize = HISTORY_FRAMES - RESAMPLER_TAPS;
        let channels = self.channels;
        let total_frames = block.len() / channels;
        let mut drained = self.drain_ready(out, filled);
        let mut offset = 0usize;
        while offset < total_frames {
            let chunk_frames = (total_frames - offset).min(MAX_BULK_FRAMES);
            let slot = (self.received as usize) & HISTORY_MASK;
            let first_frames = (HISTORY_FRAMES - slot).min(chunk_frames);
            let src_start = offset * channels;
            let first_samples = first_frames * channels;
            let dst_start = slot * channels;
            self.history[dst_start..dst_start + first_samples]
                .copy_from_slice(&block[src_start..src_start + first_samples]);
            let rem_frames = chunk_frames - first_frames;
            if rem_frames > 0 {
                let rem_samples = rem_frames * channels;
                self.history[..rem_samples].copy_from_slice(
                    &block[src_start + first_samples..src_start + first_samples + rem_samples],
                );
            }
            self.received += chunk_frames as u64;
            drained += self.drain_ready(out, filled);
            offset += chunk_frames;
        }
        drained
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dft_amp(sig: &[f32], sr: f64, freq_hz: f64) -> f64 {
        let n = sig.len();
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        for (i, &s) in sig.iter().enumerate() {
            let w = 0.5 * (1.0 - libm::cos(2.0 * PI * i as f64 / n as f64));
            let ph = 2.0 * PI * freq_hz * i as f64 / sr;
            re += f64::from(s) * w * libm::cos(ph);
            im -= f64::from(s) * w * libm::sin(ph);
        }
        4.0 * libm::hypot(re, im) / n as f64
    }

    #[test]
    fn push_block_matches_push_frame_bit_exact_across_rates_and_chunks() {
        for &(in_rate, out_rate, ch) in &[
            (44_100u32, 48_000u32, 2u16),
            (48_000, 44_100, 2),
            (48_000, 96_000, 1),
        ] {
            let channels = usize::from(ch);
            let frames = 512usize;
            let input: Vec<f32> = (0..frames * channels)
                .map(|i| libm::sinf(i as f32 * 0.073) * 0.6)
                .collect();

            let mut by_frame = RateConverter::new(in_rate, out_rate, ch).unwrap();
            let mut out_frame = vec![0.0f32; frames * 3 * channels];
            let mut filled_frame = 0usize;
            for f in 0..frames {
                by_frame.push_frame(
                    &input[f * channels..(f + 1) * channels],
                    &mut out_frame,
                    &mut filled_frame,
                );
            }

            let mut by_block = RateConverter::new(in_rate, out_rate, ch).unwrap();
            let mut out_block = vec![0.0f32; frames * 3 * channels];
            let mut filled_block = 0usize;
            by_block.push_block(&input, &mut out_block, &mut filled_block);

            assert_eq!(filled_frame, filled_block);
            assert_eq!(
                &out_frame[..filled_frame * channels],
                &out_block[..filled_block * channels]
            );
        }
    }

    #[test]
    fn downsampling_suppresses_stopband_aliasing_below_minus_55_db() {
        // 96k -> 48k: 1 kHz + 28 kHz (would alias to 20 kHz)
        let mut rc = RateConverter::new(96_000, 48_000, 1).unwrap();
        let n_in = 16_384usize;
        let input: Vec<f32> = (0..n_in)
            .map(|i| {
                let t = i as f64 / 96_000.0;
                (0.4 * libm::sin(2.0 * PI * 1000.0 * t) + 0.4 * libm::sin(2.0 * PI * 28_000.0 * t))
                    as f32
            })
            .collect();
        let mut out = vec![0.0f32; n_in];
        let mut filled = 0usize;
        rc.push_block(&input, &mut out, &mut filled);
        let seg = &out[256..filled - 256];
        let pass = dft_amp(seg, 48_000.0, 1000.0);
        let alias = dft_amp(seg, 48_000.0, 20_000.0);
        let rej_db = 20.0 * libm::log10((alias / pass.max(1e-12)).max(1e-12));
        assert!(
            rej_db < -60.0,
            "96k->48k 28kHz 镜像混叠应低于 -60 dB，实际 {rej_db:.1} dB"
        );
    }

    #[test]
    fn drain_first_callback_loop_prevents_wraparound_at_48k_to_192k_256() {
        let mut rc = RateConverter::new(48_000, 192_000, 2).unwrap();
        let mut scratch = vec![0.0_f32; 128 * 2];
        let mut out = vec![0.0_f32; 256 * 2];
        let mut src_idx = 0usize;
        let mut max_unread = 0usize;
        for _ in 0..100 {
            let mut filled = 0usize;
            rc.drain_ready(&mut out, &mut filled);
            while filled < 256 {
                for frame in 0..128 {
                    let s = libm::sin(2.0 * PI * 1000.0 * (src_idx as f64 / 48_000.0)) as f32 * 0.5;
                    scratch[frame * 2] = s;
                    scratch[frame * 2 + 1] = s;
                    src_idx += 1;
                }
                for frame in 0..128 {
                    rc.push_frame(&scratch[frame * 2..(frame + 1) * 2], &mut out, &mut filled);
                }
            }
            let unread = rc.received.saturating_sub(rc.next_out_i0) as usize;
            max_unread = max_unread.max(unread);
            assert!(
                out.iter().all(|s| s.is_finite() && s.abs() <= 0.6),
                "unexpected wraparound spike in resampled output"
            );
        }
        assert!(
            max_unread < HISTORY_FRAMES - RESAMPLER_TAPS,
            "unread history exceeded safe window: {max_unread}"
        );
    }
}
