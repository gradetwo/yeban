//! ARA 会话工具（`yeban_ara_bind` / `yeban_ara_query` / `yeban_ara_render`）的

use std::path::Path;

use yeban_decode::limits::{ara_decode_budget, ara_preflight};
use yeban_decode::{DecodeOptions, decode_path};
use yeban_plugin_host::PcmData;

use super::error::Fault;

/// 把 wav 文件解成 ARA 片段 PCM（交织 f32 → 非交错声道列）。
pub fn decode_wav_to_pcm(path: &Path, active_bytes: u64) -> Result<(PcmData, u64), Fault> {
    let file_bytes = std::fs::metadata(path)
        .map_err(|error| Fault::io_msg(format!("音频文件 {} 读不了: {error}", path.display())))?
        .len();
    let estimated_bytes = ara_preflight(file_bytes, active_bytes)
        .map_err(|error| Fault::invalid_param_msg(format!("{error}: {}", path.display())))?;
    let options = DecodeOptions {
        budget: ara_decode_budget(),
        ..DecodeOptions::default()
    };
    let asset = decode_path(path, &options)
        .map_err(|error| Fault::io_msg(format!("音频解码失败 {}: {error}", path.display())))?;
    let channels = asset.channels() as usize;
    let frames = asset.frame_count() as usize;
    let samples = asset.samples();
    if channels == 0 || samples.len() < frames.saturating_mul(channels) {
        return Err(Fault::io_msg(format!(
            "解码产物自相矛盾 {}: 声道 {} 帧 {} 样本 {}",
            path.display(),
            channels,
            frames,
            samples.len()
        )));
    }
    let mut columns: Vec<Vec<f32>> = vec![Vec::with_capacity(frames); channels];
    for frame in 0..frames {
        for channel in 0..channels {
            columns[channel].push(samples[frame * channels + channel]);
        }
    }
    Ok((
        PcmData {
            channels: columns,
            sample_rate: f64::from(asset.sample_rate()),
        },
        estimated_bytes,
    ))
}

/// 把立体声 f32 渲染结果编成 32-bit float WAV（RIFF，格式码 3）。
pub fn encode_f32_wav_stereo(
    left: &[f32],
    right: &[f32],
    sample_rate: u32,
) -> Result<Vec<u8>, Fault> {
    if left.len() != right.len() {
        return Err(Fault::invalid_param_msg(format!(
            "左右声道不等长（{} vs {}），无法编码 WAV",
            left.len(),
            right.len()
        )));
    }
    let frames = left.len();
    let (data_bytes, riff_size) = checked_wav_sizes(frames, sample_rate)?;
    let capacity = usize::try_from(data_bytes).map_err(|_| {
        Fault::invalid_param_msg(format!(
            "WAV 数据段 {data_bytes} 字节超出本机 usize 可表达范围"
        ))
    })?;
    let mut out = Vec::with_capacity(capacity + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2 * 4).to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for frame in 0..frames {
        out.extend_from_slice(&left[frame].to_le_bytes());
        out.extend_from_slice(&right[frame].to_le_bytes());
    }
    Ok(out)
}

/// 每帧字节数：2 声道 × 4 字节（f32）。
const BYTES_PER_FRAME: u64 = 2 * 4;
/// `data` chunk 之前的固定头长度（RIFF 12 + `fmt ` 24）。
const RIFF_HEADER_BYTES: u64 = 36;
/// RIFF 的 size 字段是 u32：整个文件受这一上限约束。
const RIFF_SIZE_MAX: u64 = u32::MAX as u64;

/// 校验并算出 `(data 段字节数, RIFF size 字段)`。
fn checked_wav_sizes(frames: usize, sample_rate: u32) -> Result<(u32, u32), Fault> {
    let overflow = |what: &str| {
        Fault::invalid_param_msg(format!(
            "{what}超出 RIFF u32 可表达范围（帧 {frames}，采样率 {sample_rate}），拒绝编码 WAV"
        ))
    };
    let frames_u64 = u64::try_from(frames).map_err(|_| overflow("帧数"))?;
    let data_bytes = frames_u64
        .checked_mul(BYTES_PER_FRAME)
        .ok_or_else(|| overflow("数据段字节数"))?;
    let riff_size = data_bytes
        .checked_add(RIFF_HEADER_BYTES)
        .ok_or_else(|| overflow("RIFF 总长"))?;
    if riff_size > RIFF_SIZE_MAX {
        return Err(Fault::invalid_param_msg(format!(
            "WAV 总长 {riff_size} 字节超出 RIFF u32 上限 {RIFF_SIZE_MAX}（帧 {frames}），拒绝编码"
        )));
    }
    sample_rate
        .checked_mul(8)
        .ok_or_else(|| overflow("字节率"))?;
    let riff_size = u32::try_from(riff_size).map_err(|_| overflow("RIFF 总长"))?;
    let data_bytes = u32::try_from(data_bytes).map_err(|_| overflow("数据段字节数"))?;
    Ok((data_bytes, riff_size))
}
