//! 限带波表振荡器与全局 LFO。[ARCH-DSP-001] [ARCH-DET-001] [ARCH-RT-001]

use crate::math::{fft, sanitise_sample_rate};

/// 每一级的表长。**所有**级都是这个长度：级与级的区别在含有多少谐波，
pub const BASE_LEN: usize = 2048;

/// mip 级数：每一级承载一个倍频程的谐波量。
pub const LEVELS: usize = 9;

/// [`Wavetable::from_cycle`] 能接受的最短周期。分析阶段会把它重采样到
pub const MIN_CYCLE: usize = 64;

/// 谐波配方：每个谐波的幅度，`1` 表示基频。
pub type WaveRecipe = &'static [(u32, f32)];

/// 风琴味：强基频加前几个泛音。
pub const ORGAN: WaveRecipe = &[
    (1, 1.0),
    (2, 0.5),
    (3, 0.35),
    (4, 0.25),
    (6, 0.12),
    (8, 0.08),
];
/// 空腔味：只有奇次谐波，经典的类单簧管音色。
pub const HOLLOW: WaveRecipe = &[
    (1, 1.0),
    (3, 0.33),
    (5, 0.2),
    (7, 0.14),
    (9, 0.11),
    (11, 0.09),
];
/// 人声味：第 3–5 谐波附近有共振峰式强调。
pub const VOCAL: WaveRecipe = &[
    (1, 1.0),
    (2, 0.4),
    (3, 0.9),
    (4, 0.7),
    (5, 0.6),
    (6, 0.2),
    (7, 0.1),
];
/// 金属味：稀疏的高谐波，比值略有拉伸。
pub const METALLIC: WaveRecipe = &[
    (1, 1.0),
    (3, 0.5),
    (5, 0.4),
    (8, 0.3),
    (11, 0.25),
    (15, 0.2),
    (19, 0.15),
];
/// 玻璃味：明亮、像钟一样一直往上走的频谱。
pub const GLASS: WaveRecipe = &[
    (1, 1.0),
    (2, 0.2),
    (5, 0.5),
    (9, 0.35),
    (14, 0.25),
    (20, 0.18),
    (27, 0.12),
    (35, 0.08),
];

/// Standard pure sine wave recipe (appended at index 5 in `FACTORY_RECIPES`).
pub const SINE: WaveRecipe = &[(1, 1.0)];
/// Band-limited sawtooth wave recipe (harmonics 1..=24, amplitude 1/k).
pub const SAW: WaveRecipe = &[
    (1, 1.0),
    (2, 1.0 / 2.0),
    (3, 1.0 / 3.0),
    (4, 1.0 / 4.0),
    (5, 1.0 / 5.0),
    (6, 1.0 / 6.0),
    (7, 1.0 / 7.0),
    (8, 1.0 / 8.0),
    (9, 1.0 / 9.0),
    (10, 1.0 / 10.0),
    (11, 1.0 / 11.0),
    (12, 1.0 / 12.0),
    (13, 1.0 / 13.0),
    (14, 1.0 / 14.0),
    (15, 1.0 / 15.0),
    (16, 1.0 / 16.0),
    (17, 1.0 / 17.0),
    (18, 1.0 / 18.0),
    (19, 1.0 / 19.0),
    (20, 1.0 / 20.0),
    (21, 1.0 / 21.0),
    (22, 1.0 / 22.0),
    (23, 1.0 / 23.0),
    (24, 1.0 / 24.0),
];
/// Band-limited square wave recipe (odd harmonics 1..=23, amplitude 1/k).
pub const SQUARE: WaveRecipe = &[
    (1, 1.0),
    (3, 1.0 / 3.0),
    (5, 1.0 / 5.0),
    (7, 1.0 / 7.0),
    (9, 1.0 / 9.0),
    (11, 1.0 / 11.0),
    (13, 1.0 / 13.0),
    (15, 1.0 / 15.0),
    (17, 1.0 / 17.0),
    (19, 1.0 / 19.0),
    (21, 1.0 / 21.0),
    (23, 1.0 / 23.0),
];
/// Band-limited triangle wave recipe (odd harmonics 1..=19, alternating 1/k^2).
pub const TRIANGLE: WaveRecipe = &[
    (1, 1.0),
    (3, -1.0 / 9.0),
    (5, 1.0 / 25.0),
    (7, -1.0 / 49.0),
    (9, 1.0 / 81.0),
    (11, -1.0 / 121.0),
    (13, 1.0 / 169.0),
    (15, -1.0 / 225.0),
    (17, 1.0 / 289.0),
    (19, -1.0 / 361.0),
];

/// 全部工厂配方（名字 + 配方），供 UI 枚举（索引 0..=4 为既有契约，5..=8 追加基础波形）。
pub const FACTORY_RECIPES: [(&str, WaveRecipe); 9] = [
    ("organ", ORGAN),
    ("hollow", HOLLOW),
    ("vocal", VOCAL),
    ("metallic", METALLIC),
    ("glass", GLASS),
    ("sine", SINE),
    ("saw", SAW),
    ("square", SQUARE),
    ("triangle", TRIANGLE),
];

/// 导入周期无法变成波表的原因。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WavetableError {
    /// 样本数少于 [`MIN_CYCLE`]。
    TooShort,
    /// 含 `NaN` 或无穷。
    NotFinite,
    /// 去掉直流之后什么都不剩。
    Silent,
}

/// 某个**回放频率**在给定采样率下应选的 mip 级号 —— 与 [`Wavetable::level_for`]
#[inline]
#[must_use]
pub fn level_for_freq(freq_hz: f32, sample_rate: f32) -> usize {
    let nyquist = sanitise_sample_rate(sample_rate) * 0.5;
    let mut index = LEVELS - 1;
    for level in 0..LEVELS {
        let max_harmonic = level_top(level) as f32;
        if freq_hz * max_harmonic <= nyquist {
            index = level;
            break;
        }
    }
    index
}

/// 一个波形的全部 mip 级。级按"最长在前"的顺序存储（所有级等长）。
#[derive(Clone, Debug)]
pub struct Wavetable {
    levels: Vec<Vec<f32>>,
}

/// mip `level` 的谐波上限：`BASE_LEN >> level` 个谐波，也就是在该级被选中播放
#[inline]
fn level_top(level: usize) -> u32 {
    ((BASE_LEN >> level) / 2).max(1) as u32
}

impl Wavetable {
    /// 由配方构建 mipmap：每一级都是 [`BASE_LEN`] 点，只含到它自己那个倍频程
    #[must_use]
    pub fn from_recipe(recipe: WaveRecipe) -> Self {
        // 谐波号非递减时（含全部工厂配方），从最高 mip 级（谐波最少）向第 0 级增量累加：
        // 每个谐波的 2048 点正弦递推只算 1 次，且与逐级从头求和保持逐位一致的 IEEE-754 累加序；
        // 谐波集未变化的相邻级直接复用归一化结果。
        if recipe.windows(2).all(|w| w[0].0 <= w[1].0) {
            return Self::from_sorted_recipe(recipe);
        }
        let mut levels: Vec<Vec<f32>> = Vec::with_capacity(LEVELS);
        let max_harmonic = recipe.iter().map(|&(h, _)| h).max().unwrap_or(0);
        for level in 0..LEVELS {
            let top = level_top(level);
            if level > 0 && top >= max_harmonic {
                levels.push(levels[level - 1].clone());
            } else {
                levels.push(render_level(recipe, BASE_LEN, top));
            }
        }
        Self { levels }
    }

    fn from_sorted_recipe(recipe: WaveRecipe) -> Self {
        let mut accum = vec![0.0f32; BASE_LEN];
        let mut rev_levels: Vec<Vec<f32>> = Vec::with_capacity(LEVELS);
        let mut next_idx = 0usize;
        for level in (0..LEVELS).rev() {
            let top = level_top(level);
            let start_idx = next_idx;
            while next_idx < recipe.len() && recipe[next_idx].0 <= top {
                let (harmonic, amplitude) = recipe[next_idx];
                add_harmonic(&mut accum, harmonic, amplitude);
                next_idx += 1;
            }
            if next_idx == start_idx {
                if let Some(prev) = rev_levels.last() {
                    rev_levels.push(prev.clone());
                } else {
                    rev_levels.push(vec![0.0f32; BASE_LEN]);
                }
            } else {
                let mut out = accum.clone();
                let mut peak = 0.0f32;
                for &value in &out {
                    peak = peak.max(value.abs());
                }
                if peak > 0.0 {
                    let gain = 1.0 / peak;
                    for value in out.iter_mut() {
                        *value *= gain;
                    }
                }
                rev_levels.push(out);
            }
        }
        rev_levels.reverse();
        Self { levels: rev_levels }
    }

    /// 由一段"一个周期的样本"构建 mipmap。
    pub fn from_cycle(cycle: &[f32]) -> Result<Self, WavetableError> {
        if cycle.len() < MIN_CYCLE {
            return Err(WavetableError::TooShort);
        }
        if cycle.iter().any(|value| !value.is_finite()) {
            return Err(WavetableError::NotFinite);
        }

        let n = BASE_LEN;
        let mut re = vec![0.0f64; n];
        let mut im = vec![0.0f64; n];
        let cycle_len = cycle.len();
        let step = cycle_len as f64 / n as f64;
        for (index, slot) in re.iter_mut().enumerate() {
            let position = index as f64 * step;
            let first = (position.floor() as usize) % cycle_len;
            let t = position - position.floor();
            let p0 = f64::from(cycle[(first + cycle_len - 1) % cycle_len]);
            let p1 = f64::from(cycle[first]);
            let p2 = f64::from(cycle[(first + 1) % cycle_len]);
            let p3 = f64::from(cycle[(first + 2) % cycle_len]);
            let t2 = t * t;
            let t3 = t2 * t;
            *slot = 0.5
                * ((2.0 * p1)
                    + (-p0 + p2) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
        }

        let mean = re.iter().sum::<f64>() / n as f64;
        for value in re.iter_mut() {
            *value -= mean;
        }
        let rms = (re.iter().map(|value| value * value).sum::<f64>() / n as f64).sqrt();
        if rms <= 1e-4 {
            return Err(WavetableError::Silent);
        }

        fft(&mut re, &mut im, false);

        let mut levels = Vec::with_capacity(LEVELS);
        let mut level_re = vec![0.0f64; n];
        let mut level_im = vec![0.0f64; n];
        let half = n / 2;
        for level in 0..LEVELS {
            level_re.fill(0.0);
            level_im.fill(0.0);
            let max_bin = (level_top(level) as usize).min(half);
            if max_bin > 0 {
                level_re[1..=max_bin].copy_from_slice(&re[1..=max_bin]);
                level_im[1..=max_bin].copy_from_slice(&im[1..=max_bin]);
                let neg_start = (n - max_bin).max(half + 1);
                if neg_start < n {
                    level_re[neg_start..n].copy_from_slice(&re[neg_start..n]);
                    level_im[neg_start..n].copy_from_slice(&im[neg_start..n]);
                }
            }
            fft(&mut level_re, &mut level_im, true);

            let mut out: Vec<f32> = level_re.iter().map(|value| *value as f32).collect();
            let peak = out.iter().fold(0.0f32, |peak, value| peak.max(value.abs()));
            if peak > 0.0 {
                let gain = 1.0 / peak;
                for value in out.iter_mut() {
                    *value *= gain;
                }
            }
            levels.push(out);
        }
        Ok(Self { levels })
    }

    /// 某个回放频率应选的级号：谐波仍能落在 Nyquist 之下的**最高**（最长）一级。
    #[must_use]
    pub fn level_for(&self, freq_hz: f32, sample_rate: f32) -> usize {
        level_for_freq(freq_hz, sample_rate).min(self.levels.len().saturating_sub(1))
    }

    /// 第 `level` 级的表长（越界钳制）。
    #[must_use]
    pub fn level_len(&self, level: usize) -> usize {
        self.levels[level.min(self.levels.len().saturating_sub(1))].len()
    }

    /// 级数（恒为 [`LEVELS`]）。
    #[must_use]
    pub fn level_count(&self) -> usize {
        self.levels.len()
    }

    /// 只读访问某一级的原始表（测试与离线分析用）。
    #[must_use]
    pub fn level_samples(&self, level: usize) -> &[f32] {
        &self.levels[level.min(self.levels.len().saturating_sub(1))]
    }

    /// 以 0..1 相位 4 点 Hermite 三次插值读取该级（消除高谐波半样本滚降与插值底噪）。
    #[inline]
    #[must_use]
    pub fn sample(&self, level: usize, phase: f32) -> f32 {
        let table = &self.levels[level.min(self.levels.len().saturating_sub(1))];
        let len = table.len();
        let wrapped = if (0.0..1.0).contains(&phase) {
            phase
        } else {
            phase.rem_euclid(1.0)
        };
        let position = wrapped * len as f32;
        let index = position as usize;
        let fraction = position - index as f32;
        let (ym1, y0, y1, y2) = if len.is_power_of_two() {
            let mask = len - 1;
            (
                table[index.wrapping_sub(1) & mask],
                table[index & mask],
                table[(index + 1) & mask],
                table[(index + 2) & mask],
            )
        } else {
            let i0 = index % len;
            let im1 = if i0 == 0 { len - 1 } else { i0 - 1 };
            let i1 = if i0 + 1 == len { 0 } else { i0 + 1 };
            let i2 = if i1 + 1 == len { 0 } else { i1 + 1 };
            (table[im1], table[i0], table[i1], table[i2])
        };
        crate::math::hermite4(ym1, y0, y1, y2, fraction)
    }
}

/// 将单个谐波的正弦递推累加进 `out`（与 `render_level` 逐位一致）。
#[inline]
fn add_harmonic(out: &mut [f32], harmonic: u32, amplitude: f32) {
    let step = core::f64::consts::TAU * f64::from(harmonic) / out.len() as f64;
    let (step_cos, step_sin) = (libm::cos(step), libm::sin(step));
    let (mut re, mut im) = (1.0_f64, 0.0_f64);
    let amp = f64::from(amplitude);
    for value in out.iter_mut() {
        *value += (amp * im) as f32;
        let next_re = re * step_cos - im * step_sin;
        im = re * step_sin + im * step_cos;
        re = next_re;
    }
}

/// 生成一级：配方的谐波直到 `top`，作为 `len` 点表上的正弦和。
fn render_level(recipe: WaveRecipe, len: usize, top: u32) -> Vec<f32> {
    let mut out = vec![0.0f32; len];
    let mut peak = 0.0f32;
    for &(harmonic, amplitude) in recipe.iter() {
        if harmonic > top {
            continue;
        }
        add_harmonic(&mut out, harmonic, amplitude);
    }
    for value in out.iter() {
        peak = peak.max(value.abs());
    }
    if peak > 0.0 {
        let gain = 1.0 / peak;
        for value in out.iter_mut() {
            *value *= gain;
        }
    }
    out
}

/// LFO 波形。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LfoWave {
    /// 正弦。
    Sine,
    /// 三角。
    Triangle,
    /// 方波。
    Square,
    /// 锯齿。
    Saw,
}

impl LfoWave {
    /// 按**设备参数下标**取波形（⭐ `T-FIX-277`：与振荡器波形下标同口径，
    #[must_use]
    pub const fn from_index(index: u8) -> Self {
        match index {
            0 => Self::Sine,
            1 => Self::Triangle,
            2 => Self::Square,
            _ => Self::Saw,
        }
    }
}

/// 全局低频振荡器（每个实例一份状态，无全局变量）。
#[derive(Clone, Copy, Debug)]
pub struct Lfo {
    /// 相位，`0..1`；one-shot 结束后停在 1.0。
    phase: f32,
    /// 最后一个输出值（逐块消费者读它）。
    pub value: f32,
    /// one-shot 模式跑完一个周期就停下，而不是循环。
    pub one_shot: bool,
}

impl Lfo {
    /// 构造：相位 0、输出 0、循环模式。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            phase: 0.0,
            value: 0.0,
            one_shot: false,
        }
    }

    /// 复位到周期起点。
    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.value = 0.0;
    }

    /// 重启周期（逐音符重触发模式使用）。
    pub fn retrigger(&mut self) {
        self.phase = 0.0;
    }

    /// 当前相位。
    #[must_use]
    pub const fn phase(&self) -> f32 {
        self.phase
    }

    /// 按波形求 `phase` 处的值。
    #[inline]
    #[must_use]
    pub fn shape(wave: LfoWave, phase: f32) -> f32 {
        match wave {
            LfoWave::Sine => libm::sinf(phase * core::f32::consts::TAU),
            LfoWave::Triangle => {
                if phase < 0.25 {
                    phase * 4.0
                } else if phase < 0.75 {
                    2.0 - phase * 4.0
                } else {
                    phase * 4.0 - 4.0
                }
            }
            LfoWave::Square => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            LfoWave::Saw => phase * 2.0 - 1.0,
        }
    }

    /// 推进一个样本并返回新值。
    #[inline]
    pub fn process(&mut self, wave: LfoWave, rate_hz: f32, sample_rate: f32) -> f32 {
        let sample_rate = sanitise_sample_rate(sample_rate);
        let increment = if rate_hz.is_finite() {
            (rate_hz / sample_rate).clamp(0.0, 0.5)
        } else {
            0.0
        };
        let value = Self::shape(wave, self.phase);
        self.phase += increment;
        if self.phase >= 1.0 {
            self.phase = if self.one_shot { 1.0 } else { self.phase - 1.0 };
        }
        self.value = value;
        value
    }

    /// 用 LFO 形状填满 `out`，并记住最后一个值，供逐块消费者读 [`Self::value`]。
    pub fn render(&mut self, wave: LfoWave, rate_hz: f32, sample_rate: f32, out: &mut [f32]) {
        for sample in out.iter_mut() {
            *sample = self.process(wave, rate_hz, sample_rate);
        }
    }
}

impl Default for Lfo {
    fn default() -> Self {
        Self::new()
    }
}

/// 单表限带振荡器：相位累加 + 按音高选 mip 级。
#[derive(Clone, Copy, Debug)]
pub struct WavetableOscillator {
    phase: f32,
    frequency: f32,
    level: usize,
    sample_rate: f32,
    /// 级号是否**至少选过一次**。
    computed: bool,
}

impl WavetableOscillator {
    /// 以给定采样率构造（默认 A4 = 440 Hz）。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sanitise_sample_rate(sample_rate);
        Self {
            phase: 0.0,
            frequency: 440.0,
            level: 0,
            sample_rate,
            computed: false,
        }
    }

    /// 设置采样率（级号随之重算）。
    pub fn set_sample_rate(&mut self, sample_rate: f32, table: &Wavetable) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        if !self.computed || sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            self.reselect_level(table);
        }
    }

    /// 设置频率（Hz），并按该音高重选 mip 级。
    pub fn set_frequency(&mut self, table: &Wavetable, frequency_hz: f32) {
        let frequency = if frequency_hz.is_finite() {
            frequency_hz.clamp(0.0, self.sample_rate * 0.45)
        } else {
            0.0
        };
        if !self.computed || frequency != self.frequency {
            self.frequency = frequency;
            self.reselect_level(table);
        }
    }

    /// 当前频率。
    #[must_use]
    pub const fn frequency(&self) -> f32 {
        self.frequency
    }

    /// 当前选中的 mip 级。
    #[must_use]
    pub const fn level(&self) -> usize {
        self.level
    }

    /// 当前相位。
    #[must_use]
    pub const fn phase(&self) -> f32 {
        self.phase
    }

    /// 直接设置相位（复位到周期起点、或做相位对齐时使用）。
    pub fn set_phase(&mut self, phase: f32) {
        if phase.is_finite() {
            self.phase = phase.rem_euclid(1.0);
        }
    }

    /// 复位相位。
    pub fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// 推进一个样本。
    #[inline]
    pub fn process(&mut self, table: &Wavetable) -> f32 {
        let value = table.sample(self.level, self.phase);
        self.phase += self.frequency / self.sample_rate;
        if self.phase >= 1.0 {
            self.phase -= self.phase.floor();
        }
        value
    }

    /// 渲染一个块（原地）。
    pub fn process_block(&mut self, table: &Wavetable, out: &mut [f32]) {
        for sample in out.iter_mut() {
            *sample = self.process(table);
        }
    }

    fn reselect_level(&mut self, table: &Wavetable) {
        self.level = table.level_for(self.frequency, self.sample_rate);
        self.computed = true;
    }
}

#[cfg(test)]
mod hermite_wavetable_tests {
    use super::*;

    #[test]
    fn hermite4_wavetable_preserves_high_harmonic_accuracy_at_half_sample() {
        // Pure 256th harmonic inside 2048-point level 0 (8 samples per cycle).
        // At half-sample phase offsets, linear interp loses ~1 - cos(pi/8) = 7.6%,
        // while Hermite4 stays within ~0.5%.
        let wt = Wavetable::from_recipe(&[(256, 1.0)]);
        let mut max_err = 0.0f32;
        for i in 0..BASE_LEN {
            let phase = (i as f32 + 0.5) / BASE_LEN as f32;
            let actual = wt.sample(0, phase);
            let expected = libm::sinf(core::f32::consts::TAU * 256.0 * phase);
            max_err = max_err.max((actual - expected).abs());
        }
        assert!(
            max_err < 0.02,
            "Hermite4 波表半样本点 256 次谐波误差应 < 0.02，实测 {max_err}"
        );
    }
}
