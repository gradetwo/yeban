//! TPDF 抖动、16-bit 一阶感知噪声整形与位深转换 [ARCH-FMT-001] [ARCH-DET-001]。

/// 抖动所需的均匀随机源, `[0, 1)`。
pub trait DitherRng {
    /// 返回 `[0, 1)` 上的均匀分布样本。
    fn next_unit(&mut self) -> f32;
}

/// 一次 TPDF 抽样的最大幅值 (1 LSB)。TPDF 的峰峰值是 **2 LSB**。
pub const TPDF_PEAK_LSB: f32 = 1.0;

/// 16-bit 感知噪声整形的一阶高通误差反馈系数 (`NTF(z) = 1 - c z^-1`)。
///
/// `0.5` 在 0–4 kHz 人耳敏感频段将量化底噪压低约 3–6 dB，同时将总噪声能量增幅控制在
/// `< 1 dB`（`1 + 0.5^2 = 1.25`）且绝对无振荡风险。
pub const NOISE_SHAPING_COEFF_16BIT: f32 = 0.5;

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

/// 把单个 `[-1, 1]` 浮点样本量化到 16-bit, 带 TPDF 抖动与一阶高通误差反馈噪声整形。
#[inline]
fn quantize_i16_shaped(sample: f32, prev_err: &mut f32, rng: &mut impl DitherRng) -> i16 {
    let clean = if sample.is_finite() { sample } else { 0.0 };
    let target = clean * BitDepth::Int16.scale() - NOISE_SHAPING_COEFF_16BIT * *prev_err;
    let dithered = target + tpdf_lsb(rng);
    let q = clamp_i32(round_away_from_zero(dithered), BitDepth::Int16);
    // 仅反馈量化误差（含抖动），并限制饱和区间的误差幅度以避免满量程削波后状态发散。
    *prev_err = (q as f32 - target).clamp(-1.5, 1.5);
    q as i16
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

/// 全缓冲量化（平直 TPDF 抖动，保持逐样本向后兼容）。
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

/// 交织多声道量化：16-bit 启用每声道独立的一阶高通误差反馈感知噪声整形，
/// 24-bit 与 32-bit 浮点与 [`quantize`] 完全一致。
#[must_use]
pub fn quantize_shaped_interleaved(
    input: &[f32],
    channels: usize,
    depth: BitDepth,
    rng: &mut impl DitherRng,
) -> PcmBuffer {
    if depth != BitDepth::Int16 || channels == 0 {
        return quantize(input, depth, rng);
    }
    let mut out = Vec::with_capacity(input.len());
    match channels {
        1 => {
            let mut err = 0.0_f32;
            for &sample in input {
                out.push(quantize_i16_shaped(sample, &mut err, rng));
            }
        }
        2 => {
            let mut err_l = 0.0_f32;
            let mut err_r = 0.0_f32;
            let (pairs, rem) = input.as_chunks::<2>();
            for &[l, r] in pairs {
                out.push(quantize_i16_shaped(l, &mut err_l, rng));
                out.push(quantize_i16_shaped(r, &mut err_r, rng));
            }
            if let Some(&l) = rem.first() {
                out.push(quantize_i16_shaped(l, &mut err_l, rng));
            }
        }
        _ => {
            let mut prev_err = vec![0.0_f32; channels];
            let mut ch = 0usize;
            for &sample in input {
                out.push(quantize_i16_shaped(sample, &mut prev_err[ch], rng));
                ch += 1;
                if ch == channels {
                    ch = 0;
                }
            }
        }
    }
    PcmBuffer::Int16(out)
}

/// 交织多声道量化并直接编码为小端字节流（与 [`quantize_shaped_interleaved`] `.to_le_bytes()` 逐字节等价）。
///
/// 16-bit 启用每声道独立的一阶高通误差反馈感知噪声整形，显著降低 0–4 kHz 人耳敏感区底噪；
/// 24-bit 与 32-bit 浮点与 [`quantize_to_le_bytes`] 完全一致。
#[must_use]
pub fn quantize_shaped_to_le_bytes(
    input: &[f32],
    channels: usize,
    depth: BitDepth,
    rng: &mut impl DitherRng,
) -> Vec<u8> {
    if depth != BitDepth::Int16 || channels == 0 {
        return quantize_to_le_bytes(input, depth, rng);
    }
    let mut out = vec![0u8; input.len() * depth.bytes_per_sample()];
    match channels {
        1 => {
            let mut err = 0.0_f32;
            for (dst, &sample) in out.as_chunks_mut::<2>().0.iter_mut().zip(input) {
                *dst = quantize_i16_shaped(sample, &mut err, rng).to_le_bytes();
            }
        }
        2 => {
            let mut err_l = 0.0_f32;
            let mut err_r = 0.0_f32;
            let (in_pairs, in_rem) = input.as_chunks::<2>();
            let (out_quads, out_rem) = out.as_chunks_mut::<4>();
            for (dst, &[l, r]) in out_quads.iter_mut().zip(in_pairs) {
                let bl = quantize_i16_shaped(l, &mut err_l, rng).to_le_bytes();
                let br = quantize_i16_shaped(r, &mut err_r, rng).to_le_bytes();
                *dst = [bl[0], bl[1], br[0], br[1]];
            }
            if let Some(&l) = in_rem.first() {
                let bl = quantize_i16_shaped(l, &mut err_l, rng).to_le_bytes();
                out_rem[0] = bl[0];
                out_rem[1] = bl[1];
            }
        }
        _ => {
            let mut prev_err = vec![0.0_f32; channels];
            let mut ch = 0usize;
            for (dst, &sample) in out.as_chunks_mut::<2>().0.iter_mut().zip(input) {
                *dst = quantize_i16_shaped(sample, &mut prev_err[ch], rng).to_le_bytes();
                ch += 1;
                if ch == channels {
                    ch = 0;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::DeterministicDitherRng;
    use std::f32::consts::TAU;

    fn band_energy(err: &[f32], sample_rate: f32, f_lo: f32, f_hi: f32) -> f64 {
        let n = err.len();
        let mut energy = 0.0_f64;
        let step_hz = 250.0_f32;
        let mut f = f_lo;
        while f <= f_hi {
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            for (i, &x) in err.iter().enumerate() {
                let phase = (TAU * f * i as f32 / sample_rate) as f64;
                re += x as f64 * phase.cos();
                im -= x as f64 * phase.sin();
            }
            energy += (re * re + im * im) / (n as f64 * n as f64);
            f += step_hz;
        }
        energy
    }

    #[test]
    fn shaped_bytes_match_shaped_interleaved_and_are_deterministic() {
        let input: Vec<f32> = (0..1024)
            .map(|i| (i as f32 * 0.037).sin() * 0.0005)
            .collect();
        let mut r1 = DeterministicDitherRng::new(42);
        let mut r2 = DeterministicDitherRng::new(42);
        let mut r3 = DeterministicDitherRng::new(42);
        let buf = quantize_shaped_interleaved(&input, 2, BitDepth::Int16, &mut r1);
        let bytes1 = quantize_shaped_to_le_bytes(&input, 2, BitDepth::Int16, &mut r2);
        let bytes2 = quantize_shaped_to_le_bytes(&input, 2, BitDepth::Int16, &mut r3);
        assert_eq!(buf.to_le_bytes(), bytes1);
        assert_eq!(bytes1, bytes2);
    }

    #[test]
    fn noise_shaping_lowers_midrange_quantization_noise_on_16bit() {
        let sr = 48_000.0_f32;
        let n = 8192;
        // -78 dBFS 极弱尾音信号，最能暴露 16-bit 量化底噪
        let input: Vec<f32> = (0..n)
            .map(|i| 0.00012 * (TAU * 1000.0 * i as f32 / sr).sin())
            .collect();

        let mut r_flat = DeterministicDitherRng::new(2026);
        let mut r_shaped = DeterministicDitherRng::new(2026);
        let PcmBuffer::Int16(flat) = quantize(&input, BitDepth::Int16, &mut r_flat) else {
            unreachable!()
        };
        let PcmBuffer::Int16(shaped) =
            quantize_shaped_interleaved(&input, 1, BitDepth::Int16, &mut r_shaped)
        else {
            unreachable!()
        };

        let inv = 1.0 / BitDepth::Int16.scale();
        let err_flat: Vec<f32> = flat
            .iter()
            .zip(&input)
            .map(|(&q, &x)| q as f32 * inv - x)
            .collect();
        let err_shaped: Vec<f32> = shaped
            .iter()
            .zip(&input)
            .map(|(&q, &x)| q as f32 * inv - x)
            .collect();

        let mid_flat = band_energy(&err_flat, sr, 250.0, 4000.0);
        let mid_shaped = band_energy(&err_shaped, sr, 250.0, 4000.0);
        let drop_db = 10.0 * (mid_flat / mid_shaped.max(1e-30)).log10();
        assert!(
            drop_db > 3.0,
            "expected >=3 dB midrange noise floor drop with 16-bit shaping, got {drop_db:.2} dB"
        );
    }

    #[test]
    fn noise_shaping_stays_bounded_under_overload_and_non_finite() {
        let input = [0.0, 1.5, -1.5, f32::NAN, f32::INFINITY, -0.5, 0.5, 0.0];
        let mut rng = DeterministicDitherRng::new(7);
        let buf = quantize_shaped_interleaved(&input, 2, BitDepth::Int16, &mut rng);
        assert!(buf.is_in_range());
        assert_eq!(buf.len(), input.len());
    }
}
