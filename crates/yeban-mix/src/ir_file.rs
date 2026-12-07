//! 真实卷积 IR 文件导入：WAV/AIFF 读取 → 工程采样率 → 首波对齐 → 归一化 → 尾部淡出。
//!
//! 本模块属于**构造期文件 I/O**（控制线程），⛔ 不碰音频线程。它的产物
//! [`BakedImpulseResponse`] 是不可变帧数据，随后经 [`crate::convolution_of_baked`]
//! 进入既有 [`crate::ConvolutionPlan`] 参数面。
//!
//! 支持的是 IR 导入所需的最小封闭集合：RIFF/WAVE 的 PCM/float，以及 AIFF/AIFC
//! 的未压缩 PCM/float（`NONE` / `sowt` / `fl32` / `fl64`）。多声道文件只接受
//! 单声道或立体声；其他容器、压缩类型、位深和损坏块一律**响亮拒绝**。

use std::fmt;
use std::fs;
use std::path::Path;

use yeban_decode::resample_interleaved;

/// 单个 IR 文件字节上限（读取进内存之前与之后各判一次）。
pub const MAX_IR_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// 导出 IR 时长上限（秒）；超过即拒绝，不静默截断。
pub const MAX_IR_SECONDS: f64 = 30.0;
/// 首波阈值：相对峰值的 −26 dB（约 5%）。
const FIRST_WAVE_RELATIVE_THRESHOLD: f32 = 0.05;
/// 尾部淡出 5 ms。
const FADE_SECONDS_DIVISOR: u32 = 200;

/// 导入失败。全部是可显示的具体原因，⛔ 没有“静默回退到合成 IR”的分支。
#[derive(Debug, Clone, PartialEq)]
pub enum IrImportError {
    /// 文件读不了（权限、缺失等）。
    Io(String),
    /// 文件太大。
    TooLarge { bytes: u64, limit: u64 },
    /// 容器/编码不在支持集合内。
    Unsupported(String),
    /// 结构损坏（块越界、长度不自洽、缺必需块）。
    Malformed(String),
    /// 声道数不是 1 或 2。
    TooManyChannels(u16),
    /// 声明帧数为 0。
    Empty,
    /// 所有样本为零（没有可归一化的首波）。
    Silent,
    /// 烘焙后超过 [`MAX_IR_SECONDS`]。
    TooLong { seconds: f64, limit: f64 },
    /// 重采样失败。
    Resample(String),
}

impl fmt::Display for IrImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(reason) => write!(f, "IR 文件读取失败: {reason}"),
            Self::TooLarge { bytes, limit } => {
                write!(f, "IR 文件 {bytes} 字节超过上限 {limit}")
            }
            Self::Unsupported(reason) => write!(f, "IR 文件格式不受支持: {reason}"),
            Self::Malformed(reason) => write!(f, "IR 文件结构损坏: {reason}"),
            Self::TooManyChannels(channels) => {
                write!(f, "IR 文件有 {channels} 个声道，卷积只接受单声道或立体声")
            }
            Self::Empty => write!(f, "IR 文件没有音频帧"),
            Self::Silent => write!(f, "IR 文件全为零样本，无法对齐首波"),
            Self::TooLong { seconds, limit } => {
                write!(f, "IR 烘焙后 {seconds:.3} 秒，超过上限 {limit} 秒")
            }
            Self::Resample(reason) => write!(f, "IR 重采样失败: {reason}"),
        }
    }
}

impl std::error::Error for IrImportError {}

/// 已烘焙的真实 IR。左右声道等长；单声道时 `right` 为 `None`。
#[derive(Clone, Debug, PartialEq)]
pub struct BakedImpulseResponse {
    left: Vec<f32>,
    right: Option<Vec<f32>>,
    sample_rate: u32,
    source_channels: u16,
    source_frames: usize,
    trimmed_frames: usize,
}

impl BakedImpulseResponse {
    /// 左声道（单声道时即唯一声道）。
    #[must_use]
    pub fn left(&self) -> &[f32] {
        &self.left
    }
    /// 右声道（仅立体声文件）。
    #[must_use]
    pub fn right(&self) -> Option<&[f32]> {
        self.right.as_deref()
    }
    /// 烘焙后的工程采样率。
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    /// 源文件声道数（1 或 2）。
    #[must_use]
    pub const fn source_channels(&self) -> u16 {
        self.source_channels
    }
    /// 源文件声明帧数。
    #[must_use]
    pub const fn source_frames(&self) -> usize {
        self.source_frames
    }
    /// 首波对齐时从每个声道头部裁掉的输出帧数（重采样后计数）。
    #[must_use]
    pub const fn trimmed_frames(&self) -> usize {
        self.trimmed_frames
    }
    /// 烘焙后帧数。
    #[must_use]
    pub fn frames(&self) -> usize {
        self.left.len()
    }
    /// 内容指纹；与 `ConvolutionPlan::ir_hash` 同一 FNV-1a 64 规则。
    #[must_use]
    pub fn ir_hash(&self) -> u64 {
        match &self.right {
            Some(right) => crate::ir_fingerprint_two(&self.left, right),
            None => crate::ir_fingerprint(&self.left),
        }
    }
}

struct RawIr {
    channels: u16,
    sample_rate: u32,
    frames: usize,
    interleaved: Vec<f32>,
}

/// 读取并烘焙一条真实 IR 文件到 `sample_rate`（工程采样率）。
///
/// # Errors
///
/// 见 [`IrImportError`]。任何无法确定内容的输入都拒绝，⛔ 不静默回退合成 IR。
pub fn bake_impulse_response(
    path: impl AsRef<Path>,
    sample_rate: u32,
) -> Result<BakedImpulseResponse, IrImportError> {
    if sample_rate == 0 {
        return Err(IrImportError::Unsupported("工程采样率为 0".to_owned()));
    }
    let path = path.as_ref();
    let metadata = fs::metadata(path).map_err(|error| IrImportError::Io(error.to_string()))?;
    if metadata.len() > MAX_IR_FILE_BYTES {
        return Err(IrImportError::TooLarge {
            bytes: metadata.len(),
            limit: MAX_IR_FILE_BYTES,
        });
    }
    let bytes = fs::read(path).map_err(|error| IrImportError::Io(error.to_string()))?;
    if bytes.len() as u64 > MAX_IR_FILE_BYTES {
        return Err(IrImportError::TooLarge {
            bytes: bytes.len() as u64,
            limit: MAX_IR_FILE_BYTES,
        });
    }
    let raw = parse_ir(&bytes)?;
    bake_raw_ir(raw, sample_rate)
}

fn bake_raw_ir(mut raw: RawIr, sample_rate: u32) -> Result<BakedImpulseResponse, IrImportError> {
    if raw.interleaved.iter().any(|sample| !sample.is_finite()) {
        return Err(IrImportError::Malformed("IR 含 NaN 或无穷样本".to_owned()));
    }
    let source_seconds = raw.frames as f64 / f64::from(raw.sample_rate);
    if source_seconds > MAX_IR_SECONDS {
        return Err(IrImportError::TooLong {
            seconds: source_seconds,
            limit: MAX_IR_SECONDS,
        });
    }
    let channels = usize::from(raw.channels);
    if raw.sample_rate != sample_rate {
        raw.interleaved =
            resample_interleaved(&raw.interleaved, raw.channels, raw.sample_rate, sample_rate)
                .map_err(|error| IrImportError::Resample(error.to_string()))?;
    }
    if raw.interleaved.len() / channels == 0 {
        return Err(IrImportError::Empty);
    }
    // 首波对齐：重采样后把相对峰值 5% 以下的头部噪声/静音裁掉，
    // 使 sinc 的弱前振铃不把首波推离第 0 帧。
    let trimmed_frames = trim_leading(&mut raw.interleaved, channels)?;
    let frames = raw.interleaved.len() / channels;
    if frames == 0 {
        return Err(IrImportError::Empty);
    }
    normalize(&mut raw.interleaved);
    apply_tail_fade(&mut raw.interleaved, channels, frames, sample_rate);
    let seconds = frames as f64 / f64::from(sample_rate);
    if seconds > MAX_IR_SECONDS {
        return Err(IrImportError::TooLong {
            seconds,
            limit: MAX_IR_SECONDS,
        });
    }
    let mut left = Vec::with_capacity(frames);
    let mut right = (raw.channels == 2).then(|| Vec::with_capacity(frames));
    for frame in raw.interleaved.chunks_exact(channels) {
        left.push(frame[0]);
        if let Some(right) = &mut right {
            right.push(frame[1]);
        }
    }
    Ok(BakedImpulseResponse {
        left,
        right,
        sample_rate,
        source_channels: raw.channels,
        source_frames: raw.frames,
        trimmed_frames,
    })
}

fn trim_leading(interleaved: &mut Vec<f32>, channels: usize) -> Result<usize, IrImportError> {
    let frames = interleaved.len() / channels;
    let peak = interleaved
        .iter()
        .fold(0.0f32, |acc, value| acc.max(value.abs()));
    if peak == 0.0 {
        return Err(IrImportError::Silent);
    }
    let threshold = peak * FIRST_WAVE_RELATIVE_THRESHOLD;
    let first = (0..frames)
        .find(|&frame| {
            (0..channels).any(|channel| interleaved[frame * channels + channel].abs() >= threshold)
        })
        .unwrap_or(0);
    if first > 0 {
        interleaved.drain(0..first * channels);
    }
    Ok(first)
}

fn normalize(interleaved: &mut [f32]) {
    let peak = interleaved
        .iter()
        .fold(0.0f32, |acc, value| acc.max(value.abs()));
    if peak > 0.0 {
        let gain = 1.0 / peak;
        for sample in interleaved {
            *sample *= gain;
        }
    }
}

fn apply_tail_fade(interleaved: &mut [f32], channels: usize, frames: usize, sample_rate: u32) {
    let fade_frames = (sample_rate / FADE_SECONDS_DIVISOR).max(1) as usize;
    let fade_frames = fade_frames.min(frames / 2);
    if fade_frames == 0 {
        return;
    }
    for offset in 0..fade_frames {
        let t = offset as f32 / fade_frames as f32;
        let gain = 0.5 * (1.0 + libm::cosf(core::f32::consts::PI * t));
        let frame = frames - fade_frames + offset;
        for channel in 0..channels {
            interleaved[frame * channels + channel] *= gain;
        }
    }
    for channel in 0..channels {
        interleaved[(frames - 1) * channels + channel] = 0.0;
    }
}

fn parse_ir(bytes: &[u8]) -> Result<RawIr, IrImportError> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return parse_wav(bytes);
    }
    if bytes.len() >= 12
        && &bytes[0..4] == b"FORM"
        && (&bytes[8..12] == b"AIFF" || &bytes[8..12] == b"AIFC")
    {
        return parse_aiff(bytes);
    }
    Err(IrImportError::Unsupported(
        "只支持 RIFF/WAVE 与 AIFF/AIFC".to_owned(),
    ))
}

fn parse_wav(bytes: &[u8]) -> Result<RawIr, IrImportError> {
    #[derive(Clone, Copy)]
    struct Format {
        tag: u16,
        channels: u16,
        sample_rate: u32,
        bits: u16,
        block_align: u16,
    }
    let mut format: Option<Format> = None;
    let mut data: Option<(usize, usize)> = None;
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = le_u32(bytes, pos + 4)? as usize;
        let start = pos + 8;
        let end = start
            .checked_add(size)
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| IrImportError::Malformed("WAV 块越界".to_owned()))?;
        match id {
            b"fmt " => {
                if size < 16 {
                    return Err(IrImportError::Malformed("WAV fmt 块过短".to_owned()));
                }
                let mut tag = le_u16(bytes, start)?;
                if tag == 0xFFFE {
                    if size < 40 {
                        return Err(IrImportError::Malformed(
                            "WAV extensible fmt 块过短".to_owned(),
                        ));
                    }
                    tag = le_u16(bytes, start + 24)?;
                }
                format = Some(Format {
                    tag,
                    channels: le_u16(bytes, start + 2)?,
                    sample_rate: le_u32(bytes, start + 4)?,
                    bits: le_u16(bytes, start + 14)?,
                    block_align: le_u16(bytes, start + 12)?,
                });
            }
            b"data" => data = Some((start, end)),
            _ => {}
        }
        pos = end + (size & 1);
    }
    let format = format.ok_or_else(|| IrImportError::Malformed("WAV 缺少 fmt 块".to_owned()))?;
    let (start, end) =
        data.ok_or_else(|| IrImportError::Malformed("WAV 缺少 data 块".to_owned()))?;
    if !matches!(format.tag, 1 | 3) {
        return Err(IrImportError::Unsupported(format!(
            "WAV 编码 tag {}（只支持 PCM/float）",
            format.tag
        )));
    }
    if !matches!(format.channels, 1 | 2) {
        return Err(IrImportError::TooManyChannels(format.channels));
    }
    if format.sample_rate == 0 {
        return Err(IrImportError::Malformed("WAV 采样率为 0".to_owned()));
    }
    let bytes_per_sample = usize::from(format.bits / 8);
    let expected_align = usize::from(format.channels) * bytes_per_sample;
    if bytes_per_sample == 0 || usize::from(format.block_align) < expected_align {
        return Err(IrImportError::Malformed(
            "WAV 位深或 blockAlign 不自洽".to_owned(),
        ));
    }
    let data_len = end - start;
    let frames = data_len / usize::from(format.block_align);
    if frames == 0 {
        return Err(IrImportError::Empty);
    }
    let mut interleaved = Vec::with_capacity(frames * usize::from(format.channels));
    for frame in 0..frames {
        let base = start + frame * usize::from(format.block_align);
        for channel in 0..usize::from(format.channels) {
            let offset = base + channel * bytes_per_sample;
            let sample = match (format.tag, format.bits) {
                (1, 8) => (bytes[offset] as f32 - 128.0) / 128.0,
                (1, 16) => {
                    f32::from(i16::from_le_bytes([bytes[offset], bytes[offset + 1]])) / 32768.0
                }
                (1, 24) => {
                    let raw = i32::from_le_bytes([
                        bytes[offset],
                        bytes[offset + 1],
                        bytes[offset + 2],
                        0,
                    ]);
                    ((raw << 8) >> 8) as f32 / 8_388_608.0
                }
                (1, 32) => {
                    i32::from_le_bytes([
                        bytes[offset],
                        bytes[offset + 1],
                        bytes[offset + 2],
                        bytes[offset + 3],
                    ]) as f32
                        / 2_147_483_648.0
                }
                (3, 32) => f32::from_le_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                ]),
                (3, 64) => f64::from_le_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                    bytes[offset + 4],
                    bytes[offset + 5],
                    bytes[offset + 6],
                    bytes[offset + 7],
                ]) as f32,
                _ => {
                    return Err(IrImportError::Unsupported(format!(
                        "WAV PCM/float 位深 {}",
                        format.bits
                    )));
                }
            };
            interleaved.push(sample);
        }
    }
    Ok(RawIr {
        channels: format.channels,
        sample_rate: format.sample_rate,
        frames,
        interleaved,
    })
}

fn parse_aiff(bytes: &[u8]) -> Result<RawIr, IrImportError> {
    let aifc = &bytes[8..12] == b"AIFC";
    let mut channels = None;
    let mut sample_rate = None;
    let mut declared_frames = None;
    let mut bits = None;
    let mut compression: Option<[u8; 4]> = None;
    let mut sound: Option<(usize, usize)> = None;
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = be_u32(bytes, pos + 4)? as usize;
        let start = pos + 8;
        let end = start
            .checked_add(size)
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| IrImportError::Malformed("AIFF 块越界".to_owned()))?;
        match id {
            b"COMM" => {
                if size < 18 {
                    return Err(IrImportError::Malformed("AIFF COMM 块过短".to_owned()));
                }
                channels = Some(be_u16(bytes, start)?);
                declared_frames = Some(be_u32(bytes, start + 2)? as usize);
                bits = Some(be_u16(bytes, start + 6)?);
                sample_rate = Some(extended_80(bytes, start + 8)?);
                if aifc {
                    if size < 22 {
                        return Err(IrImportError::Malformed("AIFC COMM 块过短".to_owned()));
                    }
                    compression = Some([
                        bytes[start + 18],
                        bytes[start + 19],
                        bytes[start + 20],
                        bytes[start + 21],
                    ]);
                } else {
                    compression = Some(*b"NONE");
                }
            }
            b"SSND" => {
                if size < 8 {
                    return Err(IrImportError::Malformed("AIFF SSND 块过短".to_owned()));
                }
                let offset = be_u32(bytes, start)? as usize;
                let audio_start = start
                    .checked_add(8 + offset)
                    .filter(|&value| value <= end)
                    .ok_or_else(|| IrImportError::Malformed("AIFF SSND offset 越界".to_owned()))?;
                sound = Some((audio_start, end));
            }
            _ => {}
        }
        pos = end + (size & 1);
    }
    let channels = channels.ok_or_else(|| IrImportError::Malformed("AIFF 缺少 COMM".to_owned()))?;
    let sample_rate =
        sample_rate.ok_or_else(|| IrImportError::Malformed("AIFF 缺少采样率".to_owned()))?;
    let declared_frames =
        declared_frames.ok_or_else(|| IrImportError::Malformed("AIFF 缺少帧数".to_owned()))?;
    let bits = bits.ok_or_else(|| IrImportError::Malformed("AIFF 缺少位深".to_owned()))?;
    let (start, end) =
        sound.ok_or_else(|| IrImportError::Malformed("AIFF 缺少 SSND".to_owned()))?;
    if declared_frames == 0 {
        return Err(IrImportError::Empty);
    }
    if !matches!(channels, 1 | 2) {
        return Err(IrImportError::TooManyChannels(channels));
    }
    let compression = compression.unwrap_or(*b"NONE");
    if compression == *b"sowt" && bits != 16 {
        return Err(IrImportError::Unsupported(format!(
            "AIFC sowt 只支持 16 位，文件给 {bits} 位"
        )));
    }
    let bytes_per_sample = usize::from(bits / 8);
    let frame_bytes = usize::from(channels) * bytes_per_sample;
    if bytes_per_sample == 0 || end - start < declared_frames * frame_bytes {
        return Err(IrImportError::Malformed(
            "AIFF 声明的帧数与 SSND 长度不自洽".to_owned(),
        ));
    }
    let mut interleaved = Vec::with_capacity(declared_frames * usize::from(channels));
    for frame in 0..declared_frames {
        let base = start + frame * frame_bytes;
        for channel in 0..usize::from(channels) {
            let offset = base + channel * bytes_per_sample;
            let little = compression == *b"sowt";
            let sample = if compression == *b"NONE" || little {
                match bits {
                    8 if !little => f32::from(i8::from_be_bytes([bytes[offset]])) / 128.0,
                    16 if little => {
                        f32::from(i16::from_le_bytes([bytes[offset], bytes[offset + 1]])) / 32768.0
                    }
                    16 => {
                        f32::from(i16::from_be_bytes([bytes[offset], bytes[offset + 1]])) / 32768.0
                    }
                    24 => {
                        let raw = i32::from_be_bytes([
                            bytes[offset],
                            bytes[offset + 1],
                            bytes[offset + 2],
                            0,
                        ]);
                        ((raw << 8) >> 8) as f32 / 8_388_608.0
                    }
                    32 => {
                        i32::from_be_bytes([
                            bytes[offset],
                            bytes[offset + 1],
                            bytes[offset + 2],
                            bytes[offset + 3],
                        ]) as f32
                            / 2_147_483_648.0
                    }
                    _ => {
                        return Err(IrImportError::Unsupported(format!("AIFF PCM 位深 {bits}")));
                    }
                }
            } else if matches!(&compression, b"fl32" | b"FL32") && bits == 32 {
                f32::from_be_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                ])
            } else if matches!(&compression, b"fl64" | b"FL64") && bits == 64 {
                f64::from_be_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                    bytes[offset + 4],
                    bytes[offset + 5],
                    bytes[offset + 6],
                    bytes[offset + 7],
                ]) as f32
            } else {
                return Err(IrImportError::Unsupported(format!(
                    "AIFC 压缩类型 {:?}",
                    compression
                )));
            };
            interleaved.push(sample);
        }
    }
    Ok(RawIr {
        channels,
        sample_rate,
        frames: declared_frames,
        interleaved,
    })
}

fn extended_80(bytes: &[u8], offset: usize) -> Result<u32, IrImportError> {
    let raw = bytes
        .get(offset..offset + 10)
        .ok_or_else(|| IrImportError::Malformed("AIFF 采样率越界".to_owned()))?;
    let sign = if raw[0] & 0x80 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from(raw[0] & 0x7f) * 256 + i32::from(raw[1]) - 16383;
    let mantissa = u64::from_be_bytes([
        raw[2], raw[3], raw[4], raw[5], raw[6], raw[7], raw[8], raw[9],
    ]);
    if mantissa == 0 {
        return Err(IrImportError::Malformed("AIFF 采样率为 0".to_owned()));
    }
    let value = sign * (mantissa as f64) * 2f64.powi(exponent - 63);
    let rounded = value.round();
    if !rounded.is_finite() || rounded <= 0.0 || rounded > 768_000.0 {
        return Err(IrImportError::Malformed(format!(
            "AIFF 采样率 {value} 超出 1..=768000"
        )));
    }
    Ok(rounded as u32)
}

fn le_u16(bytes: &[u8], offset: usize) -> Result<u16, IrImportError> {
    let pair = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| IrImportError::Malformed("WAV 字段越界".to_owned()))?;
    Ok(u16::from_le_bytes([pair[0], pair[1]]))
}

fn le_u32(bytes: &[u8], offset: usize) -> Result<u32, IrImportError> {
    let quad = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| IrImportError::Malformed("WAV 字段越界".to_owned()))?;
    Ok(u32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]))
}

fn be_u16(bytes: &[u8], offset: usize) -> Result<u16, IrImportError> {
    let pair = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| IrImportError::Malformed("AIFF 字段越界".to_owned()))?;
    Ok(u16::from_be_bytes([pair[0], pair[1]]))
}

fn be_u32(bytes: &[u8], offset: usize) -> Result<u32, IrImportError> {
    let quad = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| IrImportError::Malformed("AIFF 字段越界".to_owned()))?;
    Ok(u32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]))
}
