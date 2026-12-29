//! 参数自动化平滑：一阶低通 `y[n] = (1 − α)·x[n] + α·y[n−1]`。[ARCH-DSP-001] [ARCH-RT-003]

use crate::math::sanitise_sample_rate;

/// 规范规定的时间常数：τ ≈ 5 ms [ARCH-DSP-001]。
pub const DEFAULT_TIME_CONSTANT_S: f32 = 0.005;

/// 吸附门限（相对量）。见模块注释里的浮点停摆实测。
const SNAP_RELATIVE: f32 = 1e-5;

/// 单参数一阶低通平滑器（一个参数一个实例，无共享状态）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamSmoother {
    /// 平滑系数，构造期算好：`exp(-1 / (τ · fs))`，恒在 `[0, 1)`。
    alpha: f32,
    value: f32,
    target: f32,
    time_constant_s: f32,
    sample_rate: f32,
}

impl ParamSmoother {
    /// 编译期以默认采样率与 5 ms 时间常数构造并吸附到初值（供 `const fn new()` 使用；运行期应再调 [`Self::set_sample_rate`]）。
    #[must_use]
    pub const fn const_with_value(value: f32) -> Self {
        Self {
            alpha: 0.995_842_04_f32,
            value,
            target: value,
            time_constant_s: DEFAULT_TIME_CONSTANT_S,
            sample_rate: crate::DEFAULT_SAMPLE_RATE_F32,
        }
    }

    /// 以规范默认时间常数（5 ms）构造。
    #[must_use]
    pub fn with_default_time(sample_rate: f32) -> Self {
        Self::new(sample_rate, DEFAULT_TIME_CONSTANT_S)
    }

    /// 构造：`time_constant_s <= 0` 时退化为"无平滑"（α = 0，`next` 立即返回目标值）。
    #[must_use]
    pub fn new(sample_rate: f32, time_constant_s: f32) -> Self {
        let mut smoother = Self {
            alpha: 0.0,
            value: 0.0,
            target: 0.0,
            time_constant_s,
            sample_rate: sanitise_sample_rate(sample_rate),
        };
        smoother.recompute();
        smoother
    }

    /// 重设采样率（α 随之重算；当前值与目标不变）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        if sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            self.recompute();
        }
    }

    /// 重设时间常数（秒）。`<= 0` 表示关闭平滑。
    pub fn set_time_constant(&mut self, time_constant_s: f32) {
        if time_constant_s != self.time_constant_s {
            self.time_constant_s = time_constant_s;
            self.recompute();
        }
    }

    /// 当前采样率。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 当前时间常数（秒）。
    #[must_use]
    pub const fn time_constant(&self) -> f32 {
        self.time_constant_s
    }

    /// 平滑系数 α（测试与调试可读）。
    #[must_use]
    pub const fn alpha(&self) -> f32 {
        self.alpha
    }

    /// 设置自动化目标；输出按 τ 逼近它。
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// 当前目标值。
    #[must_use]
    pub const fn target(&self) -> f32 {
        self.target
    }

    /// 立即跳到某个值（初始化、复位、采样率切换时使用；不产生渐变）。
    pub fn snap_to(&mut self, value: f32) {
        if value.is_finite() {
            self.value = value;
            self.target = value;
        }
    }

    /// 当前输出值。
    #[must_use]
    pub const fn value(&self) -> f32 {
        self.value
    }

    /// 是否已经吸附到目标（逐位相等）。
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.value == self.target
    }

    /// 推进一个样本并返回新的输出值（等价于逐样本"处理一次"）。
    #[inline]
    pub fn process(&mut self) -> f32 {
        let difference = self.target - self.value;
        let scale = self.value.abs().max(self.target.abs()).max(1.0);
        if difference.abs() <= SNAP_RELATIVE * scale {
            self.value = self.target;
        } else {
            self.value += (1.0 - self.alpha) * difference;
        }
        self.value
    }

    /// 用平滑值填满一个块（每样本一个目标的消费者，例如颤音）。
    pub fn render_block(&mut self, out: &mut [f32]) {
        for slot in out.iter_mut() {
            *slot = self.process();
        }
    }

    /// 重算 α。`α = exp(−1 / (τ·fs))`；关闭平滑时 α = 0。
    fn recompute(&mut self) {
        if !(self.time_constant_s.is_finite() && self.time_constant_s > 0.0)
            || !self.sample_rate.is_finite()
        {
            self.alpha = 0.0;
            return;
        }
        let samples = self.time_constant_s * self.sample_rate;
        let alpha = libm::expf(-1.0 / samples);
        self.alpha = alpha.clamp(0.0, 1.0 - f32::EPSILON);
    }
}

impl Default for ParamSmoother {
    fn default() -> Self {
        Self::with_default_time(crate::DEFAULT_SAMPLE_RATE_F32)
    }
}
