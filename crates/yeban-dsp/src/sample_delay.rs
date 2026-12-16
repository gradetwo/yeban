//! 采样延迟（Sample Delay）：纯延时 + 极性反转。

use crate::math::finite_or_zero;

/// 采样延迟能装下的最长时间（采样点）。100 ms @ 192 kHz 是 19_200 采样；
pub const MAX_SAMPLE_DELAY_SAMPLES: usize = 48_000;

/// 毫秒换算成采样点（取最接近的整数，四舍五入）。
#[must_use]
pub fn millis_to_samples(millis: f32, sample_rate: u32) -> usize {
    if !millis.is_finite() || millis < 0.0 || sample_rate == 0 {
        return 0;
    }
    let samples = f64::from(millis) * f64::from(sample_rate) / 1000.0;
    if samples >= usize::MAX as f64 {
        return usize::MAX;
    }
    samples.round() as usize
}

/// 采样点换算成毫秒（调用方做显示用；不取整）。
#[must_use]
pub fn samples_to_millis(samples: usize, sample_rate: u32) -> f32 {
    if sample_rate == 0 {
        return 0.0;
    }
    samples as f32 * 1000.0 / sample_rate as f32
}

/// 采样延迟参数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleDelayParams {
    /// 延迟量（整数采样点），`0..=MAX_SAMPLE_DELAY_SAMPLES`；超出由 `process` 钳制。
    pub delay_samples: usize,
    /// 极性反转：输出取反。
    pub invert: bool,
    /// REQ-13：亚采样小数延迟（Q16 定点，`0..=65535` 对应 `0.0..1.0` sample 线性插值）。
    pub delay_frac_q16: u16,
    /// REQ-13：循环移位模式（`true` = 块内 `np.roll` 语义；`false` = 标准延迟线）。
    pub cyclic: bool,
}

impl SampleDelayParams {
    /// 默认：零延迟、不反转、标准线性模式（直通）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            delay_samples: 0,
            invert: false,
            delay_frac_q16: 0,
            cyclic: false,
        }
    }

    /// 以浮点采样数设置整数+亚采样小数延迟。
    pub fn set_delay_samples_f32(&mut self, samples: f32) {
        if !samples.is_finite() || samples <= 0.0 {
            self.delay_samples = 0;
            self.delay_frac_q16 = 0;
            return;
        }
        let clamped = samples.clamp(0.0, MAX_SAMPLE_DELAY_SAMPLES as f32);
        let whole = libm::floorf(clamped);
        let frac = (clamped - whole).clamp(0.0, 0.999_984_74);
        self.delay_samples = whole as usize;
        self.delay_frac_q16 = (frac * 65_536.0) as u16;
    }

    /// 读回小数部分（`0.0..1.0` sample）。
    #[must_use]
    pub fn delay_frac(&self) -> f32 {
        f32::from(self.delay_frac_q16) / 65_536.0
    }

    /// 写入小数部分（`0.0..1.0` sample）。
    pub fn set_delay_frac(&mut self, frac: f32) {
        if !frac.is_finite() || frac <= 0.0 {
            self.delay_frac_q16 = 0;
        } else {
            self.delay_frac_q16 = (frac.clamp(0.0, 0.999_984_74) * 65_536.0) as u16;
        }
    }

    /// 读回总浮点延迟（采样点）。
    #[must_use]
    pub fn delay_samples_f32(&self) -> f32 {
        self.delay_samples as f32 + self.delay_frac()
    }

    /// 本参数是否是**恒等**（零延迟且不反转 ⇒ `process` 逐位直通）。
    #[must_use]
    pub const fn is_identity(self) -> bool {
        self.delay_samples == 0 && self.delay_frac_q16 == 0 && !self.invert
    }
}

impl Default for SampleDelayParams {
    fn default() -> Self {
        Self::new()
    }
}

/// 采样延迟线（两声道各自独立，状态互不共享）。
pub struct SampleDelay {
    lines: [Vec<f32>; 2],
    index: usize,
    delay_samples: usize,
    ready: bool,
    /// 块边界 / 武装期写入的运行参数（实时单声道路径用这一份；离线 `process` 仍由
    params: SampleDelayParams,
}

impl Default for SampleDelay {
    fn default() -> Self {
        Self::new()
    }
}

impl SampleDelay {
    /// 构造一个**未配置**的实例（直通）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lines: [Vec::new(), Vec::new()],
            index: 0,
            delay_samples: 0,
            ready: false,
            params: SampleDelayParams::new(),
        }
    }

    /// 配置（分配缓冲）。**只能在音频回调之外调用** [ARCH-RT-001]。
    pub fn configure(&mut self, sample_rate: f32) {
        self.configure_with_capacity(sample_rate, MAX_SAMPLE_DELAY_SAMPLES);
    }

    /// 按给定延迟量配置（分配缓冲）。**只能在音频回调之外调用** [ARCH-RT-001]。
    pub fn configure_with_capacity(&mut self, sample_rate: f32, capacity: usize) {
        let _ = sample_rate;
        let capacity = capacity.min(MAX_SAMPLE_DELAY_SAMPLES) + 1;
        self.lines = [vec![0.0; capacity], vec![0.0; capacity]];
        self.index = 0;
        self.delay_samples = 0;
        self.ready = true;
    }

    /// 已配缓冲的容量（帧；未配置 = 0）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.lines[0].len()
    }

    /// 写入运行参数（标量赋值，零分配；只供实时武装期用，离线 `process` 不读它）。
    pub fn set_params(&mut self, params: SampleDelayParams) {
        self.params = params;
    }

    /// 当前运行参数（武装期写入的那一份；`process` 的显式参数不经过这里）。
    #[must_use]
    pub const fn params(&self) -> SampleDelayParams {
        self.params
    }

    /// 是否已配置。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.ready
    }

    /// 当前延迟量（采样点）。
    #[must_use]
    pub const fn delay_samples(&self) -> usize {
        self.delay_samples
    }

    /// 复位：清历史、不动配置。复位后的实例与刚 `configure` 过的实例逐位相同。
    pub fn reset(&mut self) {
        for line in self.lines.iter_mut() {
            line.fill(0.0);
        }
        self.index = 0;
        self.delay_samples = 0;
    }

    /// 处理一对立体声切片（原地）。
    pub fn process(&mut self, params: SampleDelayParams, left: &mut [f32], right: &mut [f32]) {
        if !self.ready {
            return;
        }
        let capacity = self.lines[0].len();
        let delay = params
            .delay_samples
            .min(MAX_SAMPLE_DELAY_SAMPLES)
            .min(capacity.saturating_sub(1));
        self.delay_samples = delay;
        let len = left.len().min(right.len());
        let frac = params.delay_frac();
        if delay == 0 && frac == 0.0 {
            if params.invert {
                for sample in left.iter_mut().take(len) {
                    *sample = -finite_or_zero(*sample);
                }
                for sample in right.iter_mut().take(len) {
                    *sample = -finite_or_zero(*sample);
                }
            }
            return;
        }
        // REQ-13: cyclic roll mode (np.roll semantics within block, with optional linear sub-sample interpolation)
        if params.cyclic && len > 0 {
            let shift = delay % len;
            // Reuse self.lines[0..2] scratch? Avoid mutating ring buffer; rotate in-place for integer part
            if shift > 0 {
                left[..len].rotate_right(shift);
                right[..len].rotate_right(shift);
            }
            if frac > 0.0 && len > 1 {
                let last_l = finite_or_zero(left[len - 1]);
                let last_r = finite_or_zero(right[len - 1]);
                let mut prev_l = last_l;
                let mut prev_r = last_r;
                for i in 0..len {
                    let cur_l = finite_or_zero(left[i]);
                    let cur_r = finite_or_zero(right[i]);
                    left[i] = cur_l * (1.0 - frac) + prev_l * frac;
                    right[i] = cur_r * (1.0 - frac) + prev_r * frac;
                    prev_l = cur_l;
                    prev_r = cur_r;
                }
            }
            if params.invert {
                for i in 0..len {
                    left[i] = -finite_or_zero(left[i]);
                    right[i] = -finite_or_zero(right[i]);
                }
            }
            return;
        }
        let mut idx = self.index;
        let mut read = if idx >= delay {
            idx - delay
        } else {
            idx + capacity - delay
        };
        let delay1 = (delay + 1).min(capacity.saturating_sub(1));
        let mut read1 = if idx >= delay1 {
            idx - delay1
        } else {
            idx + capacity - delay1
        };
        for i in 0..len {
            let l_in = finite_or_zero(left[i]);
            let r_in = finite_or_zero(right[i]);
            self.lines[0][idx] = l_in;
            self.lines[1][idx] = r_in;
            let l_out = if frac > 0.0 {
                self.lines[0][read] * (1.0 - frac) + self.lines[0][read1] * frac
            } else {
                self.lines[0][read]
            };
            let r_out = if frac > 0.0 {
                self.lines[1][read] * (1.0 - frac) + self.lines[1][read1] * frac
            } else {
                self.lines[1][read]
            };
            idx += 1;
            if idx == capacity {
                idx = 0;
            }
            read += 1;
            if read == capacity {
                read = 0;
            }
            read1 += 1;
            if read1 == capacity {
                read1 = 0;
            }
            if params.invert {
                left[i] = -l_out;
                right[i] = -r_out;
            } else {
                left[i] = l_out;
                right[i] = r_out;
            }
        }
        self.index = idx;
    }

    /// ⭐ **stage 14**：处理**一对**声道（原地），参数取武装期 [`Self::set_params`]
    pub fn process_pair(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.process(self.params, left, right);
    }

    /// 处理一段单声道切片（原地），参数取武装期 [`Self::set_params`] 写入的那一份。
    pub fn process_mono(&mut self, mono: &mut [f32]) {
        if !self.ready {
            return;
        }
        let params = self.params;
        let capacity = self.lines[0].len();
        let delay = params
            .delay_samples
            .min(MAX_SAMPLE_DELAY_SAMPLES)
            .min(capacity.saturating_sub(1));
        self.delay_samples = delay;
        if delay == 0 {
            if params.invert {
                for sample in mono.iter_mut() {
                    *sample = -finite_or_zero(*sample);
                }
            }
            return;
        }
        let mut idx = self.index;
        let mut read = if idx >= delay {
            idx - delay
        } else {
            idx + capacity - delay
        };
        for sample in mono.iter_mut() {
            let input = finite_or_zero(*sample);
            let out = self.lines[0][read];
            self.lines[0][idx] = input;
            idx += 1;
            if idx == capacity {
                idx = 0;
            }
            read += 1;
            if read == capacity {
                read = 0;
            }
            *sample = if params.invert { -out } else { out };
        }
        self.index = idx;
    }
}

#[cfg(test)]
mod req13_tests {
    use super::*;

    #[test]
    fn impulse_delay_exact_and_fractional_interpolation() {
        let mut sd = SampleDelay::new();
        sd.configure(48_000.0);
        let mut p = SampleDelayParams::new();
        p.set_delay_samples_f32(3.5);
        assert_eq!(p.delay_samples, 3);
        assert!((p.delay_frac() - 0.5).abs() < 1e-3);

        let mut l = [0.0f32; 8];
        let mut r = [0.0f32; 8];
        l[0] = 1.0;
        r[0] = 1.0;
        sd.process(p, &mut l, &mut r);
        assert!(l[0].abs() < 1e-6);
        assert!(l[2].abs() < 1e-6);
        assert!((l[3] - 0.5).abs() < 1e-3, "l[3]={}", l[3]);
        assert!((l[4] - 0.5).abs() < 1e-3, "l[4]={}", l[4]);
        assert!(l[5].abs() < 1e-6);
    }

    #[test]
    fn cyclic_roll_matches_np_roll_semantics() {
        let mut sd = SampleDelay::new();
        sd.configure(48_000.0);
        let mut p = SampleDelayParams::new();
        p.delay_samples = 2;
        p.cyclic = true;
        let mut l = [1.0, 2.0, 3.0, 4.0, 5.0];
        let mut r = [10.0, 20.0, 30.0, 40.0, 50.0];
        sd.process(p, &mut l, &mut r);
        assert_eq!(l, [4.0, 5.0, 1.0, 2.0, 3.0]);
        assert_eq!(r, [40.0, 50.0, 10.0, 20.0, 30.0]);
    }

    #[test]
    fn req13_integer_impulse_delay_is_exact_to_one_sample() {
        let mut sd = SampleDelay::new();
        sd.configure(48_000.0);
        let mut p = SampleDelayParams::new();
        p.delay_samples = 17;
        let mut l = [0.0f32; 64];
        let mut r = [0.0f32; 64];
        l[0] = 1.0;
        r[0] = 1.0;
        sd.process(p, &mut l, &mut r);
        let peak_l = l
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(i, _)| i)
            .unwrap();
        let peak_r = r
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(i, _)| i)
            .unwrap();
        assert_eq!(peak_l, 17);
        assert_eq!(peak_r, 17);
        assert!((l[17] - 1.0).abs() < 1e-6);
    }
}
