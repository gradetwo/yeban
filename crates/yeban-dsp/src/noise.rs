//! 确定性噪声源与 xorshift RNG。[ARCH-DET-001] [ARCH-RT-001]

use crate::math::finite_or_zero;

/// xorshift32 —— 无分配、跨运行确定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rng {
    state: u32,
}

impl Rng {
    /// 全零状态的替代种子（黄金比例常数，非 0）。
    const FALLBACK_SEED: u32 = 0x9e37_79b9;

    /// 用给定种子构造；`seed == 0` 会被替换成非零常数。
    #[must_use]
    pub const fn new(seed: u32) -> Self {
        Self {
            state: if seed == 0 { Self::FALLBACK_SEED } else { seed },
        }
    }

    /// 当前内部状态（用于把 RNG 状态存档/回放以复现一段渲染）。
    #[must_use]
    pub const fn state(&self) -> u32 {
        self.state
    }

    /// 下一个 32 位值。
    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }

    /// `[-1, 1)` 上的均匀分布。
    #[inline]
    pub fn next_bipolar(&mut self) -> f32 {
        (self.next_u32() as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// `[0, 1)` 上的均匀分布。
    #[inline]
    pub fn next_unit(&mut self) -> f32 {
        self.next_u32() as f32 / u32::MAX as f32
    }
}

/// 噪声颜色。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoiseColour {
    /// 白噪声：按赫兹平坦。
    White,
    /// 粉噪声：−3 dB/倍频程。
    Pink,
    /// 棕噪声：−6 dB/倍频程。
    Brown,
}

/// 有色噪声发生器（每个声部一个实例，无共享状态）。
#[derive(Clone, Copy, Debug)]
pub struct NoiseGen {
    colour: NoiseColour,
    /// 粉噪声：Paul Kellet 三极点近似，10 Hz–20 kHz 内跟踪 −3 dB/倍频程
    pink: [f32; 3],
    /// 棕噪声：白噪声的漏积分器。
    brown: f32,
    /// 粉/棕滤波器转折频率（Hz）。
    corner_hz: f32,
}

impl NoiseGen {
    /// 构造一个白噪声发生器（默认转折频率 5 Hz）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            colour: NoiseColour::White,
            pink: [0.0; 3],
            brown: 0.0,
            corner_hz: 5.0,
        }
    }

    /// 切换噪声颜色（不清状态；需要干净起点请再调用 [`Self::reset`]）。
    pub fn set_colour(&mut self, colour: NoiseColour) {
        self.colour = colour;
    }

    /// 当前颜色。
    #[must_use]
    pub const fn colour(&self) -> NoiseColour {
        self.colour
    }

    /// 设置漏积分器转折频率，钳制到 1–200 Hz。
    pub fn set_corner_hz(&mut self, hz: f32) {
        if hz.is_finite() {
            self.corner_hz = hz.clamp(1.0, 200.0);
        }
    }

    /// 清空滤波器状态（换音符/换色时使用）。
    pub fn reset(&mut self) {
        self.pink = [0.0; 3];
        self.brown = 0.0;
    }

    /// 输出当前颜色的一个样本。
    #[inline]
    pub fn process(&mut self, white: f32, sample_rate: f32) -> f32 {
        let white = finite_or_zero(white);
        match self.colour {
            NoiseColour::White => white,
            NoiseColour::Pink => {
                let p0 = 0.997_65 * self.pink[0] + white * 0.099_046;
                let p1 = 0.963 * self.pink[1] + white * 0.296_516;
                let p2 = 0.57 * self.pink[2] + white * 1.052_691;
                self.pink[0] = if p0.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    p0
                };
                self.pink[1] = if p1.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    p1
                };
                self.pink[2] = if p2.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    p2
                };
                (self.pink[0] + self.pink[1] + self.pink[2] + white * 0.184_8) * 0.28
            }
            NoiseColour::Brown => {
                let sr = crate::math::sanitise_sample_rate(sample_rate);
                let leak = 1.0 - (core::f32::consts::TAU * self.corner_hz / sr);
                let b = (self.brown + white * 0.05) * leak.clamp(0.9, 0.999_9);
                self.brown = if b.abs() < f32::MIN_POSITIVE { 0.0 } else { b };
                self.brown * 3.5
            }
        }
    }
}

impl Default for NoiseGen {
    fn default() -> Self {
        Self::new()
    }
}
