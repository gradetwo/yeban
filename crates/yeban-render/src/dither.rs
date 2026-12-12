//! TPDF 抖动与位深转换 [ARCH-FMT-001] [ARCH-DET-001]。

/// 抖动所需的均匀随机源, `[0, 1)`。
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
    #[must_use]
    pub const fn full_scale_min(self) -> i32 {
        match self {
            Self::Int16 => i16::MIN as i32,
            Self::Int24 => -(1 << 23),
            Self::Float32 => panic!("32f 没有整数满量程"),
        }
    }

    /// 满量程正端 (整数位深), 即 `2^(bits-1) - 1`。
    #[must_use]
    pub const fn full_scale_max(self) -> i32 {
        match self {
            Self::Int16 => i16::MAX as i32,
            Self::Int24 => (1 << 23) - 1,
            Self::Float32 => panic!("32f 没有整数满量程"),
        }
    }

    /// 抖动前把 `[-1, 1]` 归一化浮点映射到 LSB 整数域的缩放系数 `2^(bits-1)`。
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
#[inline]
pub fn tpdf_lsb(rng: &mut impl DitherRng) -> f32 {
    rng.next_unit() - rng.next_unit()
}

/// 把单个 `[-1, 1]` 浮点样本量化到 16-bit, 带 TPDF 抖动。
#[inline]
#[must_use]
pub fn quantize_i16(sample: f32, rng: &mut impl DitherRng) -> i16 {
    let scaled = sample * BitDepth::Int16.scale() + tpdf_lsb(rng);
    clamp_i32(round_away_from_zero(scaled), BitDepth::Int16) as i16
}

/// 把单个 `[-1, 1]` 浮点样本量化到 24-bit (符号扩展存于 `i32`), 带 TPDF 抖动。
#[inline]
#[must_use]
pub fn quantize_i24(sample: f32, rng: &mut impl DitherRng) -> i32 {
    let scaled = sample * BitDepth::Int24.scale() + tpdf_lsb(rng);
    clamp_i32(round_away_from_zero(scaled), BitDepth::Int24)
}

/// 半值远离零的四舍五入 (`roundToIntegralTiesAway`, IEEE 754 精确定义)。
/// Rust 1.45+ 的 `f32 as i32` 饱和转换对 NaN→0、`>= i32::MAX`→`i32::MAX`、`<= i32::MIN`→`i32::MIN` 逐位等价。
#[inline]
fn round_away_from_zero(value: f32) -> i32 {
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
    #[must_use]
    pub fn is_in_range(&self) -> bool {
        match self {
            Self::Int16(_) => true,
            Self::Int24(samples) => samples.iter().all(|&sample| {
                sample >= BitDepth::Int24.full_scale_min()
                    && sample <= BitDepth::Int24.full_scale_max()
            }),
            Self::Float32(samples) => samples.iter().all(|sample| sample.is_finite()),
        }
    }

    /// 编码为**小端**交织字节流 —— RIFF/RF64 的 `data` chunk 载荷就是这个。
    #[must_use]
    pub fn to_le_bytes(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.byte_len()];
        match self {
            Self::Int16(samples) => {
                for (dst, &sample) in out.as_chunks_mut::<2>().0.iter_mut().zip(samples) {
                    *dst = sample.to_le_bytes();
                }
            }
            Self::Int24(samples) => {
                for (dst, &sample) in out.as_chunks_mut::<3>().0.iter_mut().zip(samples) {
                    let bytes = sample.to_le_bytes();
                    *dst = [bytes[0], bytes[1], bytes[2]];
                }
            }
            Self::Float32(samples) => {
                for (dst, &sample) in out.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
                    *dst = sample.to_le_bytes();
                }
            }
        }
        out
    }
}

/// 全缓冲量化。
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

/// 全缓冲量化并直接编码为小端字节流（省去中间 `PcmBuffer` 分配，与 `quantize(...).to_le_bytes()` 逐字节等价）。
#[must_use]
pub fn quantize_to_le_bytes(input: &[f32], depth: BitDepth, rng: &mut impl DitherRng) -> Vec<u8> {
    let mut out = vec![0u8; input.len() * depth.bytes_per_sample()];
    match depth {
        BitDepth::Int16 => {
            for (dst, &sample) in out.as_chunks_mut::<2>().0.iter_mut().zip(input) {
                *dst = quantize_i16(sample, rng).to_le_bytes();
            }
        }
        BitDepth::Int24 => {
            for (dst, &sample) in out.as_chunks_mut::<3>().0.iter_mut().zip(input) {
                let bytes = quantize_i24(sample, rng).to_le_bytes();
                *dst = [bytes[0], bytes[1], bytes[2]];
            }
        }
        BitDepth::Float32 => {
            for (dst, &sample) in out.as_chunks_mut::<4>().0.iter_mut().zip(input) {
                let clean = if sample.is_finite() { sample } else { 0.0 };
                *dst = clean.to_le_bytes();
            }
        }
    }
    out
}
