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

/// AIFF / AIFC 文件头读数（`COMM` 块）；解码与探针共用同一解析，
/// 不得为探针另写一份 AIFF 解析器。
struct AiffHeader {
    channels: u16,
    declared_frames: u64,
    sample_bits: u16,
    sample_rate: u32,
    little_endian: bool,
}

/// 解析 AIFF / AIFC 容器块，返回文件头读数与 `SSND` 音频切片。
/// `need_audio` 为假时读到 `COMM` 即返回（音频为 `None`），供只读
/// 文件头的探针用；为真时扫完全部块、音频切片由调用方要求在位。
fn parse_aiff(bytes: &[u8], need_audio: bool) -> DecodeResult<(AiffHeader, Option<&[u8]>)> {
    if !is_aiff_bytes(bytes) {
        return Err(DecodeError::UnsupportedFormat);
    }
    let is_aifc = &bytes[8..12] == b"AIFC";
    let mut cursor = 12_usize;

    let mut header: Option<AiffHeader> = None;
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
                let mut little_endian = false;
                if is_aifc && chunk.len() >= 22 {
                    let comp = &chunk[18..22];
                    if comp == b"sowt" {
                        little_endian = true;
                    } else if comp != b"NONE" {
                        return Err(DecodeError::UnsupportedFormat);
                    }
                }
                if ch == 0 {
                    return Err(DecodeError::MissingCodecParameters);
                }
                if !matches!(bits, 8 | 16 | 24 | 32) {
                    return Err(DecodeError::UnsupportedFormat);
                }
                let parsed = AiffHeader {
                    channels: ch,
                    declared_frames: u64::from(frames),
                    sample_bits: bits,
                    sample_rate: sr,
                    little_endian,
                };
                if !need_audio {
                    return Ok((parsed, None));
                }
                header = Some(parsed);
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

    let header = header.ok_or(DecodeError::MissingCodecParameters)?;
    Ok((header, ssnd_slice))
}

/// 只读 AIFF / AIFC 文件头（`COMM`）的探针读数，不解码任何帧；
/// 与 symphonia 腿的 [`crate::decode::MediaProbe`] 同形。
pub fn probe_aiff_bytes(bytes: &[u8]) -> DecodeResult<crate::decode::MediaProbe> {
    let (header, _) = parse_aiff(bytes, false)?;
    Ok(crate::decode::MediaProbe {
        channels: header.channels,
        sample_rate: header.sample_rate,
        // COMM 声明 0 帧时解码腿按 SSND 实际帧数走，探针如实报未知。
        declared_frames: (header.declared_frames != 0).then_some(header.declared_frames),
    })
}

/// 解码内存中的 AIFF / AIFC 字节为 [`DecodedAsset`]。
pub fn decode_aiff_bytes(bytes: &[u8], options: &DecodeOptions) -> DecodeResult<DecodedAsset> {
    let (header, ssnd_slice) = parse_aiff(bytes, true)?;
    let ch = header.channels;
    let sr = header.sample_rate;
    let bits = header.sample_bits;
    let declared_frames = header.declared_frames;
    let little_endian = header.little_endian;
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
                ((i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32) * (1.0 / 8_388_608.0)
            })
            .collect(),
        (3, false) => pcm_bytes
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&b| {
                ((i32::from_be_bytes([b[0], b[1], b[2], 0]) >> 8) as f32) * (1.0 / 8_388_608.0)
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
        _ => unreachable!(
            "bytes_per_sample 由 bits 8/16/24/32 收敛为 1..=4，实得 {bytes_per_sample}"
        ),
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

/// 直接解码 AIFF / AIFC 字节中的声道 0，多声道文件免去其余声道的转换与缓冲分配。
pub(crate) fn decode_aiff_mono_ch0(
    bytes: &[u8],
    options: &DecodeOptions,
) -> DecodeResult<crate::decode::MonoSample> {
    let (header, ssnd_slice) = parse_aiff(bytes, true)?;
    let ch = header.channels;
    let sr = header.sample_rate;
    let bits = header.sample_bits;
    let declared_frames = header.declared_frames;
    let little_endian = header.little_endian;
    let audio = ssnd_slice.ok_or(DecodeError::MissingCodecParameters)?;

    let bytes_per_sample: usize = match bits {
        8 => 1,
        16 => 2,
        24 => 3,
        32 => 4,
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
    limits::check_layout(ch, sr, total_frames, &options.budget)?;
    let total_frames_usize =
        usize::try_from(total_frames).map_err(|_| DecodeError::UnsupportedFormat)?;
    let byte_len = total_frames_usize
        .checked_mul(frame_bytes)
        .ok_or(DecodeError::UnsupportedFormat)?;
    let pcm_bytes = &audio[..byte_len];
    let mut pcm = Vec::with_capacity(total_frames_usize);
    match (bytes_per_sample, little_endian) {
        (1, _) => match frame_bytes {
            1 => pcm.extend(pcm_bytes.iter().map(|&b| f32::from(b as i8) / 128.0)),
            2 => pcm.extend(
                pcm_bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[b0, _]| f32::from(b0 as i8) / 128.0),
            ),
            _ => pcm.extend(
                pcm_bytes
                    .chunks_exact(frame_bytes)
                    .map(|frame| f32::from(frame[0] as i8) / 128.0),
            ),
        },
        (2, true) => match frame_bytes {
            2 => pcm.extend(
                pcm_bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| f32::from(i16::from_le_bytes(b)) / 32_768.0),
            ),
            4 => pcm.extend(
                pcm_bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&[b0, b1, ..]| f32::from(i16::from_le_bytes([b0, b1])) / 32_768.0),
            ),
            _ => pcm.extend(
                pcm_bytes
                    .chunks_exact(frame_bytes)
                    .map(|frame| f32::from(i16::from_le_bytes([frame[0], frame[1]])) / 32_768.0),
            ),
        },
        (2, false) => match frame_bytes {
            2 => pcm.extend(
                pcm_bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| f32::from(i16::from_be_bytes(b)) / 32_768.0),
            ),
            4 => pcm.extend(
                pcm_bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&[b0, b1, ..]| f32::from(i16::from_be_bytes([b0, b1])) / 32_768.0),
            ),
            _ => pcm.extend(
                pcm_bytes
                    .chunks_exact(frame_bytes)
                    .map(|frame| f32::from(i16::from_be_bytes([frame[0], frame[1]])) / 32_768.0),
            ),
        },
        (3, true) => match frame_bytes {
            3 => pcm.extend(pcm_bytes.as_chunks::<3>().0.iter().map(|&[b0, b1, b2]| {
                ((i32::from_le_bytes([0, b0, b1, b2]) >> 8) as f32) / 8_388_608.0
            })),
            6 => pcm.extend(
                pcm_bytes
                    .as_chunks::<6>()
                    .0
                    .iter()
                    .map(|&[b0, b1, b2, ..]| {
                        ((i32::from_le_bytes([0, b0, b1, b2]) >> 8) as f32) / 8_388_608.0
                    }),
            ),
            _ => pcm.extend(pcm_bytes.chunks_exact(frame_bytes).map(|frame| {
                ((i32::from_le_bytes([0, frame[0], frame[1], frame[2]]) >> 8) as f32) / 8_388_608.0
            })),
        },
        (3, false) => match frame_bytes {
            3 => pcm.extend(pcm_bytes.as_chunks::<3>().0.iter().map(|&[b0, b1, b2]| {
                ((i32::from_be_bytes([b0, b1, b2, 0]) >> 8) as f32) / 8_388_608.0
            })),
            6 => pcm.extend(
                pcm_bytes
                    .as_chunks::<6>()
                    .0
                    .iter()
                    .map(|&[b0, b1, b2, ..]| {
                        ((i32::from_be_bytes([b0, b1, b2, 0]) >> 8) as f32) / 8_388_608.0
                    }),
            ),
            _ => pcm.extend(pcm_bytes.chunks_exact(frame_bytes).map(|frame| {
                ((i32::from_be_bytes([frame[0], frame[1], frame[2], 0]) >> 8) as f32) / 8_388_608.0
            })),
        },
        (4, true) => {
            match frame_bytes {
                4 => pcm.extend(
                    pcm_bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&b| (f64::from(i32::from_le_bytes(b)) / 2_147_483_648.0) as f32),
                ),
                8 => pcm.extend(pcm_bytes.as_chunks::<8>().0.iter().map(
                    |&[b0, b1, b2, b3, ..]| {
                        (f64::from(i32::from_le_bytes([b0, b1, b2, b3])) / 2_147_483_648.0) as f32
                    },
                )),
                _ => pcm.extend(pcm_bytes.chunks_exact(frame_bytes).map(|frame| {
                    let raw = i32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
                    (f64::from(raw) / 2_147_483_648.0) as f32
                })),
            }
        }
        (4, false) => {
            match frame_bytes {
                4 => pcm.extend(
                    pcm_bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&b| (f64::from(i32::from_be_bytes(b)) / 2_147_483_648.0) as f32),
                ),
                8 => pcm.extend(pcm_bytes.as_chunks::<8>().0.iter().map(
                    |&[b0, b1, b2, b3, ..]| {
                        (f64::from(i32::from_be_bytes([b0, b1, b2, b3])) / 2_147_483_648.0) as f32
                    },
                )),
                _ => pcm.extend(pcm_bytes.chunks_exact(frame_bytes).map(|frame| {
                    let raw = i32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]);
                    (f64::from(raw) / 2_147_483_648.0) as f32
                })),
            }
        }
        _ => unreachable!(
            "bytes_per_sample 由 bits 8/16/24/32 收敛为 1..=4，实得 {bytes_per_sample}"
        ),
    }
    Ok(crate::decode::MonoSample {
        pcm,
        sample_hz: sr,
        channels: ch,
    })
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
