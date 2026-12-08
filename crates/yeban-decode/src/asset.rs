//! 不可变资产：解码结果、内容寻址与 `yeban-model` 的对接。
//!
//! 这一层回答的是产品问题："导入一个文件 → 得到一个内容寻址的不可变 PCM 资产"。
//! 链路只有三步，每一步都可以单独核验：
//!
//! 1. **原始字节 → [`yeban_model::AssetHash`]**：SHA-256 是 CAS 的键
//!    （`.yeban` 归档里的 `assets/{sha256}`），见 [MODEL-AST-007]。摘要由
//!    [`yeban_model::AssetHasher`] **增量**算出，因此磁盘入口 [`import_path`] 不需要
//!    把容器整份读进内存（[`hash_reader`] 只驻留一个定长缓冲）；
//! 2. **原始字节 → [`DecodedAsset`]**：解码事实（声道/采样率/位深/帧数/时长对账）+ 交织 `f32` PCM；
//! 3. **解码结果 → [`DecodedAsset::pcm_hash`]**：把"解出来的样本"本身也做成内容摘要，
//!    用来给 [ARCH-DET-001] 的"同输入 → 同输出"提供一条**可比较的指纹**
//!    （逐样本 `to_bits()` 比较在高帧数下太贵，摘要足够红）。摘要按定长分块
//!    喂给 [`AssetHasher`]，因此**不**复制样本缓冲。
//!
//! 不可变性 [ARCH-TOP-002]：`DecodedAsset` 只提供只读访问器，没有任何 `&mut` 出口，
//! 因此它可以被 `Arc` 起来在实时线程里只读消费 —— 实时回调路径上永远不会调用本模块的
//! 任何构造/解码函数。

use std::io::Read;
use std::path::Path;

use yeban_model::{AssetHash, AssetHasher, AssetMetadata, BitDepth, MediaKind};

use crate::decode::{self, DecodeOptions};
use crate::duration::Reconciliation;
use crate::error::{DecodeError, DecodeResult};
use crate::limits;

/// 解码器实际产出的样本格式。
///
/// 与 `symphonia` 的 `GenericAudioBufferRef` 十个变体一一对应。**位深来自"解码器真的
/// 吐出了什么"，不是来自容器声明** —— 容器可以撒谎，缓冲区不能。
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
    ///
    /// 用 `match` 而不是"读容器的 `bits_per_sample`"：后者是**声明**，前者是**事实**。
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
    ///
    /// `yeban-model` 的 `BitDepth` 只有 `Int16` / `Int24` / `Float32` 三个变体
    /// （规范枚举），因此 8-bit、32-bit 整数、64-bit 浮点**没有**对应值 —— 这里返回
    /// `None` 而不是硬塞一个近似值。这些格式在夜半资产池里没有下游语义。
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
///
/// 这不是"解码器真的吐出的事实"（那是 [`DecodeFacts`] 的声道/采样率等），而是
/// 规范要求随资产一起保留的**名字与循环窗口**：
///
/// - `title` / `artist`：WAV `LIST/INFO`、FLAC/Vorbis comment、ID3 等标准标签；
/// - `loop_start_frames` / `loop_end_frames`：WAV `smpl` 第一个 loop 的**半开**窗口
///   （`[start, end)`，`dwEnd` 的含端点已在解析层 +1）。
///
/// 缺标签 / 缺 `smpl` / 字段损坏 ⇒ 对应项 `None`（⛔ 不猜、⛔ 不把空串伪装成名字）。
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
///
/// `samples` 是**交织**（interleaved）的 `f32`，通道顺序按容器原样，长度恒等于
/// `frame_count() × channels`。选交织而不是分声道（planar）的理由：
/// - symphonia 的直接出口就是交织（`copy_to_slice_interleaved`）；
/// - `rubato` 的 `InterleavedSlice` 适配器直接吃交织缓冲，导入 → 重采样之间不需要转置；
/// - 代价是"取某一声道的整段"要跨步读，这个代价由下游（渲染）一次性付出。
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAsset {
    facts: DecodeFacts,
    samples: Vec<f32>,
}

/// `pcm_hash` 的域分隔前缀（改它等于改摘要口径，必须同时改 notes 与判据）。
const PCM_HASH_DOMAIN: &[u8] = b"yeban.pcm.f32le.v1";

/// [`hash_reader`] 一次从流里读入的字节数：64 KiB。
///
/// 这个数字只决定 **I/O 缓冲**的大小，不参与摘要口径：SHA-256 的分块方式不影响结果
/// （`yeban_model::AssetHasher` 的契约）。64 KiB 与常见文件系统的块大小同量级，
/// 因此顺序读的 syscall 次数少，而缓冲本身小到与素材长度无关。
const HASH_BUFFER_BYTES: usize = 64 * 1024;

/// `pcm_hash` 一次编码进暂存缓冲的样本数上限。
///
/// 256 个 `f32` = 1 KiB，落在栈上而不是堆上。规范字节流因此被切成定长块喂给
/// [`AssetHasher`]：摘要路径**不持有与样本数成比例的任何缓冲**。这就是
/// `docs/ledger/decode-limits-notes.md` §2.3 峰值表里 `DecodedAsset::pcm_hash`
/// 从"×2 份 PCM"变成"×1 份 PCM"的全部机制。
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
    ///
    /// 这是 `yeban-decode` 对外暴露的口径；渲染侧只允许调用它，不得再写一份
    /// "`from = delay`、`to = frames - padding`"的本地副本。无延迟/填充时返回
    /// `Some((0, frame_count()))`；整段都被裁掉或资产为空时返回 `None`（调用方
    /// 必须响亮报错，而不是渲染静音）。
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

    /// 帧数（每声道的采样数）。
    #[must_use]
    pub fn frame_count(&self) -> u64 {
        if self.facts.channels == 0 {
            return 0;
        }
        u64::try_from(self.samples.len() / usize::from(self.facts.channels)).unwrap_or(u64::MAX)
    }

    /// 时长（秒）。
    ///
    /// 只做一次 `f64` 除法，不引入任何超越函数 —— 因此结果在 L1 与 L2 上都是同一位模式。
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
    ///
    /// 口径（写死）：`"yeban.pcm.f32le.v1"` ‖ `channels: u16 LE` ‖ `sample_rate: u32 LE`
    /// ‖ `frame_count: u64 LE` ‖ 每个样本 `f32::to_le_bytes()`。
    ///
    /// 注意：摘要对**位模式**敏感，`-0.0` 与 `0.0` 是不同的摘要 —— 这正是确定性判据
    /// 想要的（"值相等"不够，位级相等才算）。
    ///
    /// 上面这串字节流**不再**先拼成一个 `Vec<u8>`：它按 [`PCM_HASH_CHUNK_SAMPLES`]
    /// 分块喂给 [`AssetHasher`]（`update` / `finalize`），因此本方法不分配与样本数成
    /// 比例的临时缓冲。改建前这里是 `Vec::with_capacity(32 + samples.len() * 4)`，
    /// 等于在资产之外再复制一整份 PCM（`docs/ledger/decode-limits-notes.md` §2.3）。
    /// 摘要值本身逐位未变 —— 判据
    /// [`tests::pcm_hash_matches_an_independent_python_oracle`] 用一个不由本 crate
    /// 生成的期望值把它钉住。
    #[must_use]
    pub fn pcm_hash(&self) -> AssetHash {
        let mut hasher = AssetHasher::new();
        hasher.update(PCM_HASH_DOMAIN);
        hasher.update(&self.facts.channels.to_le_bytes());
        hasher.update(&self.facts.sample_rate.to_le_bytes());
        hasher.update(&self.frame_count().to_le_bytes());
        // `chunks` 最后一块可能短于 `PCM_HASH_CHUNK_SAMPLES`，因此每次只把前
        // `chunk.len() * 4` 字节交给摘要器；`as_chunks_mut` 把暂存缓冲切成定长 4 字节
        // 槽位，于是 `copy_from_slice` 不会因为长度不符而 panic。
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
///
/// `license` 必须由调用方给出（`MUST-GATE-014` 要求资产许可逐条可查）：本 crate 不会
/// 凭空编一个许可字符串。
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
///
/// 摘要状态机住在 `yeban-model`（[`AssetHasher`]），因此本 crate 不需要 `sha2` 依赖，
/// 也不必自己维护一份摘要状态。这里**分块**喂入，所以驻留内存只有一个
/// [`HASH_BUFFER_BYTES`] 的缓冲 —— 与流的长度无关。这正是
/// `docs/ledger/decode-limits-notes.md` §8 那条 needs 的落点：
/// 摘要是增量的，因此 `import_path` 不必把容器整份读进内存。
///
/// 返回值与 `AssetHash::of_bytes` 对**同一条字节流**的结果相同；这条等价由
/// `yeban_model` 自己的判据保证（`AssetHasher` 的契约），本 crate 的
/// `tests/import_streaming.rs` 再从"真实文件"一侧复算一遍。
///
/// **同时返回摘要实际覆盖的字节数**（单位：字节）。为什么要这个数：分离的
/// `std::fs::metadata` 读数与"摘要真的读了几个字节"是两件事 —— 文件在摘要过程中被改写
/// 时它们会不同，而内容寻址的键只对**被摘要的那份字节**成立。调用方
/// （[`import_path_with_len`]）因此用这个数当 `byte_len`，并在它与第二次测量不等时拒绝。
///
/// # Errors
///
/// 流自身的 I/O 失败原样上报（[`DecodeError::Io`]）。
fn hash_reader<R: Read>(mut reader: R) -> DecodeResult<(AssetHash, u64)> {
    let mut hasher = AssetHasher::new();
    let mut buffer = vec![0u8; HASH_BUFFER_BYTES];
    let mut hashed: u64 = 0;
    loop {
        match reader.read(&mut buffer) {
            // 读到 0 字节即流结束。`read` 对空缓冲返回 0 是合法的，因此这里不靠
            // "缓冲是否填满"判断结束，只有 `Ok(0)` 才是终点。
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
///
/// # Errors
///
/// 见 [`crate::error::DecodeError`]。
pub fn import_bytes(
    bytes: &[u8],
    original_path: &str,
    license: &str,
    options: &DecodeOptions,
) -> DecodeResult<ImportedAsset> {
    let mut index = asset_index(bytes, original_path, license);
    let decoded = decode::decode_bytes(bytes, options)?;
    // T-FIX-742：同 [`import_path_with_len`]，材料长度与采样率随解码一次登记。
    index.frames = Some(decoded.frame_count());
    index.sample_rate = Some(decoded.sample_rate());
    Ok(ImportedAsset { index, decoded })
}

/// 从磁盘路径导入：流式算摘要 + 流式解码，容器**不整份驻留**。
///
/// 两次遍历同一个文件：
/// 1. 只读地顺序读一遍算 SHA-256（[`hash_reader`]，驻留一个
///    [`HASH_BUFFER_BYTES`] 缓冲）；
/// 2. 再把 `File` 交给 [`decode::decode_path`]，由 symphonia 自己流式解封装。
///
/// 因此建成后的峰值内存是 **×1 份 PCM**（`docs/ledger/decode-limits-notes.md` §2.3
/// 的 `import_path` 行），而改建前是 ×1 + 整份容器字节。
///
/// 为什么是两遍而不是"边解码边摘要"：symphonia 的解封装会**回退 seek**（探测、块头
/// 重读），因此"在 `Read::read` 上顺手 `update`"会把回读的字节重复计进摘要。两遍
/// 顺序读的代价是一次顺序 I/O，换来的是摘要口径与 `AssetHash::of_bytes` 恒等。
///
/// ## 三道长度测量（TOCTOU）
///
/// 本函数在两个时刻量同一个文件（算摘要之前、算完之后），而两次之间文件可能被别的进程
/// 改写。因此长度要过**三道**判定，全部发生在分配与解码之前：
///
/// 1. 第一次量到的长度（算摘要之前）；
/// 2. 摘要**实际读到**的字节数 —— 文件在摘要过程中变大时，只有这个数看得住；
/// 3. 第二次量到的长度。
///
/// 任何一道超预算 ⇒ [`DecodeError::Budget`]（[`LimitViolation::InputTooLarge`]）。
/// 三道都过之后，若第二次量到的长度与摘要实际读到的字节数**不同**，返回
/// [`DecodeError::Malformed`]，文案同时点出两个数 —— 因为此时"被摘要的字节"与"磁盘上的
/// 这份文件"不是同一个东西，把 `byte_len` 写成任何一个数都会是假话。⛔ 不静默取其一。
///
/// 对正常文件零影响：没有并发改写时三道测量相等，比对恒真。判据
/// `tests::the_second_length_measurement_obeys_the_input_byte_budget`、
/// `tests::a_file_that_changes_between_the_two_measurements_is_refused`（注入长度来源）、
/// `tests::a_stable_file_records_the_length_that_was_actually_hashed`（这一侧）。
///
/// # Errors
///
/// 见 [`crate::error::DecodeError`]；文件读失败也会上报。
pub fn import_path(
    path: &Path,
    license: &str,
    options: &DecodeOptions,
) -> DecodeResult<ImportedAsset> {
    import_path_with_len(path, license, options, file_len)
}

/// 量一个路径当前的字节数。
///
/// 抽成独立函数，是为了让"两次测量之间文件被改写"这条 TOCTOU 窗口**可判**：
/// [`import_path_with_len`] 把它当参数收下，判据因此可以注入"第二次报大"或"第二次报小"的
/// 实现，而产线入口 [`import_path`] 传的永远是这里的真实实现。
///
/// # Errors
///
/// 路径不存在或不可访问时把 `std::io::Error` 原样上报。
fn file_len(path: &Path) -> std::io::Result<u64> {
    Ok(std::fs::metadata(path)?.len())
}

/// [`import_path`] 的完整版：**长度来源可注入**。
///
/// 为什么要这条缝：`import_path` 必须在**两个时刻**量同一个文件（算摘要之前、算完之后），
/// 而这两次测量之间文件可能被别的进程改写。判据要能构造那一格，就必须能替换"怎么量长度"。
///
/// ## 两次长度不一致时返回什么
///
/// 判定顺序（每一步都在**分配与解码之前**）：
/// 1. 第一次量到的长度（算摘要之前）—— 超预算 ⇒ [`LimitViolation::InputTooLarge`]；
/// 2. 摘要**实际读到**的字节数 —— 超预算 ⇒ 同上（读的过程中文件变大也不放过）；
/// 3. 第二次量到的长度 —— 超预算 ⇒ 同上。
///
/// 第 3 步之后，若第二次量到的长度与摘要实际读到的字节数不同，返回
/// [`DecodeError::Malformed`]，文案同时点出两个数。理由：内容寻址的键是**被摘要的那份
/// 字节**的 SHA-256；长度对不上意味着"被摘要的字节"与"现在磁盘上的这份文件"不是同一个
/// 东西，此时把 `byte_len` 写成任何一个数都会是假话。⛔ 不静默取其一。
///
/// 对正常文件零影响：没有并发改写时三次测量相等，"第 3 步之后的比对"恒真。
///
/// # Errors
///
/// 见 [`crate::error::DecodeError`]；长度来源自身的 I/O 失败原样上报。
fn import_path_with_len<F>(
    path: &Path,
    license: &str,
    options: &DecodeOptions,
    mut len_of: F,
) -> DecodeResult<ImportedAsset>
where
    F: FnMut(&Path) -> std::io::Result<u64>,
{
    // 第一道闸门：先看声明长度，比打开文件更便宜（畸形/超大素材在这里就被拒）。
    let declared_len = len_of(path)?;
    limits::check_input_len(declared_len, &options.budget)?;
    let (hash, hashed) = hash_reader(std::fs::File::open(path)?)?;
    // 第二道闸门：摘要**实际读到**的字节数。文件在摘要过程中变大时，第一次测量看不住它，
    // 而这个数才是"我们真的处理了多少字节"。
    limits::check_input_len(hashed, &options.budget)?;
    // 第三道闸门：第一遍读完后的真实长度 —— 文件可能在第一次测量之后变大，
    // 绝不"先读了再说"。
    let actual_len = len_of(path)?;
    limits::check_input_len(actual_len, &options.budget)?;
    // 三道测量必须相等。不等就意味着"被摘要的那份字节"与"现在磁盘上的这份文件"不是
    // 同一个东西：此时把 `byte_len` 写成任何一个数都会是假话（写第二次测量 ⇒ 与摘要覆盖
    // 的字节数不符；写摘要字节数 ⇒ 与文件当前长度不符）。因此拒绝，⛔ 不静默取其一。
    if actual_len != hashed {
        return Err(DecodeError::Malformed {
            detail: format!(
                "the file changed while it was being read: the digest covers {hashed} bytes but                  the file now reports {actual_len} bytes; refusing to index a container whose \
                 digest cannot be trusted"
            ),
        });
    }
    let decoded = decode::decode_path(path, options)?;
    let mut index = AssetMetadata {
        hash,
        original_path: path.to_string_lossy().into_owned(),
        // 权威长度 = 摘要实际覆盖的字节数（`== actual_len`，上面刚判过）。
        byte_len: hashed,
        media_kind: MediaKind::Audio,
        license: license.to_owned(),
        frames: None,
        sample_rate: None,
    };
    // T-FIX-742：解码已经做过，顺手把素材长度与采样率登记进索引 ——
    // 摆放的 `source_start_samples` 上限只能从这里读（字节数推不出帧数）。
    index.frames = Some(decoded.frame_count());
    index.sample_rate = Some(decoded.sample_rate());
    Ok(ImportedAsset { index, decoded })
}
