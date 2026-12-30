//! K 加权、**门限积分**响度（LUFS）与瞬时/短时窗口。[ARCH-UI-002]

/// LUFS 标定偏置（dB）。见模块文档"为什么是 −0.691"。
pub const LUFS_OFFSET_DB: f64 = -0.691;

/// K 加权系数的**参考采样率**（Hz）：BS.1770-4 正文给出系数表的那一档。
pub const K_WEIGHTING_SAMPLE_RATE_HZ: f32 = 48_000.0;

/// 内置并核验过的采样率（Hz），升序。
pub const K_WEIGHTING_SAMPLE_RATES_HZ: [f32; 5] =
    [44_100.0, 48_000.0, 88_200.0, 96_000.0, 192_000.0];

/// 门限积分的**绝对门限** `Γa`（LUFS）。低于它的 400 ms 块一律不参与积分。
pub const ABSOLUTE_GATE_LUFS: f64 = -70.0;

/// 门限积分的**相对门限** `Γr`（LU）：`Γr = (过绝对门限块的平均响度) − 10`。
pub const RELATIVE_GATE_LU: f64 = -10.0;

/// 尺度不变参考读数的**相对底噪门**（LU）：只保留距最响 400 ms 块不超过 60 LU 的块，
/// 取代固定绝对门限 `-70 LUFS`，使门限选择不随增益跨阈变化。
pub const SCALE_INVARIANT_FLOOR_BELOW_MAX_LU: f64 = 60.0;

/// 门限块时长（秒）：400 ms。
pub const GATING_BLOCK_SECONDS: f32 = 0.4;

/// 门限块之间的步进（秒）：100 ms ⇒ **75% 重叠**。
pub const GATING_HOP_SECONDS: f32 = 0.1;

/// 瞬时（momentary）窗口时长（秒）。
pub const MOMENTARY_SECONDS: f32 = 0.4;

/// 短时（short-term）窗口时长（秒）。
pub const SHORT_TERM_SECONDS: f32 = 3.0;

/// 一个门限块 = 几个 100 ms 跳（`400 ms / 100 ms`）。
const GATING_HOPS_PER_BLOCK: usize = 4;

/// 3 s 短时窗口 = 几个 100 ms 跳（`3 s / 100 ms`）。
const SHORT_TERM_HOPS: usize = 30;

/// BS.1770-4 Stage 1 高架滤波器 `(b0, b1, b2, a1, a2)` @48 kHz（`a0` 已归一化为 1）。
const SHELF_48K: [f64; 5] = [
    1.535_124_859_586_97,
    -2.691_696_189_406_38,
    1.198_392_810_852_85,
    -1.690_659_293_182_41,
    0.732_480_774_215_85,
];

/// BS.1770-4 Stage 2 RLB 高通滤波器 `(b0, b1, b2, a1, a2)` @48 kHz。
const HIGH_PASS_48K: [f64; 5] = [1.0, -2.0, 1.0, -1.990_047_454_833_98, 0.990_072_250_366_21];

/// Stage 1 高架 @44.1 kHz（同一条解析原型，`K = tan(π·f0/fs)`）。
const SHELF_44K1: [f64; 5] = [
    1.5308412300503478,
    -2.6509799951547297,
    1.169079079921587,
    -1.6636551132560204,
    0.7125954280732254,
];

/// Stage 2 RLB 高通 @44.1 kHz。
const HIGH_PASS_44K1: [f64; 5] = [1.0, -2.0, 1.0, -1.989169673629796, 0.9891990357870393];

/// Stage 1 高架 @88.2 kHz。
const SHELF_88K2: [f64; 5] = [
    1.557515375579654,
    -2.905627079926345,
    1.3613339774722122,
    -1.8309199879623321,
    0.8441422610878527,
];

/// Stage 2 RLB 高通 @88.2 kHz。
const HIGH_PASS_88K2: [f64; 5] = [1.0, -2.0, 1.0, -1.9945775154503445, 0.9945848758780549];

/// Stage 1 高架 @96 kHz。
const SHELF_96K: [f64; 5] = [
    1.5597142289757966,
    -2.9267415782510824,
    1.3782612023158187,
    -1.8446094698901085,
    0.8558433229306412,
];

/// Stage 2 RLB 高通 @96 kHz。
const HIGH_PASS_96K: [f64; 5] = [1.0, -2.0, 1.0, -1.9950175447247156, 0.9950237590409233];

/// Stage 1 高架 @192 kHz。
const SHELF_192K: [f64; 5] = [
    1.572_227_215_091_279,
    -3.047_283_051_561_550_8,
    1.477_971_340_979_609_4,
    -1.922_202_230_607_488_6,
    0.925_117_735_116_825_9,
];

/// Stage 2 RLB 高通 @192 kHz。
const HIGH_PASS_192K: [f64; 5] = [
    1.0,
    -2.0,
    1.0,
    -1.997_507_222_840_7,
    0.997_508_778_355_509_7,
];

/// 192 kHz 的 997 Hz 标定补偿（线性增益）。
const CALIBRATION_GAIN_192K: f64 = 1.003_124_875_075_598_6;

/// 取某个采样率的两级系数；不在 [`K_WEIGHTING_SAMPLE_RATES_HZ`] 里就返回 `None`。
#[must_use]
fn coefficients_for(sample_rate: f32) -> Option<([f64; 5], [f64; 5])> {
    if sample_rate == 44_100.0 {
        Some((SHELF_44K1, HIGH_PASS_44K1))
    } else if sample_rate == K_WEIGHTING_SAMPLE_RATE_HZ {
        Some((SHELF_48K, HIGH_PASS_48K))
    } else if sample_rate == 88_200.0 {
        Some((SHELF_88K2, HIGH_PASS_88K2))
    } else if sample_rate == 96_000.0 {
        Some((SHELF_96K, HIGH_PASS_96K))
    } else if sample_rate == 192_000.0 {
        Some((SHELF_192K, HIGH_PASS_192K))
    } else {
        None
    }
}

/// 归一化双二阶（`a0 = 1`）的转置直接 II 型实现（`f64` 状态）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Biquad {
    /// `(b0, b1, b2, a1, a2)`。
    coeffs: [f64; 5],
    z1: f64,
    z2: f64,
}

impl Biquad {
    /// 用归一化系数构造（`a0 = 1`）。
    #[must_use]
    pub const fn new(coeffs: [f64; 5]) -> Self {
        Self {
            coeffs,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// 清空状态（系数保留）。
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    /// 递推状态是否全为零。
    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.z1 == 0.0 && self.z2 == 0.0
    }

    /// 处理一个样本（`f64` 进出，便于两级级联不丢精度）。
    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let [b0, b1, b2, a1, a2] = self.coeffs;
        let y = b0 * x + self.z1;
        let z1 = b1 * x - a1 * y + self.z2;
        let z2 = b2 * x - a2 * y;
        self.z1 = if z1.abs() < f64::MIN_POSITIVE {
            0.0
        } else {
            z1
        };
        self.z2 = if z2.abs() < f64::MIN_POSITIVE {
            0.0
        } else {
            z2
        };
        y
    }
}

/// K 加权滤波器（两级双二阶级联），左右声道各一套独立状态。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KWeighting {
    left: [Biquad; 2],
    right: [Biquad; 2],
    /// 级联滤波后的线性标定增益（仅 192 kHz 使用；其余档位恒为 1.0）。
    calibration_gain: f64,
}

impl Default for KWeighting {
    fn default() -> Self {
        Self::new_48k()
    }
}

impl KWeighting {
    /// 48 kHz 的 K 加权（唯一被核验过的一组系数）。
    #[must_use]
    pub const fn new_48k() -> Self {
        Self {
            left: [Biquad::new(SHELF_48K), Biquad::new(HIGH_PASS_48K)],
            right: [Biquad::new(SHELF_48K), Biquad::new(HIGH_PASS_48K)],
            calibration_gain: 1.0,
        }
    }

    /// 按采样率构造；只接受 [`K_WEIGHTING_SAMPLE_RATES_HZ`] 里推导并核验过的五档，
    #[must_use]
    pub fn for_sample_rate(sample_rate: f32) -> Option<Self> {
        let (shelf, high_pass) = coefficients_for(sample_rate)?;
        let calibration_gain = if sample_rate == 192_000.0 {
            CALIBRATION_GAIN_192K
        } else {
            1.0
        };
        Some(Self {
            left: [Biquad::new(shelf), Biquad::new(high_pass)],
            right: [Biquad::new(shelf), Biquad::new(high_pass)],
            calibration_gain,
        })
    }

    /// 清空四个双二阶的状态。
    pub fn reset(&mut self) {
        for stage in &mut self.left {
            stage.reset();
        }
        for stage in &mut self.right {
            stage.reset();
        }
    }

    #[inline]
    pub(crate) fn is_mono_state_zero(&self) -> bool {
        self.left[0].is_state_zero() && self.left[1].is_state_zero()
    }

    #[inline]
    pub(crate) fn is_stereo_state_zero(&self) -> bool {
        self.is_mono_state_zero() && self.right[0].is_state_zero() && self.right[1].is_state_zero()
    }

    /// 处理一个立体声帧，返回 `(left, right)` 的 K 加权输出。
    #[inline]
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f64, f64) {
        let l = self.left[0].process(f64::from(left));
        let l = self.left[1].process(l);
        let r = self.right[0].process(f64::from(right));
        let r = self.right[1].process(r);
        (l * self.calibration_gain, r * self.calibration_gain)
    }

    /// 处理一个单声道样本（走左声道那套状态）。
    #[inline]
    pub fn process_mono(&mut self, sample: f32) -> f64 {
        let y = self.left[0].process(f64::from(sample));
        self.left[1].process(y) * self.calibration_gain
    }

    /// 批量处理一段单声道样本并累加能量和 `Σ(y²)`（按 64 帧分块清除次正规数并消除逐帧分支）。
    #[inline]
    fn accumulate_mono_energy(&mut self, samples: &[f32], mut sum: f64) -> f64 {
        let [sb0, sb1, sb2, sa1, sa2] = self.left[0].coeffs;
        let [_, _, _, ha1, ha2] = self.left[1].coeffs;
        let mut s1 = self.left[0].z1;
        let mut s2 = self.left[0].z2;
        let mut h1 = self.left[1].z1;
        let mut h2 = self.left[1].z2;
        let gain_sq = self.calibration_gain * self.calibration_gain;
        let mut local_sum = 0.0f64;

        for block in samples.chunks(64) {
            let all_finite = block.iter().all(|s| s.is_finite());
            if all_finite {
                for &raw in block {
                    let x = f64::from(raw);
                    let y0 = sb0 * x + s1;
                    s1 = sb1 * x - sa1 * y0 + s2;
                    s2 = sb2 * x - sa2 * y0;
                    let y1 = y0 + h1;
                    h1 = -2.0 * y0 - ha1 * y1 + h2;
                    h2 = y0 - ha2 * y1;
                    local_sum += y1 * y1;
                }
            } else {
                for &raw in block {
                    let x = f64::from(clean(raw));
                    let y0 = sb0 * x + s1;
                    s1 = sb1 * x - sa1 * y0 + s2;
                    s2 = sb2 * x - sa2 * y0;
                    let y1 = y0 + h1;
                    h1 = -2.0 * y0 - ha1 * y1 + h2;
                    h2 = y0 - ha2 * y1;
                    local_sum += y1 * y1;
                }
            }
            if s1.abs() < f64::MIN_POSITIVE {
                s1 = 0.0;
            }
            if s2.abs() < f64::MIN_POSITIVE {
                s2 = 0.0;
            }
            if h1.abs() < f64::MIN_POSITIVE {
                h1 = 0.0;
            }
            if h2.abs() < f64::MIN_POSITIVE {
                h2 = 0.0;
            }
        }

        self.left[0].z1 = s1;
        self.left[0].z2 = s2;
        self.left[1].z1 = h1;
        self.left[1].z2 = h2;
        sum += if self.calibration_gain == 1.0 {
            local_sum
        } else {
            local_sum * gain_sq
        };
        sum
    }

    /// 批量处理一段分离立体声样本并累加能量和 `Σ(y_L² + y_R²)`（零拷贝直读，按 64 帧分块清除次正规数）。
    #[inline]
    fn accumulate_stereo_energy(&mut self, left: &[f32], right: &[f32], mut sum: f64) -> f64 {
        let len = left.len().min(right.len());
        let [sb0, sb1, sb2, sa1, sa2] = self.left[0].coeffs;
        let [_, _, _, ha1, ha2] = self.left[1].coeffs;
        let mut s1 = [self.left[0].z1, self.right[0].z1];
        let mut s2 = [self.left[0].z2, self.right[0].z2];
        let mut h1 = [self.left[1].z1, self.right[1].z1];
        let mut h2 = [self.left[1].z2, self.right[1].z2];
        let gain_sq = self.calibration_gain * self.calibration_gain;
        let mut local_sum = 0.0f64;

        for (l_blk, r_blk) in left[..len].chunks(64).zip(right[..len].chunks(64)) {
            let all_finite =
                l_blk.iter().all(|s| s.is_finite()) && r_blk.iter().all(|s| s.is_finite());
            if all_finite {
                for (&ls, &rs) in l_blk.iter().zip(r_blk.iter()) {
                    let x = [f64::from(ls), f64::from(rs)];
                    let y0 = [sb0 * x[0] + s1[0], sb0 * x[1] + s1[1]];
                    s1 = [
                        sb1 * x[0] - sa1 * y0[0] + s2[0],
                        sb1 * x[1] - sa1 * y0[1] + s2[1],
                    ];
                    s2 = [sb2 * x[0] - sa2 * y0[0], sb2 * x[1] - sa2 * y0[1]];
                    let y1 = [y0[0] + h1[0], y0[1] + h1[1]];
                    h1 = [
                        -2.0 * y0[0] - ha1 * y1[0] + h2[0],
                        -2.0 * y0[1] - ha1 * y1[1] + h2[1],
                    ];
                    h2 = [y0[0] - ha2 * y1[0], y0[1] - ha2 * y1[1]];
                    local_sum += y1[0] * y1[0] + y1[1] * y1[1];
                }
            } else {
                for (&ls, &rs) in l_blk.iter().zip(r_blk.iter()) {
                    let x = [f64::from(clean(ls)), f64::from(clean(rs))];
                    let y0 = [sb0 * x[0] + s1[0], sb0 * x[1] + s1[1]];
                    s1 = [
                        sb1 * x[0] - sa1 * y0[0] + s2[0],
                        sb1 * x[1] - sa1 * y0[1] + s2[1],
                    ];
                    s2 = [sb2 * x[0] - sa2 * y0[0], sb2 * x[1] - sa2 * y0[1]];
                    let y1 = [y0[0] + h1[0], y0[1] + h1[1]];
                    h1 = [
                        -2.0 * y0[0] - ha1 * y1[0] + h2[0],
                        -2.0 * y0[1] - ha1 * y1[1] + h2[1],
                    ];
                    h2 = [y0[0] - ha2 * y1[0], y0[1] - ha2 * y1[1]];
                    local_sum += y1[0] * y1[0] + y1[1] * y1[1];
                }
            }
            for ch in 0..2 {
                if s1[ch].abs() < f64::MIN_POSITIVE {
                    s1[ch] = 0.0;
                }
                if s2[ch].abs() < f64::MIN_POSITIVE {
                    s2[ch] = 0.0;
                }
                if h1[ch].abs() < f64::MIN_POSITIVE {
                    h1[ch] = 0.0;
                }
                if h2[ch].abs() < f64::MIN_POSITIVE {
                    h2[ch] = 0.0;
                }
            }
        }

        self.left[0].z1 = s1[0];
        self.left[0].z2 = s2[0];
        self.left[1].z1 = h1[0];
        self.left[1].z2 = h2[0];
        self.right[0].z1 = s1[1];
        self.right[0].z2 = s2[1];
        self.right[1].z1 = h1[1];
        self.right[1].z2 = h2[1];
        sum += if self.calibration_gain == 1.0 {
            local_sum
        } else {
            local_sum * gain_sq
        };
        sum
    }

    /// 批量处理一段交错立体声帧并累加能量和 `Σ(y_L² + y_R²)`（双声道 `[f64; 2]` 对齐便于 NEON/SSE2 向量化，按 64 帧分块清除次正规数）。
    #[inline]
    fn accumulate_interleaved_stereo_energy(&mut self, pairs: &[[f32; 2]], mut sum: f64) -> f64 {
        let [sb0, sb1, sb2, sa1, sa2] = self.left[0].coeffs;
        let [_, _, _, ha1, ha2] = self.left[1].coeffs;
        let mut s1 = [self.left[0].z1, self.right[0].z1];
        let mut s2 = [self.left[0].z2, self.right[0].z2];
        let mut h1 = [self.left[1].z1, self.right[1].z1];
        let mut h2 = [self.left[1].z2, self.right[1].z2];
        let gain_sq = self.calibration_gain * self.calibration_gain;
        let mut local_sum = 0.0f64;

        for block in pairs.chunks(64) {
            let all_finite = block.iter().all(|p| p[0].is_finite() && p[1].is_finite());
            if all_finite {
                for p in block {
                    let x = [f64::from(p[0]), f64::from(p[1])];
                    let y0 = [sb0 * x[0] + s1[0], sb0 * x[1] + s1[1]];
                    s1 = [
                        sb1 * x[0] - sa1 * y0[0] + s2[0],
                        sb1 * x[1] - sa1 * y0[1] + s2[1],
                    ];
                    s2 = [sb2 * x[0] - sa2 * y0[0], sb2 * x[1] - sa2 * y0[1]];
                    let y1 = [y0[0] + h1[0], y0[1] + h1[1]];
                    h1 = [
                        -2.0 * y0[0] - ha1 * y1[0] + h2[0],
                        -2.0 * y0[1] - ha1 * y1[1] + h2[1],
                    ];
                    h2 = [y0[0] - ha2 * y1[0], y0[1] - ha2 * y1[1]];
                    local_sum += y1[0] * y1[0] + y1[1] * y1[1];
                }
            } else {
                for p in block {
                    let x = [f64::from(clean(p[0])), f64::from(clean(p[1]))];
                    let y0 = [sb0 * x[0] + s1[0], sb0 * x[1] + s1[1]];
                    s1 = [
                        sb1 * x[0] - sa1 * y0[0] + s2[0],
                        sb1 * x[1] - sa1 * y0[1] + s2[1],
                    ];
                    s2 = [sb2 * x[0] - sa2 * y0[0], sb2 * x[1] - sa2 * y0[1]];
                    let y1 = [y0[0] + h1[0], y0[1] + h1[1]];
                    h1 = [
                        -2.0 * y0[0] - ha1 * y1[0] + h2[0],
                        -2.0 * y0[1] - ha1 * y1[1] + h2[1],
                    ];
                    h2 = [y0[0] - ha2 * y1[0], y0[1] - ha2 * y1[1]];
                    local_sum += y1[0] * y1[0] + y1[1] * y1[1];
                }
            }
            for ch in 0..2 {
                if s1[ch].abs() < f64::MIN_POSITIVE {
                    s1[ch] = 0.0;
                }
                if s2[ch].abs() < f64::MIN_POSITIVE {
                    s2[ch] = 0.0;
                }
                if h1[ch].abs() < f64::MIN_POSITIVE {
                    h1[ch] = 0.0;
                }
                if h2[ch].abs() < f64::MIN_POSITIVE {
                    h2[ch] = 0.0;
                }
            }
        }

        self.left[0].z1 = s1[0];
        self.left[0].z2 = s2[0];
        self.left[1].z1 = h1[0];
        self.left[1].z2 = h2[0];
        self.right[0].z1 = s1[1];
        self.right[0].z2 = s2[1];
        self.right[1].z1 = h1[1];
        self.right[1].z2 = h2[1];
        sum += if self.calibration_gain == 1.0 {
            local_sum
        } else {
            local_sum * gain_sq
        };
        sum
    }
}

/// **无门限**积分响度计（LUFS 最小子集）。见模块文档的边界清单。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessMeter {
    k: KWeighting,
    sum_squares: f64,
    frames: u64,
}

impl Default for LoudnessMeter {
    fn default() -> Self {
        Self::new_48k()
    }
}

impl LoudnessMeter {
    /// 48 kHz 的新计量器（能量归零）。
    #[must_use]
    pub const fn new_48k() -> Self {
        Self {
            k: KWeighting::new_48k(),
            sum_squares: 0.0,
            frames: 0,
        }
    }

    /// 按采样率的新计量器；不在 [`K_WEIGHTING_SAMPLE_RATES_HZ`] 里就返回 `None`。
    #[must_use]
    pub fn for_sample_rate(sample_rate: f32) -> Option<Self> {
        Some(Self {
            k: KWeighting::for_sample_rate(sample_rate)?,
            sum_squares: 0.0,
            frames: 0,
        })
    }

    /// 清空滤波器状态与累计能量。
    pub fn reset(&mut self) {
        self.k.reset();
        self.sum_squares = 0.0;
        self.frames = 0;
    }

    /// 累计的**通道和**均方（`(Σ y_L² + Σ y_R²) / frames`），尚未加偏置/取对数。
    #[must_use]
    pub fn mean_square(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.sum_squares / self.frames as f64
        }
    }

    /// 已累计的帧数（立体声的一帧 = L + R 各一个样本）。
    #[must_use]
    pub const fn frames(&self) -> u64 {
        self.frames
    }

    /// 当前读数（LUFS）。没有样本或能量为 0 ⇒ [`f32::NEG_INFINITY`]（**不是** `NaN`）。
    #[must_use]
    pub fn loudness_lufs(&self) -> f32 {
        lufs_of(self.mean_square())
    }

    /// 喂入一段**单声道**样本（通道权重 1）。
    pub fn add_mono(&mut self, samples: &[f32]) {
        if self.k.is_mono_state_zero() && samples.iter().all(|&s| s.to_bits() == 0) {
            self.frames += samples.len() as u64;
            return;
        }
        self.sum_squares = self.k.accumulate_mono_energy(samples, self.sum_squares);
        self.frames += samples.len() as u64;
    }

    /// 喂入一段**立体声**样本；长度不等时按较短者工作（**不 panic**）。
    pub fn add_stereo(&mut self, left: &[f32], right: &[f32]) {
        let frames = left.len().min(right.len());
        if self.k.is_stereo_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            self.frames += frames as u64;
            return;
        }
        self.sum_squares =
            self.k
                .accumulate_stereo_energy(&left[..frames], &right[..frames], self.sum_squares);
        self.frames += frames as u64;
    }

    /// 一次性测一段单声道的无门限积分响度。
    #[must_use]
    pub fn integrated_mono(samples: &[f32]) -> f32 {
        let mut meter = Self::new_48k();
        meter.add_mono(samples);
        meter.loudness_lufs()
    }

    /// 一次性测一段立体声的无门限积分响度。
    #[must_use]
    pub fn integrated_stereo(left: &[f32], right: &[f32]) -> f32 {
        let mut meter = Self::new_48k();
        meter.add_stereo(left, right);
        meter.loudness_lufs()
    }
}

/// LUFS 的 `f64` 计算（供门限比较用；与 [`LoudnessMeter::loudness_lufs`] 同一表达式）。
#[must_use]
fn lufs_f64(mean_square: f64) -> f64 {
    if mean_square > 0.0 {
        LUFS_OFFSET_DB + 10.0 * libm::log10(mean_square)
    } else {
        f64::NEG_INFINITY
    }
}

/// LUFS 读数（`f32`，与上一线的口径一致；能量为 0 ⇒ 负无穷，**不是** `NaN`）。
#[must_use]
fn lufs_of(mean_square: f64) -> f32 {
    lufs_f64(mean_square) as f32
}

/// 100 ms 跳的样本数（五档采样率下都是整数：44.1k→4410、48k→4800、88.2k→8820、96k→9600、192k→19200）。
#[must_use]
fn hop_samples(sample_rate: f32) -> usize {
    (f64::from(sample_rate) * f64::from(GATING_HOP_SECONDS)).round() as usize
}

/// 走一遍信号，对每个**完整**的 400 ms 块（75% 重叠）回调它的均方 `z`。
fn visit_gating_blocks(
    sample_rate: f32,
    left: &[f32],
    right: Option<&[f32]>,
    mut visit: impl FnMut(f64),
) {
    let hop = hop_samples(sample_rate);
    if hop == 0 {
        return;
    }
    let block = hop * GATING_HOPS_PER_BLOCK;
    let frames = match right {
        Some(right) => left.len().min(right.len()),
        None => left.len(),
    };
    if frames < block {
        return;
    }
    let Some(mut weighting) = KWeighting::for_sample_rate(sample_rate) else {
        return;
    };
    let mut ring = [0.0f64; GATING_HOPS_PER_BLOCK];
    let mut ring_pos = 0usize;
    let mut filled = 0usize;
    let mut pos = 0usize;
    while pos + hop <= frames {
        let hop_sum = match right {
            Some(right) => weighting.accumulate_stereo_energy(
                &left[pos..pos + hop],
                &right[pos..pos + hop],
                0.0,
            ),
            None => weighting.accumulate_mono_energy(&left[pos..pos + hop], 0.0),
        };
        pos += hop;
        ring[ring_pos] = hop_sum;
        ring_pos += 1;
        if ring_pos == GATING_HOPS_PER_BLOCK {
            ring_pos = 0;
        }
        if filled < GATING_HOPS_PER_BLOCK {
            filled += 1;
        }
        if filled == GATING_HOPS_PER_BLOCK {
            let sum: f64 = ring.iter().sum();
            visit(sum / block as f64);
        }
    }
}

/// 单遍响度读数：标准 BS.1770-4 门限积分 + 尺度不变参考（供短音效增益对齐）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntegratedLoudnessReadings {
    /// 标准 BS.1770-4 门限积分响度（不变）。
    pub integrated_lufs: f32,
    /// 仅相对门限（−10 LU）、无绝对门限、块入围线距最响块 −60 LU 的线性参考读数。
    pub scale_invariant_integrated_lufs: f32,
}

/// BS.1770-4 的**门限积分**响度 + 瞬时（400 ms）/短时（3 s）窗口。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GatedLoudness {
    /// 采样率（Hz）。
    sample_rate: f32,
    /// 两级 K 加权（左右各一套状态）。
    k: KWeighting,
    /// 一个跳的样本数。
    hop_samples: usize,
    /// 当前跳已累计的帧数。
    hop_frames: usize,
    /// 当前跳的能量和 `Σ(y_L² + y_R²)`。
    hop_sum: f64,
    /// 最近 [`SHORT_TERM_HOPS`] 个跳的能量和（环形）。
    ring: [f64; SHORT_TERM_HOPS],
    /// 环形写指针。
    ring_pos: usize,
    /// 环里已有的跳数（≤ [`SHORT_TERM_HOPS`]）。
    ring_filled: usize,
    /// 最近一个**完整**的 400 ms 窗口读数。
    momentary_lufs: f32,
    /// 最近一个**完整**的 3 s 窗口读数。
    short_term_lufs: f32,
    /// 迄今最大的瞬时读数。
    max_momentary_lufs: f32,
    /// 迄今最大的短时读数。
    max_short_term_lufs: f32,
}

impl Default for GatedLoudness {
    fn default() -> Self {
        Self::new_48k()
    }
}

impl GatedLoudness {
    /// 48 kHz 的新计量器（状态归零）。
    #[must_use]
    pub fn new_48k() -> Self {
        Self::for_sample_rate(K_WEIGHTING_SAMPLE_RATE_HZ).expect("48 kHz 的 K 加权系数是内置的")
    }

    /// 按采样率构造；不在 [`K_WEIGHTING_SAMPLE_RATES_HZ`] 里就返回 `None`。
    #[must_use]
    pub fn for_sample_rate(sample_rate: f32) -> Option<Self> {
        let k = KWeighting::for_sample_rate(sample_rate)?;
        Some(Self {
            sample_rate,
            k,
            hop_samples: hop_samples(sample_rate),
            hop_frames: 0,
            hop_sum: 0.0,
            ring: [0.0; SHORT_TERM_HOPS],
            ring_pos: 0,
            ring_filled: 0,
            momentary_lufs: f32::NEG_INFINITY,
            short_term_lufs: f32::NEG_INFINITY,
            max_momentary_lufs: f32::NEG_INFINITY,
            max_short_term_lufs: f32::NEG_INFINITY,
        })
    }

    /// 清空滤波器状态与所有窗口（配置不变）。
    pub fn reset(&mut self) {
        self.k.reset();
        self.hop_frames = 0;
        self.hop_sum = 0.0;
        self.ring = [0.0; SHORT_TERM_HOPS];
        self.ring_pos = 0;
        self.ring_filled = 0;
        self.momentary_lufs = f32::NEG_INFINITY;
        self.short_term_lufs = f32::NEG_INFINITY;
        self.max_momentary_lufs = f32::NEG_INFINITY;
        self.max_short_term_lufs = f32::NEG_INFINITY;
    }

    /// 采样率（Hz）。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 一个 100 ms 跳的样本数。
    #[must_use]
    pub const fn hop_samples(&self) -> usize {
        self.hop_samples
    }

    /// 最近一个完整 400 ms 窗口的瞬时响度；窗口还没满 ⇒ 负无穷。
    #[must_use]
    pub const fn momentary_lufs(&self) -> f32 {
        self.momentary_lufs
    }

    /// 最近一个完整 3 s 窗口的短时响度；窗口还没满 ⇒ 负无穷。
    #[must_use]
    pub const fn short_term_lufs(&self) -> f32 {
        self.short_term_lufs
    }

    /// 迄今最大的瞬时读数（`GatedLoudness` 的 `MaxMomentary`，RF64/BW64 的响度块会用到）。
    #[must_use]
    pub const fn max_momentary_lufs(&self) -> f32 {
        self.max_momentary_lufs
    }

    /// 迄今最大的短时读数（`MaxShortTerm`）。
    #[must_use]
    pub const fn max_short_term_lufs(&self) -> f32 {
        self.max_short_term_lufs
    }

    /// 喂入一段**单声道**样本（通道权重 1）。
    pub fn add_mono(&mut self, samples: &[f32]) {
        if self.k.is_mono_state_zero() && samples.iter().all(|&s| s.to_bits() == 0) {
            self.advance_silent_frames(samples.len());
            return;
        }
        let mut offset = 0usize;
        while offset < samples.len() {
            let step = (samples.len() - offset).min(self.hop_samples - self.hop_frames);
            self.hop_sum = self
                .k
                .accumulate_mono_energy(&samples[offset..offset + step], self.hop_sum);
            self.hop_frames += step;
            offset += step;
            if self.hop_frames == self.hop_samples {
                self.finish_hop();
            }
        }
    }

    /// 喂入一段**立体声**样本；长度不等时按较短者工作（**不 panic**）。
    pub fn add_stereo(&mut self, left: &[f32], right: &[f32]) {
        self.add_stereo_with_hop_observer(left, right, |_| {});
    }

    fn add_stereo_with_hop_observer(
        &mut self,
        left: &[f32],
        right: &[f32],
        mut on_hop: impl FnMut(f64),
    ) {
        let frames = left.len().min(right.len());
        if self.k.is_stereo_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            self.advance_silent_frames_with_hop_observer(frames, on_hop);
            return;
        }
        let mut offset = 0usize;
        while offset < frames {
            let step = (frames - offset).min(self.hop_samples - self.hop_frames);
            self.hop_sum = self.k.accumulate_stereo_energy(
                &left[offset..offset + step],
                &right[offset..offset + step],
                self.hop_sum,
            );
            self.hop_frames += step;
            offset += step;
            if self.hop_frames == self.hop_samples {
                let completed_sum = self.hop_sum;
                self.finish_hop();
                on_hop(completed_sum);
            }
        }
    }

    fn add_interleaved_stereo_with_hop_observer(
        &mut self,
        samples: &[f32],
        mut on_hop: impl FnMut(f64),
    ) {
        let frames = samples.len() / 2;
        let pairs = &samples[..frames * 2];
        if self.k.is_stereo_state_zero() && pairs.iter().all(|&s| s.to_bits() == 0) {
            self.advance_silent_frames_with_hop_observer(frames, on_hop);
            return;
        }
        let chunks = pairs.as_chunks::<2>().0;
        let mut offset = 0usize;
        while offset < chunks.len() {
            let step = (chunks.len() - offset).min(self.hop_samples - self.hop_frames);
            self.hop_sum = self
                .k
                .accumulate_interleaved_stereo_energy(&chunks[offset..offset + step], self.hop_sum);
            self.hop_frames += step;
            offset += step;
            if self.hop_frames == self.hop_samples {
                let completed_sum = self.hop_sum;
                self.finish_hop();
                on_hop(completed_sum);
            }
        }
    }

    /// 喂入一段**交错立体声**样本（`L, R, L, R, ...`，免去调用方拆声道拷贝与分配）。
    pub fn add_interleaved_stereo(&mut self, samples: &[f32]) {
        self.add_interleaved_stereo_with_hop_observer(samples, |_| {});
    }

    /// 批量推进若干全零帧（K 加权状态已归零时与逐帧调用逐位等价）。
    fn advance_silent_frames(&mut self, remaining: usize) {
        self.advance_silent_frames_with_hop_observer(remaining, |_| {});
    }

    fn advance_silent_frames_with_hop_observer(
        &mut self,
        mut remaining: usize,
        mut on_hop: impl FnMut(f64),
    ) {
        while remaining > 0 {
            let step = remaining.min(self.hop_samples - self.hop_frames);
            self.hop_frames += step;
            remaining -= step;
            if self.hop_frames == self.hop_samples {
                let completed_sum = self.hop_sum;
                self.finish_hop();
                on_hop(completed_sum);
            }
        }
    }

    /// 结算一个跳：入环、必要时更新瞬时/短时窗口与各自的最大值。
    fn finish_hop(&mut self) {
        self.ring[self.ring_pos] = self.hop_sum;
        self.ring_pos += 1;
        if self.ring_pos == SHORT_TERM_HOPS {
            self.ring_pos = 0;
        }
        if self.ring_filled < SHORT_TERM_HOPS {
            self.ring_filled += 1;
        }
        self.hop_sum = 0.0;
        self.hop_frames = 0;
        if self.ring_filled >= GATING_HOPS_PER_BLOCK {
            self.momentary_lufs = lufs_of(self.window_mean_square(GATING_HOPS_PER_BLOCK));
            if self.momentary_lufs > self.max_momentary_lufs {
                self.max_momentary_lufs = self.momentary_lufs;
            }
        }
        if self.ring_filled == SHORT_TERM_HOPS {
            self.short_term_lufs = lufs_of(self.window_mean_square(SHORT_TERM_HOPS));
            if self.short_term_lufs > self.max_short_term_lufs {
                self.max_short_term_lufs = self.short_term_lufs;
            }
        }
    }

    /// 最近 `hops` 个 100 ms 跳的均方（`Σ能量 / (hops · hop_samples)`）。
    fn window_mean_square(&self, hops: usize) -> f64 {
        let mut sum = 0.0f64;
        for offset in 0..hops.min(self.ring_filled) {
            let index = (self.ring_pos + SHORT_TERM_HOPS - 1 - offset) % SHORT_TERM_HOPS;
            sum += self.ring[index];
        }
        let frames = (hops * self.hop_samples) as f64;
        if frames > 0.0 { sum / frames } else { 0.0 }
    }

    /// 一次性测一段**单声道**的**门限积分**响度（48 kHz）。
    #[must_use]
    pub fn integrated_mono(samples: &[f32]) -> f32 {
        Self::integrated_mono_at(K_WEIGHTING_SAMPLE_RATE_HZ, samples)
            .expect("48 kHz 的 K 加权系数是内置的")
    }

    /// 一次性测一段**立体声**的**门限积分**响度（48 kHz）。
    #[must_use]
    pub fn integrated_stereo(left: &[f32], right: &[f32]) -> f32 {
        Self::integrated_stereo_at(K_WEIGHTING_SAMPLE_RATE_HZ, left, right)
            .expect("48 kHz 的 K 加权系数是内置的")
    }

    /// 按采样率测一段单声道的门限积分响度；采样率不支持 ⇒ `None`。
    #[must_use]
    pub fn integrated_mono_at(sample_rate: f32, samples: &[f32]) -> Option<f32> {
        Self::integrated_at(sample_rate, samples, None)
    }

    /// 按采样率测一段立体声的门限积分响度；采样率不支持 ⇒ `None`。
    #[must_use]
    pub fn integrated_stereo_at(sample_rate: f32, left: &[f32], right: &[f32]) -> Option<f32> {
        Self::integrated_at(sample_rate, left, Some(right))
    }

    /// 单遍测交错立体声的 BS.1770-4 门限积分响度，外加一个**尺度不变参考读数**：
    /// 400 ms 块（100 ms 跳）、块入围线为距最响块 −60 LU（代替绝对门限）、仅保留
    /// 相对门限 −10 LU。该读数不随绝对门限跨阈跳变，随线性增益精确平移，
    /// 用于短音效响度对齐；`integrated_lufs` 仍是未改动标准值。
    #[must_use]
    pub fn integrated_interleaved_stereo_readings_at(
        sample_rate: f32,
        interleaved: &[f32],
    ) -> Option<IntegratedLoudnessReadings> {
        coefficients_for(sample_rate)?;
        let mut meter = Self::for_sample_rate(sample_rate)?;
        let hop = hop_samples(sample_rate);
        if hop == 0 {
            return None;
        }
        let block = hop * GATING_HOPS_PER_BLOCK;
        let frames = interleaved.len() / 2;
        let estimated_blocks = frames
            .saturating_div(hop)
            .saturating_sub(GATING_HOPS_PER_BLOCK - 1);
        let abs_gate_energy = libm::pow(10.0, (ABSOLUTE_GATE_LUFS - LUFS_OFFSET_DB) / 10.0);
        let mut gated_blocks = Vec::with_capacity(estimated_blocks);
        let mut all_blocks = Vec::with_capacity(estimated_blocks);
        let mut gated_sum = 0.0f64;
        let mut gated_count = 0usize;
        let mut max_energy = 0.0f64;
        let mut ring = [0.0f64; GATING_HOPS_PER_BLOCK];
        let mut ring_pos = 0usize;
        let mut filled = 0usize;
        meter.add_interleaved_stereo_with_hop_observer(interleaved, |hop_sum| {
            ring[ring_pos] = hop_sum;
            ring_pos += 1;
            if ring_pos == GATING_HOPS_PER_BLOCK {
                ring_pos = 0;
            }
            if filled < GATING_HOPS_PER_BLOCK {
                filled += 1;
            }
            if filled == GATING_HOPS_PER_BLOCK {
                let sum: f64 = ring.iter().sum();
                let z = sum / block as f64;
                if z > max_energy {
                    max_energy = z;
                }
                all_blocks.push(z);
                if z > abs_gate_energy {
                    gated_sum += z;
                    gated_count += 1;
                    gated_blocks.push(z);
                }
            }
        });
        let integrated_lufs = finalize_integrated_blocks(&gated_blocks, gated_sum, gated_count);
        let scale_invariant_integrated_lufs =
            finalize_scale_invariant_blocks(&all_blocks, max_energy);
        Some(IntegratedLoudnessReadings {
            integrated_lufs,
            scale_invariant_integrated_lufs,
        })
    }

    /// Mono equivalent of [`Self::integrated_interleaved_stereo_readings_at`].
    #[must_use]
    pub fn integrated_mono_readings_at(
        sample_rate: f32,
        samples: &[f32],
    ) -> Option<IntegratedLoudnessReadings> {
        coefficients_for(sample_rate)?;
        let hop = hop_samples(sample_rate);
        if hop == 0 {
            return None;
        }
        let estimated_blocks = samples
            .len()
            .saturating_div(hop)
            .saturating_sub(GATING_HOPS_PER_BLOCK - 1);
        let abs_gate_energy = libm::pow(10.0, (ABSOLUTE_GATE_LUFS - LUFS_OFFSET_DB) / 10.0);
        let mut gated_blocks = Vec::with_capacity(estimated_blocks);
        let mut all_blocks = Vec::with_capacity(estimated_blocks);
        let mut gated_sum = 0.0f64;
        let mut gated_count = 0usize;
        let mut max_energy = 0.0f64;
        visit_gating_blocks(sample_rate, samples, None, |z| {
            if z > max_energy {
                max_energy = z;
            }
            all_blocks.push(z);
            if z > abs_gate_energy {
                gated_sum += z;
                gated_count += 1;
                gated_blocks.push(z);
            }
        });
        let integrated_lufs = finalize_integrated_blocks(&gated_blocks, gated_sum, gated_count);
        let scale_invariant_integrated_lufs =
            finalize_scale_invariant_blocks(&all_blocks, max_energy);
        Some(IntegratedLoudnessReadings {
            integrated_lufs,
            scale_invariant_integrated_lufs,
        })
    }

    /// 门限积分的公共实现：`right == None` ⇒ 单声道（单通道能量）。
    #[must_use]
    fn integrated_at(sample_rate: f32, left: &[f32], right: Option<&[f32]>) -> Option<f32> {
        coefficients_for(sample_rate)?;
        let hop = hop_samples(sample_rate);
        let frames = match right {
            Some(right) => left.len().min(right.len()),
            None => left.len(),
        };
        let estimated_blocks = if hop > 0 {
            frames
                .saturating_div(hop)
                .saturating_sub(GATING_HOPS_PER_BLOCK - 1)
        } else {
            0
        };
        let mut block_energies = Vec::with_capacity(estimated_blocks);
        let abs_gate_energy = libm::pow(10.0, (ABSOLUTE_GATE_LUFS - LUFS_OFFSET_DB) / 10.0);
        let mut gated_sum = 0.0f64;
        let mut gated_count = 0usize;
        visit_gating_blocks(sample_rate, left, right, |z| {
            if z > abs_gate_energy {
                gated_sum += z;
                gated_count += 1;
                block_energies.push(z);
            }
        });
        Some(finalize_integrated_blocks(
            &block_energies,
            gated_sum,
            gated_count,
        ))
    }

    /// 单遍 K 加权扫描立体声，同时产出门限积分响度、1 秒步进短时序列及瞬时/短时最大值。
    ///
    /// 与分别调用 `integrated_stereo_at` + 按 1 秒步进 `add_stereo` 逐位等价，但省去一整遍 K 加权滤波。
    #[must_use]
    pub fn scan_stereo_with_integrated(
        sample_rate: f32,
        left: &[f32],
        right: &[f32],
    ) -> Option<StereoLoudnessScan> {
        let mut meter = Self::for_sample_rate(sample_rate)?;
        let step = sample_rate.round() as usize;
        if step == 0 {
            return None;
        }
        let hop = meter.hop_samples;
        let block = hop * GATING_HOPS_PER_BLOCK;
        let frames = left.len().min(right.len());
        let estimated_blocks = if hop > 0 {
            frames
                .saturating_div(hop)
                .saturating_sub(GATING_HOPS_PER_BLOCK - 1)
        } else {
            0
        };
        let mut block_energies = Vec::with_capacity(estimated_blocks);
        let abs_gate_energy = libm::pow(10.0, (ABSOLUTE_GATE_LUFS - LUFS_OFFSET_DB) / 10.0);
        let mut gated_sum = 0.0f64;
        let mut gated_count = 0usize;
        let mut gating_ring = [0.0f64; GATING_HOPS_PER_BLOCK];
        let mut gating_pos = 0usize;
        let mut gating_filled = 0usize;
        let mut on_hop = |hop_sum: f64| {
            if block == 0 {
                return;
            }
            gating_ring[gating_pos] = hop_sum;
            gating_pos += 1;
            if gating_pos == GATING_HOPS_PER_BLOCK {
                gating_pos = 0;
            }
            if gating_filled < GATING_HOPS_PER_BLOCK {
                gating_filled += 1;
            }
            if gating_filled == GATING_HOPS_PER_BLOCK {
                let sum: f64 = gating_ring.iter().sum();
                let z = sum / block as f64;
                if z > abs_gate_energy {
                    gated_sum += z;
                    gated_count += 1;
                    block_energies.push(z);
                }
            }
        };

        let mut short_terms = Vec::with_capacity(frames / step + 1);
        let mut start = 0usize;
        while start + step <= frames {
            let end = start + step;
            meter.add_stereo_with_hop_observer(&left[start..end], &right[start..end], &mut on_hop);
            short_terms.push(meter.short_term_lufs());
            start = end;
        }
        if start < frames {
            meter.add_stereo_with_hop_observer(
                &left[start..frames],
                &right[start..frames],
                &mut on_hop,
            );
        }
        let integrated_lufs = finalize_integrated_blocks(&block_energies, gated_sum, gated_count);
        Some(StereoLoudnessScan {
            integrated_lufs,
            short_terms,
            max_momentary_lufs: meter.max_momentary_lufs(),
            max_short_term_lufs: meter.max_short_term_lufs(),
        })
    }

    /// 与 [`Self::scan_stereo_with_integrated`] 逐位等价，但直接消费交错立体声切片
    /// （`L, R, L, R, ...`），省去调用方整曲双声道反交错分配与拷贝。
    #[must_use]
    pub fn scan_interleaved_stereo_with_integrated(
        sample_rate: f32,
        interleaved: &[f32],
    ) -> Option<StereoLoudnessScan> {
        Self::scan_interleaved_stereo_with_integrated_cancellable(sample_rate, interleaved, None)
    }

    /// Same as [`Self::scan_interleaved_stereo_with_integrated`], checking `cancel` every block.
    #[must_use]
    pub fn scan_interleaved_stereo_with_integrated_cancellable(
        sample_rate: f32,
        interleaved: &[f32],
        cancel: Option<&core::sync::atomic::AtomicBool>,
    ) -> Option<StereoLoudnessScan> {
        let mut meter = Self::for_sample_rate(sample_rate)?;
        let step = sample_rate.round() as usize;
        if step == 0 {
            return None;
        }
        let hop = meter.hop_samples;
        let block = hop * GATING_HOPS_PER_BLOCK;
        let frames = interleaved.len() / 2;
        let estimated_blocks = if hop > 0 {
            frames
                .saturating_div(hop)
                .saturating_sub(GATING_HOPS_PER_BLOCK - 1)
        } else {
            0
        };
        let mut block_energies = Vec::with_capacity(estimated_blocks);
        let abs_gate_energy = libm::pow(10.0, (ABSOLUTE_GATE_LUFS - LUFS_OFFSET_DB) / 10.0);
        let mut gated_sum = 0.0f64;
        let mut gated_count = 0usize;
        let mut gating_ring = [0.0f64; GATING_HOPS_PER_BLOCK];
        let mut gating_pos = 0usize;
        let mut gating_filled = 0usize;
        let mut on_hop = |hop_sum: f64| {
            if block == 0 {
                return;
            }
            gating_ring[gating_pos] = hop_sum;
            gating_pos += 1;
            if gating_pos == GATING_HOPS_PER_BLOCK {
                gating_pos = 0;
            }
            if gating_filled < GATING_HOPS_PER_BLOCK {
                gating_filled += 1;
            }
            if gating_filled == GATING_HOPS_PER_BLOCK {
                let sum: f64 = gating_ring.iter().sum();
                let z = sum / block as f64;
                if z > abs_gate_energy {
                    gated_sum += z;
                    gated_count += 1;
                    block_energies.push(z);
                }
            }
        };

        let mut short_terms = Vec::with_capacity(frames / step + 1);
        let mut start = 0usize;
        while start + step <= frames {
            if cancel.is_some_and(|c| c.load(core::sync::atomic::Ordering::Relaxed)) {
                return None;
            }
            let end = start + step;
            meter.add_interleaved_stereo_with_hop_observer(
                &interleaved[start * 2..end * 2],
                &mut on_hop,
            );
            short_terms.push(meter.short_term_lufs());
            start = end;
        }
        if cancel.is_some_and(|c| c.load(core::sync::atomic::Ordering::Relaxed)) {
            return None;
        }
        if start < frames {
            meter.add_interleaved_stereo_with_hop_observer(
                &interleaved[start * 2..frames * 2],
                &mut on_hop,
            );
        }
        let integrated_lufs = finalize_integrated_blocks(&block_energies, gated_sum, gated_count);
        Some(StereoLoudnessScan {
            integrated_lufs,
            short_terms,
            max_momentary_lufs: meter.max_momentary_lufs(),
            max_short_term_lufs: meter.max_short_term_lufs(),
        })
    }
}

/// 单遍立体声响度扫描结果（门限积分 + 1 秒步进短时序列 + 瞬时/短时最大值）。
#[derive(Clone, Debug, PartialEq)]
pub struct StereoLoudnessScan {
    /// BS.1770-4 门限积分响度（LUFS）。
    pub integrated_lufs: f32,
    /// 按 1 秒步进采样的 3 秒短时响度序列（LUFS）。
    pub short_terms: Vec<f32>,
    /// 全程最大瞬时响度（400 ms，LUFS）。
    pub max_momentary_lufs: f32,
    /// 全程最大短时响度（3 s，LUFS）。
    pub max_short_term_lufs: f32,
}

fn finalize_scale_invariant_blocks(block_energies: &[f64], max_energy: f64) -> f32 {
    if block_energies.is_empty() || max_energy <= 0.0 {
        return f32::NEG_INFINITY;
    }
    let floor_energy = max_energy * libm::pow(10.0, -SCALE_INVARIANT_FLOOR_BELOW_MAX_LU / 10.0);
    let mut eligible_sum = 0.0f64;
    let mut eligible_count = 0usize;
    for &z in block_energies {
        if z > floor_energy {
            eligible_sum += z;
            eligible_count += 1;
        }
    }
    if eligible_count == 0 {
        return f32::NEG_INFINITY;
    }
    let relative_gate = lufs_f64(eligible_sum / eligible_count as f64) + RELATIVE_GATE_LU;
    let rel_gate_energy = libm::pow(10.0, (relative_gate - LUFS_OFFSET_DB) / 10.0);
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for &z in block_energies {
        if z > floor_energy && z > rel_gate_energy {
            sum += z;
            count += 1;
        }
    }
    if count == 0 {
        return f32::NEG_INFINITY;
    }
    lufs_of(sum / count as f64)
}

fn finalize_integrated_blocks(block_energies: &[f64], gated_sum: f64, gated_count: usize) -> f32 {
    if gated_count == 0 {
        return f32::NEG_INFINITY;
    }
    let relative_gate = lufs_f64(gated_sum / gated_count as f64) + RELATIVE_GATE_LU;
    let rel_gate_energy = libm::pow(10.0, (relative_gate - LUFS_OFFSET_DB) / 10.0);
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for &z in block_energies {
        if z > rel_gate_energy {
            sum += z;
            count += 1;
        }
    }
    if count == 0 {
        return f32::NEG_INFINITY;
    }
    lufs_of(sum / count as f64)
}

/// 输入侧的数值卫生：非有限样本按 0 处理（与 [`crate::meter::sanitize_sample`] 同口径）。
#[inline]
#[must_use]
fn clean(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    #[test]
    fn integrated_readings_keep_standard_value_and_scale_invariant_is_linear() {
        let sr = 48_000.0_f32;
        let frames = 6 * sr as usize;
        let active = sr as usize / 2;
        let mut scale_at_zero = None;
        for gain_db in [0.0_f32, -6.0, -12.0, -20.0, 6.0] {
            let gain = 10.0_f32.powf(gain_db / 20.0);
            let mut left = vec![0.0_f32; frames];
            let right = vec![0.0_f32; frames];
            for (i, slot) in left.iter_mut().enumerate().take(active) {
                let t = i as f32 / sr;
                *slot = gain
                    * 0.894
                    * 10.0_f32.powf(-30.0 * t / 20.0)
                    * libm::sinf(2.0 * core::f32::consts::PI * 1000.0 * t);
            }
            let expected = GatedLoudness::integrated_stereo_at(sr, &left, &right).unwrap();
            let mut interleaved = Vec::with_capacity(frames * 2);
            for i in 0..frames {
                interleaved.push(left[i]);
                interleaved.push(right[i]);
            }
            let readings =
                GatedLoudness::integrated_interleaved_stereo_readings_at(sr, &interleaved).unwrap();
            assert_eq!(
                readings.integrated_lufs.to_bits(),
                expected.to_bits(),
                "standard gated reading must stay bit-exact"
            );
            assert!(
                readings.scale_invariant_integrated_lufs.is_finite(),
                "scale-invariant reading must be measurable"
            );
            if gain_db == 0.0 {
                scale_at_zero = Some(readings.scale_invariant_integrated_lufs);
            }
            let expected_scale = scale_at_zero.unwrap() + gain_db;
            assert!(
                (readings.scale_invariant_integrated_lufs - expected_scale).abs() <= 0.01,
                "gain {gain_db} dB: scale={} expected={expected_scale}",
                readings.scale_invariant_integrated_lufs
            );
        }
    }

    #[test]
    fn scan_stereo_with_integrated_matches_separate_passes_bit_exact() {
        let sr = 48_000.0_f32;
        let step = sr.round() as usize;
        // 4.5s mixed silence + stereo sine burst + tail silence
        let total = step * 4 + step / 2;
        let mut left = vec![0.0_f32; total];
        let mut right = vec![0.0_f32; total];
        for i in (step / 2)..(step * 3 + step / 4) {
            let t = i as f32 / sr;
            left[i] = 0.25 * libm::sinf(2.0 * core::f32::consts::PI * 440.0 * t);
            right[i] = 0.18 * libm::sinf(2.0 * core::f32::consts::PI * 660.0 * t);
        }

        let scan = GatedLoudness::scan_stereo_with_integrated(sr, &left, &right)
            .expect("48 kHz must be supported");
        let expected_integrated = GatedLoudness::integrated_stereo_at(sr, &left, &right)
            .expect("48 kHz must be supported");

        let mut meter = GatedLoudness::for_sample_rate(sr).expect("48 kHz");
        let mut expected_short_terms = Vec::new();
        let mut start = 0usize;
        while start + step <= total {
            meter.add_stereo(&left[start..start + step], &right[start..start + step]);
            expected_short_terms.push(meter.short_term_lufs());
            start += step;
        }
        if start < total {
            meter.add_stereo(&left[start..total], &right[start..total]);
        }

        assert_eq!(
            scan.integrated_lufs.to_bits(),
            expected_integrated.to_bits()
        );
        assert_eq!(
            scan.max_momentary_lufs.to_bits(),
            meter.max_momentary_lufs().to_bits()
        );
        assert_eq!(
            scan.max_short_term_lufs.to_bits(),
            meter.max_short_term_lufs().to_bits()
        );
        assert_eq!(scan.short_terms.len(), expected_short_terms.len());
        for (a, b) in scan.short_terms.iter().zip(expected_short_terms.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }

        // Pure silence (< 400ms and > 3s)
        let silent = vec![0.0_f32; step * 4];
        let silent_scan =
            GatedLoudness::scan_stereo_with_integrated(sr, &silent, &silent).expect("48 kHz");
        assert_eq!(silent_scan.integrated_lufs, f32::NEG_INFINITY);
        assert_eq!(silent_scan.short_terms.len(), 4);
    }

    #[test]
    fn integrated_mono_readings_matches_integrated_mono_at() {
        let sr = 48_000.0_f32;
        let samples: Vec<f32> = (0..48_000)
            .map(|i| 0.25 * libm::sinf(2.0 * core::f32::consts::PI * 1000.0 * i as f32 / sr))
            .collect();
        let readings = GatedLoudness::integrated_mono_readings_at(sr, &samples).expect("48 kHz");
        let expected = GatedLoudness::integrated_mono_at(sr, &samples).expect("48 kHz");
        assert_eq!(readings.integrated_lufs.to_bits(), expected.to_bits());
        assert!(readings.scale_invariant_integrated_lufs.is_finite());

        let silent = vec![0.0_f32; 48_000];
        let silent_readings =
            GatedLoudness::integrated_mono_readings_at(sr, &silent).expect("48 kHz");
        assert_eq!(silent_readings.integrated_lufs, f32::NEG_INFINITY);
    }
}
