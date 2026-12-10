//! 2× 过采样往返（饱和路径的抗混叠）。[ARCH-DSP-001] [ARCH-PDC-001]

/// 共享 Kaiser 原型的抽头数。
pub const OS_TAPS: usize = 63;
/// 中心抽头，即一个 FIR 在**过采样率**下的群延迟。
pub const OS_CENTRE: usize = OS_TAPS / 2;
/// 上采样 + 下采样的往返延迟，单位是**基础采样率**样本。
pub const OS_LATENCY: usize = OS_CENTRE;

/// Kaiser 低通，`sum = 1`，对称。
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
    pub fn upsample(&mut self, x: &[f32], out: &mut [f32], scratch: &mut [f32]) {
        let n = x.len();
        if out.len() < n * 2 || scratch.len() < OS_CENTRE + n {
            return;
        }
        scratch[..OS_CENTRE].copy_from_slice(&self.up_tail);
        scratch[OS_CENTRE..OS_CENTRE + n].copy_from_slice(x);
        const HALF_EVEN: usize = OS_CENTRE.div_ceil(2); // 16
        const HALF_ODD: usize = OS_CENTRE / 2; // 15
        for (i, pair) in out.as_chunks_mut::<2>().0.iter_mut().take(n).enumerate() {
            let w: &[f32; OS_CENTRE + 1] = (&scratch[i..i + OS_CENTRE + 1])
                .try_into()
                .expect("window len == OS_CENTRE + 1");
            // 4 路独立累加器展开（HALF_EVEN = 16），解除 FP 串行依赖链便于 LLVM 自动向量化
            let (mut e0, mut e1, mut e2, mut e3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let mut j = 0;
            while j + 4 <= HALF_EVEN {
                e0 += OS_H[2 * j] * (w[OS_CENTRE - j] + w[j]);
                e1 += OS_H[2 * (j + 1)] * (w[OS_CENTRE - (j + 1)] + w[j + 1]);
                e2 += OS_H[2 * (j + 2)] * (w[OS_CENTRE - (j + 2)] + w[j + 2]);
                e3 += OS_H[2 * (j + 3)] * (w[OS_CENTRE - (j + 3)] + w[j + 3]);
                j += 4;
            }
            let even = (e0 + e1) + (e2 + e3);

            let (mut o0, mut o1, mut o2, mut o3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let mut j = 0;
            while j + 4 <= HALF_ODD {
                o0 += OS_H[2 * j + 1] * (w[OS_CENTRE - j] + w[j + 1]);
                o1 += OS_H[2 * (j + 1) + 1] * (w[OS_CENTRE - (j + 1)] + w[j + 2]);
                o2 += OS_H[2 * (j + 2) + 1] * (w[OS_CENTRE - (j + 2)] + w[j + 3]);
                o3 += OS_H[2 * (j + 3) + 1] * (w[OS_CENTRE - (j + 3)] + w[j + 4]);
                j += 4;
            }
            let mut odd = OS_H[OS_CENTRE] * w[OS_CENTRE - HALF_ODD] + ((o0 + o1) + (o2 + o3));
            while j < HALF_ODD {
                odd += OS_H[2 * j + 1] * (w[OS_CENTRE - j] + w[j + 1]);
                j += 1;
            }
            pair[0] = 2.0 * even;
            pair[1] = 2.0 * odd;
        }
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
            let (mut a0, mut a1, mut a2, mut a3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let mut k = 0;
            while k + 4 <= OS_CENTRE {
                a0 += OS_H[k] * (w[OS_TAPS - 1 - k] + w[k]);
                a1 += OS_H[k + 1] * (w[OS_TAPS - 2 - k] + w[k + 1]);
                a2 += OS_H[k + 2] * (w[OS_TAPS - 3 - k] + w[k + 2]);
                a3 += OS_H[k + 3] * (w[OS_TAPS - 4 - k] + w[k + 3]);
                k += 4;
            }
            let mut acc = OS_H[OS_CENTRE] * w[OS_CENTRE] + ((a0 + a1) + (a2 + a3));
            while k < OS_CENTRE {
                acc += OS_H[k] * (w[OS_TAPS - 1 - k] + w[k]);
                k += 1;
            }
            *slot = acc;
        }
        let end = c + v.len();
        self.down_tail.copy_from_slice(&scratch[end - c..end]);
    }

    /// 完整的上采样 → 下采样往返：向 `out` 写 `input.len()` 个样本。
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
