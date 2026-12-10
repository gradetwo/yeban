//! 纯 Rust 无损 FLAC（RFC 9639）编码器：verbatim 子帧 ＋ 精确 CRC-8 / CRC-16。
//!
//! - 零第三方依赖、零 `unsafe`（满足红线 8 `forbid(unsafe_code)`）；
//! - 确定性逐字节输出（相同输入恒产出相同字节）；
//! - 支持 1/2 声道、16-bit / 24-bit 无损 PCM，标准解码器（含 `yeban-decode` / symphonia / FFmpeg）可直接无损还原。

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
        }
    }
}

impl std::error::Error for FlacError {}

/// 每帧编码的块长（帧数；4096 是 FLAC 标准推荐固定块长）。
const BLOCK_SIZE: usize = 4096;

/// 把交错 `f32`（`[-1.0, 1.0]`）无损编码为 16-bit PCM 的标准 FLAC 字节流。
pub fn encode_flac_pcm16(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, FlacError> {
    if !(1..=2).contains(&channels) {
        return Err(FlacError::UnsupportedChannels(channels));
    }
    if sample_rate == 0 || sample_rate > 655_350 {
        return Err(FlacError::UnsupportedSampleRate(sample_rate));
    }
    let ch = usize::from(channels);
    if interleaved.is_empty() {
        return Err(FlacError::EmptyInput);
    }
    if !interleaved.len().is_multiple_of(ch) {
        return Err(FlacError::MisalignedSamples);
    }
    let total_frames = (interleaved.len() / ch) as u64;
    let mut pcm16 = Vec::with_capacity(interleaved.len());
    for &s in interleaved {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let q = (clamped * 32_767.0).round() as i32;
        pcm16.push(q.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
    }

    let mut out =
        Vec::with_capacity(42 + pcm16.len() * 2 + (total_frames as usize / BLOCK_SIZE + 2) * 16);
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
    // min_frame_size (24-bit, 0 = unknown) + max_frame_size (24-bit, 0 = unknown)
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    // 20-bit sample_rate | 3-bit (channels - 1) | 5-bit (bps - 1) | 36-bit total_frames = 64 bits
    let bps_minus_1: u64 = 15; // 16-bit
    let ch_minus_1: u64 = u64::from(channels - 1);
    let packed: u64 = ((u64::from(sample_rate) & 0xF_FFFF) << 44)
        | ((ch_minus_1 & 0x7) << 41)
        | ((bps_minus_1 & 0x1F) << 36)
        | (total_frames & 0xF_FFFF_FFFF);
    out.extend_from_slice(&packed.to_be_bytes());
    // MD5 signature (16 zero bytes = unset, valid per RFC 9639 §8.2)
    out.extend_from_slice(&[0u8; 16]);

    // 3. Audio frames
    let mut frame_index: u64 = 0;
    let mut offset_frames: usize = 0;
    let total_frames_usize = total_frames as usize;
    while offset_frames < total_frames_usize {
        let block_frames = (total_frames_usize - offset_frames).min(BLOCK_SIZE);
        let frame_start = out.len();
        write_frame_header(
            &mut out,
            block_frames,
            sample_rate,
            channels,
            16,
            frame_index,
        );

        // Subframes: verbatim (type = 0b000001 -> header byte 0x02, no wasted bits)
        for c in 0..ch {
            out.push(0x02);
            for f in 0..block_frames {
                let sample = pcm16[(offset_frames + f) * ch + c];
                out.extend_from_slice(&sample.to_be_bytes());
            }
        }

        // Frame footer: CRC-16 (poly 0x8005) over entire frame
        let crc16 = flac_crc16(&out[frame_start..]);
        out.extend_from_slice(&crc16.to_be_bytes());

        offset_frames += block_frames;
        frame_index += 1;
    }

    Ok(out)
}

/// 把交错 `f32`（`[-1.0, 1.0]`）无损编码为 24-bit PCM 的标准 FLAC 字节流。
pub fn encode_flac_pcm24(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, FlacError> {
    if !(1..=2).contains(&channels) {
        return Err(FlacError::UnsupportedChannels(channels));
    }
    if sample_rate == 0 || sample_rate > 655_350 {
        return Err(FlacError::UnsupportedSampleRate(sample_rate));
    }
    let ch = usize::from(channels);
    if interleaved.is_empty() {
        return Err(FlacError::EmptyInput);
    }
    if !interleaved.len().is_multiple_of(ch) {
        return Err(FlacError::MisalignedSamples);
    }
    let total_frames = (interleaved.len() / ch) as u64;
    let mut pcm24 = Vec::with_capacity(interleaved.len());
    for &s in interleaved {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let q = (f64::from(clamped) * 8_388_607.0).round() as i32;
        pcm24.push(q.clamp(-8_388_608, 8_388_607));
    }

    let mut out =
        Vec::with_capacity(42 + pcm24.len() * 3 + (total_frames as usize / BLOCK_SIZE + 2) * 16);
    out.extend_from_slice(b"fLaC");
    out.push(0x80);
    out.extend_from_slice(&[0x00, 0x00, 34]);

    let min_block = (total_frames.min(BLOCK_SIZE as u64)) as u16;
    let max_block = min_block;
    out.extend_from_slice(&min_block.to_be_bytes());
    out.extend_from_slice(&max_block.to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let bps_minus_1: u64 = 23; // 24-bit
    let ch_minus_1: u64 = u64::from(channels - 1);
    let packed: u64 = ((u64::from(sample_rate) & 0xF_FFFF) << 44)
        | ((ch_minus_1 & 0x7) << 41)
        | ((bps_minus_1 & 0x1F) << 36)
        | (total_frames & 0xF_FFFF_FFFF);
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]);

    let mut frame_index: u64 = 0;
    let mut offset_frames: usize = 0;
    let total_frames_usize = total_frames as usize;
    while offset_frames < total_frames_usize {
        let block_frames = (total_frames_usize - offset_frames).min(BLOCK_SIZE);
        let frame_start = out.len();
        write_frame_header(
            &mut out,
            block_frames,
            sample_rate,
            channels,
            24,
            frame_index,
        );

        for c in 0..ch {
            out.push(0x02);
            for f in 0..block_frames {
                let sample = pcm24[(offset_frames + f) * ch + c];
                let bytes = sample.to_be_bytes();
                out.extend_from_slice(&bytes[1..4]);
            }
        }

        let crc16 = flac_crc16(&out[frame_start..]);
        out.extend_from_slice(&crc16.to_be_bytes());

        offset_frames += block_frames;
        frame_index += 1;
    }

    Ok(out)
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
    // Sync code (14 bits: 0b11111111111110) + reserved (0) + blocking strategy (0 = fixed)
    out.push(0xFF);
    out.push(0xF8);

    // Block size code (4 bits) + sample rate code (4 bits)
    let (bs_code, bs_extra): (u8, Option<u16>) = match block_frames {
        4096 => (0x0C, None),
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

    // Channel assignment (4 bits: 0=mono, 1=independent stereo) + sample size (3 bits: 0b100 = 16-bit) + reserved (0)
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

fn flac_crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn flac_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x8005;
            } else {
                crc <<= 1;
            }
        }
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
    fn encodes_deterministic_valid_24bit_flac() {
        let samples: Vec<f32> = (0..512).map(|i| ((i as f32) * 0.03).sin() * 0.8).collect();
        let a = encode_flac_pcm24(&samples, 48_000, 2).expect("24-bit stereo FLAC");
        let b = encode_flac_pcm24(&samples, 48_000, 2).expect("24-bit stereo FLAC");
        assert_eq!(a, b);
        assert_eq!(&a[..4], b"fLaC");
        assert_eq!(a[4], 0x80);
    }
}
