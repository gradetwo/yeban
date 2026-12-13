//! 不可变资产：解码结果、内容寻址与 `yeban-model` 的对接。

use std::io::Read;
use std::path::Path;

use yeban_model::{AssetHash, AssetHasher, AssetMetadata, BitDepth, MediaKind};

use crate::decode::{self, DecodeOptions};
use crate::duration::Reconciliation;
use crate::error::{DecodeError, DecodeResult};
use crate::limits;

/// 解码器实际产出的样本格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmFormat {
    /// 8-bit 无符号整数。
    U8,
    /// 16-bit 无符号整数。
    U16,
    /// 24-bit 无符号整数。
    U24,
    /// 32-bit 无符号整数。
    U32,
    /// 8-bit 有符号整数。
    S8,
    /// 16-bit 有符号整数。
    S16,
    /// 24-bit 有符号整数。
    S24,
    /// 32-bit 有符号整数。
    S32,
    /// 32-bit IEEE 754 浮点。
    F32,
    /// 64-bit IEEE 754 浮点。
    F64,
}

impl PcmFormat {
    /// 由 symphonia 的通用音频缓冲判定实际样本格式。
    #[must_use]
    pub fn from_buffer(buffer: &symphonia::core::audio::GenericAudioBufferRef<'_>) -> Self {
        use symphonia::core::audio::GenericAudioBufferRef as B;
        match buffer {
            B::U8(_) => Self::U8,
            B::U16(_) => Self::U16,
            B::U24(_) => Self::U24,
            B::U32(_) => Self::U32,
            B::S8(_) => Self::S8,
            B::S16(_) => Self::S16,
            B::S24(_) => Self::S24,
            B::S32(_) => Self::S32,
            B::F32(_) => Self::F32,
            B::F64(_) => Self::F64,
        }
    }

    /// 每个样本的位数。
    #[must_use]
    pub fn bit_depth(self) -> u16 {
        match self {
            Self::U8 | Self::S8 => 8,
            Self::U16 | Self::S16 => 16,
            Self::U24 | Self::S24 => 24,
            Self::U32 | Self::S32 | Self::F32 => 32,
            Self::F64 => 64,
        }
    }

    /// 是否为浮点样本格式。
    #[must_use]
    pub fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    /// 映射到 `yeban-model` 的 [`BitDepth`]。
    #[must_use]
    pub fn model_bit_depth(self) -> Option<BitDepth> {
        match self {
            Self::S16 => Some(BitDepth::Int16),
            Self::S24 => Some(BitDepth::Int24),
            Self::F32 => Some(BitDepth::Float32),
            Self::U8 | Self::U16 | Self::U24 | Self::U32 | Self::S8 | Self::S32 | Self::F64 => None,
        }
    }
}

/// 容器标签里**可直接透传**的三项资产元数据。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecodeTags {
    /// 容器标签里的标题（`TrackTitle`）。
    pub title: Option<String>,
    /// 容器标签里的艺术家（`Artist`）。
    pub artist: Option<String>,
    /// WAV `smpl` 第一个 loop 的起点（帧，半开区间）。
    pub loop_start_frames: Option<u64>,
    /// WAV `smpl` 第一个 loop 的终点（帧，半开区间；已把含端点的 `dwEnd` +1）。
    pub loop_end_frames: Option<u64>,
}

impl DecodeTags {
    /// 循环点（半开区间）；只有两端都存在且 `end > start` 时才算一个有效窗口。
    #[must_use]
    pub fn loop_points(&self) -> Option<(u64, u64)> {
        let start = self.loop_start_frames?;
        let end = self.loop_end_frames?;
        (end > start).then_some((start, end))
    }
}

/// 一次解码得到的事实（不含样本本身）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeFacts {
    /// 声道数（由每个解码缓冲的平面数确定）。
    pub channels: u16,
    /// 采样率 (Hz)。
    pub sample_rate: u32,
    /// 解码器实际产出的样本格式。
    pub pcm_format: PcmFormat,
    /// 容器/解码器**声明**的位深（可能与实际不同，仅供对账与展示）。
    pub declared_bit_depth: Option<u16>,
    /// 容器声明的总帧数（`None` 表示未上报）。
    pub declared_frames: Option<u64>,
    /// 容器上报的编码器前置延迟帧数（记录在事实里；裁剪口径见 [`DecodedAsset::encoder_trim_span`]）。
    pub encoder_delay_frames: Option<u32>,
    /// 容器上报的编码器尾部填充帧数（记录在事实里；裁剪口径见 [`DecodedAsset::encoder_trim_span`]）。
    pub encoder_padding_frames: Option<u32>,
    /// 声明帧数与解出帧数的对账结论 [ARCH-DET-001]。
    pub duration: Reconciliation,
    /// 容器标签里可透传的标题、艺术家与循环点。
    pub tags: DecodeTags,
}

/// 解码后的不可变资产。
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAsset {
    facts: DecodeFacts,
    samples: Vec<f32>,
}

/// `pcm_hash` 的域分隔前缀（改它等于改摘要口径，必须同时改 notes 与判据）。
const PCM_HASH_DOMAIN: &[u8] = b"yeban.pcm.f32le.v1";

/// [`hash_reader`] 一次从流里读入的字节数：64 KiB。
const HASH_BUFFER_BYTES: usize = 64 * 1024;

/// `pcm_hash` 一次编码进暂存缓冲的样本数上限。
const PCM_HASH_CHUNK_SAMPLES: usize = 256;

/// 暂存缓冲的字节数（= [`PCM_HASH_CHUNK_SAMPLES`] × 4）。
const PCM_HASH_STAGING_BYTES: usize = PCM_HASH_CHUNK_SAMPLES * 4;

impl DecodedAsset {
    /// 由解码器构造（crate 内部唯一入口，避免外部拼出一个自相矛盾的资产）。
    pub(crate) fn new(facts: DecodeFacts, samples: Vec<f32>) -> Self {
        Self { facts, samples }
    }

    /// 解码事实。
    #[must_use]
    pub fn facts(&self) -> &DecodeFacts {
        &self.facts
    }

    /// 容器标签里的标题、艺术家与循环点。
    #[must_use]
    pub fn tags(&self) -> &DecodeTags {
        &self.facts.tags
    }

    /// 编码器延迟／填充的**唯一**裁剪区间 `[from, to)`（帧）。
    #[must_use]
    pub fn encoder_trim_span(&self) -> Option<(u64, u64)> {
        crate::trim::trim_span(
            self.frame_count(),
            self.facts.encoder_delay_frames,
            self.facts.encoder_padding_frames,
        )
    }

    /// 容器标签里的标题。
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.facts.tags.title.as_deref()
    }

    /// 容器标签里的艺术家。
    #[must_use]
    pub fn artist(&self) -> Option<&str> {
        self.facts.tags.artist.as_deref()
    }

    /// 容器标签里第一个 loop 的半开窗口 `[start, end)`（帧）。
    #[must_use]
    pub fn loop_points(&self) -> Option<(u64, u64)> {
        self.facts.tags.loop_points()
    }

    /// 声道数。
    #[must_use]
    pub fn channels(&self) -> u16 {
        self.facts.channels
    }

    /// 采样率 (Hz)。
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.facts.sample_rate
    }

    /// 解码器实际产出的样本格式。
    #[must_use]
    pub fn pcm_format(&self) -> PcmFormat {
        self.facts.pcm_format
    }

    /// 交织 `f32` 样本（只读）。
    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// 交出交织 `f32` 样本所有权（零拷贝转移，免 46 MB 级 `to_vec()` 克隆）。
    #[must_use]
    pub fn into_samples(self) -> Vec<f32> {
        self.samples
    }

    /// 帧数（每声道的采样数）。
    #[must_use]
    pub fn frame_count(&self) -> u64 {
        if self.facts.channels == 0 {
            return 0;
        }
        u64::try_from(self.samples.len() / usize::from(self.facts.channels)).unwrap_or(u64::MAX)
    }

    /// 时长（秒）。
    #[must_use]
    pub fn duration_seconds(&self) -> f64 {
        if self.facts.sample_rate == 0 {
            return 0.0;
        }
        self.frame_count() as f64 / f64::from(self.facts.sample_rate)
    }

    /// 映射到 `yeban-model` 的 [`BitDepth`]（见 [`PcmFormat::model_bit_depth`]）。
    #[must_use]
    pub fn model_bit_depth(&self) -> Option<BitDepth> {
        self.facts.pcm_format.model_bit_depth()
    }

    /// 容器声明的总帧数。
    #[must_use]
    pub fn declared_frames(&self) -> Option<u64> {
        self.facts.declared_frames
    }

    /// 声明帧数与解出帧数是否已对账通过。
    #[must_use]
    pub fn duration_is_reconciled(&self) -> bool {
        self.facts.duration.is_reconciled()
    }

    /// 解码后 PCM 的**规范化内容摘要** [ARCH-DET-001]。
    #[must_use]
    pub fn pcm_hash(&self) -> AssetHash {
        let mut hasher = AssetHasher::new();
        hasher.update(PCM_HASH_DOMAIN);
        hasher.update(&self.facts.channels.to_le_bytes());
        hasher.update(&self.facts.sample_rate.to_le_bytes());
        hasher.update(&self.frame_count().to_le_bytes());
        let mut staging = [0u8; PCM_HASH_STAGING_BYTES];
        for chunk in self.samples.chunks(PCM_HASH_CHUNK_SAMPLES) {
            let (slots, _) = staging.as_chunks_mut::<4>();
            for (slot, sample) in slots.iter_mut().zip(chunk) {
                slot.copy_from_slice(&sample.to_le_bytes());
            }
            let filled = chunk.len() * 4;
            hasher.update(&staging[..filled]);
        }
        hasher.finalize()
    }
}

/// 导入结果：CAS 索引项 + 解码后的不可变资产。
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedAsset {
    /// `yeban-model` 的资产元数据（内容寻址池的索引项）[MODEL-AST-007]。
    pub index: AssetMetadata,
    /// 解码后的不可变 PCM。
    pub decoded: DecodedAsset,
}

impl ImportedAsset {
    /// 原始输入字节的 SHA-256（CAS 键）。
    #[must_use]
    pub fn asset_hash(&self) -> &AssetHash {
        &self.index.hash
    }

    /// 解码后 PCM 的规范化摘要。
    #[must_use]
    pub fn pcm_hash(&self) -> AssetHash {
        self.decoded.pcm_hash()
    }
}

/// 为一个音频文件生成 `yeban-model` 的 CAS 索引项（**不解码**，纯摘要）。
#[must_use]
pub fn asset_index(bytes: &[u8], original_path: &str, license: &str) -> AssetMetadata {
    AssetMetadata {
        hash: AssetHash::of_bytes(bytes),
        original_path: original_path.to_owned(),
        byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        media_kind: MediaKind::Audio,
        license: license.to_owned(),

        frames: None,
        sample_rate: None,
    }
}

/// 读一个流并按 [MODEL-AST-007] 的 CAS 口径算出内容摘要（SHA-256）。
fn hash_reader<R: Read>(mut reader: R) -> DecodeResult<(AssetHash, u64)> {
    let mut hasher = AssetHasher::new();
    let mut buffer = vec![0u8; HASH_BUFFER_BYTES];
    let mut hashed: u64 = 0;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok((hasher.finalize(), hashed)),
            Ok(filled) => {
                hasher.update(&buffer[..filled]);
                hashed = hashed.saturating_add(u64::try_from(filled).unwrap_or(u64::MAX));
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err.into()),
        }
    }
}

/// 从内存字节导入：摘要 + 解码，一次完成。
pub fn import_bytes(
    bytes: &[u8],
    original_path: &str,
    license: &str,
    options: &DecodeOptions,
) -> DecodeResult<ImportedAsset> {
    let mut index = asset_index(bytes, original_path, license);
    let decoded = decode::decode_bytes(bytes, options)?;
    index.frames = Some(decoded.frame_count());
    index.sample_rate = Some(decoded.sample_rate());
    Ok(ImportedAsset { index, decoded })
}

/// 从磁盘路径导入：流式算摘要 + 流式解码，容器**不整份驻留**。
pub fn import_path(
    path: &Path,
    license: &str,
    options: &DecodeOptions,
) -> DecodeResult<ImportedAsset> {
    import_path_with_len(path, license, options, file_len)
}

/// 量一个路径当前的字节数。
fn file_len(path: &Path) -> std::io::Result<u64> {
    Ok(std::fs::metadata(path)?.len())
}

/// [`import_path`] 的完整版：**长度来源可注入**。
fn import_path_with_len<F>(
    path: &Path,
    license: &str,
    options: &DecodeOptions,
    mut len_of: F,
) -> DecodeResult<ImportedAsset>
where
    F: FnMut(&Path) -> std::io::Result<u64>,
{
    let declared_len = len_of(path)?;
    limits::check_input_len(declared_len, &options.budget)?;
    let (hash, hashed, decoded) = if declared_len <= decode::FAST_WAV_MAX_FILE_BYTES {
        let cap = usize::try_from(declared_len).unwrap_or(0);
        let mut bytes = Vec::with_capacity(cap);
        let limit = options.budget.max_input_bytes.saturating_add(1);
        std::fs::File::open(path)?
            .take(limit)
            .read_to_end(&mut bytes)?;
        let hashed = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        limits::check_input_len(hashed, &options.budget)?;
        let actual_len = len_of(path)?;
        limits::check_input_len(actual_len, &options.budget)?;
        if actual_len != hashed {
            return Err(DecodeError::Malformed {
                detail: format!(
                    "the file changed while it was being read: the digest covers {hashed} bytes but the file now reports {actual_len} bytes; refusing to index a container whose digest cannot be trusted"
                ),
            });
        }
        let hash = AssetHash::of_bytes(&bytes);
        let ext = path.extension().and_then(|e| e.to_str());
        let decoded = decode::decode_owned_bytes_with_hint(bytes, ext, options)?;
        (hash, hashed, decoded)
    } else {
        let (hash, hashed) = hash_reader(std::fs::File::open(path)?)?;
        limits::check_input_len(hashed, &options.budget)?;
        let actual_len = len_of(path)?;
        limits::check_input_len(actual_len, &options.budget)?;
        if actual_len != hashed {
            return Err(DecodeError::Malformed {
                detail: format!(
                    "the file changed while it was being read: the digest covers {hashed} bytes but the file now reports {actual_len} bytes; refusing to index a container whose digest cannot be trusted"
                ),
            });
        }
        let decoded = decode::decode_path(path, options)?;
        (hash, hashed, decoded)
    };
    let mut index = AssetMetadata {
        hash,
        original_path: path.to_string_lossy().into_owned(),
        byte_len: hashed,
        media_kind: MediaKind::Audio,
        license: license.to_owned(),
        frames: None,
        sample_rate: None,
    };
    index.frames = Some(decoded.frame_count());
    index.sample_rate = Some(decoded.sample_rate());
    Ok(ImportedAsset { index, decoded })
}
