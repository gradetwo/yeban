//! 限带波表振荡器与全局 LFO。[ARCH-DSP-001] [ARCH-DET-001] [ARCH-RT-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/wavetable.rs` + `src/dsp/lfo.rs`。
//!
//! # 一、mipmap 限带波表
//!
//! 一个波表就是一个波形周期，按音符频率回放。天真地这么做会严重混叠：周期里
//! 含有远高于高音符 Nyquist 的谐波。修法是 **mipmap**——每个倍频程一份限带副本，
//! 每份只保留在该音高下仍在 Nyquist 之下的谐波，因此一个音符无论选中哪一级，
//! 都**在构造上不可能**混叠。
//!
//! 工厂表由谐波配方生成，而不是作为样本附带：配方是几个数字，mipmap 由它派生，
//! 于是"限带"是发生器的性质，而不是某一步谨慎重采样的性质。
//!
//! [`Wavetable::from_cycle`] 走另一条路，服务于演奏者导入的波形：一个周期的样本
//! 过正向变换，然后每一级由低于其自身 Nyquist 的 bin 重建（理想砖墙，含相位），
//! 再归一化。同一种保证，同一种测法。
//!
//! ## 为什么每一级都是 [`BASE_LEN`] 长
//!
//! 来源的 P9.7 实测把残差归因于**插值器**：用线性插值读一份短表，是对带限信号的
//! 分段线性逼近，弦误差是一串高谐波，会折回 `SR − k·f0`（1/N²：16 点时 −24 dB，
//! 128 点时 −58 dB）。显而易见的修法——表更短但点更多——是用一个错误换一个更糟的：
//! 读取速率由音符固定，一份 `N` 点、`h` 个谐波的表，其每输出样本的相位步进是
//! `2πh/N`，弦误差由这个乘积决定，而不是由 `N` 单独决定。
//!
//! 反过来让每一级都保持 [`BASE_LEN`] 点：C8 只用 2048 点表里的 4 个谐波，
//! 读取几乎逐点对应，折回随之消失。实测（BH-7，4 s，精确 bin，真实 wasm）：
//! 最差的工厂库从 −25.8 dB 降到 −105 dB，全谱导入锯齿在 C2 从 −31 dB 降到 −119 dB。
//!
//! # 二、全局 LFO
//!
//! 所有声部共用一个 LFO（与参考 UI 一致）。它每个块求值一次写入暂存缓冲，
//! 于是颤音之类的逐样本目标保持无咔哒，而截止频率之类的逐块目标零额外成本。
//! one-shot 模式跑完一个周期后**停在周期末端**并保持该值，因此它表现得像一个
//! 额外的包络。
//!
//! # 与来源的差异
//!
//! 1. `Table` → [`Wavetable`]、`Recipe` → [`WaveRecipe`]、`CycleError` →
//!    [`WavetableError`]（`Table`/`Recipe` 在 DAW 语境里太泛）；
//! 2. `LfoWave` 在来源里住在 `crate::params`（与 TypeScript UI 共享的参数模型）。
//!    夜半的 `yeban-dsp` 不允许依赖上层模型，因此枚举定义在这里，并补上
//!    `#![deny(missing_docs)]` 要求的文档；
//! 3. 新增 [`WavetableOscillator`]：来源把相位累加器留在 `engine`/`voice` 里，
//!    但"选级 + 累加相位"正是这条抗混叠保证的落点，放在 DSP 层才能被单独判据锁住；
//! 4. `Lfo::render` 改为逐样本 [`Lfo::process`] 的薄封装，并新增 one-shot 回归测试
//!    （来源只在注释里声称该行为，没有测）。
//! 5. ⭐ `T-FIX-277`：来源"每个块求值一次写入暂存缓冲"的求值形态**没有**照搬 ——
//!    实时路径不许分配，器件侧没有地方放一块与调用块等长的暂存缓冲。
//!    落地形态是 [`crate::polysynth`] 的"每槽一份 [`Lfo`] 状态、每发声帧
//!    [`Lfo::process`] 推进一次、调制在 64 样本**绝对位置网格**上应用"
//!    （见 `polysynth` 模块文档 §10）："所有声部共用一个 LFO"这一句现在是真的，
//!    求值口径仍是本器件的 [`Lfo::process`]，没有第二份 DSP。
//!
//! 表是构造期一次性建好的 `Vec`；逐样本路径零分配 [ARCH-RT-001]。

use crate::math::{fft, sanitise_sample_rate};

/// 每一级的表长。**所有**级都是这个长度：级与级的区别在含有多少谐波，
/// 而不在用了多少样本点。
pub const BASE_LEN: usize = 2048;

/// mip 级数：每一级承载一个倍频程的谐波量。
///
/// 最短的那一级才要紧：在键盘顶端，哪怕 16 个谐波也会越到 Nyquist 之上
///（16 × 4186 Hz），因此库必须一直降到只有几个谐波，否则最高音会混叠。
pub const LEVELS: usize = 9;

/// [`Wavetable::from_cycle`] 能接受的最短周期。分析阶段会把它重采样到
/// [`BASE_LEN`]，因此短到源分辨率不再有意义的程度就直接拒绝。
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

/// 全部工厂配方（名字 + 配方），供 UI 枚举。
pub const FACTORY_RECIPES: [(&str, WaveRecipe); 5] = [
    ("organ", ORGAN),
    ("hollow", HOLLOW),
    ("vocal", VOCAL),
    ("metallic", METALLIC),
    ("glass", GLASS),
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
/// 是**同一条规则**，只是不需要那张表。
///
/// 存在的理由只有一个：[`crate::polysynth::PolySynth::set_sample_rate`] 必须在
/// **没有波表库**的情况下把在响声部的 mip 级重选到新采样率上（那个方法的签名里
/// 没有库，而库由调用方持有）。选级规则本身只依赖 [`LEVELS`] 与 [`level_top`]
/// （都是编译期常量），因此可以独立成函数；[`Wavetable::level_for`] 现在**委派**
/// 到本函数，两处因此不可能漂移（判据
/// [`tests::level_for_freq_agrees_with_the_wavetable`] 逐频点对账）。
///
/// 判据规则（与 `Wavetable::level_for` 逐字相同）：谐波上限 `h` 满足 `h · f ≤ Nyquist`
/// 的**最高**（最长）一级；没有一级满足时退到最短一级。
#[inline]
#[must_use]
pub fn level_for_freq(freq_hz: f32, sample_rate: f32) -> usize {
    let nyquist = sanitise_sample_rate(sample_rate) * 0.5;
    let mut index = LEVELS - 1;
    for level in 0..LEVELS {
        // 该级含到它自己那个倍频程 Nyquist 为止的谐波；音符的第 `h` 次谐波
        // 位于 `h * freq`，因此在 `h * freq <= nyq` 时放得下。
        let max_harmonic = level_top(level) as f32;
        if freq_hz * max_harmonic <= nyquist {
            index = level;
            break;
        }
    }
    index
}

/// 一个波形的全部 mip 级。级按"最长在前"的顺序存储（所有级等长）。
///
/// `Vec` 只在构造期分配，`process*` 路径上不再触碰堆 [ARCH-RT-001]。
#[derive(Clone, Debug)]
pub struct Wavetable {
    levels: Vec<Vec<f32>>,
}

/// mip `level` 的谐波上限：`BASE_LEN >> level` 个谐波，也就是在该级被选中播放
/// 的音高下仍能落在 Nyquist 之下的内容。级的**长度**不再参与这件事：每一级都是
/// [`BASE_LEN`] 点。
///
/// 注意那个 `/ 2`：含 `h` 个谐波的级在 `h <= SR / (2f)` 时才是安全读取的，
/// 而这正是 [`Wavetable::level_for`] 检查的内容（引擎把 `f` 钳到
/// `SR / (BASE_LEN >> level)`）。因此这里的谐波**数**是 `(BASE_LEN >> level) / 2`
/// 而不是 `BASE_LEN >> level`：相对该钳制留一个倍频程的余量。没有它，第 8 级会含
/// 8 个谐波，而 C8（4186 Hz）的第 6–8 谐波会折回到 22.9/18.7/14.5 kHz。
#[inline]
fn level_top(level: usize) -> u32 {
    ((BASE_LEN >> level) / 2).max(1) as u32
}

impl Wavetable {
    /// 由配方构建 mipmap：每一级都是 [`BASE_LEN`] 点，只含到它自己那个倍频程
    /// Nyquist 为止的谐波。
    #[must_use]
    pub fn from_recipe(recipe: WaveRecipe) -> Self {
        let mut levels = Vec::with_capacity(LEVELS);
        for level in 0..LEVELS {
            levels.push(render_level(recipe, BASE_LEN, level_top(level)));
        }
        Self { levels }
    }

    /// 由一段"一个周期的样本"构建 mipmap。
    ///
    /// 周期被重采样到 [`BASE_LEN`]、去掉直流，一次变换给出全部谐波内容。
    /// 随后每一级由低于其自身 Nyquist 的 bin 重建——直流与其上的一切被丢弃，
    /// 其余分毫不动——因此这些级既是砖墙限带的，**又保留了原始相位**，这正是
    /// 让导入的锯齿仍然看起来像锯齿、而不是一堆余弦的原因。每一级单独做峰值
    /// 归一化，与配方表完全一致，因此音高上升时切换级不会跳响度。
    ///
    /// # 错误
    ///
    /// 见 [`WavetableError`]：过短、含非有限值、去直流后静音。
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
        let step = cycle.len() as f64 / n as f64;
        for (index, slot) in re.iter_mut().enumerate() {
            let position = index as f64 * step;
            let first = (position.floor() as usize) % cycle.len();
            let second = (first + 1) % cycle.len();
            let fraction = position - position.floor();
            *slot =
                f64::from(cycle[first]) * (1.0 - fraction) + f64::from(cycle[second]) * fraction;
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
        for level in 0..LEVELS {
            let mut level_re = re.clone();
            let mut level_im = im.clone();
            // 谐波 1..=top 存活；`bin` 把上半谱折叠到它的镜像上，于是一次判断
            // 覆盖两侧。
            let top = level_top(level);
            for (k, (r, i)) in level_re.iter_mut().zip(level_im.iter_mut()).enumerate() {
                let bin = if k <= n / 2 { k } else { n - k };
                if bin == 0 || bin as u32 > top {
                    *r = 0.0;
                    *i = 0.0;
                }
            }
            fft(&mut level_re, &mut level_im, true);

            // 每一级都保持全表长：逆变换**就是**这一级，没有抽取。这就是 P9.7 的
            // 修法——每输出样本的读取步进是 `freq / sample_rate`，而"长表装少量
            // 谐波"才是弦误差小的原因（见模块注释里关于 `BASE_LEN` 的说明）。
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
    ///
    /// 规则本体在 [`level_for_freq`]（那里说明了为什么它必须能脱离表存在），本方法
    /// 只是把它钳进这张表自己的级数 —— 由 [`Self::from_recipe`] /
    /// [`Self::from_cycle`] 建出来的表恒有 [`LEVELS`] 级，因此这个钳制在既有构造
    /// 路径上是恒等映射（判据 [`tests::level_for_freq_agrees_with_the_wavetable`]）。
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

    /// 以 0..1 相位线性插值读取该级。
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
        let (a, b) = if len.is_power_of_two() {
            let mask = len - 1;
            (table[index & mask], table[(index + 1) & mask])
        } else {
            let first = index % len;
            let second = if first + 1 == len { 0 } else { first + 1 };
            (table[first], table[second])
        };
        a + (b - a) * fraction
    }
}

/// 生成一级：配方的谐波直到 `top`，作为 `len` 点表上的正弦和。
fn render_level(recipe: WaveRecipe, len: usize, top: u32) -> Vec<f32> {
    let mut out = vec![0.0f32; len];
    let mut peak = 0.0f32;
    for (harmonic, amplitude) in recipe.iter() {
        if *harmonic > top {
            // 更高的级干脆丢掉放不下的部分：这**就是**限带，也正是高音符
            // 不可能混叠的原因。
            continue;
        }
        for (index, value) in out.iter_mut().enumerate() {
            let phase = core::f32::consts::TAU * (*harmonic as f32) * index as f32 / len as f32;
            *value += amplitude * libm::sinf(phase);
        }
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
    /// 引擎侧先用取整口径（`wave_index` 同款：四舍五入后钳到 `u8`）把 `f32`
    /// 参数值化成下标）。
    ///
    /// `0` = 正弦、`1` = 三角、`2` = 方波，`3` 及以上 = 锯齿（越界下标钳到
    /// 最后一档，与 `ToneParams` 的波形下标"越界钳到末表"同一条纪律）。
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
    ///
    /// one-shot 模式在跑完一个周期后**停在** `phase = 1.0` 并一直输出该处的值，
    /// 因此它表现得像一个额外的包络。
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
///
/// 表由调用方以只读引用传入（因此多个声部共用一份表，**不做** `Clone`——
/// `Wavetable::clone` 会复制 `Vec`，那是逐声部分配）。
#[derive(Clone, Copy, Debug)]
pub struct WavetableOscillator {
    phase: f32,
    frequency: f32,
    level: usize,
    sample_rate: f32,
    /// 级号是否**至少选过一次**。
    ///
    /// ⚠ 这个标志是必需的：`level` 在 [`WavetableOscillator::new`] 里是**占位值 `0`**
    /// （＝**最长表**，谐波最多），因为选级需要波表而构造时拿不到。若两个 setter 的
    /// 去抖门限只比较"请求值 vs 已存值"，那么**第一次就请求构造器里那个值**
    /// （`new()` 的 `frequency = 440.0`）时 `reselect_level` 会被跳过 ⇒ 实例停在
    /// 占位级 `0` ⇒ **高次谐波越过 Nyquist 折叠、反走样保证失效**（[ARCH-DSP-001]）。
    /// 这与 `Adsr`（裁决 R45）是**同一个缺陷类**：占位系数 ＋ 去抖门限。
    /// 判据：`oscillator::tests::the_first_frequency_request_always_reselects_the_level`
    /// （修复前实测为红：`level = 0`，而 `level_for(440 Hz, 48 kHz) = 5`）。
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
    ///
    /// 频率被钳到 `[0, 0.45·fs]`：Nyquist 之上没有可回放的内容，
    /// 而 0.45 与滤波器模块的天花板一致。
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
    ///
    /// ⚠ **非有限相位被忽略**（当前相位不动）。`phase` 是递归状态：非有限值一旦写
    /// 进去，每一次 [`Self::process`] 都把它原样留下（`NaN + inc = NaN`），而
    /// [`Wavetable::sample`] 对非有限相位的插值也返回非有限值（残差是 `NaN`）；
    /// 实时路径上无法报错，只能就地回落。
    ///
    /// 与相邻的 [`Self::set_frequency`] 不同，这里选"忽略"而不是"归到下界 `0.0`"：
    /// 相位是一个**圆周**上的量，没有"更安全的一侧"；而把它归零会在一个样本上把
    /// 波形拽回周期起点，那正是 [ARCH-DSP-001] 要根除的阶跃断崖。忽略是唯一
    /// **不改变信号**的一侧（与 [`crate::noise::NoiseGen::set_corner_hz`] 同一条口径）。
    ///
    /// **有限相位逐位不变**（含 `rem_euclid` 的规格化）。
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
