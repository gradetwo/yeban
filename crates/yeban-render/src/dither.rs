//! TPDF 抖动与位深转换 [ARCH-FMT-001] [ARCH-DET-001]。
//!
//! ## 规范依据
//!
//! > **[ARCH-FMT-001]** 内置高质量 TPDF (Triangular Probability Density Function)
//! > 高精抖动算法, 在将 32-bit Float 降采样为 24-bit / 16-bit 整数导出时,
//! > 消除量化非线性截断失真。
//!
//! ## 抖动定义 (核验过的上游事实, 出处见 notes §1)
//!
//! TPDF 的构造是**两个独立均匀 (RPDF) 随机量之和**:
//!
//! - Wikipedia《Dither》§Noise distributions: "Triangular distribution can be
//!   achieved by adding two independent RPDF sources."; §"Which noise distribution
//!   to use" 进一步要求 "a triangular-type dither that has an amplitude of **two
//!   quantization steps** so that the dither values computed range from, for example,
//!   −1 to +1, or 0 to 2"。
//! - SoX `src/dither.c` 的 `flow_no_shape` 把**两个** `RANQD1 >> prec` (各覆盖 1 LSB)
//!   相加后再四舍五入, 并在 `i <= (-1 << (prec-1))` / `i > SOX_INT_MAX(prec)` 处钳位。
//!
//! 因此本实现取
//!
//! ```text
//! d = u1 - u2,   u1, u2 ~ U[0, 1)   =>   d ∈ (-1, +1) LSB, 三角分布, E[d] = 0
//! ```
//!
//! 用**差**而不是和: 两个 `U[0,1)` 之和的均值是 +1 LSB, 会给输出注入 1 LSB 的直流
//! 偏移; 差则严格零均值。这不是风格选择, 是 `tests::no_dc_offset` 要钉住的量 ——
//! 它同时配了一条变异敏感度自证 (`tests::one_sided_rpdf_dither_would_be_rejected`),
//! 证明"求和"那一版会被同一条容差拒绝。
//!
//! ## 与"平台 libm"的关系
//!
//! [ARCH-DET-001] 禁止把结果押在宿主 libm 上。本模块只用到:
//! 加法、减法、乘法、`f32::round()`。[IEEE 754] 把 `round` 指定为
//! `roundToIntegralTiesAway` —— 它**不是**超越函数, 在所有符合 IEEE 754 的目标上
//! 逐位相同, 因此不需要 (也不能) 绕道 `libm`。真正的超越函数 (dB→线性增益)
//! 走 `libm::powf`, 见 `render.rs`。
//!
//! [IEEE 754]: https://en.wikipedia.org/wiki/IEEE_754
//!
//! 本模块**不依赖任何第三方 crate**, 可用
//! `rustc --edition 2024 --test src/dither.rs` 单独执行。

/// 抖动所需的均匀随机源, `[0, 1)`。
///
/// 由调用方**注入**而不是在模块内创建: [ARCH-DET-001] 要求"使用固定种子 PRNG",
/// 种子的所有权必须在会话/工程层 (见 `render::RenderOptions::seed`), 而不是埋在
/// 一个算法模块里。生产实现见 `crate::rng` (包装 `yeban_dsp::noise::Rng`)。
pub trait DitherRng {
    /// 返回 `[0, 1)` 上的均匀分布样本。
    fn next_unit(&mut self) -> f32;
}

/// 一次 TPDF 抽样的最大幅值 (1 LSB)。TPDF 的峰峰值是 **2 LSB**。
pub const TPDF_PEAK_LSB: f32 = 1.0;

/// 导出的位深。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitDepth {
    /// 16-bit 有符号整数 PCM。
    Int16,
    /// 24-bit 有符号整数 PCM (`i32` 承载, 高 8 位恒为符号扩展)。
    Int24,
    /// 32-bit 浮点 PCM —— **不做抖动**, 原样透传 (见 [`quantize`])。
    Float32,
}

impl BitDepth {
    /// 每个样本占用的字节数 (16→2, 24→3, 32f→4)。
    #[must_use]
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Float32 => 4,
        }
    }

    /// 有效位深 (32f 报告 32)。
    #[must_use]
    pub const fn bits(self) -> u16 {
        (self.bytes_per_sample() as u16) * 8
    }

    /// `true` 表示整数 PCM (需要抖动), `false` 表示 IEEE 浮点容器。
    #[must_use]
    pub const fn is_integer(self) -> bool {
        !matches!(self, Self::Float32)
    }

    /// 满量程负端 (整数位深), 即 `-2^(bits-1)`。
    ///
    /// # Panics
    ///
    /// 对 [`BitDepth::Float32`] 调用是逻辑错误 (浮点没有整数满量程)。
    #[must_use]
    pub const fn full_scale_min(self) -> i32 {
        match self {
            Self::Int16 => i16::MIN as i32,
            Self::Int24 => -(1 << 23),
            Self::Float32 => panic!("32f 没有整数满量程"),
        }
    }

    /// 满量程正端 (整数位深), 即 `2^(bits-1) - 1`。
    ///
    /// 注意是 `-1`: 24-bit 的合法上界是 `8388607`, 不是 `8388608`。
    ///
    /// # Panics
    ///
    /// 对 [`BitDepth::Float32`] 调用是逻辑错误。
    #[must_use]
    pub const fn full_scale_max(self) -> i32 {
        match self {
            Self::Int16 => i16::MAX as i32,
            Self::Int24 => (1 << 23) - 1,
            Self::Float32 => panic!("32f 没有整数满量程"),
        }
    }

    /// 抖动前把 `[-1, 1]` 归一化浮点映射到 LSB 整数域的缩放系数 `2^(bits-1)`。
    ///
    /// # Panics
    ///
    /// 对 [`BitDepth::Float32`] 调用是逻辑错误。
    #[must_use]
    pub fn scale(self) -> f32 {
        match self {
            Self::Int16 => 32768.0,
            Self::Int24 => 8_388_608.0,
            Self::Float32 => panic!("32f 不做 LSB 缩放"),
        }
    }
}

/// 一次 TPDF 抽样, 单位为 LSB, 落在 `(-1, +1)`, 均值为 0。
///
/// 消耗随机源**两次**。调用方必须按样本数 1:1 地调用它, 否则渲染不可复现。
#[inline]
pub fn tpdf_lsb(rng: &mut impl DitherRng) -> f32 {
    rng.next_unit() - rng.next_unit()
}

/// 把单个 `[-1, 1]` 浮点样本量化到 16-bit, 带 TPDF 抖动。
///
/// 步骤严格按 [crate] 文档的顺序: 缩放 → 加抖动 → 四舍五入 → 钳位。
/// 抖动必须在**四舍五入之前**加入, 否则只是给量化误差加了噪声, 起不到去相关作用。
#[must_use]
pub fn quantize_i16(sample: f32, rng: &mut impl DitherRng) -> i16 {
    let scaled = sample * BitDepth::Int16.scale() + tpdf_lsb(rng);
    clamp_i32(round_away_from_zero(scaled), BitDepth::Int16) as i16
}

/// 把单个 `[-1, 1]` 浮点样本量化到 24-bit (符号扩展存于 `i32`), 带 TPDF 抖动。
#[must_use]
pub fn quantize_i24(sample: f32, rng: &mut impl DitherRng) -> i32 {
    let scaled = sample * BitDepth::Int24.scale() + tpdf_lsb(rng);
    clamp_i32(round_away_from_zero(scaled), BitDepth::Int24)
}

/// 半值远离零的四舍五入 (`roundToIntegralTiesAway`, IEEE 754 精确定义)。
///
/// 用 `f32::round` 而不是 `+0.5` 后截断: 后者对 `-0.5` 会舍到 `0` 而不是 `-1`,
/// 在零附近引入不对称。`NaN` 先归零, 避免 `NaN as i32` 的饱和语义悄悄变成
/// `i32::MIN` 而污染输出。非有限输入按满量程钳位。
#[inline]
fn round_away_from_zero(value: f32) -> i32 {
    if value.is_nan() {
        return 0;
    }
    if value >= i32::MAX as f32 {
        return i32::MAX;
    }
    if value <= i32::MIN as f32 {
        return i32::MIN;
    }
    value.round() as i32
}

/// 按位深把整数域样本钳到合法闭区间 `[min, max]`。
#[inline]
fn clamp_i32(value: i32, depth: BitDepth) -> i32 {
    value.clamp(depth.full_scale_min(), depth.full_scale_max())
}

/// 量化后的 PCM 缓冲。
#[derive(Clone, Debug, PartialEq)]
pub enum PcmBuffer {
    /// 16-bit 整数样本。
    Int16(Vec<i16>),
    /// 24-bit 整数样本 (符号扩展存于 `i32`)。
    Int24(Vec<i32>),
    /// 32-bit 浮点样本。
    Float32(Vec<f32>),
}

impl PcmBuffer {
    /// 样本个数 (不是字节数, 也不是帧数)。
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::Int16(samples) => samples.len(),
            Self::Int24(samples) => samples.len(),
            Self::Float32(samples) => samples.len(),
        }
    }

    /// `true` 表示没有任何样本。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 对应的位深。
    #[must_use]
    pub const fn depth(&self) -> BitDepth {
        match self {
            Self::Int16(_) => BitDepth::Int16,
            Self::Int24(_) => BitDepth::Int24,
            Self::Float32(_) => BitDepth::Float32,
        }
    }

    /// 容器字节数 (每样本按 [`BitDepth::bytes_per_sample`] 计, 不含任何文件头)。
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.len() * self.depth().bytes_per_sample()
    }

    /// `true` 表示每个样本都落在它自己位深的合法闭区间里
    /// （[`BitDepth::full_scale_min`] ..= [`BitDepth::full_scale_max`]）。
    ///
    /// [`Self::Float32`] 的合法性就是**有限**: `NaN` / `±inf` 被拒绝
    /// （[`quantize`] 已把非有限值换成 `0.0`, 因此手工构造的缓冲才是唯一的来源）。
    ///
    /// # 为什么需要这条
    ///
    /// 枚举变体是公开的, 所以 `Int24` 里可以装进 `8_388_608` 或 `i32::MAX` 这类
    /// **装不下 24 位**的值。它们不被拦下来时, [`Self::to_le_bytes`] 会把高位**静默丢掉**:
    /// 实测 `8_388_608` ⇒ 字节 `00 00 80`（读回来是 −8_388_608, 符号翻转）,
    /// `i32::MAX` ⇒ `FF FF FF`。这不是"截断到合法范围", 是**产出错误的样本**。
    /// [`BitDepth::full_scale_max`] 的文档（"24-bit 的合法上界是 8388607"）就是这条契约。
    #[must_use]
    pub fn is_in_range(&self) -> bool {
        // `Int16` 的元素宽度本身就把范围钉死在 `i16` 上, 因此这里只需要看
        // `Int24`（唯一一个用更宽的 `i32` 承载的整数变体）与 `Float32`。
        // `Int16` 仍然被逐个检查, 是为了让这条契约在**三个变体上都成立**,
        // 而不是靠"类型恰好够宽"这一个巧合。
        match self {
            Self::Int16(samples) => samples.iter().all(|&sample| {
                i32::from(sample) >= BitDepth::Int16.full_scale_min()
                    && i32::from(sample) <= BitDepth::Int16.full_scale_max()
            }),
            Self::Int24(samples) => samples.iter().all(|&sample| {
                sample >= BitDepth::Int24.full_scale_min()
                    && sample <= BitDepth::Int24.full_scale_max()
            }),
            Self::Float32(samples) => samples.iter().all(|sample| sample.is_finite()),
        }
    }

    /// 编码为**小端**交织字节流 —— RIFF/RF64 的 `data` chunk 载荷就是这个。
    ///
    /// 24-bit 取低 3 字节小端: 规范的 24-bit PCM 就是"3 字节小端有符号",
    /// 第 4 字节是 `i32` 承载带来的符号扩展, **不得**写进文件。
    ///
    /// 本函数**假设** [`Self::is_in_range`] 为真; 越界样本的高位会被丢掉
    /// （见该函数的"为什么需要这条"）。整数变体的元素宽度本身就保证了这个前提:
    /// [`Self::Int16`] 装的是 `i16`, [`Self::Int24`] 的合法值范围由 [`quantize`] 钳出。
    #[must_use]
    pub fn to_le_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.byte_len());
        match self {
            Self::Int16(samples) => {
                for &sample in samples {
                    out.extend_from_slice(&sample.to_le_bytes());
                }
            }
            Self::Int24(samples) => {
                for &sample in samples {
                    let bytes = sample.to_le_bytes();
                    out.extend_from_slice(&bytes[..3]);
                }
            }
            Self::Float32(samples) => {
                for &sample in samples {
                    out.extend_from_slice(&sample.to_le_bytes());
                }
            }
        }
        out
    }
}

/// 全缓冲量化。
///
/// - [`BitDepth::Int16`] / [`BitDepth::Int24`]: 每个样本消耗随机源两次 (TPDF), 加抖动后量化;
/// - [`BitDepth::Float32`]: **透传**。32-bit 浮点是本工程的内部精度, 对它做抖动
///   等于在还没降位深时就污染母带 —— 抖动的定义域是"降位深"这一步 [ARCH-FMT-001]。
///   非有限值在此路径上被替换为 `0.0`, 以免写出含 `NaN` 的容器。
#[must_use]
pub fn quantize(input: &[f32], depth: BitDepth, rng: &mut impl DitherRng) -> PcmBuffer {
    match depth {
        BitDepth::Int16 => PcmBuffer::Int16(
            input
                .iter()
                .map(|&sample| quantize_i16(sample, rng))
                .collect(),
        ),
        BitDepth::Int24 => PcmBuffer::Int24(
            input
                .iter()
                .map(|&sample| quantize_i24(sample, rng))
                .collect(),
        ),
        BitDepth::Float32 => PcmBuffer::Float32(
            input
                .iter()
                .map(|&sample| if sample.is_finite() { sample } else { 0.0 })
                .collect(),
        ),
    }
}
