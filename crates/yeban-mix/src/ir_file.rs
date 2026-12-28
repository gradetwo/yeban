//! 真实卷积 IR 文件导入：WAV/AIFF 读取 → 工程采样率 → 首波对齐 → 归一化 → 尾部淡出。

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
    TooLarge {
        /// 实际字节数。
        bytes: u64,
        /// 上限（[`MAX_IR_FILE_BYTES`]）。
        limit: u64,
    },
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
    TooLong {
        /// 烘焙后实际秒数。
        seconds: f64,
        /// 上限秒数（[`MAX_IR_SECONDS`]）。
        limit: f64,
    },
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
    left: std::sync::Arc<[f32]>,
    right: Option<std::sync::Arc<[f32]>>,
    ir_hash: u64,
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
    /// 左声道共享只读句柄（零拷贝构造 `ConvolutionPlan`）。
    #[must_use]
    pub fn left_arc(&self) -> std::sync::Arc<[f32]> {
        std::sync::Arc::clone(&self.left)
    }
    /// 右声道（仅立体声文件）。
    #[must_use]
    pub fn right(&self) -> Option<&[f32]> {
        self.right.as_deref()
    }
    /// 右声道共享只读句柄（零拷贝构造 `ConvolutionPlan`）。
    #[must_use]
    pub fn right_arc(&self) -> Option<std::sync::Arc<[f32]>> {
        self.right.as_ref().map(std::sync::Arc::clone)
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
    pub const fn ir_hash(&self) -> u64 {
        self.ir_hash
    }
}

struct RawIr {
    channels: u16,
    sample_rate: u32,
    frames: usize,
    interleaved: Vec<f32>,
    guaranteed_finite: bool,
}

/// 读取并烘焙一条真实 IR 文件到 `sample_rate`（工程采样率）。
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
    bake_impulse_response_bytes(&bytes, sample_rate)
}

/// 从**内存字节**烘焙一条真实 IR（P1 真实 IR）。
///
/// 与 [`bake_impulse_response`] 共用解析与烘焙逻辑，但直接吃 WAV/AIFF 字节，
/// 供工程资产（`.yeban` ZIP 内的 `assets/<hash>`）按哈希解析后烘焙。
pub fn bake_impulse_response_bytes(
    bytes: &[u8],
    sample_rate: u32,
) -> Result<BakedImpulseResponse, IrImportError> {
    if sample_rate == 0 {
        return Err(IrImportError::Unsupported("工程采样率为 0".to_owned()));
    }
    if bytes.len() as u64 > MAX_IR_FILE_BYTES {
        return Err(IrImportError::TooLarge {
            bytes: bytes.len() as u64,
            limit: MAX_IR_FILE_BYTES,
        });
    }
    let raw = parse_ir(bytes)?;
    bake_raw_ir(raw, sample_rate)
}

fn max_abs_and_finite(samples: &[f32], check_finite: bool) -> Result<f32, IrImportError> {
    let (chunks, rem) = samples.as_chunks::<4>();
    let mut m0 = 0.0f32;
    let mut m1 = 0.0f32;
    let mut m2 = 0.0f32;
    let mut m3 = 0.0f32;
    if check_finite {
        for c in chunks {
            let (a0, a1, a2, a3) = (c[0].abs(), c[1].abs(), c[2].abs(), c[3].abs());
            if !(a0.is_finite() && a1.is_finite() && a2.is_finite() && a3.is_finite()) {
                return Err(IrImportError::Malformed("IR 含 NaN 或无穷样本".to_owned()));
            }
            m0 = m0.max(a0);
            m1 = m1.max(a1);
            m2 = m2.max(a2);
            m3 = m3.max(a3);
        }
        let mut peak = m0.max(m1).max(m2).max(m3);
        for &v in rem {
            let a = v.abs();
            if !a.is_finite() {
                return Err(IrImportError::Malformed("IR 含 NaN 或无穷样本".to_owned()));
            }
            peak = peak.max(a);
        }
        Ok(peak)
    } else {
        for c in chunks {
            m0 = m0.max(c[0].abs());
            m1 = m1.max(c[1].abs());
            m2 = m2.max(c[2].abs());
            m3 = m3.max(c[3].abs());
        }
        let mut peak = m0.max(m1).max(m2).max(m3);
        for &v in rem {
            peak = peak.max(v.abs());
        }
        Ok(peak)
    }
}

fn bake_raw_ir(mut raw: RawIr, sample_rate: u32) -> Result<BakedImpulseResponse, IrImportError> {
    let needs_resample = raw.sample_rate != sample_rate;
    if needs_resample
        && !raw.guaranteed_finite
        && raw.interleaved.iter().any(|sample| !sample.is_finite())
    {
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
    if needs_resample {
        raw.interleaved =
            resample_interleaved(&raw.interleaved, raw.channels, raw.sample_rate, sample_rate)
                .map_err(|error| IrImportError::Resample(error.to_string()))?;
    }
    let total_frames = raw.interleaved.len() / channels;
    if total_frames == 0 {
        return Err(IrImportError::Empty);
    }

    // 单遍完成有限性校验（仅未重采样且来自浮点容器时需要）与全局峰值扫描；
    // 被裁掉的首波前缀全部严格小于 peak * 0.05 < peak，因此裁剪后峰值与全局峰值必然相同。
    let peak = max_abs_and_finite(&raw.interleaved, !needs_resample && !raw.guaranteed_finite)?;
    if peak == 0.0 {
        return Err(IrImportError::Silent);
    }

    let threshold = peak * FIRST_WAVE_RELATIVE_THRESHOLD;
    let trimmed_frames = if channels == 1 {
        raw.interleaved
            .iter()
            .position(|&s| s.abs() >= threshold)
            .unwrap_or(0)
    } else {
        raw.interleaved
            .as_chunks::<2>()
            .0
            .iter()
            .position(|frame| frame[0].abs() >= threshold || frame[1].abs() >= threshold)
            .unwrap_or(0)
    };
    let frames = total_frames - trimmed_frames;
    if frames == 0 {
        return Err(IrImportError::Empty);
    }
    let seconds = frames as f64 / f64::from(sample_rate);
    if seconds > MAX_IR_SECONDS {
        return Err(IrImportError::TooLong {
            seconds,
            limit: MAX_IR_SECONDS,
        });
    }

    let gain = 1.0 / peak;
    let (mut left, mut right) = if channels == 1 {
        let mut mono = if trimmed_frames == 0 {
            // 零裁剪单声道直接复用 raw.interleaved，免去一次整段分配与拷贝。
            raw.interleaved
        } else {
            raw.interleaved[trimmed_frames..].to_vec()
        };
        for sample in &mut mono {
            *sample *= gain;
        }
        (mono, None)
    } else {
        let active = &raw.interleaved[trimmed_frames * 2..];
        let mut l = Vec::with_capacity(frames);
        let mut r = Vec::with_capacity(frames);
        for frame in active.as_chunks::<2>().0 {
            l.push(frame[0] * gain);
            r.push(frame[1] * gain);
        }
        (l, Some(r))
    };

    apply_tail_fade_planar(&mut left, right.as_deref_mut(), sample_rate);

    let ir_hash = match &right {
        Some(right) => crate::ir_fingerprint_two(&left, right),
        None => crate::ir_fingerprint(&left),
    };
    Ok(BakedImpulseResponse {
        left: std::sync::Arc::from(left),
        right: right.map(std::sync::Arc::from),
        ir_hash,
        sample_rate,
        source_channels: raw.channels,
        source_frames: raw.frames,
        trimmed_frames,
    })
}

fn apply_tail_fade_planar(left: &mut [f32], right: Option<&mut [f32]>, sample_rate: u32) {
    let frames = left.len();
    let fade_frames = (sample_rate / FADE_SECONDS_DIVISOR).max(1) as usize;
    let fade_frames = fade_frames.min(frames / 2);
    if fade_frames == 0 {
        return;
    }
    let tail_start = frames - fade_frames;
    let left_tail = &mut left[tail_start..];
    if let Some(right) = right {
        let right_tail = &mut right[tail_start..];
        for offset in 0..fade_frames {
            let t = offset as f32 / fade_frames as f32;
            let gain = 0.5 * (1.0 + libm::cosf(core::f32::consts::PI * t));
            left_tail[offset] *= gain;
            right_tail[offset] *= gain;
        }
        left[frames - 1] = 0.0;
        right[frames - 1] = 0.0;
    } else {
        for (offset, sample) in left_tail.iter_mut().enumerate() {
            let t = offset as f32 / fade_frames as f32;
            let gain = 0.5 * (1.0 + libm::cosf(core::f32::consts::PI * t));
            *sample *= gain;
        }
        left[frames - 1] = 0.0;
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
    const INV_128: f32 = 1.0 / 128.0;
    const INV_32768: f32 = 1.0 / 32_768.0;
    const INV_8388608: f32 = 1.0 / 8_388_608.0;
    const INV_2147483648: f32 = 1.0 / 2_147_483_648.0;

    let channels = usize::from(format.channels);
    let block_align = usize::from(format.block_align);
    let total_samples = frames * channels;
    let mut interleaved = Vec::with_capacity(total_samples);
    let guaranteed_finite = format.tag == 1;

    if block_align == expected_align {
        let pcm = &bytes[start..start + frames * expected_align];
        match (format.tag, format.bits) {
            (1, 8) => {
                for &b in pcm {
                    interleaved.push((b as f32 - 128.0) * INV_128);
                }
            }
            (1, 16) => {
                for &c in pcm.as_chunks::<2>().0 {
                    interleaved.push(f32::from(i16::from_le_bytes(c)) * INV_32768);
                }
            }
            (1, 24) => {
                for &c in pcm.as_chunks::<3>().0 {
                    let raw = i32::from_le_bytes([c[0], c[1], c[2], 0]);
                    interleaved.push(((raw << 8) >> 8) as f32 * INV_8388608);
                }
            }
            (1, 32) => {
                for &c in pcm.as_chunks::<4>().0 {
                    interleaved.push(i32::from_le_bytes(c) as f32 * INV_2147483648);
                }
            }
            (3, 32) => {
                for &c in pcm.as_chunks::<4>().0 {
                    interleaved.push(f32::from_le_bytes(c));
                }
            }
            (3, 64) => {
                for &c in pcm.as_chunks::<8>().0 {
                    interleaved.push(f64::from_le_bytes(c) as f32);
                }
            }
            _ => {
                return Err(IrImportError::Unsupported(format!(
                    "WAV PCM/float 位深 {}",
                    format.bits
                )));
            }
        }
    } else {
        let pcm = &bytes[start..start + frames * block_align];
        match (format.tag, format.bits) {
            (1, 8) => {
                for frame in pcm.chunks_exact(block_align) {
                    for &b in &frame[..channels] {
                        interleaved.push((b as f32 - 128.0) * INV_128);
                    }
                }
            }
            (1, 16) => {
                for frame in pcm.chunks_exact(block_align) {
                    for &c in frame[..expected_align].as_chunks::<2>().0 {
                        interleaved.push(f32::from(i16::from_le_bytes(c)) * INV_32768);
                    }
                }
            }
            (1, 24) => {
                for frame in pcm.chunks_exact(block_align) {
                    for &c in frame[..expected_align].as_chunks::<3>().0 {
                        let raw = i32::from_le_bytes([c[0], c[1], c[2], 0]);
                        interleaved.push(((raw << 8) >> 8) as f32 * INV_8388608);
                    }
                }
            }
            (1, 32) => {
                for frame in pcm.chunks_exact(block_align) {
                    for &c in frame[..expected_align].as_chunks::<4>().0 {
                        interleaved.push(i32::from_le_bytes(c) as f32 * INV_2147483648);
                    }
                }
            }
            (3, 32) => {
                for frame in pcm.chunks_exact(block_align) {
                    for &c in frame[..expected_align].as_chunks::<4>().0 {
                        interleaved.push(f32::from_le_bytes(c));
                    }
                }
            }
            (3, 64) => {
                for frame in pcm.chunks_exact(block_align) {
                    for &c in frame[..expected_align].as_chunks::<8>().0 {
                        interleaved.push(f64::from_le_bytes(c) as f32);
                    }
                }
            }
            _ => {
                return Err(IrImportError::Unsupported(format!(
                    "WAV PCM/float 位深 {}",
                    format.bits
                )));
            }
        }
    }
    Ok(RawIr {
        channels: format.channels,
        sample_rate: format.sample_rate,
        frames,
        interleaved,
        guaranteed_finite,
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
    const INV_128: f32 = 1.0 / 128.0;
    const INV_32768: f32 = 1.0 / 32_768.0;
    const INV_8388608: f32 = 1.0 / 8_388_608.0;
    const INV_2147483648: f32 = 1.0 / 2_147_483_648.0;

    let pcm = &bytes[start..start + declared_frames * frame_bytes];
    let mut interleaved = Vec::with_capacity(declared_frames * usize::from(channels));
    let little = compression == *b"sowt";
    let guaranteed_finite = if compression == *b"NONE" || little {
        match bits {
            8 if !little => {
                for &b in pcm {
                    interleaved.push(f32::from(i8::from_be_bytes([b])) * INV_128);
                }
            }
            16 if little => {
                for &c in pcm.as_chunks::<2>().0 {
                    interleaved.push(f32::from(i16::from_le_bytes(c)) * INV_32768);
                }
            }
            16 => {
                for &c in pcm.as_chunks::<2>().0 {
                    interleaved.push(f32::from(i16::from_be_bytes(c)) * INV_32768);
                }
            }
            24 => {
                for &c in pcm.as_chunks::<3>().0 {
                    let raw = i32::from_be_bytes([c[0], c[1], c[2], 0]);
                    interleaved.push(((raw << 8) >> 8) as f32 * INV_8388608);
                }
            }
            32 => {
                for &c in pcm.as_chunks::<4>().0 {
                    interleaved.push(i32::from_be_bytes(c) as f32 * INV_2147483648);
                }
            }
            _ => {
                return Err(IrImportError::Unsupported(format!("AIFF PCM 位深 {bits}")));
            }
        }
        true
    } else if matches!(&compression, b"fl32" | b"FL32") && bits == 32 {
        for &c in pcm.as_chunks::<4>().0 {
            interleaved.push(f32::from_be_bytes(c));
        }
        false
    } else if matches!(&compression, b"fl64" | b"FL64") && bits == 64 {
        for &c in pcm.as_chunks::<8>().0 {
            interleaved.push(f64::from_be_bytes(c) as f32);
        }
        false
    } else {
        return Err(IrImportError::Unsupported(format!(
            "AIFC 压缩类型 {:?}",
            compression
        )));
    };
    Ok(RawIr {
        channels,
        sample_rate,
        frames: declared_frames,
        interleaved,
        guaranteed_finite,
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

/// 解析内置 `assets/ir/<slug>.wav` 真实脉冲响应字节（`ir_asset = "ir:<slug>"`）。
///
/// 仅接受以 `"ir:"` 开头且 slug 只含 `[a-z0-9-]` 的安全标识，防止路径穿越；
/// 依次探测当前工作目录、可执行文件祖先目录与 `CARGO_MANIFEST_DIR` 祖先目录。
#[must_use]
pub fn resolve_builtin_ir_bytes(ir_id: &str) -> Option<Vec<u8>> {
    let slug = ir_id.strip_prefix("ir:")?;
    if slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    let rel = format!("assets/ir/{slug}.wav");
    if let Ok(bytes) = std::fs::read(&rel) {
        return Some(bytes);
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            let candidate = ancestor.join(&rel);
            if let Ok(bytes) = std::fs::read(&candidate) {
                return Some(bytes);
            }
        }
    }
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for ancestor in manifest_root.ancestors() {
        let candidate = ancestor.join(&rel);
        if let Ok(bytes) = std::fs::read(&candidate) {
            return Some(bytes);
        }
    }
    None
}

/// 解析外置 WAV/AIFF 脉冲响应文件字节（绝对路径，或相对于 `base_dir` 的安全路径；上限 16 MiB）。
///
/// 仅接受 `.wav` / `.aif` / `.aiff` 扩展名且不含 NUL 或 `..` 路径穿越段；
/// 内置 `ir:<slug>` 请走 [`resolve_builtin_ir_bytes`]。
#[must_use]
pub fn resolve_external_ir_bytes(spec: &str, base_dir: Option<&Path>) -> Option<Vec<u8>> {
    const MAX_EXTERNAL_IR_BYTES: u64 = 16 * 1024 * 1024;
    if spec.is_empty() || spec.starts_with("ir:") || spec.contains('\0') {
        return None;
    }
    let raw_path = Path::new(spec);
    if raw_path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let is_audio_ir = raw_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("wav")
                || ext.eq_ignore_ascii_case("aif")
                || ext.eq_ignore_ascii_case("aiff")
        });
    if !is_audio_ir {
        return None;
    }
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else if let Some(dir) = base_dir {
        dir.join(raw_path)
    } else {
        raw_path.to_path_buf()
    };
    let meta = std::fs::metadata(&candidate).ok()?;
    if !meta.is_file() || meta.len() > MAX_EXTERNAL_IR_BYTES {
        return None;
    }
    std::fs::read(&candidate).ok()
}

fn is_immutable_ir_key(ir_id: &str) -> bool {
    ir_id.starts_with("ir:") || (ir_id.len() == 64 && ir_id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn external_ir_cache_key(spec: &str, sample_rate: u32) -> Option<(String, u64, u128, u32)> {
    let raw_path = Path::new(spec);
    if !raw_path.is_absolute()
        || raw_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let meta = fs::metadata(raw_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some((spec.to_owned(), meta.len(), mtime_nanos, sample_rate))
}

type CabIrTaps = [f32; yeban_dsp::amp_cab::CAB_IR_TAPS];
type ExtIrKey = (String, u64, u128, u32);
type ImmutableIrCache =
    std::sync::Mutex<std::collections::BTreeMap<(String, u32), BakedImpulseResponse>>;
type ExtIrCache = std::sync::Mutex<std::collections::BTreeMap<ExtIrKey, BakedImpulseResponse>>;
type ImmutableCabCache = std::sync::Mutex<std::collections::BTreeMap<(String, u32), CabIrTaps>>;
type ExtCabCache = std::sync::Mutex<std::collections::BTreeMap<ExtIrKey, CabIrTaps>>;

/// 缓存烘焙的卷积 IR（内置 `ir:` / 64 位十六进制 CAS 资产按不可变键缓存；
/// 绝对路径外置文件校验 `(len, mtime_nanos)`，修改后自动失效）。
pub(crate) fn bake_cached_ir(
    ir_id: &str,
    sample_rate: u32,
    ir_resolver: impl Fn(&str) -> Option<Vec<u8>>,
) -> Option<BakedImpulseResponse> {
    const MAX_BAKED_IR_CACHE_ENTRIES: usize = 64;
    static IMMUTABLE_CACHE: std::sync::OnceLock<ImmutableIrCache> = std::sync::OnceLock::new();
    static EXT_CACHE: std::sync::OnceLock<ExtIrCache> = std::sync::OnceLock::new();

    if is_immutable_ir_key(ir_id) {
        let key = (ir_id.to_owned(), sample_rate);
        let cache = IMMUTABLE_CACHE
            .get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
        if let Ok(guard) = cache.lock()
            && let Some(hit) = guard.get(&key)
        {
            return Some(hit.clone());
        }
        let bytes = ir_resolver(ir_id).or_else(|| resolve_builtin_ir_bytes(ir_id))?;
        let baked = bake_impulse_response_bytes(&bytes, sample_rate).ok()?;
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= MAX_BAKED_IR_CACHE_ENTRIES && !guard.contains_key(&key) {
                guard.clear();
            }
            guard.insert(key, baked.clone());
        }
        return Some(baked);
    }

    if let Some(ext_key) = external_ir_cache_key(ir_id, sample_rate) {
        let cache =
            EXT_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
        if let Ok(guard) = cache.lock()
            && let Some(hit) = guard.get(&ext_key)
        {
            return Some(hit.clone());
        }
        let bytes = ir_resolver(ir_id).or_else(|| resolve_external_ir_bytes(ir_id, None))?;
        let baked = bake_impulse_response_bytes(&bytes, sample_rate).ok()?;
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= MAX_BAKED_IR_CACHE_ENTRIES && !guard.contains_key(&ext_key) {
                guard.clear();
            }
            guard.insert(ext_key, baked.clone());
        }
        return Some(baked);
    }

    let bytes = ir_resolver(ir_id)
        .or_else(|| resolve_builtin_ir_bytes(ir_id))
        .or_else(|| resolve_external_ir_bytes(ir_id, None))?;
    bake_impulse_response_bytes(&bytes, sample_rate).ok()
}

/// 缓存烘焙的 128 抽头箱体 FIR IR（失效规则同 [`bake_cached_ir`]）。
pub(crate) fn bake_cached_cab_ir(
    ir_id: &str,
    sample_rate: u32,
    ir_resolver: impl Fn(&str) -> Option<Vec<u8>>,
) -> Option<CabIrTaps> {
    const MAX_CAB_IR_CACHE_ENTRIES: usize = 64;
    static IMMUTABLE_CACHE: std::sync::OnceLock<ImmutableCabCache> = std::sync::OnceLock::new();
    static EXT_CACHE: std::sync::OnceLock<ExtCabCache> = std::sync::OnceLock::new();

    if is_immutable_ir_key(ir_id) {
        let key = (ir_id.to_owned(), sample_rate);
        let cache = IMMUTABLE_CACHE
            .get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
        if let Ok(guard) = cache.lock()
            && let Some(&hit) = guard.get(&key)
        {
            return Some(hit);
        }
        let bytes = ir_resolver(ir_id).or_else(|| resolve_builtin_ir_bytes(ir_id))?;
        let taps = bake_cab_ir_bytes(&bytes, sample_rate).ok()?;
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= MAX_CAB_IR_CACHE_ENTRIES && !guard.contains_key(&key) {
                guard.clear();
            }
            guard.insert(key, taps);
        }
        return Some(taps);
    }

    if let Some(ext_key) = external_ir_cache_key(ir_id, sample_rate) {
        let cache =
            EXT_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
        if let Ok(guard) = cache.lock()
            && let Some(&hit) = guard.get(&ext_key)
        {
            return Some(hit);
        }
        let bytes = ir_resolver(ir_id).or_else(|| resolve_external_ir_bytes(ir_id, None))?;
        let taps = bake_cab_ir_bytes(&bytes, sample_rate).ok()?;
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= MAX_CAB_IR_CACHE_ENTRIES && !guard.contains_key(&ext_key) {
                guard.clear();
            }
            guard.insert(ext_key, taps);
        }
        return Some(taps);
    }

    let bytes = ir_resolver(ir_id)
        .or_else(|| resolve_builtin_ir_bytes(ir_id))
        .or_else(|| resolve_external_ir_bytes(ir_id, None))?;
    bake_cab_ir_bytes(&bytes, sample_rate).ok()
}

/// 从 WAV/AIFF 字节烘焙 128 抽头吉他/贝斯箱体 FIR IR（自动重采样到 `sample_rate`）。
///
/// 立体声输入取左右平均单声道；自动裁去首部低于峰值的 `-60 dB` 静音，末尾 16 样本施以
/// 余弦平滑窗，并按 L2 能量归一化到 `1.0` 以保持与内置箱体一致的响度。
pub fn bake_cab_ir_bytes(
    bytes: &[u8],
    sample_rate: u32,
) -> Result<[f32; yeban_dsp::amp_cab::CAB_IR_TAPS], IrImportError> {
    let baked = bake_impulse_response_bytes(bytes, sample_rate)?;
    let frames = baked.frames();
    let mono: Vec<f32> = match baked.right() {
        Some(right) => baked
            .left()
            .iter()
            .zip(right.iter())
            .map(|(&l, &r)| 0.5 * (l + r))
            .collect(),
        None => baked.left().to_vec(),
    };
    let peak = mono.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
    if peak <= 1e-9 {
        return Err(IrImportError::Malformed("cabinet IR is silent".to_owned()));
    }
    let thresh = peak * 1e-3;
    let start = mono
        .iter()
        .position(|&v| v.abs() >= thresh)
        .unwrap_or(0)
        .min(frames.saturating_sub(1));
    let mut taps = [0.0_f32; yeban_dsp::amp_cab::CAB_IR_TAPS];
    let copy_len = (frames - start).min(taps.len());
    taps[..copy_len].copy_from_slice(&mono[start..start + copy_len]);
    let fade = 16.min(copy_len);
    for i in 0..fade {
        let idx = copy_len - fade + i;
        let phase = core::f32::consts::PI * ((i + 1) as f32) / (fade as f32);
        taps[idx] *= 0.5 * (1.0 + phase.cos());
    }
    let energy: f32 = taps.iter().map(|&v| v * v).sum();
    if energy <= 1e-12 {
        return Err(IrImportError::Malformed(
            "cabinet IR energy is too low".to_owned(),
        ));
    }
    let norm = 1.0 / energy.sqrt();
    for s in &mut taps {
        *s *= norm;
    }
    Ok(taps)
}
