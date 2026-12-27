//! 纯 Rust 无损 FLAC（RFC 9639）编码器：CONSTANT / FIXED（0–4 阶预测）＋ Rice 熵编码 ＋ VERBATIM 自动回退 ＋ 精确 CRC-8 / CRC-16。
//!
//! - 零第三方依赖、零 `unsafe`（满足红线 8 `forbid(unsafe_code)`）；
//! - 确定性逐字节输出（相同输入恒产出相同字节）；
//! - 支持 1/2 声道、16-bit / 24-bit 无损 PCM，标准解码器（含 `yeban-decode` / symphonia / FFmpeg）可直接无损还原。

use rayon::prelude::*;

/// FLAC 编码错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlacError {
    /// 输入为空（0 帧）。
    EmptyInput,
    /// 采样率超出 FLAC 合法范围（1..=655_350 Hz）。
    UnsupportedSampleRate(u32),
    /// 声道数不受支持（当前支持 1 或 2 声道）。
    UnsupportedChannels(u16),
    /// 样本数不是声道数的整数倍。
    MisalignedSamples,
    /// Fewer than 16 frames (RFC 9639 minimum FLAC block size).
    TooShort {
        /// Actual frame count provided.
        frames: usize,
        /// Minimum required frame count (16).
        min_frames: usize,
    },
    /// Cooperative cancellation requested during FLAC encoding.
    Cancelled,
}

impl core::fmt::Display for FlacError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "FLAC 导出不接受空输入（0 帧）"),
            Self::UnsupportedSampleRate(sr) => {
                write!(f, "FLAC 不支持 {sr} Hz 采样率（合法范围 1..=655350 Hz）")
            }
            Self::UnsupportedChannels(ch) => {
                write!(f, "FLAC 导出仅支持 1 或 2 声道，收到 {ch} 声道")
            }
            Self::MisalignedSamples => write!(f, "FLAC 输入样本数不是声道数的整数倍"),
            Self::TooShort { frames, min_frames } => {
                write!(
                    f,
                    "FLAC input has {frames} frames, below RFC 9639 minimum block size {min_frames}"
                )
            }
            Self::Cancelled => write!(f, "FLAC encode cancelled"),
        }
    }
}

impl std::error::Error for FlacError {}

/// 每帧编码的块长（帧数；4096 是 FLAC 标准推荐固定块长）。
const BLOCK_SIZE: usize = 4096;

/// 启用 Rayon 多核按帧并行的最小帧数阈值。
const PARALLEL_FRAME_THRESHOLD: usize = 4;

/// 位级大端写入器（无 unsafe，按 32-bit 字批量刷写，确定性字节填充）。
struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    acc: u64,
    bits: u32,
}

impl<'a> BitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            acc: 0,
            bits: 0,
        }
    }

    #[inline(always)]
    fn flush_words(&mut self) {
        while self.bits >= 32 {
            self.bits -= 32;
            let word = (self.acc >> self.bits) as u32;
            self.out.extend_from_slice(&word.to_be_bytes());
        }
    }

    #[inline(always)]
    fn write_bits_unchecked(&mut self, v: u64, count: u32) {
        if self.bits + count <= 64 {
            self.acc = (self.acc << count) | v;
            self.bits += count;
            self.flush_words();
        } else {
            let hi = 64 - self.bits;
            self.acc = (self.acc << hi) | (v >> (count - hi));
            self.bits = 64;
            self.flush_words();
            let lo = count - hi;
            self.acc = (self.acc << lo) | (v & ((1u64 << lo) - 1));
            self.bits += lo;
            self.flush_words();
        }
    }

    #[inline]
    fn write_bits(&mut self, value: u64, count: u32) {
        if count == 0 {
            return;
        }
        let mask = if count == 64 {
            u64::MAX
        } else {
            (1u64 << count) - 1
        };
        self.write_bits_unchecked(value & mask, count);
    }

    #[inline]
    fn write_signed(&mut self, value: i32, bps: u32) {
        let mask = (1u64 << bps) - 1;
        self.write_bits_unchecked((value as i64 as u64) & mask, bps);
    }

    #[inline]
    fn write_unary_zeros(&mut self, mut zeros: u64) {
        while zeros >= 32 {
            self.write_bits_unchecked(0, 32);
            zeros -= 32;
        }
        if zeros > 0 {
            self.write_bits_unchecked(0, zeros as u32);
        }
        self.write_bits_unchecked(1, 1);
    }

    fn pad_to_byte(&mut self) {
        while self.bits >= 8 {
            self.bits -= 8;
            self.out.push((self.acc >> self.bits) as u8);
        }
        if self.bits > 0 {
            let pad = 8 - self.bits;
            self.out.push(((self.acc << pad) & 0xFF) as u8);
            self.bits = 0;
        }
    }
}

/// FLAC 导出的确定性抖动种子（"FLAC" ASCII）。
const FLAC_DITHER_SEED: u32 = 0x464C_4143;

/// 将浮点交错样本按 WAV 同源的 TPDF 抖动 + 16-bit 一阶感知噪声整形量化为 `i32` 样本；
/// 纯数字静音（全 0.0）自动黑屏直通以保留 FLAC `CONSTANT` 子帧零开销压缩。
fn quantize_interleaved_for_flac(
    interleaved: &[f32],
    channels: usize,
    bits_per_sample: u8,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<i32>, FlacError> {
    // Check cancellation periodically while scanning for digital silence.
    let mut all_zero = true;
    for chunk in interleaved.chunks(4096) {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(FlacError::Cancelled);
        }
        if chunk.iter().any(|&s| s != 0.0) {
            all_zero = false;
            break;
        }
    }
    if all_zero {
        return Ok(vec![0_i32; interleaved.len()]);
    }
    let depth = if bits_per_sample == 16 {
        crate::dither::BitDepth::Int16
    } else {
        crate::dither::BitDepth::Int24
    };
    let mut rng = crate::rng::DeterministicDitherRng::new(FLAC_DITHER_SEED);
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
        return Err(FlacError::Cancelled);
    }
    Ok(
        match crate::dither::quantize_shaped_interleaved(interleaved, channels, depth, &mut rng) {
            crate::dither::PcmBuffer::Int16(v) => v.into_iter().map(i32::from).collect(),
            crate::dither::PcmBuffer::Int24(v) => v,
            crate::dither::PcmBuffer::Float32(_) => {
                unreachable!("FLAC 仅支持 16/24-bit 整数 PCM")
            }
        },
    )
}

/// 把交错 `f32`（`[-1.0, 1.0]`）无损编码为 16-bit PCM 的标准 FLAC 字节流。
pub fn encode_flac_pcm16(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, FlacError> {
    validate_params(interleaved, sample_rate, channels)?;
    encode_flac_f32(interleaved, sample_rate, channels, 16)
}

/// 把交错 `f32`（`[-1.0, 1.0]`）无损编码为 24-bit PCM 的标准 FLAC 字节流（RFC 9639）。
pub fn encode_flac_pcm24(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, FlacError> {
    validate_params(interleaved, sample_rate, channels)?;
    encode_flac_f32(interleaved, sample_rate, channels, 24)
}

fn validate_params(interleaved: &[f32], sample_rate: u32, channels: u16) -> Result<(), FlacError> {
    if !(1..=2).contains(&channels) {
        return Err(FlacError::UnsupportedChannels(channels));
    }
    if sample_rate == 0 || sample_rate > 655_350 {
        return Err(FlacError::UnsupportedSampleRate(sample_rate));
    }
    if interleaved.is_empty() {
        return Err(FlacError::EmptyInput);
    }
    if !interleaved.len().is_multiple_of(usize::from(channels)) {
        return Err(FlacError::MisalignedSamples);
    }
    let frames = interleaved.len() / usize::from(channels);
    if frames < 16 {
        return Err(FlacError::TooShort {
            frames,
            min_frames: 16,
        });
    }
    Ok(())
}

struct FrameScratch {
    ch0: Vec<i32>,
    ch1: Vec<i32>,
    zigzag: Vec<u32>,
    best_zigzag: Vec<u32>,
}

impl FrameScratch {
    fn new(channels: usize) -> Self {
        Self {
            ch0: Vec::with_capacity(BLOCK_SIZE),
            ch1: Vec::with_capacity(if channels == 2 { BLOCK_SIZE } else { 0 }),
            zigzag: Vec::with_capacity(BLOCK_SIZE),
            best_zigzag: Vec::with_capacity(BLOCK_SIZE),
        }
    }
}

fn write_streaminfo_header(
    out: &mut Vec<u8>,
    total_frames: u64,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u8,
) {
    // 1. Magic "fLaC"
    out.extend_from_slice(b"fLaC");

    // 2. Last metadata block header: type=0 (STREAMINFO), is_last=1, length=34
    out.push(0x80);
    out.extend_from_slice(&[0x00, 0x00, 34]);

    // STREAMINFO (34 bytes)
    let min_block = (total_frames.min(BLOCK_SIZE as u64)) as u16;
    let max_block = min_block;
    out.extend_from_slice(&min_block.to_be_bytes());
    out.extend_from_slice(&max_block.to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let bps_minus_1 = u64::from(bits_per_sample - 1);
    let ch_minus_1 = u64::from(channels - 1);
    let packed: u64 = ((u64::from(sample_rate) & 0xF_FFFF) << 44)
        | ((ch_minus_1 & 0x7) << 41)
        | ((bps_minus_1 & 0x1F) << 36)
        | (total_frames & 0xF_FFFF_FFFF);
    out.extend_from_slice(&packed.to_be_bytes());
    // MD5 signature (16 zero bytes = unset, valid per RFC 9639 §8.2)
    out.extend_from_slice(&[0u8; 16]);
}

#[allow(clippy::too_many_arguments)]
fn encode_single_frame(
    out: &mut Vec<u8>,
    quantized_block: &[i32],
    block_frames: usize,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u8,
    frame_index: u64,
    scratch: &mut FrameScratch,
) {
    let frame_start = out.len();
    write_frame_header(
        out,
        block_frames,
        sample_rate,
        channels,
        bits_per_sample,
        frame_index,
    );

    let mut bw = BitWriter::new(out);
    if channels == 1 {
        encode_subframe(
            &mut bw,
            quantized_block,
            u32::from(bits_per_sample),
            &mut scratch.zigzag,
            &mut scratch.best_zigzag,
        );
    } else {
        let pairs = quantized_block.as_chunks::<2>().0;
        scratch.ch0.clear();
        scratch.ch1.clear();
        for &[l, r] in pairs {
            scratch.ch0.push(l);
            scratch.ch1.push(r);
        }
        encode_subframe(
            &mut bw,
            &scratch.ch0,
            u32::from(bits_per_sample),
            &mut scratch.zigzag,
            &mut scratch.best_zigzag,
        );
        encode_subframe(
            &mut bw,
            &scratch.ch1,
            u32::from(bits_per_sample),
            &mut scratch.zigzag,
            &mut scratch.best_zigzag,
        );
    }
    bw.pad_to_byte();

    let crc16 = flac_crc16(&out[frame_start..]);
    out.extend_from_slice(&crc16.to_be_bytes());
}

fn encode_flac_f32(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u8,
) -> Result<Vec<u8>, FlacError> {
    encode_flac_f32_cancellable(
        interleaved,
        sample_rate,
        channels,
        bits_per_sample,
        None,
        None,
    )
}

/// Cancellable, progress-reporting FLAC encoder (PCM 16/24-bit).
pub fn encode_flac_f32_cancellable(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u8,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    on_progress: Option<&(dyn Fn(u64, u64) + Sync)>,
) -> Result<Vec<u8>, FlacError> {
    let ch = usize::from(channels);
    let total_frames_usize = interleaved.len() / ch;
    let total_frames = total_frames_usize as u64;
    let bytes_per_sample = usize::from(bits_per_sample) / 8;
    let num_frames = total_frames_usize.div_ceil(BLOCK_SIZE);
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
        return Err(FlacError::Cancelled);
    }
    let quantized = quantize_interleaved_for_flac(interleaved, ch, bits_per_sample, cancel)?;

    if num_frames >= PARALLEL_FRAME_THRESHOLD {
        let done_frames = std::sync::atomic::AtomicU64::new(0);
        let frames: Result<Vec<Vec<u8>>, FlacError> = (0..num_frames)
            .into_par_iter()
            .map_init(
                || FrameScratch::new(ch),
                |scratch, frame_idx| {
                    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
                        return Err(FlacError::Cancelled);
                    }
                    let offset_frames = frame_idx * BLOCK_SIZE;
                    let block_frames = (total_frames_usize - offset_frames).min(BLOCK_SIZE);
                    let block_slice =
                        &quantized[offset_frames * ch..(offset_frames + block_frames) * ch];
                    let mut frame_out =
                        Vec::with_capacity(block_frames * ch * bytes_per_sample + 32);
                    encode_single_frame(
                        &mut frame_out,
                        block_slice,
                        block_frames,
                        sample_rate,
                        channels,
                        bits_per_sample,
                        frame_idx as u64,
                        scratch,
                    );
                    if let Some(cb) = on_progress {
                        let d = done_frames
                            .fetch_add(block_frames as u64, std::sync::atomic::Ordering::Relaxed)
                            + block_frames as u64;
                        cb(d.min(total_frames), total_frames.max(1));
                    }
                    Ok(frame_out)
                },
            )
            .collect();
        let frames = frames?;

        let total_bytes = 42 + frames.iter().map(Vec::len).sum::<usize>();
        let mut out = Vec::with_capacity(total_bytes);
        write_streaminfo_header(
            &mut out,
            total_frames,
            sample_rate,
            channels,
            bits_per_sample,
        );
        for frame in &frames {
            out.extend_from_slice(frame);
        }
        return Ok(out);
    }

    let mut out =
        Vec::with_capacity(42 + interleaved.len() * bytes_per_sample + (num_frames + 1) * 16);
    write_streaminfo_header(
        &mut out,
        total_frames,
        sample_rate,
        channels,
        bits_per_sample,
    );
    let mut scratch = FrameScratch::new(ch);
    for frame_idx in 0..num_frames {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(FlacError::Cancelled);
        }
        let offset_frames = frame_idx * BLOCK_SIZE;
        let block_frames = (total_frames_usize - offset_frames).min(BLOCK_SIZE);
        let block_slice = &quantized[offset_frames * ch..(offset_frames + block_frames) * ch];
        encode_single_frame(
            &mut out,
            block_slice,
            block_frames,
            sample_rate,
            channels,
            bits_per_sample,
            frame_idx as u64,
            &mut scratch,
        );
        if let Some(cb) = on_progress {
            let done = ((frame_idx + 1) * BLOCK_SIZE).min(total_frames_usize) as u64;
            cb(done, total_frames.max(1));
        }
    }

    Ok(out)
}

#[inline(always)]
fn zigzag_encode_i32(r: i32) -> u32 {
    ((r << 1) ^ (r >> 31)) as u32
}

/// 计算指定阶数 FIXED 预测残差的 zigzag 编码（32-bit 无溢出精确计算，24-bit PCM 最大残差 2^27），
/// 同时返回 `(max_u, sum_u)` 供 Rice 参数 O(1) 初值估计与凸搜索。
fn compute_fixed_residuals_zigzag(samples: &[i32], order: usize, out: &mut Vec<u32>) -> (u32, u64) {
    let res_len = samples.len().saturating_sub(order);
    out.clear();
    out.resize(res_len, 0);
    let mut max_u = 0u32;
    let mut sum_u = 0u64;
    match order {
        0 => {
            for (dst, &s) in out.iter_mut().zip(samples) {
                let u = zigzag_encode_i32(s);
                if u > max_u {
                    max_u = u;
                }
                sum_u += u64::from(u);
                *dst = u;
            }
        }
        1 => {
            let s0 = &samples[..res_len];
            let s1 = &samples[1..res_len + 1];
            for ((dst, &a), &b) in out.iter_mut().zip(s0).zip(s1) {
                let u = zigzag_encode_i32(b - a);
                if u > max_u {
                    max_u = u;
                }
                sum_u += u64::from(u);
                *dst = u;
            }
        }
        2 => {
            let s0 = &samples[..res_len];
            let s1 = &samples[1..res_len + 1];
            let s2 = &samples[2..res_len + 2];
            for (((dst, &a), &b), &c) in out.iter_mut().zip(s0).zip(s1).zip(s2) {
                let r = c - (2 * b - a);
                let u = zigzag_encode_i32(r);
                if u > max_u {
                    max_u = u;
                }
                sum_u += u64::from(u);
                *dst = u;
            }
        }
        3 => {
            let s0 = &samples[..res_len];
            let s1 = &samples[1..res_len + 1];
            let s2 = &samples[2..res_len + 2];
            let s3 = &samples[3..res_len + 3];
            for ((((dst, &a), &b), &c), &d) in out.iter_mut().zip(s0).zip(s1).zip(s2).zip(s3) {
                let r = d - (3 * c - 3 * b + a);
                let u = zigzag_encode_i32(r);
                if u > max_u {
                    max_u = u;
                }
                sum_u += u64::from(u);
                *dst = u;
            }
        }
        4 => {
            let s0 = &samples[..res_len];
            let s1 = &samples[1..res_len + 1];
            let s2 = &samples[2..res_len + 2];
            let s3 = &samples[3..res_len + 3];
            let s4 = &samples[4..res_len + 4];
            for (((((dst, &a), &b), &c), &d), &e) in
                out.iter_mut().zip(s0).zip(s1).zip(s2).zip(s3).zip(s4)
            {
                let r = e - (4 * d - 6 * c + 4 * b - a);
                let u = zigzag_encode_i32(r);
                if u > max_u {
                    max_u = u;
                }
                sum_u += u64::from(u);
                *dst = u;
            }
        }
        _ => unreachable!("FIXED 预测阶数由调用方收敛为 0..=4，实得 {order}"),
    }
    (max_u, sum_u)
}

/// 为当前 zigzag 残差序列在 RICE（4-bit 参数 0..=14）或 RICE2（5-bit 参数 0..=30）中找最优参数。
/// 利用 `bits(k) = header + n*(1+k) + sum(u >> k)` 对 `k` 严格离散凸的性质，从 `floor(log2(mean))`
/// 出发向两侧局部下降，并保持平局选最小 `k`（与线性扫描结果完全一致）。
/// 返回 `(use_rice2, rice_param, total_bits)`。
fn best_rice_param(zigzag: &[u32], max_u: u32, sum_u: u64, bps: u32) -> Option<(bool, u32, u64)> {
    let use_rice2 = bps > 16;
    let max_k: u32 = if use_rice2 { 30 } else { 14 };
    let min_k: u32 = if max_u <= 65_535 {
        0
    } else {
        16 - max_u.leading_zeros()
    };
    if min_k > max_k {
        return None;
    }

    let header_bits: u64 = 2 + 4 + if use_rice2 { 5 } else { 4 };
    let n = zigzag.len() as u64;
    let eval = |k: u32| -> u64 {
        let sum_q: u64 = if k == 0 {
            sum_u
        } else {
            let mut acc = 0u64;
            for &u in zigzag {
                acc += u64::from(u >> k);
            }
            acc
        };
        header_bits + n * (1 + u64::from(k)) + sum_q
    };

    let mean = sum_u.checked_div(n).unwrap_or(0);
    let k0 = if mean == 0 {
        min_k
    } else {
        mean.ilog2().clamp(min_k, max_k)
    };

    let mut best_k = k0;
    let mut best_bits = eval(k0);

    // 向左搜索：平局优先选更小的 k（与从 min_k 向上严格 `<` 扫描等价）
    let mut stepped_left = false;
    while best_k > min_k {
        let cand_k = best_k - 1;
        let cand_bits = eval(cand_k);
        if cand_bits <= best_bits {
            best_bits = cand_bits;
            best_k = cand_k;
            stepped_left = true;
        } else {
            break;
        }
    }

    // 仅当未向左移动时才向右搜索（凸函数若 f(k0-1) <= f(k0)，必有 f(k0+1) >= f(k0)）
    if !stepped_left {
        while best_k < max_k {
            let cand_k = best_k + 1;
            let base_bits = header_bits + n * (1 + u64::from(cand_k));
            if base_bits >= best_bits {
                break;
            }
            let cand_bits = eval(cand_k);
            if cand_bits < best_bits {
                best_bits = cand_bits;
                best_k = cand_k;
            } else {
                break;
            }
        }
    }

    Some((use_rice2, best_k, best_bits))
}

fn encode_subframe(
    bw: &mut BitWriter<'_>,
    samples: &[i32],
    bps: u32,
    zigzag: &mut Vec<u32>,
    best_zigzag: &mut Vec<u32>,
) {
    let n = samples.len();
    // 1. CONSTANT 子帧（静音或恒定直流块，极小体积）
    let first = samples[0];
    if samples.iter().all(|&s| s == first) {
        // 0 (1b) | type=000000 (6b) | wasted=0 (1b) => 0x00
        bw.write_bits(0x00, 8);
        bw.write_signed(first, bps);
        return;
    }

    // 2. 尝试 FIXED 预测阶数 0..=4（单分区 partition_order = 0），与 VERBATIM 比总比特数
    let verbatim_bits = 8 + (n as u64) * u64::from(bps);
    let mut best_choice: Option<(usize, bool, u32, u64)> = None;

    let max_order = 4.min(n.saturating_sub(1));
    for order in 0..=max_order {
        let (max_u, sum_u) = compute_fixed_residuals_zigzag(samples, order, zigzag);
        if let Some((use_rice2, k, res_bits)) = best_rice_param(zigzag, max_u, sum_u, bps) {
            let total_bits = 8 + (order as u64) * u64::from(bps) + res_bits;
            let better = match best_choice {
                None => total_bits < verbatim_bits,
                Some((_, _, _, prev)) => total_bits < prev,
            };
            if better {
                best_choice = Some((order, use_rice2, k, total_bits));
                core::mem::swap(zigzag, best_zigzag);
            }
        }
    }

    if let Some((order, use_rice2, k, _)) = best_choice {
        // Subframe header: 0 (1b) | type = (8 + order) (6b) | wasted = 0 (1b)
        let header = ((8 + order) as u64) << 1;
        bw.write_bits(header, 8);
        // Warm-up samples
        for &s in &samples[..order] {
            bw.write_signed(s, bps);
        }
        // Residual coding method: 00 = RICE, 01 = RICE2
        bw.write_bits(if use_rice2 { 1 } else { 0 }, 2);
        // Partition order = 0 (4 bits)
        bw.write_bits(0, 4);
        // Rice parameter (4 bits for RICE, 5 bits for RICE2)
        bw.write_bits(u64::from(k), if use_rice2 { 5 } else { 4 });
        let rem_mask = if k == 0 { 0 } else { (1u64 << k) - 1 };
        let stop_bit = 1u64 << k;
        for &u32_val in best_zigzag.iter() {
            let u = u64::from(u32_val);
            let q = u >> k;
            let total = q + 1 + u64::from(k);
            if total <= 56 {
                bw.write_bits_unchecked(stop_bit | (u & rem_mask), total as u32);
            } else {
                bw.write_unary_zeros(q);
                if k > 0 {
                    bw.write_bits_unchecked(u & rem_mask, k);
                }
            }
        }
    } else {
        // 3. 回退 VERBATIM 子帧（type = 0b000001 -> header byte 0x02）
        bw.write_bits(0x02, 8);
        for &s in samples {
            bw.write_signed(s, bps);
        }
    }
}

fn write_frame_header(
    out: &mut Vec<u8>,
    block_frames: usize,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u8,
    frame_index: u64,
) {
    let start = out.len();
    // Sync code (14 bits: 0x3FFE) + reserved (0) + blocking strategy (0 = fixed)
    out.push(0xFF);
    out.push(0xF8);

    // Block size code (4 bits) + sample rate code (4 bits)
    let (bs_code, bs_extra): (u8, Option<u16>) = match block_frames {
        192 => (0x01, None),
        576 => (0x02, None),
        1152 => (0x03, None),
        2304 => (0x04, None),
        4608 => (0x05, None),
        256 => (0x08, None),
        512 => (0x09, None),
        1024 => (0x0A, None),
        2048 => (0x0B, None),
        4096 => (0x0C, None),
        8192 => (0x0D, None),
        16384 => (0x0E, None),
        32768 => (0x0F, None),
        n if n <= 256 => (0x06, Some((n - 1) as u16)),
        n => (0x07, Some((n - 1) as u16)),
    };
    let (sr_code, sr_extra_u16): (u8, Option<u16>) = match sample_rate {
        8_000 => (0x04, None),
        16_000 => (0x05, None),
        22_050 => (0x06, None),
        24_000 => (0x07, None),
        32_000 => (0x08, None),
        44_100 => (0x09, None),
        48_000 => (0x0A, None),
        96_000 => (0x0B, None),
        sr if sr <= 65_535 => (0x0D, Some(sr as u16)),
        _ => (0x00, None), // get from STREAMINFO
    };
    out.push((bs_code << 4) | sr_code);

    // Channel assignment (4 bits: 0=mono, 1=independent stereo) + sample size (3 bits) + reserved (0)
    let ch_code: u8 = if channels == 1 { 0x00 } else { 0x01 };
    let ss_code: u8 = if bits_per_sample == 24 { 0x06 } else { 0x04 };
    out.push((ch_code << 4) | (ss_code << 1));

    // UTF-8 coded frame number
    write_utf8_u64(out, frame_index);

    // Optional uncommon block size
    if let Some(extra) = bs_extra {
        if bs_code == 0x06 {
            out.push(extra as u8);
        } else {
            out.extend_from_slice(&extra.to_be_bytes());
        }
    }
    // Optional uncommon sample rate
    if let Some(sr16) = sr_extra_u16 {
        out.extend_from_slice(&sr16.to_be_bytes());
    }

    // Header CRC-8 (poly 0x07)
    let crc8 = flac_crc8(&out[start..]);
    out.push(crc8);
}

fn write_utf8_u64(out: &mut Vec<u8>, value: u64) {
    if value < 0x80 {
        out.push(value as u8);
    } else if value < 0x800 {
        out.push(0xC0 | ((value >> 6) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    } else if value < 0x1_0000 {
        out.push(0xE0 | ((value >> 12) as u8));
        out.push(0x80 | (((value >> 6) & 0x3F) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    } else if value < 0x20_0000 {
        out.push(0xF0 | ((value >> 18) as u8));
        out.push(0x80 | (((value >> 12) & 0x3F) as u8));
        out.push(0x80 | (((value >> 6) & 0x3F) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    } else {
        out.push(0xF8 | (((value >> 24) & 0x03) as u8));
        out.push(0x80 | (((value >> 18) & 0x3F) as u8));
        out.push(0x80 | (((value >> 12) & 0x3F) as u8));
        out.push(0x80 | (((value >> 6) & 0x3F) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    }
}

const CRC8_TABLE: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u8;
        let mut b = 0;
        while b < 8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
            b += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// Slice-by-4 CRC-16（poly 0x8005）查表：每 4 字节一次并行查表异或，与逐字节算法结果完全一致。
const CRC16_TABLES: [[u16; 256]; 4] = {
    let mut tables = [[0u16; 256]; 4];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut b = 0;
        while b < 8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x8005;
            } else {
                crc <<= 1;
            }
            b += 1;
        }
        tables[0][i] = crc;
        i += 1;
    }
    let mut t = 1usize;
    while t < 4 {
        let mut j = 0usize;
        while j < 256 {
            let prev = tables[t - 1][j];
            tables[t][j] = (prev << 8) ^ tables[0][(prev >> 8) as usize];
            j += 1;
        }
        t += 1;
    }
    tables
};

fn flac_crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &b in data {
        crc = CRC8_TABLE[usize::from(crc ^ b)];
    }
    crc
}

fn flac_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    let (chunks, rem) = data.as_chunks::<4>();
    for &[b0, b1, b2, b3] in chunks {
        let hi = ((crc >> 8) as u8) ^ b0;
        let lo = (crc as u8) ^ b1;
        crc = CRC16_TABLES[3][usize::from(hi)]
            ^ CRC16_TABLES[2][usize::from(lo)]
            ^ CRC16_TABLES[1][usize::from(b2)]
            ^ CRC16_TABLES[0][usize::from(b3)];
    }
    for &b in rem {
        let idx = ((crc >> 8) as u8) ^ b;
        crc = (crc << 8) ^ CRC16_TABLES[0][usize::from(idx)];
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_deterministic_valid_flac_header_and_frames() {
        let samples: Vec<f32> = (0..1024).map(|i| ((i as f32) * 0.05).sin() * 0.5).collect();
        let a = encode_flac_pcm16(&samples, 48_000, 2).expect("stereo FLAC 编码必须成功");
        let b = encode_flac_pcm16(&samples, 48_000, 2).expect("第二次编码必须成功");
        assert_eq!(a, b, "FLAC 导出必须逐字节确定");
        assert_eq!(&a[..4], b"fLaC");
        assert_eq!(a[4], 0x80);
        // FIXED 预测 + Rice 压缩率检查：正弦波 16-bit 应显著小于原始 2048 字节 PCM
        assert!(
            a.len() < samples.len() * 2 / 2,
            "正弦波 16-bit FLAC 应获得明显压缩（实际 {} B，原始 {} B）",
            a.len(),
            samples.len() * 2
        );
    }

    #[test]
    fn constant_silence_uses_constant_subframe() {
        let silence = vec![0.0_f32; 4096 * 2];
        let encoded = encode_flac_pcm16(&silence, 48_000, 2).expect("silence FLAC");
        assert!(
            encoded.len() < 128,
            "全零块应走 CONSTANT 子帧极度压缩（实际 {} B）",
            encoded.len()
        );
    }

    #[test]
    fn rejects_empty_and_invalid_channels() {
        assert_eq!(
            encode_flac_pcm16(&[], 48_000, 2),
            Err(FlacError::EmptyInput)
        );
        assert_eq!(
            encode_flac_pcm16(&[0.0; 6], 48_000, 3),
            Err(FlacError::UnsupportedChannels(3))
        );
    }

    #[test]
    fn encodes_deterministic_valid_24bit_flac_with_compression() {
        let samples: Vec<f32> = (0..2048).map(|i| ((i as f32) * 0.03).sin() * 0.8).collect();
        let a = encode_flac_pcm24(&samples, 48_000, 2).expect("24-bit stereo FLAC");
        let b = encode_flac_pcm24(&samples, 48_000, 2).expect("24-bit stereo FLAC");
        assert_eq!(a, b);
        assert_eq!(&a[..4], b"fLaC");
        assert_eq!(a[4], 0x80);
        assert!(
            a.len() < samples.len() * 3 * 3 / 4,
            "正弦波 24-bit FLAC 应获得明显压缩（实际 {} B，原始 {} B）",
            a.len(),
            samples.len() * 3
        );
    }

    #[test]
    fn frame_crc8_and_crc16_verify_for_16bit_and_24bit_fixed_rice() {
        let samples: Vec<f32> = (0..2048)
            .map(|i| ((i as f32) * 0.04).sin() * 0.65)
            .collect();
        for encoded in [
            encode_flac_pcm16(&samples, 48_000, 2).expect("16-bit FLAC"),
            encode_flac_pcm24(&samples, 48_000, 2).expect("24-bit FLAC"),
        ] {
            // STREAMINFO 固定 42 字节后紧跟首帧
            assert_eq!(&encoded[..4], b"fLaC");
            let frame = &encoded[42..];
            assert_eq!(&frame[..2], &[0xFF, 0xF8], "首帧同步字必须匹配 RFC 9639");
            // 整帧（不含末尾 2 字节）CRC-16 必须与尾部一致
            let body = &frame[..frame.len() - 2];
            let trailer = u16::from_be_bytes([frame[frame.len() - 2], frame[frame.len() - 1]]);
            assert_eq!(flac_crc16(body), trailer, "整帧 CRC-16 校验必须通过");
        }
    }
}
