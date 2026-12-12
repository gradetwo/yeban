//! 纯 Rust 无 unsafe 的 AIFF / AIFC 无压缩 PCM 解码器（IFF `FORM` / `COMM` / `SSND`）。
//!
//! - 零第三方依赖、零 `unsafe`；
//! - 支持标准 AIFF（大端 8/16/24/32-bit PCM）与 AIFC（`NONE` 大端 / `sowt` 小端 PCM）；
//! - 完整解析 80-bit IEEE 754 扩展浮点采样率并接入 `PcmBudget` 资源上限。

use crate::asset::{DecodeFacts, DecodeTags, DecodedAsset, PcmFormat};
use crate::decode::DecodeOptions;
use crate::duration::reconcile;
use crate::error::{DecodeError, DecodeResult};
use crate::limits;

/// 判断输入字节前缀是否为标准 AIFF / AIFC 容器（`FORM .... AIFF|AIFC`）。
#[must_use]
pub fn is_aiff_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && &bytes[0..4] == b"FORM"
        && (&bytes[8..12] == b"AIFF" || &bytes[8..12] == b"AIFC")
}

/// 解析 IEEE 754 80-bit 扩展浮点（大端）为采样率（Hz）。
fn parse_ieee_80_sample_rate(raw: &[u8; 10]) -> Option<u32> {
    let sign = (raw[0] & 0x80) != 0;
    if sign {
        return None;
    }
    let exp = (u16::from(raw[0] & 0x7F) << 8) | u16::from(raw[1]);
    let mantissa = u64::from_be_bytes([
        raw[2], raw[3], raw[4], raw[5], raw[6], raw[7], raw[8], raw[9],
    ]);
    if exp == 0 && mantissa == 0 {
        return None;
    }
    if exp == 0x7FFF {
        return None;
    }
    let unbiased = i32::from(exp) - 16_383;
    let value = (mantissa as f64) * 2.0_f64.powi(unbiased - 63);
    if !value.is_finite() || value < 1.0 || value > f64::from(u32::MAX) {
        return None;
    }
    Some(value.round() as u32)
}

/// 解码内存中的 AIFF / AIFC 字节为 [`DecodedAsset`]。
pub fn decode_aiff_bytes(bytes: &[u8], options: &DecodeOptions) -> DecodeResult<DecodedAsset> {
    if !is_aiff_bytes(bytes) {
        return Err(DecodeError::UnsupportedFormat);
    }
    let is_aifc = &bytes[8..12] == b"AIFC";
    let mut cursor = 12_usize;

    let mut channels: Option<u16> = None;
    let mut num_frames: Option<u64> = None;
    let mut sample_bits: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut little_endian = false;
    let mut ssnd_slice: Option<&[u8]> = None;

    while cursor + 8 <= bytes.len() {
        let id = &bytes[cursor..cursor + 4];
        let size = u32::from_be_bytes([
            bytes[cursor + 4],
            bytes[cursor + 5],
            bytes[cursor + 6],
            bytes[cursor + 7],
        ]) as usize;
        let data_start = cursor + 8;
        let Some(data_end) = data_start.checked_add(size) else {
            return Err(DecodeError::UnsupportedFormat);
        };
        if data_end > bytes.len() {
            return Err(DecodeError::UnsupportedFormat);
        }
        let chunk = &bytes[data_start..data_end];
        match id {
            b"COMM" => {
                if chunk.len() < 18 {
                    return Err(DecodeError::MissingCodecParameters);
                }
                let ch = u16::from_be_bytes([chunk[0], chunk[1]]);
                let frames = u32::from_be_bytes([chunk[2], chunk[3], chunk[4], chunk[5]]);
                let bits = u16::from_be_bytes([chunk[6], chunk[7]]);
                let sr_bytes: [u8; 10] = chunk[8..18]
                    .try_into()
                    .map_err(|_| DecodeError::MissingCodecParameters)?;
                let sr = parse_ieee_80_sample_rate(&sr_bytes)
                    .ok_or(DecodeError::MissingCodecParameters)?;
                if is_aifc && chunk.len() >= 22 {
                    let comp = &chunk[18..22];
                    if comp == b"sowt" {
                        little_endian = true;
                    } else if comp != b"NONE" {
                        return Err(DecodeError::UnsupportedFormat);
                    }
                }
                channels = Some(ch);
                num_frames = Some(u64::from(frames));
                sample_bits = Some(bits);
                sample_rate = Some(sr);
            }
            b"SSND" => {
                if chunk.len() < 8 {
                    return Err(DecodeError::UnsupportedFormat);
                }
                let offset = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
                let audio_start = 8usize.saturating_add(offset);
                if audio_start > chunk.len() {
                    return Err(DecodeError::UnsupportedFormat);
                }
                ssnd_slice = Some(&chunk[audio_start..]);
            }
            _ => {}
        }
        // IFF 块按偶数字节对齐
        cursor = data_end + (size & 1);
    }

    let ch = channels.ok_or(DecodeError::MissingCodecParameters)?;
    let sr = sample_rate.ok_or(DecodeError::MissingCodecParameters)?;
    let bits = sample_bits.ok_or(DecodeError::MissingCodecParameters)?;
    let declared_frames = num_frames.ok_or(DecodeError::MissingCodecParameters)?;
    let audio = ssnd_slice.ok_or(DecodeError::MissingCodecParameters)?;

    let (bytes_per_sample, pcm_format) = match bits {
        8 => (1usize, PcmFormat::S8),
        16 => (2usize, PcmFormat::S16),
        24 => (3usize, PcmFormat::S24),
        32 => (4usize, PcmFormat::S32),
        _ => return Err(DecodeError::UnsupportedFormat),
    };

    let frame_bytes = bytes_per_sample
        .checked_mul(usize::from(ch))
        .ok_or(DecodeError::UnsupportedFormat)?;
    if frame_bytes == 0 {
        return Err(DecodeError::MissingCodecParameters);
    }
    let avail_frames = (audio.len() / frame_bytes) as u64;
    let total_frames = if declared_frames == 0 {
        avail_frames
    } else {
        declared_frames.min(avail_frames)
    };
    let total_samples = total_frames
        .checked_mul(u64::from(ch))
        .ok_or(DecodeError::UnsupportedFormat)?;
    limits::check_layout(ch, sr, total_frames, &options.budget)?;

    let total_samples_usize =
        usize::try_from(total_samples).map_err(|_| DecodeError::UnsupportedFormat)?;
    let byte_len = total_samples_usize
        .checked_mul(bytes_per_sample)
        .ok_or(DecodeError::UnsupportedFormat)?;
    let pcm_bytes = &audio[..byte_len];
    let samples: Vec<f32> = match (bytes_per_sample, little_endian) {
        (1, _) => pcm_bytes
            .iter()
            .map(|&b| f32::from(b as i8) / 128.0)
            .collect(),
        (2, true) => pcm_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| f32::from(i16::from_le_bytes(b)) / 32_768.0)
            .collect(),
        (2, false) => pcm_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| f32::from(i16::from_be_bytes(b)) / 32_768.0)
            .collect(),
        (3, true) => pcm_bytes
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&b| {
                let raw = i32::from(b[0]) | (i32::from(b[1]) << 8) | (i32::from(b[2] as i8) << 16);
                (raw as f32) / 8_388_608.0
            })
            .collect(),
        (3, false) => pcm_bytes
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&b| {
                let raw = (i32::from(b[0] as i8) << 16) | (i32::from(b[1]) << 8) | i32::from(b[2]);
                (raw as f32) / 8_388_608.0
            })
            .collect(),
        (4, true) => pcm_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&b| (f64::from(i32::from_le_bytes(b)) / 2_147_483_648.0) as f32)
            .collect(),
        (4, false) => pcm_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&b| (f64::from(i32::from_be_bytes(b)) / 2_147_483_648.0) as f32)
            .collect(),
        _ => unreachable!(),
    };

    let duration = reconcile(
        Some(declared_frames),
        total_frames,
        options.duration_tolerance_frames,
    );
    let facts = DecodeFacts {
        channels: ch,
        sample_rate: sr,
        pcm_format,
        declared_bit_depth: Some(bits),
        declared_frames: Some(declared_frames),
        encoder_delay_frames: None,
        encoder_padding_frames: None,
        duration,
        tags: DecodeTags::default(),
    };
    Ok(DecodedAsset::new(facts, samples))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_ieee80_48000() -> [u8; 10] {
        // 48000 = 0xBB80 = 1.46484375 * 2^15 -> exp = 16383 + 15 = 16398 = 0x400E
        // mantissa = 0xBB80_0000_0000_0000
        [0x40, 0x0E, 0xBB, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    }

    #[test]
    fn decodes_minimal_stereo_16bit_aiff() {
        let mut comm = Vec::new();
        comm.extend_from_slice(&2u16.to_be_bytes());
        comm.extend_from_slice(&2u32.to_be_bytes());
        comm.extend_from_slice(&16u16.to_be_bytes());
        comm.extend_from_slice(&encode_ieee80_48000());

        let mut ssnd = vec![0u8; 8]; // offset=0, blockSize=0
        for sample in [16384i16, -16384i16, 0i16, 8192i16] {
            ssnd.extend_from_slice(&sample.to_be_bytes());
        }

        let mut form = Vec::new();
        form.extend_from_slice(b"FORM");
        let body_len = (4 + 8 + comm.len() + 8 + ssnd.len()) as u32;
        form.extend_from_slice(&body_len.to_be_bytes());
        form.extend_from_slice(b"AIFF");
        form.extend_from_slice(b"COMM");
        form.extend_from_slice(&(comm.len() as u32).to_be_bytes());
        form.extend_from_slice(&comm);
        form.extend_from_slice(b"SSND");
        form.extend_from_slice(&(ssnd.len() as u32).to_be_bytes());
        form.extend_from_slice(&ssnd);

        assert!(is_aiff_bytes(&form));
        let asset = decode_aiff_bytes(&form, &DecodeOptions::default()).expect("valid AIFF");
        assert_eq!(asset.channels(), 2);
        assert_eq!(asset.sample_rate(), 48_000);
        assert_eq!(asset.frame_count(), 2);
        assert!((asset.samples()[0] - 0.5).abs() < 1e-4);
        assert!((asset.samples()[1] + 0.5).abs() < 1e-4);
    }
}
