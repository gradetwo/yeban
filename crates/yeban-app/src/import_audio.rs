//! 音频文件**导入**：把磁盘上的一份音频变成工程里的**真实编辑操作**（`Op::AddClip`），

use std::path::{Path, PathBuf};

use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPoolEntry, EntityId, MediaKind, Op, OpOrigin,
    YebanProjectV1,
};
use yeban_render::wav::read_plain_wav;

use crate::undo::UndoPort;

/// 单个音频文件的**读取上限**（字节）：唯一定义在 `yeban-sample-edit`
/// （T-FIX-2019866 下移），此处再导出保持既有路径。
pub use yeban_sample_edit::MAX_AUDIO_FILE_BYTES;

/// 解码器实测接受的音频扩展名：唯一事实源在 `yeban-decode`（对话框过滤器、
/// 拖入判定与 MCP 目录盘点都复用它，⛔ 不得各自手抄一份），此处只再导出
/// 保持既有路径。WAV 同时保留 `read_plain_wav` 宽松 RIFF 回退。
pub use yeban_decode::SUPPORTED_AUDIO_IMPORT_EXTENSIONS;

/// 拖入接受的 MIDI 扩展名（**唯一事实源**，`drop_import_kind` 与拒绝文案解析共用，
/// ⛔ 不得在别处手抄一份会漂移的清单）。裁决 4239 / 审计 215 F-02。
pub const SUPPORTED_MIDI_IMPORT_EXTENSIONS: [&str; 2] = ["mid", "midi"];

/// 路径的扩展名是否在解码器接受面内；**无扩展名时返回真**（解码按内容判定，
/// 无后缀的 RIFF WAV 仍可导入，⛔ 不能因缺后缀拒收）。
#[must_use]
pub fn supported_audio_import_extension(path: &Path) -> bool {
    match path.extension().and_then(|extension| extension.to_str()) {
        None => true,
        Some(extension) => {
            SUPPORTED_AUDIO_IMPORT_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
        }
    }
}

/// 导入选项。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioImportOptions {
    /// 片段显示名；`None` = 用文件名的 stem（`kick.wav` ⇒ `kick`）。
    pub name: Option<String>,
}

/// 一次解码的**实测事实**（⛔ 不是估算）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioImportFacts {
    /// 帧数（= 样本数 / 声道数）。
    pub frames: u64,
    /// 文件自身的采样率（Hz）。
    pub sample_rate: u32,
    /// 声道数。
    pub channels: u16,
    /// 每样本**有效**位深（16／24／32）。
    pub bits_per_sample: u16,
    /// `true` = IEEE 浮点容器。
    pub is_float: bool,
    /// 容器带标题/艺术家/循环点标签（当前工程模型不保存这些元数据 ⇒ 必须披露丢弃）。
    pub has_container_metadata: bool,
}

/// 导入计划（提交之前的**全部**产物）。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioImportPlan {
    /// 片段显示名。
    pub name: String,
    /// 内容寻址键（源字节的 SHA-256）。
    pub asset: AssetHash,
    /// 源文件的**完整容器字节**（要落进容器资产池的就是它）。
    pub bytes: Vec<u8>,
    /// 解码事实。
    pub facts: AudioImportFacts,
    /// 要（或已经）在 `clip_pool` 里的条目。
    pub clip: ClipPoolEntry,
    /// `true` = 池里没有同内容条目 ⇒ [`Self::ops`] 里有一条 `Op::AddClip`。
    pub clip_is_new: bool,
    /// 待提交的操作（空 = 幂等命中且资产索引已声明，一位都不改；索引缺失时
    /// 即使片段幂等命中也会带一条 `Op::SetAsset` 修索引）。
    pub ops: Vec<Op>,
}

/// 导入报告（CLI 打印它；判据从它读回事实）。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioImportReport {
    /// 来源文件路径。
    pub path: PathBuf,
    /// 片段显示名。
    pub name: String,
    /// 内容寻址键（源字节的 SHA-256）。
    pub asset: AssetHash,
    /// 要落进容器资产池的字节（调用方负责登记）。
    pub bytes: Vec<u8>,
    /// 解码事实。
    pub facts: AudioImportFacts,
    /// 片段身份（新建或复用的那一条）。
    pub clip_id: EntityId,
    /// `true` = 本次真的登记了新片段；`false` = 池里已有同内容条目（幂等命中）。
    pub created: bool,
    /// 本次提交的身份；`None` = 没有提交（幂等命中）。
    pub commit: Option<EntityId>,
    /// 本次编辑的来源标记（本切片恒为 [`OpOrigin::Import`]）。
    pub origin: OpOrigin,
}

impl AudioImportReport {
    /// 一行可读摘要（CLI 打印它；键值对以空白分隔）。
    #[must_use]
    pub fn summary(&self) -> String {
        let origin = origin_short_name(&self.origin);
        format!(
            "imported-audio: path={} name={} asset={} frames={} rate={} channels={} bits={} \
             float={} metadataDropped={} asset_bytes={} clip={} created={} commit={} origin={origin}",
            self.path.display(),
            self.name,
            self.asset,
            self.facts.frames,
            self.facts.sample_rate,
            self.facts.channels,
            self.facts.bits_per_sample,
            self.facts.is_float,
            self.facts.has_container_metadata,
            self.bytes.len(),
            self.clip_id.to_canonical_string(),
            self.created,
            self.commit
                .map_or_else(|| "<none>".to_owned(), |id| id.to_canonical_string()),
        )
    }
}

/// `OpOrigin` 的可检索短名（与 `import_midi.rs` 的口径一致；只有本切片用到的取值）。
fn origin_short_name(origin: &OpOrigin) -> &'static str {
    match origin {
        OpOrigin::Import => "import",
        OpOrigin::UserUi => "user-ui",
        OpOrigin::MidiInput => "midi-input",
        OpOrigin::UndoRedo => "undo-redo",
        OpOrigin::AutomationRecord => "automation-record",
        OpOrigin::Migration => "migration",
        OpOrigin::McpProposal { .. } | OpOrigin::McpEdit { .. } => "mcp",
    }
}

/// 导入失败的原因（每一种都如实上报）。
#[derive(Debug)]
pub enum AudioImportError {
    /// 读文件失败（打不开／读不动）。
    Read {
        /// 源文件路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        source: std::io::Error,
    },
    /// 给的路径不是普通文件（例如目录）。
    NotAFile {
        /// 源文件路径。
        path: PathBuf,
    },
    /// 文件超过 [`MAX_AUDIO_FILE_BYTES`] ⇒ **拒绝读取**，⛔ 不截断。
    TooLarge {
        /// 源文件路径。
        path: PathBuf,
        /// 实际字节数。
        bytes: u64,
        /// 上限（字节）。
        max: u64,
    },
    /// 从路径推不出片段名（没有文件名 / stem 为空）⇒ 拒绝，⛔ 不猜一个名字。
    NoFileName {
        /// 源文件路径。
        path: PathBuf,
    },
    /// 解码失败（不是 `read_plain_wav` 能读的 PCM／float WAV，或样本越界）。
    Decode {
        /// 源文件路径。
        path: PathBuf,
        /// 读取器的原样裁决。
        reason: String,
    },
    /// 扩展名不在解码器接受面内（例如 `.mp3`）：在读盘／解码**之前**就响亮拒绝，
    /// ⛔ 不让它走到 `hound` 再把内部错误铺到状态栏。
    UnsupportedExtension {
        /// 源文件路径。
        path: PathBuf,
        /// 小写后的扩展名（不带点）。
        extension: String,
    },
    /// 会话/权威拒绝提交。
    Refused(String),
}

/// 可导入格式的人读清单，**由 [`SUPPORTED_AUDIO_IMPORT_EXTENSIONS`] 派生**，不另抄一份。
///
/// 扩展名到容器名只在这里映射一遍：`wav`/`wave` 同一个容器，`aif`/`aiff`/`aifc` 也是同一个，
/// 其余一一对应；未知扩展名原样保留，于是清单增删不会让文案与判定分叉。
fn supported_import_formats() -> &'static str {
    use std::sync::OnceLock;
    static LABEL: OnceLock<String> = OnceLock::new();
    LABEL.get_or_init(|| {
        let mut containers: Vec<&str> = Vec::new();
        for extension in SUPPORTED_AUDIO_IMPORT_EXTENSIONS {
            let container = match *extension {
                "wav" | "wave" => "WAV",
                "aif" | "aiff" | "aifc" => "AIFF",
                "flac" => "FLAC",
                "ogg" => "OGG",
                "mp3" => "MP3",
                other => other,
            };
            if !containers
                .iter()
                .any(|seen| seen.eq_ignore_ascii_case(container))
            {
                containers.push(container);
            }
        }
        containers.join(" / ")
    })
}

impl core::fmt::Display for AudioImportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(formatter, "读 `{}` 失败: {source}", path.display())
            }
            Self::NotAFile { path } => write!(formatter, "`{}` 不是普通文件", path.display()),
            Self::TooLarge { path, bytes, max } => write!(
                formatter,
                "`{}` 有 {bytes} 字节, 超过单文件上限 {max} 字节",
                path.display()
            ),
            Self::NoFileName { path } => write!(
                formatter,
                "`{}` 没有可用的文件名，无法生成片段名",
                path.display()
            ),
            Self::Decode { path, reason } => write!(
                formatter,
                "解码 `{}` 失败（支持 {} 音频格式）: {reason}",
                path.display(),
                supported_import_formats(),
            ),
            Self::UnsupportedExtension { path, extension } => write!(
                formatter,
                "导入 `{}` 失败：`.{extension}` 不是可导入的音频格式；当前支持 {}，请先转换为 WAV（推荐 48 kHz/24-bit）",
                path.display(),
                supported_import_formats(),
            ),
            Self::Refused(reason) => write!(formatter, "工程拒绝了这次导入: {reason}"),
        }
    }
}

impl std::error::Error for AudioImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::NotAFile { .. }
            | Self::TooLarge { .. }
            | Self::NoFileName { .. }
            | Self::Decode { .. }
            | Self::UnsupportedExtension { .. }
            | Self::Refused(_) => None,
        }
    }
}

impl AudioImportError {
    /// 面向用户/Agent 的可执行下一步；与原因分开，供 CLI/GUI/TUI 统一追加。
    #[must_use]
    pub const fn next_action(&self) -> &'static str {
        match self {
            Self::Read { .. } => "检查文件路径是否正确、文件是否存在以及是否有读取权限，然后重试",
            Self::NotAFile { .. } => {
                "请选择一个音频文件（WAV / AIFF / FLAC / OGG / MP3），而不是文件夹或其他类型"
            }
            Self::TooLarge { .. } => "换一个更小的音频文件，或先在音频软件里裁剪、压缩后再导入",
            Self::NoFileName { .. } => {
                "把文件改成带有效文件名（如 .wav / .flac / .ogg / .mp3）后重试"
            }
            Self::Decode { .. } => "确认文件未损坏，或转换为 PCM 或 float 格式的 WAV 后再导入",
            Self::UnsupportedExtension { .. } => {
                "把音频转换为 WAV / AIFF / FLAC / OGG / MP3 后再导入（推荐 48 kHz/24-bit WAV）"
            }
            Self::Refused(_) => "先处理工程状态冲突（例如完成未结束的编辑），再重试导入",
        }
    }

    /// 状态栏／回执用的**用户可读**消息：与 [`Self`] 的 `Display` 同义，唯独
    /// `Decode` 去掉解码器原文（`hound`／`RIFF`／`lenient` 等内部术语不进
    /// 状态栏；原文仍保留在 `Display` 里，供 CLI `--import-audio` 与日志诊断）。
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::Decode { path, .. } => format!(
                "解码 `{}` 失败：当前支持 {}，请确认文件完整或先转换为 WAV（推荐 48 kHz/24-bit）",
                path.display(),
                supported_import_formats(),
            ),
            other => other.to_string(),
        }
    }
}

/// 规划一次导入（**只读**：读文件 ＋ 解码 ＋ 派生操作；⛔ 不碰会话、⛔ 不写盘）。
pub fn plan_audio_import(
    path: &Path,
    project: &YebanProjectV1,
    options: &AudioImportOptions,
) -> Result<AudioImportPlan, AudioImportError> {
    let progress = AudioImportProgress::default();
    let never_cancelled = std::sync::atomic::AtomicBool::new(false);
    match plan_audio_import_controlled(path, project, options, &progress, &never_cancelled)? {
        Some(plan) => Ok(plan),
        None => unreachable!("never_cancelled 永不置位，受控规划不可能取消"),
    }
}

/// 后台导入的阶段（`AtomicU8` 的稳定编码；UI 只读，⛔ 不参与提交）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioImportStage {
    /// 正在按块读源文件。
    Reading,
    /// 正在用 `read_plain_wav` 解码（这一段内部不可中断，取消在段尾生效）。
    Decoding,
    /// 正在哈希、查幂等并构造 `Op`。
    Planning,
    /// 规划完成（成功或失败都已定）。
    Done,
}

impl AudioImportStage {
    const fn code(self) -> u8 {
        match self {
            Self::Reading => 0,
            Self::Decoding => 1,
            Self::Planning => 2,
            Self::Done => 3,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Reading,
            1 => Self::Decoding,
            2 => Self::Planning,
            _ => Self::Done,
        }
    }
}

/// 后台导入的**无锁进度槽**：工作线程写，UI 线程读。
#[derive(Debug)]
pub struct AudioImportProgress {
    stage: std::sync::atomic::AtomicU8,
    bytes_read: std::sync::atomic::AtomicU64,
    bytes_total: std::sync::atomic::AtomicU64,
}

impl Default for AudioImportProgress {
    fn default() -> Self {
        Self {
            stage: std::sync::atomic::AtomicU8::new(AudioImportStage::Reading.code()),
            bytes_read: std::sync::atomic::AtomicU64::new(0),
            bytes_total: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl AudioImportProgress {
    /// 当前阶段。
    #[must_use]
    pub fn stage(&self) -> AudioImportStage {
        AudioImportStage::from_code(self.stage.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// 已读字节（`Reading` 阶段有效）。
    #[must_use]
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 总字节（`metadata.len()`；0 = 还没拿到文件长度）。
    #[must_use]
    pub fn bytes_total(&self) -> u64 {
        self.bytes_total.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn begin(&self, stage: AudioImportStage) {
        self.stage
            .store(stage.code(), std::sync::atomic::Ordering::Relaxed);
    }

    fn set_total(&self, bytes: u64) {
        self.bytes_total
            .store(bytes, std::sync::atomic::Ordering::Relaxed);
    }

    fn add_read(&self, bytes: u64) {
        self.bytes_read
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 读盘块大小：1 MiB 让 5 分钟立体声 WAV 约 57 次进度更新，又不把栈撑大。
const IMPORT_READ_CHUNK: usize = 1024 * 1024;

/// **可取消、可报进度**的规划入口（后台线程用）。
pub fn plan_audio_import_controlled(
    path: &Path,
    project: &YebanProjectV1,
    options: &AudioImportOptions,
    progress: &AudioImportProgress,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<Option<AudioImportPlan>, AudioImportError> {
    progress.begin(AudioImportStage::Reading);
    // T-FIX-2015995：扩展名门——对话框过滤器挡不住手输文件名，拖入与 CLI
    // 也各有旁路；此处是 GUI／CLI 共用的唯一 choke 点，扩展名不在接受面内
    // 就在读盘之前响亮拒绝，不让它走到解码器再把 `hound` 内部错误铺出来。
    // 无扩展名时放行（解码按内容判定）。
    if !supported_audio_import_extension(path) {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        return Err(AudioImportError::UnsupportedExtension {
            path: path.to_path_buf(),
            extension,
        });
    }
    let metadata = std::fs::metadata(path).map_err(|source| AudioImportError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.is_file() {
        return Err(AudioImportError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    if metadata.len() > MAX_AUDIO_FILE_BYTES {
        return Err(AudioImportError::TooLarge {
            path: path.to_path_buf(),
            bytes: metadata.len(),
            max: MAX_AUDIO_FILE_BYTES,
        });
    }
    progress.set_total(metadata.len());
    if is_cancelled(cancelled) {
        progress.begin(AudioImportStage::Done);
        return Ok(None);
    }

    let bytes = match read_file_with_progress(path, metadata.len(), progress, cancelled).map_err(
        |source| AudioImportError::Read {
            path: path.to_path_buf(),
            source,
        },
    )? {
        Some(bytes) => bytes,
        None => {
            progress.begin(AudioImportStage::Done);
            return Ok(None);
        }
    };

    progress.begin(AudioImportStage::Decoding);
    if is_cancelled(cancelled) {
        progress.begin(AudioImportStage::Done);
        return Ok(None);
    }
    let facts = decode_audio_facts(path, &bytes)?;
    if is_cancelled(cancelled) {
        progress.begin(AudioImportStage::Done);
        return Ok(None);
    }

    let name = import_name(path, options)?;

    progress.begin(AudioImportStage::Planning);
    let asset = AssetHash::of_bytes(&bytes);

    let existing = project.clip_pool.values().find(|entry| {
        matches!(
            &entry.content,
            ClipContent::Audio { asset: known, gain_db, .. }
                if *known == asset && *gain_db == 0.0
        )
    });
    let (clip, clip_is_new) = match existing {
        Some(entry) => (entry.clone(), false),
        None => (
            ClipPoolEntry {
                id: EntityId::new(),
                name,
                content: ClipContent::Audio {
                    asset: asset.clone(),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
            true,
        ),
    };
    let name = clip.name.clone();
    // ⭐ 资产索引与片段**同一提交**声明（T-FIX-2015987 / ISS-MXFM3N3S-CAC929）：
    // 素材池行只读 `project.assets` 的 `byte_len`（`bridge.rs` 的 `asset_pool_rows`），
    // 而本函数以前只发 `Op::AddClip`、从不声明索引 —— 导入的 WAV 在会话里永远
    // 「字节数未知」，直到 CLI 的 `--import-audio` 在归档保存时事后补登
    // （`cli.rs` 的 `register_audio_asset`）或重开工程。录音落点
    // （`record_landing.rs`）与 MCP 的 `yeban_import_audio` 早已在同一批里发
    // `Op::SetAsset`，这里按同一口径补齐：未声明才发，`old_asset: None` = 创建；
    // 已声明（哪怕元数据与本次不同）⛔ 不静默覆盖，沿用 MCP「许可留痕」的口径。
    // 幂等命中（片段已在池里）时索引仍可能缺失（修复前的导入所致），此时只发
    // `Op::SetAsset` 修索引，不重复建片段。
    let mut ops = Vec::new();
    if !project.assets.contains_key(&asset) {
        ops.push(Op::SetAsset {
            asset_hash: asset.clone(),
            old_asset: None,
            new_asset: asset_metadata(path, &asset, &bytes, &facts),
        });
    }
    if clip_is_new {
        ops.push(Op::AddClip { clip: clip.clone() });
    }

    progress.begin(AudioImportStage::Done);
    Ok(Some(AudioImportPlan {
        name,
        asset,
        bytes,
        facts,
        clip,
        clip_is_new,
        ops,
    }))
}

/// 统一解码入口：优先走 `yeban-decode`（支持 WAV / FLAC / Ogg Vorbis，直接复用意读字节，
/// 避免二次读盘），WAV 扩展名或无后缀文件在 symphonia 失败时回退到 `read_plain_wav`
/// 以兼容宽松 RIFF 头。
fn decode_audio_facts(path: &Path, bytes: &[u8]) -> Result<AudioImportFacts, AudioImportError> {
    let options = yeban_decode::DecodeOptions {
        verify_declared_duration: false,
        ..yeban_decode::DecodeOptions::default()
    };
    match yeban_decode::decode_bytes(bytes, &options) {
        Ok(decoded) => {
            if decoded.frame_count() == 0 {
                return Err(AudioImportError::Decode {
                    path: path.to_path_buf(),
                    reason: "音频文件不包含任何有效采样帧（0 帧）".to_owned(),
                });
            }
            let d = decoded.facts();
            if !(1..=2).contains(&d.channels) {
                return Err(AudioImportError::Decode {
                    path: path.to_path_buf(),
                    reason: format!(
                        "unsupported channel layout: {} channels (only mono/stereo 1..=2 supported)",
                        d.channels
                    ),
                });
            }
            let bits_per_sample = d
                .declared_bit_depth
                .unwrap_or_else(|| d.pcm_format.bit_depth());
            let tags = decoded.tags();
            Ok(AudioImportFacts {
                frames: decoded.frame_count(),
                sample_rate: d.sample_rate,
                channels: d.channels,
                bits_per_sample,
                is_float: d.pcm_format.is_float(),
                has_container_metadata: tags.title.is_some()
                    || tags.artist.is_some()
                    || tags.loop_points().is_some(),
            })
        }
        Err(primary_err) => {
            let allow_wav_fallback = match path.extension().and_then(|e| e.to_str()) {
                None => true,
                Some(ext) => ext.eq_ignore_ascii_case("wav") || ext.eq_ignore_ascii_case("wave"),
            };
            if allow_wav_fallback && let Ok((format, buffer)) = read_plain_wav(path) {
                let channels = format.channels.max(1);
                if !(1..=2).contains(&format.channels) {
                    return Err(AudioImportError::Decode {
                        path: path.to_path_buf(),
                        reason: format!(
                            "unsupported channel layout: {} channels (only mono/stereo 1..=2 supported)",
                            format.channels
                        ),
                    });
                }
                let frames = (buffer.len() as u64) / u64::from(channels);
                if frames == 0 {
                    return Err(AudioImportError::Decode {
                        path: path.to_path_buf(),
                        reason: "音频文件不包含任何有效采样帧（0 帧）".to_owned(),
                    });
                }
                return Ok(AudioImportFacts {
                    frames,
                    sample_rate: format.sample_rate,
                    channels: format.channels,
                    bits_per_sample: format.bits_per_sample,
                    is_float: format.is_float,
                    has_container_metadata: false,
                });
            }
            Err(AudioImportError::Decode {
                path: path.to_path_buf(),
                reason: primary_err.to_string(),
            })
        }
    }
}

/// 给一次音频导入拼资产索引项（`Op::SetAsset` 的 `new_asset`）。
///
/// 口径与仓库既有导入一致，不新发明：`original_path` 只留**文件名**
/// （`cli.rs` 的 `register_audio_asset` 有明文理由：写整条路径会把导入机的
/// 临时目录结构钉进 `.yeban`，同一份内容在两台机器上产出的工程就不再逐字节
/// 相同）；`license` 用 `user-imported`（与 `import_logic.rs` 同款）；
/// `frames` / `sample_rate` 填本次解码的**实测**值（与 MCP 的 `yeban_import_audio`
/// 同款；`None` 只留给未知/旧工程）。
pub(crate) fn asset_metadata(
    path: &Path,
    asset: &AssetHash,
    bytes: &[u8],
    facts: &AudioImportFacts,
) -> AssetMetadata {
    AssetMetadata {
        hash: asset.clone(),
        original_path: path.file_name().map_or_else(
            || "Media/Audio Files".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
        byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        media_kind: MediaKind::Audio,
        license: "user-imported".to_owned(),

        frames: Some(facts.frames),
        sample_rate: Some(facts.sample_rate),
    }
}

/// 推片段名：显式名优先；否则文件 stem；空 stem ⇒ 响亮拒绝（⛔ 不猜一个名字）。
fn import_name(path: &Path, options: &AudioImportOptions) -> Result<String, AudioImportError> {
    match options.name.as_ref() {
        Some(explicit) => Ok(explicit.clone()),
        None => path
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .filter(|stem| !stem.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| AudioImportError::NoFileName {
                path: path.to_path_buf(),
            }),
    }
}

/// 按 1 MiB 块读，块间检查取消并累计已读字节。`Ok(None)` = 取消。
fn read_file_with_progress(
    path: &Path,
    expected_bytes: u64,
    progress: &AudioImportProgress,
    cancelled: &std::sync::atomic::AtomicBool,
) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let capacity = usize::try_from(expected_bytes).unwrap_or(usize::MAX);
    let mut bytes = Vec::with_capacity(capacity);
    let mut chunk = vec![0_u8; IMPORT_READ_CHUNK];
    loop {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        let read_u64 = u64::try_from(read).unwrap_or(u64::MAX);
        bytes.extend_from_slice(&chunk[..read]);
        progress.add_read(read_u64);
    }
    Ok(Some(bytes))
}

fn is_cancelled(cancelled: &std::sync::atomic::AtomicBool) -> bool {
    cancelled.load(std::sync::atomic::Ordering::SeqCst)
}

/// 从**文件**导入（CLI／GUI 路径）：规划 ⇒ **一次**带来源的提交。
pub fn import_audio_file(
    port: &UndoPort,
    path: &Path,
    options: &AudioImportOptions,
    now_ms: u64,
) -> Result<AudioImportReport, AudioImportError> {
    let plan = match port.with_project(|project| plan_audio_import(path, project, options)) {
        Some(plan) => plan?,
        None => {
            return Err(AudioImportError::Refused(
                "撤销端口此刻没有活跃工程".to_owned(),
            ));
        }
    };
    commit_audio_plan(port, path, plan, now_ms)
}

/// 把**已在后台算好**的规划提交到 UI 线程的端口（后台导入的落点）。
pub fn commit_audio_plan(
    port: &UndoPort,
    path: &Path,
    plan: AudioImportPlan,
    now_ms: u64,
) -> Result<AudioImportReport, AudioImportError> {
    let commit = if plan.ops.is_empty() {
        None
    } else {
        Some(
            port.commit_ops_with_origin(now_ms, OpOrigin::Import, "import audio", plan.ops)
                .map_err(|refusal| AudioImportError::Refused(refusal.to_string()))?,
        )
    };
    Ok(AudioImportReport {
        path: path.to_path_buf(),
        name: plan.name,
        asset: plan.asset,
        bytes: plan.bytes,
        facts: plan.facts,
        clip_id: plan.clip.id,
        created: plan.clip_is_new,
        commit,
        origin: OpOrigin::Import,
    })
}

/// 工程资产目录热重载监听器（接入 `yeban-services`，监听 `assets/`、`samples/`、`.sfz` 与 `presets/`）。
pub struct AssetHotReloadWatcher {
    rx: std::sync::mpsc::Receiver<yeban_services::ReloadPrompt>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl AssetHotReloadWatcher {
    /// 为指定工程根目录建立后台线程热重载监听器（每 2 秒轮询，UI 心跳零磁盘 I/O）。
    #[must_use]
    pub fn new(project_root: impl Into<PathBuf>) -> Self {
        let root = project_root.into();
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = std::sync::Arc::clone(&stop);
        let _ = std::thread::Builder::new()
            .name("yeban-asset-watch".to_owned())
            .spawn(move || {
                let mut watcher = yeban_services::FileWatcher::new(root);
                // 建立基线快照
                let _ = watcher.poll();
                while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                    for _ in 0..20 {
                        if stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    let changes = watcher.poll();
                    if let Some(prompt) = yeban_services::ReloadPrompt::new(changes)
                        && tx.send(prompt).is_err()
                    {
                        return;
                    }
                }
            });
        Self { rx, stop }
    }

    /// 非阻塞拉取后台监听线程产出的最新热重载提示（UI 线程零系统调用）。
    pub fn poll_prompt(&mut self) -> Option<yeban_services::ReloadPrompt> {
        let mut latest = None;
        while let Ok(prompt) = self.rx.try_recv() {
            latest = Some(prompt);
        }
        latest
    }
}

impl Drop for AssetHotReloadWatcher {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// 最小合法 RIFF WAV 字节（16-bit 单声道 44.1 kHz，4 帧），与 §0 探针夹具同款。
    fn minimal_wav_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&44u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&44100u32.to_le_bytes());
        bytes.extend_from_slice(&88200u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8, 0, 232, 3, 24, 252, 0, 0]);
        bytes
    }

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-import-2015995-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn plan(path: &Path) -> Result<Option<AudioImportPlan>, AudioImportError> {
        let project = yeban_model::samples::demo_project();
        plan_audio_import_controlled(
            path,
            &project,
            &AudioImportOptions::default(),
            &AudioImportProgress::default(),
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn supported_extensions_include_wav_wave_flac_ogg_and_mp3() {
        assert_eq!(
            SUPPORTED_AUDIO_IMPORT_EXTENSIONS,
            ["wav", "wave", "flac", "ogg", "mp3", "aif", "aiff", "aifc"]
        );
    }

    #[test]
    fn mp3_imports_through_yeban_decode() {
        let samples: Vec<f32> = (0..8192)
            .map(|i| ((i as f32) * 0.05).sin() * 0.25)
            .collect();
        let mp3_bytes = yeban_render::lossy::encode_mp3(
            &samples,
            44_100,
            1,
            yeban_render::lossy::LossySettings::default(),
        )
        .expect("encode test MP3");
        let path = temp_file("synth.mp3", &mp3_bytes);
        let planned = plan(&path)
            .expect(".mp3 must import through yeban-decode")
            .expect("plan should not be cancelled");
        assert_eq!(planned.facts.sample_rate, 44_100);
        assert_eq!(planned.facts.channels, 1);
        assert!(planned.facts.frames > 0);
        assert_eq!(planned.name, "synth");
    }

    #[test]
    fn ogg_vorbis_imports_through_yeban_decode() {
        // 用 yeban-render::lossy 现成编码器生成一段合法 Ogg Vorbis 音频并实测导入。
        let samples: Vec<f32> = (0..4096)
            .map(|i| ((i as f32) * 0.05).sin() * 0.25)
            .collect();
        let ogg_bytes = yeban_render::lossy::encode_ogg_vorbis(
            &samples,
            44_100,
            1,
            yeban_render::lossy::LossySettings::default(),
        )
        .expect("生成测试用 OGG 必须成功");
        let path = temp_file("synth.ogg", &ogg_bytes);
        let planned = plan(&path)
            .expect(".ogg 必须能通过 yeban-decode 成功导入")
            .expect("未取消时规划不应为空");
        assert_eq!(planned.facts.sample_rate, 44_100);
        assert_eq!(planned.facts.channels, 1);
        assert!(planned.facts.frames > 0);
        assert_eq!(planned.name, "synth");
    }

    #[test]
    fn unsupported_extension_rejected_before_decode() {
        let path = temp_file("tone.caf", b"caffgarbage-not-a-wav");
        let error = plan(&path).expect_err("caf 必须在读盘之前就被扩展名门拒绝");
        assert!(
            matches!(error, AudioImportError::UnsupportedExtension { ref extension, .. } if extension == "caf"),
            "应为 UnsupportedExtension(caf)，实为 {error:?}"
        );
        let shown = error.to_string();
        assert!(
            shown.contains("转换为 WAV"),
            "用户可读句须含可行动文案：{shown}"
        );
        for leaked in ["hound", "RIFF", "lenient", "Ill-formed"] {
            assert!(
                !shown.contains(leaked),
                "用户文案不得含解码器内部词 {leaked}：{shown}"
            );
        }
        assert!(
            error.next_action().contains("WAV"),
            "下一步须指向转换：{}",
            error.next_action()
        );
    }

    #[test]
    fn wave_extension_decodes_and_rf64_extension_rejected() {
        let wave = temp_file("tone.wave", &minimal_wav_bytes());
        let planned = plan(&wave).expect("同为 RIFF 容器的 .wave 必须可导入");
        assert!(planned.is_some(), ".wave 规划不应为空");

        let rf64 = temp_file("tone.rf64", &minimal_wav_bytes());
        let error = plan(&rf64).expect_err(".rf64 扩展名不在接受面内");
        assert!(
            matches!(error, AudioImportError::UnsupportedExtension { ref extension, .. } if extension == "rf64"),
            "应为 UnsupportedExtension(rf64)，实为 {error:?}"
        );
    }

    #[test]
    fn extensionless_riff_wav_still_imports() {
        let path = temp_file("tone-noext", &minimal_wav_bytes());
        let planned = plan(&path).expect("无后缀的 RIFF WAV 按内容判定，必须可导入");
        assert!(planned.is_some(), "无后缀规划不应为空");
    }

    #[test]
    fn decode_user_message_hides_decoder_internals() {
        let error = AudioImportError::Decode {
            path: PathBuf::from("C:/fixtures/tone_44100_stereo.mp3"),
            reason: "hound 失败: hound: Ill-formed WAVE file: no RIFF tag found; \
                lenient RIFF: hound 失败: lenient RIFF: 不是 RIFF/WAVE 容器"
                .to_owned(),
        };
        let shown = error.user_message();
        for leaked in ["hound", "RIFF", "lenient", "Ill-formed", "no RIFF tag"] {
            assert!(
                !shown.contains(leaked),
                "状态栏文案不得含 {leaked}：{shown}"
            );
        }
        assert!(
            shown.contains("转换为 WAV"),
            "状态栏文案须含可行动文案：{shown}"
        );
        // 诊断原文仍保留在 Display 里，供 CLI 与日志使用。
        assert!(error.to_string().contains("no RIFF tag found"));
    }

    /// T-FIX-2019487：拒绝文案必须点名全部可导入容器（含 AIFF/AIFC），且清单来自
    /// `SUPPORTED_AUDIO_IMPORT_EXTENSIONS`，不是手抄——否则 AIFF 支持落地后文案会再掉队。
    #[test]
    fn import_refusal_copy_names_every_supported_container() {
        let formats = supported_import_formats();
        for container in ["WAV", "AIFF", "FLAC", "OGG"] {
            assert!(
                formats.contains(container),
                "派生清单漏了 {container}：{formats}"
            );
        }
        let refused = AudioImportError::UnsupportedExtension {
            path: PathBuf::from("C:/fixtures/take.aiff"),
            extension: "aiff".to_owned(),
        };
        for shown in [
            refused.to_string(),
            refused.user_message(),
            refused.next_action().to_owned(),
        ] {
            assert!(shown.contains("AIFF"), "拒绝文案须写明 AIFF：{shown}");
        }
        // 判定与文案同源：常量里有的扩展名，文案里就得有对应容器名。
        for extension in SUPPORTED_AUDIO_IMPORT_EXTENSIONS {
            let container = match *extension {
                "wav" | "wave" => "WAV",
                "aif" | "aiff" | "aifc" => "AIFF",
                "flac" => "FLAC",
                "ogg" => "OGG",
                "mp3" => "MP3",
                other => other,
            };
            assert!(
                formats.contains(container),
                "常量里的 {extension} 没有进文案清单：{formats}"
            );
        }
    }

    #[test]
    fn gui_import_rejects_six_channel_wav() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-six-ch-import-{}",
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let wav = dir.join("six_ch.wav");
        let channels: u16 = 6;
        let sample_rate: u32 = 48_000;
        let frames: u32 = 64;
        let block_align = channels * 2;
        let data_len = frames * u32::from(block_align);
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        std::fs::write(&wav, &bytes).expect("write wav");

        let err = decode_audio_facts(&wav, &bytes).expect_err("6-channel WAV must be rejected");
        assert!(
            matches!(err, AudioImportError::Decode { ref reason, .. } if reason.contains("unsupported channel layout")),
            "expected unsupported channel layout error, got {err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
