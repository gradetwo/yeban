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
    /// 左/右声道独立确定性随机源（均由 [`NoiseParams::seed`] 派生，避免单 xorshift 相邻相关）。
    rng: Rng,
    rng_r: Rng,
    /// 左右声道独立粉红滤波状态（去相关立体声底噪；白噪声样本由本器件分别喂入）。
    pink_l: NoiseGen,
    pink_r: NoiseGen,
    /// 左声道爆裂包络（衰减中的事件尾巴）。
    crackle_l: f32,
    /// 右声道爆裂包络。
    crackle_r: f32,
    /// 左/右声道 20 Hz 一阶去直流状态（消除粉红噪声 +23 dB 低频直流漂移与单极爆裂脉冲直流偏置）。
    dc_x: [f32; 2],
    dc_y: [f32; 2],
    /// 当前 RNG 的种子（块边界发现参数种子变了就重播种）。
    seed: u32,
}

impl NoiseSource {
    /// 按参数种子构造一台干净的噪声源。
    #[must_use]
    pub fn new(params: NoiseParams) -> Self {
        let seed = params.seed_u32();
        let mut pink_l = NoiseGen::new();
        pink_l.set_colour(NoiseColour::Pink);
        let mut pink_r = NoiseGen::new();
        pink_r.set_colour(NoiseColour::Pink);
        let right_seed = seed.wrapping_mul(0x9E37_79B9) ^ 0x6A09_E667;
        Self {
            rng: Rng::new(seed),
            rng_r: Rng::new(right_seed),
            pink_l,
            pink_r,
            crackle_l: 0.0,
            crackle_r: 0.0,
            dc_x: [0.0; 2],
            dc_y: [0.0; 2],
            seed,
        }
    }

    /// 以新种子重播种并清空全部状态（粉红滤波与爆裂包络）。
    pub fn reseed(&mut self, seed: u32) {
        self.seed = seed;
        let right_seed = seed.wrapping_mul(0x9E37_79B9) ^ 0x6A09_E667;
        self.rng = Rng::new(seed);
        self.rng_r = Rng::new(right_seed);
        self.pink_l.reset();
        self.pink_r.reset();
        self.crackle_l = 0.0;
        self.crackle_r = 0.0;
        self.dc_x = [0.0; 2];
        self.dc_y = [0.0; 2];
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
        let dc_r = libm::expf(-core::f32::consts::TAU * 20.0 / sr).clamp(0.9, 0.999_9);
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let wl = self.rng.next_bipolar();
            let wr = self.rng_r.next_bipolar();
            let pink_l = self.pink_l.process(wl, sr);
            let pink_r = self.pink_r.process(wr, sr);
            let cont_l = wl * white_gain + pink_l * pink_gain;
            let cont_r = wr * white_gain + pink_r * pink_gain;
            self.crackle_l = crate::math::flush_denormal(self.crackle_l * decay);
            self.crackle_r = crate::math::flush_denormal(self.crackle_r * decay);
            if crackle {
                if self.rng.next_unit() < event_p {
                    let amp = 0.35 + 0.65 * self.rng.next_unit();
                    let sign = if self.rng.next_unit() < 0.5 {
                        -1.0
                    } else {
                        1.0
                    };
                    self.crackle_l += params.crackle_level * amp * sign;
                    self.crackle_l = self
                        .crackle_l
                        .clamp(-params.crackle_level, params.crackle_level);
                }
                if self.rng_r.next_unit() < event_p {
                    let amp = 0.35 + 0.65 * self.rng_r.next_unit();
                    let sign = if self.rng_r.next_unit() < 0.5 {
                        -1.0
                    } else {
                        1.0
                    };
                    self.crackle_r += params.crackle_level * amp * sign;
                    self.crackle_r = self
                        .crackle_r
                        .clamp(-params.crackle_level, params.crackle_level);
                }
            }
            self.crackle_l = self
                .crackle_l
                .clamp(-params.crackle_level, params.crackle_level);
            self.crackle_r = self
                .crackle_r
                .clamp(-params.crackle_level, params.crackle_level);
            // 20 Hz 一阶直流阻断：消除 Paul Kellet 粉红噪声的 +23.3 dB 直流增益与随机爆裂偏置；
            // 纯爆裂模式下（level == 0）额外钳位至 ±crackle_level，避免高通瞬态越过标称爆裂峰值。
            let raw_l = cont_l + self.crackle_l;
            let raw_r = cont_r + self.crackle_r;
            let out_l = crate::math::flush_denormal(raw_l - self.dc_x[0] + dc_r * self.dc_y[0]);
            let out_r = crate::math::flush_denormal(raw_r - self.dc_x[1] + dc_r * self.dc_y[1]);
            self.dc_x[0] = raw_l;
            self.dc_y[0] = out_l;
            self.dc_x[1] = raw_r;
            self.dc_y[1] = out_r;
            if params.level <= 0.0 {
                *l += out_l.clamp(-params.crackle_level, params.crackle_level);
                *r += out_r.clamp(-params.crackle_level, params.crackle_level);
            } else {
                *l += out_l;
                *r += out_r;
            }
        }
    }
}

impl Default for NoiseSource {
    fn default() -> Self {
        Self::new(NoiseParams::DEFAULT)
    }
}

#[cfg(test)]
mod stereo_and_denormal_tests {
    use super::{NoiseParams, NoiseSource};

    #[test]
    fn stereo_continuous_noise_is_decorrelated_and_deterministic() {
        let params = NoiseParams {
            level: 0.5,
            color: 0.8,
            crackle_density: 0.0,
            crackle_level: 0.0,
            seed: 42.0,
        };
        let n = 48_000usize;
        let mut l1 = vec![0.0_f32; n];
        let mut r1 = vec![0.0_f32; n];
        let mut src = NoiseSource::new(params);
        src.process_in_place(&mut l1, &mut r1, params, 48_000.0);

        // 统计左右相关系数应接近 0（真去相关立体声），而不是 1.0（单声道塌陷）
        let mut dot = 0.0_f64;
        let mut e_l = 0.0_f64;
        let mut e_r = 0.0_f64;
        for (&a, &b) in l1.iter().zip(r1.iter()) {
            dot += f64::from(a) * f64::from(b);
            e_l += f64::from(a) * f64::from(a);
            e_r += f64::from(b) * f64::from(b);
        }
        let corr = (dot / (e_l * e_r).sqrt()).abs();
        assert!(
            corr < 0.15,
            "立体声连续底噪应去相关（|corr| < 0.15），实际 {corr:.4}"
        );

        // reset 后逐位复现
        src.reset();
        let mut l2 = vec![0.0_f32; n];
        let mut r2 = vec![0.0_f32; n];
        src.process_in_place(&mut l2, &mut r2, params, 48_000.0);
        assert_eq!(l1, l2);
        assert_eq!(r1, r2);
    }

    #[test]
    fn crackle_decay_flushes_denormals_to_exact_zero() {
        let mut src = NoiseSource::new(NoiseParams::DEFAULT);
        src.crackle_l = 1.0;
        src.crackle_r = -1.0;
        let params = NoiseParams {
            level: 0.0,
            color: 0.0,
            crackle_density: 1.0e-12, // 极低密度，仅触发衰减分支
            crackle_level: 0.5,
            seed: 1.0,
        };
        let mut l = vec![0.0_f32; 8192];
        let mut r = vec![0.0_f32; 8192];
        src.process_in_place(&mut l, &mut r, params, 48_000.0);
        assert_eq!(src.crackle_l, 0.0, "crackle_l 衰减后应精确归零而非次正规数");
        assert_eq!(src.crackle_r, 0.0, "crackle_r 衰减后应精确归零而非次正规数");
    }
}

#[cfg(test)]
mod crackle_ceiling_tests {
    use super::{NoiseParams, NoiseSource};

    #[test]
    fn crackle_accumulator_never_exceeds_crackle_level() {
        let params = NoiseParams {
            level: 0.0,
            color: 0.0,
            crackle_density: 240.0,
            crackle_level: 0.5,
            seed: 7.0,
        };
        let n = 48_000;
        let mut l = vec![0.0_f32; n];
        let mut r = vec![0.0_f32; n];
        NoiseSource::new(params).process_in_place(&mut l, &mut r, params, 48_000.0);
        let peak_l = l.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
        let peak_r = r.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
        assert!(
            peak_l <= 0.500_001,
            "crackle 左声道峰值超出标称 level: {peak_l}"
        );
        assert!(
            peak_r <= 0.500_001,
            "crackle 右声道峰值超出标称 level: {peak_r}"
        );
    }

    #[test]
    fn pink_plus_crackle_has_negligible_dc_offset() {
        let params = NoiseParams {
            level: 0.25,
            color: 1.0,
            crackle_density: 40.0,
            crackle_level: 0.5,
            seed: 42.0,
        };
        let n = 96_000usize;
        let mut l = vec![0.0_f32; n];
        let mut r = vec![0.0_f32; n];
        let mut src = NoiseSource::new(params);
        src.process_in_place(&mut l, &mut r, params, 48_000.0);
        let dc_l = (l.iter().map(|&x| f64::from(x)).sum::<f64>() / n as f64).abs();
        let dc_r = (r.iter().map(|&x| f64::from(x)).sum::<f64>() / n as f64).abs();
        assert!(
            dc_l < 1.0e-3 && dc_r < 1.0e-3,
            "粉红噪声+爆裂声不应残留显著直流偏置：dc_l={dc_l:.3e}, dc_r={dc_r:.3e}"
        );
    }
}
