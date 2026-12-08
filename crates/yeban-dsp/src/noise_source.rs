//! 噪声源器件（鼓机缺口 D5）：连续底噪（白 ↔ 粉红）＋爆裂声（crackle），

use crate::math::sanitise_sample_rate;
use crate::noise::{NoiseColour, NoiseGen, Rng};

/// 种子在 `f32` 参数面上可精确表示的最大值（2²⁴ − 1）：超过它的整数
pub const MAX_NOISE_SEED: f32 = 16_777_215.0;

/// 爆裂声密度的上限（次/秒/声道）：240 已是"破损唱片"量级，再高就
pub const MAX_CRACKLE_DENSITY: f32 = 240.0;

/// 爆裂声单个事件的包络时间常数（秒）：约 0.8 ms 的衰减尾——听感是
const CRACKLE_TAU_S: f32 = 0.000_8;

/// 粉红噪声的 RMS 归一化增益：本常数把粉红端拉回与白噪声同一量级，
const PINK_NORM: f32 = 1.195;

/// 噪声源的控制量（一个块的有效值）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseParams {
    /// 连续底噪电平（线性增益）0..1；0 = 无底噪。
    pub level: f32,
    /// 噪声颜色 0..1：0 = 白噪声、1 = 粉红噪声，中间是两者的线性混合。
    pub color: f32,
    /// 爆裂声密度（次/秒/声道）0..=[`MAX_CRACKLE_DENSITY`]；0 = 无爆裂声。
    pub crackle_density: f32,
    /// 爆裂声电平（单个事件的峰值量级）0..1；0 = 无爆裂声。
    pub crackle_level: f32,
    /// 随机种子 0..=[`MAX_NOISE_SEED`]（写进器件时取整）。
    pub seed: f32,
}

impl NoiseParams {
    /// 缺省参数（底噪与爆裂声全关 = **逐位恒等**，见模块文档）。
    pub const DEFAULT: Self = Self {
        level: 0.0,
        color: 1.0,
        crackle_density: 0.0,
        crackle_level: 0.0,
        seed: 0.0,
    };

    /// 缺省参数。
    #[must_use]
    pub const fn new() -> Self {
        Self::DEFAULT
    }

    /// 与 [`NoiseSource::process_in_place`] 入口**同一次**钳制（入口直接
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            level: if self.level.is_finite() {
                self.level.clamp(0.0, 1.0)
            } else {
                0.0
            },
            color: if self.color.is_finite() {
                self.color.clamp(0.0, 1.0)
            } else {
                1.0
            },
            crackle_density: if self.crackle_density.is_finite() {
                self.crackle_density.clamp(0.0, MAX_CRACKLE_DENSITY)
            } else {
                0.0
            },
            crackle_level: if self.crackle_level.is_finite() {
                self.crackle_level.clamp(0.0, 1.0)
            } else {
                0.0
            },
            seed: if self.seed.is_finite() {
                self.seed.round().clamp(0.0, MAX_NOISE_SEED)
            } else {
                0.0
            },
        }
    }

    /// 钳制后的种子整数值。
    #[must_use]
    pub fn seed_u32(self) -> u32 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let value = self.sanitised().seed as u32;
        value
    }

    /// 爆裂声是否在响（密度与电平都非零）。
    #[must_use]
    pub fn crackle_active(self) -> bool {
        let clean = self.sanitised();
        clean.crackle_density > 0.0 && clean.crackle_level > 0.0
    }

    /// 本参数是否**恒等**（底噪关且爆裂声关 ⇒ 输出逐位等于输入，
    #[must_use]
    pub fn is_identity(self) -> bool {
        let clean = self.sanitised();
        clean.level == 0.0 && !clean.crackle_active()
    }
}

impl Default for NoiseParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 噪声源状态（一台器件一个实例，无共享状态）。
#[derive(Clone, Debug)]
pub struct NoiseSource {
    /// 唯一的随机源（种子见 [`NoiseParams::seed`]）。
    rng: Rng,
    /// 粉红滤波状态（`NoiseGen` 的 Kellet 近似；白噪声样本由本器件喂入）。
    pink: NoiseGen,
    /// 左声道爆裂包络（衰减中的事件尾巴）。
    crackle_l: f32,
    /// 右声道爆裂包络。
    crackle_r: f32,
    /// 当前 RNG 的种子（块边界发现参数种子变了就重播种）。
    seed: u32,
}

impl NoiseSource {
    /// 按参数种子构造一台干净的噪声源。
    #[must_use]
    pub fn new(params: NoiseParams) -> Self {
        let seed = params.seed_u32();
        let mut pink = NoiseGen::new();
        pink.set_colour(NoiseColour::Pink);
        Self {
            rng: Rng::new(seed),
            pink,
            crackle_l: 0.0,
            crackle_r: 0.0,
            seed,
        }
    }

    /// 以新种子重播种并清空全部状态（粉红滤波与爆裂包络）。
    pub fn reseed(&mut self, seed: u32) {
        self.seed = seed;
        self.rng = Rng::new(seed);
        self.pink.reset();
        self.crackle_l = 0.0;
        self.crackle_r = 0.0;
    }

    /// 复位到"按当前种子全新构造"的状态（渲染重跑/定位回零的口径：
    pub fn reset(&mut self) {
        self.reseed(self.seed);
    }

    /// 当前种子。
    #[must_use]
    pub const fn seed(&self) -> u32 {
        self.seed
    }

    /// 原地把噪声**加**进一对声道缓冲（`left.len() == right.len()`）。
    pub fn process_in_place(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        params: NoiseParams,
        sample_rate: f32,
    ) {
        let params = params.sanitised();
        if params.is_identity() {
            return;
        }
        let seed = params.seed_u32();
        if seed != self.seed {
            self.reseed(seed);
        }
        let sr = sanitise_sample_rate(sample_rate);
        let crackle = params.crackle_active();
        let event_p = (params.crackle_density / sr).clamp(0.0, 1.0);
        let decay = libm::expf(-1.0 / (CRACKLE_TAU_S * sr));
        let white_gain = (1.0 - params.color) * params.level;
        let pink_gain = params.color * PINK_NORM * params.level;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let w = self.rng.next_bipolar();
            let pink = self.pink.process(w, sr);
            let cont = w * white_gain + pink * pink_gain;
            self.crackle_l *= decay;
            self.crackle_r *= decay;
            if crackle {
                if self.rng.next_unit() < event_p {
                    let amp = 0.35 + 0.65 * self.rng.next_unit();
                    let sign = if self.rng.next_unit() < 0.5 {
                        -1.0
                    } else {
                        1.0
                    };
                    self.crackle_l += params.crackle_level * amp * sign;
                }
                if self.rng.next_unit() < event_p {
                    let amp = 0.35 + 0.65 * self.rng.next_unit();
                    let sign = if self.rng.next_unit() < 0.5 {
                        -1.0
                    } else {
                        1.0
                    };
                    self.crackle_r += params.crackle_level * amp * sign;
                }
            }
            *l += cont + self.crackle_l;
            *r += cont + self.crackle_r;
        }
    }
}

impl Default for NoiseSource {
    fn default() -> Self {
        Self::new(NoiseParams::DEFAULT)
    }
}
