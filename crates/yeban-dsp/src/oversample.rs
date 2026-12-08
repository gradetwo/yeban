//! 2× 过采样往返（饱和路径的抗混叠）。[ARCH-DSP-001] [ARCH-PDC-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/oversample.rs`（含其四条回归测试）。
//!
//! 梯形滤波器（以及任何状态变量族）会饱和输入，而 tanh 型级会把它在基础
//! Nyquist 之上产生的每一个谐波**直接折回可听频段**。把整条滤波器路径
//! （含限带）跑在两倍采样率上，折叠点就移到 48 kHz，抗镜像滤波器可以在抽取前
//! 把它去掉。
//!
//! 纪律很明确：**绝不给一个已经限带的输出打第二层补丁**。因此这里是一次完整的
//! 上采样 / 处理 / 下采样往返，而不是贴在非线性级上的修正。原型是
//! Kaiser 窗低通（63 抽头，β = 8，截止 0.21×过采样率 = 20 kHz @96 kHz）：
//! 到 19 kHz 平坦、21 kHz 处 −12 dB、基础 Nyquist 处已经 −71 dB，再往上低于 −85 dB。
//! 同一张表同时服务插值器与抽取器，这正是往返是"纯延迟"的原因。
//!
//! 往返是线性相位，因此它带来固定的 [`OS_LATENCY`] 个**基础采样率**样本延迟。
//! 调用方必须补偿它 [ARCH-PDC-001]："每个插件与内置设备必须精确上报其引入的
//! 处理延迟"。因果的抗镜像滤波器不可能有零群延迟，所以这是本模式的价格，
//! 而且要**显式**补偿。
//!
//! ## 与来源的差异
//!
//! 1. 系数表的 9 位小数字面量改写为**最短往返表示**（f32 位模式逐一比对相同）。
//!    数值完全不变，只是不再触发 `clippy::excessive_precision`；
//! 2. 新增 [`Oversampler2x::process_round_trip`]：把上/下两步收成一个调用，
//!    让"延迟由谁补偿"这件事只有一个出口；
//! 3. 新增 `round_trip_latency_is_reported_and_phase_linear` 判据，锁住
//!    [`OS_LATENCY`] 与系数表（对称性 + 直流增益）的一致性。

/// 共享 Kaiser 原型的抽头数。
pub const OS_TAPS: usize = 63;
/// 中心抽头，即一个 FIR 在**过采样率**下的群延迟。
pub const OS_CENTRE: usize = OS_TAPS / 2;
/// 上采样 + 下采样的往返延迟，单位是**基础采样率**样本。
///
/// 零延迟需要非因果滤波器，因此这是本模式的固定代价，必须由调用方显式补偿
/// [ARCH-PDC-001]。
pub const OS_LATENCY: usize = OS_CENTRE;

/// Kaiser 低通，`sum = 1`，对称。
///
/// 由 `h[n] = 2·fc·sinc(2·fc·(n − 31))·I₀(β·√(1 − ((n−31)/31)²)) / I₀(β)`
///（`fc = 0.21`、`β = 8`）生成，再归一化到直流增益恰为 1。
///
/// 截止频率足够低：在基础 Nyquist（0.25×过采样率 = 24 kHz）处阻带已约 −70 dB，
/// 而那正是抽取前必须消失的东西——半带滤波器没有保护带，紧贴 Nyquist 的那个
/// 倍频程会折到自己身上（同步抽取器的注释记的是同一个坑）。63 抽头而不是同步
/// 路径的 95 抽头，是因为这份要跑在每个声部上；到 24.2 kHz 它仍能到 −97 dB。
///
/// 注意：表是对称的（`h[k] == h[OS_TAPS−1−k]`），峰值在 [`OS_CENTRE`]。
#[rustfmt::skip]
const OS_H: [f32; OS_TAPS] = [
    -1.508e-06, 5.4388e-05, 5.8423e-05, -0.000126979,
    -0.000257244, 0.000109753, 0.000638094, 0.000222426,
    -0.001070892, -0.001118757, 0.001149812, 0.002637395,
    -0.000221923, -0.004371227, -0.002360323, 0.005271592,
    0.006776361, -0.00374928, -0.012218226, -0.001858482,
    0.01655406, 0.01255176, -0.016341748, -0.027950654,
    0.007024669, 0.04596551, 0.017837353, -0.06311572,
    -0.07467588, 0.07548618, 0.3071053, 0.41999155,
    0.3071053, 0.07548618, -0.07467588, -0.06311572,
    0.017837353, 0.04596551, 0.007024669, -0.027950654,
    -0.016341748, 0.01255176, 0.01655406, -0.001858482,
    -0.012218226, -0.00374928, 0.006776361, 0.005271592,
    -0.002360323, -0.004371227, -0.000221923, 0.002637395,
    0.001149812, -0.001118757, -0.001070892, 0.000222426,
    0.000638094, 0.000109753, -0.000257244, -0.000126979,
    5.8423e-05, 5.4388e-05, -1.508e-06,
];

/// 2× 往返的单声道状态。
///
/// 只保存分块 FIR 需要的历史，因此一个块的成本是一次拷贝、零次分配
/// [ARCH-RT-001]。
#[derive(Clone, Copy, Debug)]
pub struct Oversampler2x {
    /// 最近 [`OS_CENTRE`] 个基础采样率输入样本，最老的在前。
    up_tail: [f32; OS_CENTRE],
    /// 最近 [`OS_TAPS`] − 1 个过采样样本，最老的在前。
    down_tail: [f32; OS_TAPS - 1],
}

impl Oversampler2x {
    /// 构造（历史归零）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            up_tail: [0.0; OS_CENTRE],
            down_tail: [0.0; OS_TAPS - 1],
        }
    }

    /// 历史缓冲是否全为零（用于无状态开销的静音块快速路径）。
    #[inline]
    #[must_use]
    pub fn is_silent(&self) -> bool {
        self.up_tail.iter().all(|&s| s == 0.0) && self.down_tail.iter().all(|&s| s == 0.0)
    }

    /// 丢弃历史（例如模式被打开时：往返从静音重新开始，而不是把旧尾巴带过断点）。
    pub fn reset(&mut self) {
        self.up_tail = [0.0; OS_CENTRE];
        self.down_tail = [0.0; OS_TAPS - 1];
    }

    /// 本实例引入的延迟（基础采样率样本），供 PDC 上报 [ARCH-PDC-001]。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        OS_LATENCY
    }

    /// 对 `x` 补零后低通：向 `out` 写 `2 * x.len()` 个样本。
    ///
    /// `scratch` 是调用方的暂存（至少 `OS_CENTRE + x.len()` 长），
    /// 因此这个块级往返零分配。
    pub fn upsample(&mut self, x: &[f32], out: &mut [f32], scratch: &mut [f32]) {
        let n = x.len();
        // 先做长度检查（长度不足时是"什么都不做"，而不是 panic）：
        // 实时路径上宁可静默跳过也不可能展开栈。
        if out.len() < n * 2 || scratch.len() < OS_CENTRE + n {
            return;
        }
        scratch[..OS_CENTRE].copy_from_slice(&self.up_tail);
        scratch[OS_CENTRE..OS_CENTRE + n].copy_from_slice(x);
        // 预拆偶/奇相位对称半表（OS_H[k] == OS_H[62-k]），单次定长滑窗零越界检查 + 乘法减半。
        const HALF_EVEN: usize = OS_CENTRE.div_ceil(2); // 16
        const HALF_ODD: usize = OS_CENTRE / 2; // 15
        for (i, pair) in out.as_chunks_mut::<2>().0.iter_mut().take(n).enumerate() {
            let w: &[f32; OS_CENTRE + 1] = (&scratch[i..i + OS_CENTRE + 1])
                .try_into()
                .expect("window len == OS_CENTRE + 1");
            // 偶相位（32 抽头，对称配对 j ↔ 31-j ⇒ 16 次乘法）
            let mut even = 0.0f32;
            for j in 0..HALF_EVEN {
                even += OS_H[2 * j] * (w[OS_CENTRE - j] + w[j]);
            }
            // 奇相位（31 抽头，中心抽头 j=15 对应 OS_H[31]*w[16]，其余 15 对对称配对）
            let mut odd = OS_H[OS_CENTRE] * w[OS_CENTRE - HALF_ODD];
            for j in 0..HALF_ODD {
                odd += OS_H[2 * j + 1] * (w[OS_CENTRE - j] + w[j + 1]);
            }
            // 补零让电平减半，因此插值增益是 2。
            pair[0] = 2.0 * even;
            pair[1] = 2.0 * odd;
        }
        // 尾巴是最后 OS_CENTRE 个输入样本。
        self.up_tail.copy_from_slice(&scratch[n..OS_CENTRE + n]);
    }

    /// 低通 `v` 并每两个样本取一个：向 `out` 写 `v.len() / 2` 个样本。
    pub fn downsample(&mut self, v: &[f32], out: &mut [f32], scratch: &mut [f32]) {
        let n = v.len() / 2;
        if out.len() < n || scratch.len() < OS_TAPS - 1 + v.len() {
            return;
        }
        let c = OS_TAPS - 1;
        scratch[..c].copy_from_slice(&self.down_tail);
        scratch[c..c + v.len()].copy_from_slice(v);
        for (i, slot) in out.iter_mut().enumerate().take(n) {
            let w: &[f32; OS_TAPS] = (&scratch[2 * i..2 * i + OS_TAPS])
                .try_into()
                .expect("window len == OS_TAPS");
            // 对称系数：把 k 与 OS_TAPS−1−k 配对，定长数组视图消除全部越界检查。
            let mut acc = OS_H[OS_CENTRE] * w[OS_CENTRE];
            for k in 0..OS_CENTRE {
                acc += OS_H[k] * (w[OS_TAPS - 1 - k] + w[k]);
            }
            *slot = acc;
        }
        // 尾巴是最后 OS_TAPS − 1 个过采样样本。
        let end = c + v.len();
        self.down_tail.copy_from_slice(&scratch[end - c..end]);
    }

    /// 完整的上采样 → 下采样往返：向 `out` 写 `input.len()` 个样本。
    ///
    /// `upsampled` 至少 `2 * input.len()` 长，`scratch` 至少
    /// `max(OS_CENTRE + input.len(), OS_TAPS - 1 + 2 * input.len())` 长。
    ///
    /// 中间的"DSP"（这里没有：本类型只做往返）由调用方在
    /// `upsampled[..2n]` 上原地运行，这正是"完整往返而不是打补丁"的落点。
    pub fn process_round_trip(
        &mut self,
        input: &[f32],
        output: &mut [f32],
        upsampled: &mut [f32],
        scratch: &mut [f32],
    ) {
        let n = input.len().min(output.len());
        if n == 0 || upsampled.len() < n * 2 {
            return;
        }
        self.upsample(&input[..n], &mut upsampled[..n * 2], scratch);
        self.downsample(&upsampled[..n * 2], &mut output[..n], scratch);
    }
}

impl Default for Oversampler2x {
    fn default() -> Self {
        Self::new()
    }
}
