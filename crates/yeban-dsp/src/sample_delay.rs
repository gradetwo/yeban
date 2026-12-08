//! 采样延迟（Sample Delay）：纯延时 + 极性反转。
//!
//! 手动相位对齐第一层（轨延时 / Sample Delay device 共用的 DSP 本体）。
//!
//! 与 ping-pong 回声（[`crate::delay::Delay`]）不同：本器件是**前馈、整数采样、
//! 无反馈、无滑行** —— 延时量是精确整数，脉冲延时 `N` 采样后峰值位置精确移动 `N`
//! 采样；极性反转在延迟之后对输出取反（`out = -x(t - delay)`）。
//!
//! ## 语义
//!
//! - `delay_samples == 0` 且 `invert == false` ⇒ **逐位直通**（与输入逐字节相同）。
//! - `delay_samples == N` ⇒ 前 `N` 帧输出静音，之后是输入延迟 `N` 采样
//!   （与离线渲染的 PDC 延迟线同一口径；前 `N` 帧静音是延迟线应有的行为，
//!   不是 bug）。
//! - `invert == true` ⇒ 输出取反；与延时组合时先延时、后取反。
//! - 延时量是**整数采样**：毫秒由调用方按工程采样率换算（[`millis_to_samples`]），
//!   换算取最接近的整数（四舍五入），`0.1 ms` 在 44.1 kHz 下是 4 采样、48 kHz 下是
//!   5 采样 —— 小于 1 采样的毫秒量无法表达，调用方须如实告知用户。
//!
//! ## 非有限输入样本
//!
//! 与 [`crate::delay::Delay`] 同一条纪律：写进延迟线之前过
//! [`crate::math::finite_or_zero`]，`NaN` 与 `±∞` 归 `0.0`，**有限样本逐位不变**。
//! 前馈线没有递归状态，非有限值不会永久污染本器件；守卫只是让输出保持确定。
//!
//! ## 确定性 [ARCH-DET-001]
//!
//! 同一台刚 `configure` 过的实例、同一组参数、同一段输入 ⇒ 逐位相同的输出；
//! [`SampleDelay::reset`] 之后与刚 `configure` 过的实例逐位相同（清历史、不动配置）。

use crate::math::finite_or_zero;

/// 采样延迟能装下的最长时间（采样点）。100 ms @ 192 kHz 是 19_200 采样；
/// 本上限覆盖 100 ms @ 192 kHz 并留有余量（1 s @ 48 kHz）。
pub const MAX_SAMPLE_DELAY_SAMPLES: usize = 48_000;

/// 毫秒换算成采样点（取最接近的整数，四舍五入）。
///
/// `millis` 必须有限且非负；越界（`millis < 0.0` 或非有限）返回 `0`。
/// 换算不钳制到 [`MAX_SAMPLE_DELAY_SAMPLES`] —— 钳制是 [`SampleDelay::process`]
/// 的事（调用方读得到实际落点）。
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
    /// 延迟量（采样点），`0..=MAX_SAMPLE_DELAY_SAMPLES`；超出由 `process` 钳制。
    pub delay_samples: usize,
    /// 极性反转：输出取反。
    pub invert: bool,
}

impl SampleDelayParams {
    /// 默认：零延迟、不反转（直通）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            delay_samples: 0,
            invert: false,
        }
    }

    /// 本参数是否是**恒等**（零延迟且不反转 ⇒ `process` 逐位直通）。
    ///
    /// 运行态的建级门：恒等链不建器件（省下 `2 × 48_001` 帧缓冲），
    /// 与乒乓延迟的 `mix = 0` 门同款。
    #[must_use]
    pub const fn is_identity(self) -> bool {
        self.delay_samples == 0 && !self.invert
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
    /// 调用方逐块给参数，见 [`Self::process`]）。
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
    ///
    /// 容量恒为 [`MAX_SAMPLE_DELAY_SAMPLES`] + 1（全量）；实时池按配置延迟配容量时
    /// 用 [`Self::configure_with_capacity`]（65 槽 × 全量 = 约 25 MiB，见设计）。
    pub fn configure(&mut self, sample_rate: f32) {
        self.configure_with_capacity(sample_rate, MAX_SAMPLE_DELAY_SAMPLES);
    }

    /// 按给定延迟量配置（分配缓冲）。**只能在音频回调之外调用** [ARCH-RT-001]。
    ///
    /// 每声道分配 `capacity + 1` 帧（`capacity` 钳到 `0..=MAX_SAMPLE_DELAY_SAMPLES`）：
    /// `capacity + 1` 是 `delay == capacity` 仍能读到正确历史的最小长度
    /// （`process` 的读下标是 `(index + capacity - delay) % capacity`，容量恰好
    /// `delay + 1` 时读到上一圈刚写入的那一帧）。容量不足时 `process` 把延迟钳到
    /// `容量 − 1`（⛔ 不下溢、不静默丢声，只缩短延迟 —— 武装期超容拒装是另一道门）。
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
    ///
    /// 未配置时直通（不经过非有限守卫，没有样本进入延迟线）。
    /// 已配置时：延迟量钳制到 `MAX_SAMPLE_DELAY_SAMPLES` **且** `容量 − 1`（容量是
    /// [`Self::configure_with_capacity`] 配的那一份；钳制只缩短延迟，⛔ 不下溢）；
    /// 前 `delay` 帧输出静音。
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
        if delay == 0 {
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
        let mut idx = self.index;
        let mut read = if idx >= delay {
            idx - delay
        } else {
            idx + capacity - delay
        };
        for i in 0..len {
            let l_in = finite_or_zero(left[i]);
            let r_in = finite_or_zero(right[i]);
            let l_out = self.lines[0][read];
            let r_out = self.lines[1][read];
            self.lines[0][idx] = l_in;
            self.lines[1][idx] = r_in;
            idx += 1;
            if idx == capacity {
                idx = 0;
            }
            read += 1;
            if read == capacity {
                read = 0;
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
    /// 写入的那一份。左右各走自己那条延迟线、**同一个游标只推进一次**
    /// （⛔ 不是"跑两遍 `process_mono`"——那会让右声道多推一倍）。
    pub fn process_pair(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.process(self.params, left, right);
    }

    /// 处理一段单声道切片（原地），参数取武装期 [`Self::set_params`] 写入的那一份。
    ///
    /// 实时插入链是单声道（`track_scratch`）：只用左声道那条线；右声道那条线不动。
    /// 未配置时直通。延迟钳制与 [`Self::process`] 同一条（`容量 − 1`）。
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
