#![forbid(unsafe_code)]

//! 采样编辑批处理：音频切片（`--slice-audio` / MCP `slice_audio`）、
//! 人声精修（MCP `polish_vocal`）、音频转 MIDI（MCP `audio_to_midi`）。
//!
//! T-FIX-2019866 自 `yeban-app/src/audio_slicer.rs` 整体下移：实现只有一份，
//! CLI 经 `yeban-app` 的 `pub use` 再导出保持调用点不变，MCP 只依赖本 crate。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use yeban_dsp::slicer::{
    OnsetOptions, SlicerError, apply_fades, apply_fades_interleaved, detect_onsets, tape_varispeed,
};
use yeban_dsp::vocal_pitch_shift::{PitchShiftConfig, PitchShifter};
use yeban_dsp::vocal_timemap::{PiecewiseTimeMap, StretchConfig, render_continuous_timemap};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::{read_plain_wav, write_plain_wav};

/// STFT spectral denoise config.
pub use yeban_dsp::denoise::SpectralDenoiseConfig;
/// 人声精修的参数类型（自 `yeban-dsp` 再导出：调用方——尤其 MCP——
/// 只依赖本 crate 即可构造，不直达 `yeban-dsp`）。
pub use yeban_dsp::gate::NoiseGateParams;
/// tape 加速带限截止分子（同上）：截止 Hz =
/// `TAPE_BANDLIMIT_CUTOFF / rate × 采样率`，回执披露用。
pub use yeban_dsp::slicer::TAPE_BANDLIMIT_CUTOFF;
/// 逐音符 EQ 频段（同上）。
pub use yeban_dsp::vocal_per_note_eq::NoteEqBand;
/// 精修音符段（同上）。
pub use yeban_dsp::vocal_refine::RefinedNote;

/// 单个音频文件的**读取上限**（字节）：超过即拒绝、不截断。
/// `yeban-app` 的导入面经再导出共用同一数值，⛔ 不得各自手抄。
pub const MAX_AUDIO_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// `polish_vocal` 的**长章节读取上限**（字节）：1280 MiB = 1,342,177,280。
/// 覆盖 45 分钟 48 kHz 立体声 float32（约 1,036,800,044 字节）并留约 29% 余量；
/// 超过仍响亮 `TooLarge`/`inputTooLarge` 拒绝、不静默截断（更长章节请先按章切分）。
pub const MAX_VOCAL_POLISH_FILE_BYTES: u64 = 1280 * 1024 * 1024;

/// 文件元数据预检：必须存在且是常规文件，字节数不得超过 `max_bytes`。
fn validate_audio_file(path: &Path, max_bytes: u64) -> Result<std::fs::Metadata, AudioSlicerError> {
    let metadata = std::fs::metadata(path).map_err(|error| AudioSlicerError::Read {
        path: path.to_path_buf(),
        reason: error.to_string(),
    })?;
    if !metadata.is_file() {
        return Err(AudioSlicerError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    if metadata.len() > max_bytes {
        return Err(AudioSlicerError::TooLarge {
            path: path.to_path_buf(),
            bytes: metadata.len(),
            max_bytes,
        });
    }
    Ok(metadata)
}

/// 把一段字节**原子**写到 `path`（同目录临时文件 + `sync_all` + rename +
/// Unix 刷目录）。成功时返回持久化警告（`rename` 已提交但目录项未确认
/// 持久化）；失败返回人话原因，目标一位不动。
fn write_file_atomically(bytes: &[u8], path: &Path) -> Result<Option<String>, String> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| format!("`{}` has no file name", path.display()))?;
    let temp_name = format!(
        "{file_name}.tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let temp_path = path.with_file_name(&temp_name);
    let write_temp = |temp_path: &Path| -> Result<(), String> {
        let mut file = std::fs::File::create(temp_path).map_err(|error| {
            format!(
                "failed to create temp file `{}`: {error}",
                temp_path.display()
            )
        })?;
        file.write_all(bytes).map_err(|error| {
            format!(
                "failed to write temp file `{}`: {error}",
                temp_path.display()
            )
        })?;
        file.sync_all().map_err(|error| {
            format!(
                "failed to sync temp file `{}`: {error}",
                temp_path.display()
            )
        })?;
        Ok(())
    };
    if let Err(error) = write_temp(&temp_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "failed to atomically rename to `{}`: {error}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        let dir = parent.unwrap_or_else(|| Path::new("."));
        if let Err(error) = std::fs::File::open(dir).and_then(|file| file.sync_all()) {
            return Ok(Some(format!(
                "文件已替换，但目录项未确认持久化（刷目录 `{}` 失败: {error}）",
                dir.display()
            )));
        }
    }
    Ok(None)
}

/// 收据行前缀（CLI 批输出的一行，见 [`SliceReport::line`]）。
pub const RECEIPT_PREFIX: &str = "sliced-audio:";

/// 缺省根音（MIDI 60 = C4）：第 `i` 片的根音是 `base_key + i`。
pub const DEFAULT_BASE_KEY: u8 = 60;

/// 缺省最小切点间隔（毫秒）—— [`yeban_dsp::slicer::DEFAULT_MIN_GAP_MS`] 的重导出。
pub use yeban_dsp::slicer::DEFAULT_MIN_GAP_MS;

/// 缺省检测底线（dBFS）—— [`yeban_dsp::slicer::DEFAULT_FLOOR_DB`] 的重导出。
pub use yeban_dsp::slicer::DEFAULT_FLOOR_DB as DEFAULT_THRESHOLD_DB;

/// tape / stretch 比值合法域（与 [`yeban_dsp::slicer`] 同值）。
pub const RATE_MIN: f32 = yeban_dsp::slicer::TAPE_RATE_MIN;
/// tape / stretch 比值合法域（与 [`yeban_dsp::slicer`] 同值）。
pub const RATE_MAX: f32 = yeban_dsp::slicer::TAPE_RATE_MAX;

/// shift 音分合法域（±1200 音分 = ±一个八度）。
pub const SHIFT_CENTS_MIN: f32 = -1200.0;
/// shift 音分合法域（±1200 音分 = ±一个八度）。
pub const SHIFT_CENTS_MAX: f32 = 1200.0;

/// 三变形共用的采样率下限（Hz）：低于它一律拒绝，`shift` 的音高移位器与
/// `tape`/`stretch` 的时基重采样在这个量级以下都没有意义（旧口径只有 `shift` 挡）。
pub const MIN_TRANSFORM_SAMPLE_RATE: u32 = 1000;

/// 切片的三变形（三选一；`None` = 不变形，只切）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SliceTransform {
    /// 不变形。
    #[default]
    None,
    /// 变速变调：`rate` = 输出速率 / 输入速率（`> 1` 变快变高）。
    Tape {
        /// 变速比，[`RATE_MIN`]..=[`RATE_MAX`]。
        rate: f32,
    },
    /// 移调：时长不变，音高变 `cents` 音分。
    Shift {
        /// 移调量（音分），[`SHIFT_CENTS_MIN`]..=[`SHIFT_CENTS_MAX`]。
        cents: f32,
    },
    /// 拉伸：音高不变，时长变 `rate` 倍。
    Stretch {
        /// 拉伸比，[`RATE_MIN`]..=[`RATE_MAX`]。
        rate: f32,
    },
}

impl SliceTransform {
    /// 解析 `--slice-transform` 的规格串：
    pub fn parse(spec: &str) -> Result<Self, String> {
        if spec == "none" {
            return Ok(Self::None);
        }
        let (kind, value) = spec.split_once(':').ok_or_else(|| {
            format!("变形规格 `{spec}` 须是 none | tape:<比值> | shift:<音分> | stretch:<比值>")
        })?;
        let number: f32 = value
            .parse()
            .map_err(|_| format!("warp spec `{spec}` value `{value}` is not a number"))?;
        if !number.is_finite() {
            return Err(format!("warp spec `{spec}` value `{value}` is not finite"));
        }
        match kind {
            "tape" | "stretch" => {
                if !(RATE_MIN..=RATE_MAX).contains(&number) {
                    return Err(format!(
                        "{kind} 的比值 {number} 越界（合法域 {RATE_MIN}..={RATE_MAX}）"
                    ));
                }
                Ok(if kind == "tape" {
                    Self::Tape { rate: number }
                } else {
                    Self::Stretch { rate: number }
                })
            }
            "shift" => {
                if !(SHIFT_CENTS_MIN..=SHIFT_CENTS_MAX).contains(&number) {
                    return Err(format!(
                        "shift 的音分 {number} 越界（合法域 {SHIFT_CENTS_MIN}..={SHIFT_CENTS_MAX}）"
                    ));
                }
                Ok(Self::Shift { cents: number })
            }
            _ => Err(format!(
                "变形规格 `{spec}` 的种类 `{kind}` 未知（只认 tape / shift / stretch）"
            )),
        }
    }

    /// 收据里的变形标签：`none` | `tape:2` | `shift:1200` | `stretch:0.5`。
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::None => "none".to_string(),
            Self::Tape { rate } => format!("tape:{rate}"),
            Self::Shift { cents } => format!("shift:{cents}"),
            Self::Stretch { rate } => format!("stretch:{rate}"),
        }
    }
}

/// Slice boundary detection mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SliceMode {
    /// Onset-based transient slicing (default).
    #[default]
    Onsets,
    /// Split into active regions separated by silence.
    StripSilence,
    /// Trim leading and trailing silence into a single span.
    TrimSilence,
}

impl SliceMode {
    /// Parse a slice mode string (`onsets` | `stripSilence` | `trimSilence`).
    pub fn parse(spec: &str) -> Result<Self, String> {
        match spec {
            "onsets" => Ok(Self::Onsets),
            "stripSilence" => Ok(Self::StripSilence),
            "trimSilence" => Ok(Self::TrimSilence),
            _ => Err(format!(
                "unknown slice mode `{spec}` (expected onsets | stripSilence | trimSilence)"
            )),
        }
    }
}

/// `--slice-audio` 的选项（CLI 解析后拼出；缺省见各字段）。
#[derive(Clone, Debug, PartialEq)]
pub struct SliceOptions {
    /// 三变形（缺省不变形）。
    pub transform: SliceTransform,
    /// 第 0 片的根音（MIDI 0..=127，缺省 60）。
    pub base_key: u8,
    /// 显式切点（秒，升序去重后用）：给定时覆盖 onset 检测。
    pub cuts: Option<Vec<f64>>,
    /// onset 检测的最小切点间隔（毫秒，缺省 80）。
    pub min_gap_ms: f32,
    /// onset 检测的绝对底线（dBFS，缺省 −50）。
    pub threshold_db: f32,
    /// Boundary detection mode when `cuts` is omitted (default `Onsets`).
    pub mode: SliceMode,
    /// Minimum silence duration (ms) for `stripSilence` / `trimSilence` (default 120).
    pub min_silence_ms: f32,
}

impl Default for SliceOptions {
    fn default() -> Self {
        Self {
            transform: SliceTransform::None,
            base_key: DEFAULT_BASE_KEY,
            cuts: None,
            min_gap_ms: DEFAULT_MIN_GAP_MS,
            threshold_db: DEFAULT_THRESHOLD_DB,
            mode: SliceMode::Onsets,
            min_silence_ms: 120.0,
        }
    }
}

/// 切片失败的原因（调用方如实上报，不静默降级、不写部分产物）。
#[derive(Debug)]
pub enum AudioSlicerError {
    /// 输入不是文件（不存在／是目录）。
    NotAFile {
        /// 输入路径。
        path: PathBuf,
    },
    /// 输入超过读取上限门（默认与 `import_audio` 同门；`polish_vocal` 用
    /// [`MAX_VOCAL_POLISH_FILE_BYTES`]），拒绝不截断。
    TooLarge {
        /// 输入路径。
        path: PathBuf,
        /// 输入字节数。
        bytes: u64,
        /// 门限字节数。
        max_bytes: u64,
    },
    /// 读输入文件失败（I/O）。
    Read {
        /// 输入路径。
        path: PathBuf,
        /// 原因。
        reason: String,
    },
    /// WAV 解码失败。
    Decode {
        /// 输入路径。
        path: PathBuf,
        /// 原因。
        reason: String,
    },
    /// 输入是 0 帧（无音频可切）。
    EmptyAudio {
        /// 输入路径。
        path: PathBuf,
    },
    /// 变形失败（`tape`／`shift`／`stretch` 的原因原样透传）。
    Transform {
        /// 原因。
        reason: String,
    },
    /// 显式切点非法（越界／非有限／与总长相等）。
    InvalidCut {
        /// 切点（秒）。
        seconds: f64,
        /// 原因。
        reason: &'static str,
    },
    /// 根音 + 片数超出 MIDI 0..=127（第 `i` 片根音 `base_key + i` 须 ≤ 127）。
    BaseKeyOverflow {
        /// 根音。
        base_key: u8,
        /// 片数。
        slices: usize,
    },
    /// 写切片 WAV 或 SFZ 失败（I/O）。
    Write {
        /// 目标路径。
        path: PathBuf,
        /// 原因。
        reason: String,
    },
}

impl std::fmt::Display for AudioSlicerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAFile { path } => write!(formatter, "`{}` 不是文件", path.display()),
            Self::TooLarge {
                path,
                bytes,
                max_bytes,
            } => write!(
                formatter,
                "`{}` 是 {bytes} 字节，超过 {} MiB 门（{max_bytes} 字节），拒绝不截断；更长章节请先在音频软件按章切分后再逐段处理",
                path.display(),
                max_bytes / (1024 * 1024)
            ),
            Self::Read { path, reason } => {
                write!(formatter, "读 `{}` 失败: {reason}", path.display())
            }
            Self::Decode { path, reason } => {
                write!(formatter, "解码 `{}` 失败: {reason}", path.display())
            }
            Self::EmptyAudio { path } => {
                write!(formatter, "`{}` 是 0 帧，无音频可切", path.display())
            }
            Self::Transform { reason } => write!(formatter, "变形失败: {reason}"),
            Self::InvalidCut { seconds, reason } => {
                write!(formatter, "切点 {seconds} 秒非法: {reason}")
            }
            Self::BaseKeyOverflow { base_key, slices } => write!(
                formatter,
                "根音 {base_key} + {slices} 片超出 MIDI 0..=127（第 {slices} 片根音超限）"
            ),
            Self::Write { path, reason } => {
                write!(formatter, "写 `{}` 失败: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for AudioSlicerError {}

impl From<SlicerError> for AudioSlicerError {
    fn from(error: SlicerError) -> Self {
        Self::Transform {
            reason: error.to_string(),
        }
    }
}

/// 切片收据（CLI 批输出的一行，见 [`SliceReport::line`]）。
#[derive(Clone, Debug, PartialEq)]
pub struct SliceReport {
    /// 输入 WAV 路径。
    pub input: PathBuf,
    /// 切片输出目录。
    pub out_dir: PathBuf,
    /// 生成的 SFZ 路径。
    pub sfz_path: PathBuf,
    /// 切片数。
    pub slices: usize,
    /// 施加的变形。
    pub transform: SliceTransform,
    /// 第 0 片的根音。
    pub base_key: u8,
    /// 丢弃的首段帧数（onset 检测模式下第一个 onset 之前的音频；显式切点模式恒为 0）。
    pub dropped_leading_frames: u64,
    /// T-FIX-691：持久化警告（SFZ 文本 `rename` 成功但刷目录失败 = 已提交、持久化未确认）。
    pub durability_warning: Option<String>,
    /// 本次重切清理掉的旧前缀切片文件数（不在本次 files 中）。
    pub stale_slices_removed: usize,
    /// 本次重切清理掉的旧前缀切片字节数。
    pub stale_bytes_removed: u64,
    /// SFZ 成功后仍未能清理/删除的旧文件或备份残留数。
    pub stale_residual_files: usize,
    /// 上述残留字节数。
    pub stale_residual_bytes: u64,
}

impl SliceReport {
    /// 收据行：`sliced-audio: input=… out=… sfz=… slices=N transform=… baseKey=… droppedLeadingFrames=…`。
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{RECEIPT_PREFIX} input={} out={} sfz={} slices={} transform={} baseKey={} droppedLeadingFrames={}",
            self.input.display(),
            self.out_dir.display(),
            self.sfz_path.display(),
            self.slices,
            self.transform.label(),
            self.base_key,
            self.dropped_leading_frames
        )
    }
}

/// 一片已算好的切片（内存产物；落盘见 [`write_slice_plan`]）。
#[derive(Clone, Debug, PartialEq)]
pub struct SliceFile {
    /// 切片文件名（`{stem}_{index:03}.wav`）。
    pub name: String,
    /// 声道数（与输入一致）。
    pub channels: usize,
    /// 采样率（与输入一致）。
    pub sample_rate: u32,
    /// 交错样本（32 位浮点落盘）。
    pub interleaved: Vec<f32>,
}

/// 切片计划：全部计算已完成、**尚未写任何文件**（MCP `dryRun` 预览与
/// 真执行的分界；CLI 的 [`slice_audio_file`] 是计划 + 落盘的组合）。
#[derive(Clone, Debug, PartialEq)]
pub struct SlicePlan {
    /// 输入 WAV 路径。
    pub input: PathBuf,
    /// 切片输出目录。
    pub out_dir: PathBuf,
    /// 将生成的 SFZ 路径。
    pub sfz_path: PathBuf,
    /// 施加的变形。
    pub transform: SliceTransform,
    /// 第 0 片的根音。
    pub base_key: u8,
    /// 丢弃的首段帧数（onset 模式；显式切点模式恒为 0）。
    pub dropped_leading_frames: u64,
    /// 每片的内存产物（顺序即根音升序）。
    pub files: Vec<SliceFile>,
    /// SFZ 文本（落盘时原子写）。
    pub sfz: String,
}

impl SlicePlan {
    /// 切片数。
    #[must_use]
    pub fn slices(&self) -> usize {
        self.files.len()
    }
}

/// 只读 WAV 容器头得到的时长/声道信息（不解码样本，用于昂贵解码前的快速拒绝）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WavHeaderInfo {
    channels: u16,
    sample_rate: u32,
    frames: usize,
}

fn probe_plain_wav_header(path: &Path) -> Option<WavHeaderInfo> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).ok()?;
    let total_len = file.metadata().ok()?.len();
    if total_len < 12 {
        return None;
    }
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if (&header[0..4] != b"RIFF" && &header[0..4] != b"RF64") || &header[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12u64;
    let mut fmt: Option<(u16, u16, u32, u16, u16)> = None;
    let mut data_size: Option<u64> = None;
    while pos.saturating_add(8) <= total_len {
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut chunk = [0u8; 8];
        file.read_exact(&mut chunk).ok()?;
        let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        let id = &chunk[0..4];
        pos = pos.saturating_add(8);
        if id == b"fmt " {
            let take = usize::try_from(size.min(64)).ok()?;
            if take < 16 {
                return None;
            }
            let mut bytes = vec![0u8; take];
            file.read_exact(&mut bytes).ok()?;
            let format_tag = u16::from_le_bytes([bytes[0], bytes[1]]);
            let channels = u16::from_le_bytes([bytes[2], bytes[3]]);
            let sample_rate = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            let block_align = u16::from_le_bytes([bytes[12], bytes[13]]);
            let bits = u16::from_le_bytes([bytes[14], bytes[15]]);
            let supported_depth = matches!(bits, 16 | 24 | 32);
            let supported_tag = matches!(format_tag, 1 | 3 | 0xFFFE);
            if channels == 0
                || sample_rate == 0
                || block_align == 0
                || !supported_depth
                || !supported_tag
            {
                return None;
            }
            fmt = Some((format_tag, channels, sample_rate, block_align, bits));
        } else if id == b"data" {
            let remaining = total_len.saturating_sub(pos);
            data_size = Some(size.min(remaining));
            break;
        }
        pos = pos.saturating_add(size).saturating_add(size & 1);
    }
    let (format_tag, channels, sample_rate, block_align, bits) = fmt?;
    let data_size = data_size?;
    if !(format_tag == 3 || (format_tag == 0xFFFE && bits == 32)) && bits == 32 {
        // Int32 is not supported by the decoder path; let full decode report it.
        return None;
    }
    let frames = usize::try_from(data_size / u64::from(block_align)).ok()?;
    Some(WavHeaderInfo {
        channels,
        sample_rate,
        frames,
    })
}

/// 解码前快速预检：只读元数据/WAV 头，校验显式 cuts 与 baseKey，并给出
/// 本次会写到的切片/SFZ 路径（供 MCP 在做完整解码前 stat 已存在目标）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SliceTargetPreflight {
    /// 可确定的切片输出路径（显式 cuts 且 WAV 头可读时完整；否则为空）。
    pub targets: Vec<PathBuf>,
    /// SFZ 输出路径。
    pub sfz_path: PathBuf,
}

fn validate_slice_input_metadata(input: &Path) -> Result<std::fs::Metadata, AudioSlicerError> {
    validate_audio_file(input, MAX_AUDIO_FILE_BYTES)
}

/// 解码前快速预检入口：校验输入元数据、WAV 头与显式 cuts，并返回目标路径。
pub fn preflight_slice_audio_targets(
    input: &Path,
    out_dir: &Path,
    options: &SliceOptions,
) -> Result<SliceTargetPreflight, AudioSlicerError> {
    let _metadata = validate_slice_input_metadata(input)?;
    let stem = input.file_stem().map_or("slice".to_string(), |stem| {
        stem.to_string_lossy().into_owned()
    });
    let sfz_path = out_dir.join(format!("{stem}.sfz"));
    let mut targets = Vec::new();
    if let Some(cuts) = &options.cuts
        && let Some(header) = probe_plain_wav_header(input)
    {
        if header.frames == 0 {
            return Err(AudioSlicerError::EmptyAudio {
                path: input.to_path_buf(),
            });
        }
        let bounds = explicit_boundaries(cuts, header.frames, header.sample_rate)?;
        let slices = bounds.len().saturating_sub(1);
        if slices == 0 {
            return Err(AudioSlicerError::EmptyAudio {
                path: input.to_path_buf(),
            });
        }
        if options.base_key as usize + slices - 1 > 127 {
            return Err(AudioSlicerError::BaseKeyOverflow {
                base_key: options.base_key,
                slices,
            });
        }
        targets.reserve(slices);
        for index in 0..slices {
            targets.push(out_dir.join(format!("{stem}_{index:03}.wav")));
        }
    }
    Ok(SliceTargetPreflight { targets, sfz_path })
}

/// 切一片音频：读 WAV → 切点 → 每片变形＋淡入淡出 → 写切片 WAV＋SFZ。
pub fn slice_audio_file(
    input: &Path,
    out_dir: &Path,
    options: &SliceOptions,
) -> Result<SliceReport, AudioSlicerError> {
    write_slice_plan(&plan_slice_audio_file(input, out_dir, options)?)
}

/// 只算不写：读 WAV → 切点 → 每片变形＋淡入淡出 → [`SlicePlan`]。
pub fn plan_slice_audio_file(
    input: &Path,
    out_dir: &Path,
    options: &SliceOptions,
) -> Result<SlicePlan, AudioSlicerError> {
    let _metadata = validate_slice_input_metadata(input)?;
    if let Some(header) = probe_plain_wav_header(input) {
        if header.frames == 0 {
            return Err(AudioSlicerError::EmptyAudio {
                path: input.to_path_buf(),
            });
        }
        if let Some(cuts) = &options.cuts {
            let bounds = explicit_boundaries(cuts, header.frames, header.sample_rate)?;
            let slices = bounds.len().saturating_sub(1);
            if slices > 0 && options.base_key as usize + slices - 1 > 127 {
                return Err(AudioSlicerError::BaseKeyOverflow {
                    base_key: options.base_key,
                    slices,
                });
            }
        }
    }
    let (format, buffer) = read_plain_wav(input).map_err(|error| AudioSlicerError::Decode {
        path: input.to_path_buf(),
        reason: error.to_string(),
    })?;
    let channels = pcm_to_f32_channels(&format, &buffer);
    let frames = channels.first().map_or(0, Vec::len);
    if frames == 0 {
        return Err(AudioSlicerError::EmptyAudio {
            path: input.to_path_buf(),
        });
    }
    let sample_rate = format.sample_rate;

    let (spans, dropped_leading_frames) = if let Some(cuts) = &options.cuts {
        let bounds = explicit_boundaries(cuts, frames, sample_rate)?;
        let spans: Vec<(usize, usize)> = bounds.windows(2).map(|w| (w[0], w[1])).collect();
        (spans, 0u64)
    } else {
        let mono = mixdown_mono(&channels);
        match options.mode {
            SliceMode::Onsets => {
                let onset_options = OnsetOptions {
                    min_gap_ms: options.min_gap_ms,
                    floor_db: options.threshold_db,
                    ..OnsetOptions::default()
                };
                let onsets = detect_onsets(&mono, sample_rate, &onset_options);
                if onsets.is_empty() {
                    (vec![(0, frames)], 0u64)
                } else {
                    let dropped =
                        u64::try_from(onsets.first().copied().unwrap_or(0)).unwrap_or(u64::MAX);
                    let mut boundaries = onsets;
                    boundaries.push(frames);
                    let spans: Vec<(usize, usize)> =
                        boundaries.windows(2).map(|w| (w[0], w[1])).collect();
                    (spans, dropped)
                }
            }
            SliceMode::StripSilence => {
                let silence_opts = yeban_dsp::silence::SilenceOptions {
                    threshold_db: options.threshold_db,
                    min_silence_ms: options.min_silence_ms,
                    ..yeban_dsp::silence::SilenceOptions::default()
                };
                let regions =
                    yeban_dsp::silence::detect_active_regions(&mono, sample_rate, &silence_opts);
                if regions.is_empty() {
                    (vec![(0, frames)], 0u64)
                } else {
                    let dropped = u64::try_from(regions[0].start).unwrap_or(u64::MAX);
                    let spans = regions.into_iter().map(|r| (r.start, r.end)).collect();
                    (spans, dropped)
                }
            }
            SliceMode::TrimSilence => {
                let silence_opts = yeban_dsp::silence::SilenceOptions {
                    threshold_db: options.threshold_db,
                    min_silence_ms: options.min_silence_ms,
                    ..yeban_dsp::silence::SilenceOptions::default()
                };
                match yeban_dsp::silence::trim_silence_bounds(&mono, sample_rate, &silence_opts) {
                    Some(region) => {
                        let dropped = u64::try_from(region.start).unwrap_or(u64::MAX);
                        (vec![(region.start, region.end)], dropped)
                    }
                    None => (vec![(0, frames)], 0u64),
                }
            }
        }
    };
    let slices = spans.len();
    if options.base_key as usize + slices - 1 > 127 {
        return Err(AudioSlicerError::BaseKeyOverflow {
            base_key: options.base_key,
            slices,
        });
    }

    let stem = input.file_stem().map_or("slice".to_string(), |stem| {
        stem.to_string_lossy().into_owned()
    });
    let files =
        build_slice_files_from_spans(&spans, &channels, sample_rate, options.transform, &stem)?;

    let mut sfz = String::new();
    let _ = writeln!(
        sfz,
        "// {stem}.sfz — `--slice-audio` 生成：{}，{slices} 片，变形 {}，根音 {} 起",
        input
            .file_name()
            .map_or("input.wav".to_string(), |name| name
                .to_string_lossy()
                .into_owned()),
        options.transform.label(),
        options.base_key
    );
    for (index, file) in files.iter().enumerate() {
        let key = options.base_key as usize + index;
        let file_name = &file.name;
        let _ = writeln!(
            sfz,
            "<region> sample={file_name} lokey={key} hikey={key} pitch_keycenter={key}"
        );
    }
    let sfz_path = out_dir.join(format!("{stem}.sfz"));
    Ok(SlicePlan {
        input: input.to_path_buf(),
        out_dir: out_dir.to_path_buf(),
        sfz_path,
        transform: options.transform,
        base_key: options.base_key,
        dropped_leading_frames,
        files,
        sfz,
    })
}

/// 把 [`SlicePlan`] 落盘：建目录 → 全量暂存切片 → 校验并提交（旧切片/SFZ
/// 先备份、任一步失败回滚）→ 原子写 SFZ → 清理本次 files 之外的旧前缀切片。
/// 重切同一目录不再让陈旧切片无界累积；失败时旧状态保持可回读。
pub fn write_slice_plan(plan: &SlicePlan) -> Result<SliceReport, AudioSlicerError> {
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let next_token = || {
        format!(
            "{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        )
    };
    let out_dir = &plan.out_dir;
    if let Err(error) = std::fs::create_dir_all(out_dir) {
        return Err(AudioSlicerError::Write {
            path: out_dir.clone(),
            reason: error.to_string(),
        });
    }
    let planned_names: std::collections::HashSet<&str> =
        plan.files.iter().map(|file| file.name.as_str()).collect();
    let stem = plan.sfz_path.file_stem().map_or_else(
        || "slice".to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let prefix = format!("{stem}_");

    // 1) 全量暂存：先写本次所有切片到隐藏临时文件，任何失败不触碰旧文件。
    let mut stages: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(plan.files.len());
    for file in &plan.files {
        let target = out_dir.join(&file.name);
        let stage = out_dir.join(format!(".{}.stage-{}", file.name, next_token()));
        let format = PcmFormat::float(
            u16::try_from(file.channels).unwrap_or(u16::MAX),
            file.sample_rate,
            32,
        );
        if let Err(error) = write_plain_wav(
            &stage,
            &format,
            &PcmBuffer::Float32(file.interleaved.clone()),
        ) {
            let _ = std::fs::remove_file(&stage);
            for (staged, _) in &stages {
                let _ = std::fs::remove_file(staged);
            }
            return Err(AudioSlicerError::Write {
                path: stage,
                reason: error.to_string(),
            });
        }
        stages.push((stage, target));
    }

    // 2) 列出本次不上交的旧前缀切片（含此前崩溃遗留的 .wav.tmp-*）。
    let mut stale: Vec<(PathBuf, u64)> = Vec::new();
    let read_dir = match std::fs::read_dir(out_dir) {
        Ok(read_dir) => read_dir,
        Err(error) => {
            for (staged, _) in &stages {
                let _ = std::fs::remove_file(staged);
            }
            return Err(AudioSlicerError::Write {
                path: out_dir.clone(),
                reason: error.to_string(),
            });
        }
    };
    for entry in read_dir.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if planned_names.contains(name) {
            continue;
        }
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let is_slice = rest
            .strip_suffix(".wav")
            .is_some_and(|digits| digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit()))
            || rest.split_once(".wav.tmp-").is_some_and(|(digits, _)| {
                digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit())
            });
        if !is_slice {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() && !file_type.is_symlink() {
            continue;
        }
        let bytes = entry
            .metadata()
            .ok()
            .filter(|meta| meta.is_file())
            .map_or(0, |meta| meta.len());
        stale.push((entry.path(), bytes));
    }
    stale.sort_by(|left, right| left.0.cmp(&right.0));

    // 3) 提交切片：旧目标先改名备份，再 stage → target；任一步失败回滚。
    struct SliceCommit {
        target: PathBuf,
        backup: Option<PathBuf>,
    }
    let mut commits: Vec<SliceCommit> = Vec::with_capacity(plan.files.len());
    let mut remaining_stages = stages.into_iter().rev();
    let mut failure: Option<(PathBuf, String)> = None;
    for (stage, target) in remaining_stages.by_ref() {
        let has_existing = target.symlink_metadata().is_ok();
        let backup = if has_existing {
            let backup = out_dir.join(format!(".{}.bak-{}", file_name_for(&target), next_token()));
            if let Err(error) = std::fs::rename(&target, &backup) {
                let _ = std::fs::remove_file(&stage);
                failure = Some((target.clone(), format!("备份旧切片失败: {error}")));
                break;
            }
            Some(backup)
        } else {
            None
        };
        if let Err(error) = std::fs::rename(&stage, &target) {
            if let Some(backup) = &backup {
                let _ = std::fs::rename(backup, &target);
            }
            let _ = std::fs::remove_file(&stage);
            failure = Some((target.clone(), format!("提交新切片失败: {error}")));
            break;
        }
        commits.push(SliceCommit { target, backup });
    }
    if let Some((path, reason)) = failure {
        for commit in commits.iter().rev() {
            let _ = std::fs::remove_file(&commit.target);
            if let Some(backup) = &commit.backup {
                let _ = std::fs::rename(backup, &commit.target);
            }
        }
        for (staged, _) in remaining_stages {
            let _ = std::fs::remove_file(&staged);
        }
        return Err(AudioSlicerError::Write { path, reason });
    }

    // 4) 移走旧切片（先备份，SFZ 失败则恢复），并统计残留。
    let mut stale_backups: Vec<(PathBuf, PathBuf, u64)> = Vec::new();
    let mut stale_removed = 0usize;
    let mut stale_bytes_removed = 0u64;
    let mut residual_files = 0usize;
    let mut residual_bytes = 0u64;
    for (original, bytes) in &stale {
        let backup = out_dir.join(format!(
            ".{}.stale-{}",
            file_name_for(original),
            next_token()
        ));
        match std::fs::rename(original, &backup) {
            Ok(()) => {
                stale_backups.push((original.clone(), backup, *bytes));
                stale_removed += 1;
                stale_bytes_removed = stale_bytes_removed.saturating_add(*bytes);
            }
            Err(_) => {
                residual_files += 1;
                residual_bytes = residual_bytes.saturating_add(*bytes);
            }
        }
    }

    // 5) SFZ 最后原子提交；失败则回滚切片与旧切片备份。
    let durability_warning = match write_file_atomically(plan.sfz.as_bytes(), &plan.sfz_path) {
        Ok(warning) => warning,
        Err(reason) => {
            for (original, backup, _) in stale_backups.iter().rev() {
                let _ = std::fs::rename(backup, original);
            }
            for commit in commits.iter().rev() {
                let _ = std::fs::remove_file(&commit.target);
                if let Some(backup) = &commit.backup {
                    let _ = std::fs::rename(backup, &commit.target);
                }
            }
            return Err(AudioSlicerError::Write {
                path: plan.sfz_path.clone(),
                reason,
            });
        }
    };

    // 6) 清理备份；删不掉就作为残留响亮报告。
    let mut cleanup_backup = |path: &PathBuf, original_bytes: Option<u64>| {
        if let Err(_error) = std::fs::remove_file(path) {
            residual_files += 1;
            let bytes = original_bytes.unwrap_or_else(|| {
                std::fs::symlink_metadata(path)
                    .ok()
                    .map_or(0, |meta| meta.len())
            });
            residual_bytes = residual_bytes.saturating_add(bytes);
        }
    };
    for commit in &commits {
        if let Some(backup) = &commit.backup {
            cleanup_backup(backup, None);
        }
    }
    for (_, backup, bytes) in &stale_backups {
        cleanup_backup(backup, Some(*bytes));
    }

    Ok(SliceReport {
        input: plan.input.clone(),
        out_dir: plan.out_dir.clone(),
        sfz_path: plan.sfz_path.clone(),
        slices: plan.slices(),
        transform: plan.transform,
        base_key: plan.base_key,
        dropped_leading_frames: plan.dropped_leading_frames,
        durability_warning,
        stale_slices_removed: stale_removed,
        stale_bytes_removed,
        stale_residual_files: residual_files,
        stale_residual_bytes: residual_bytes,
    })
}

fn file_name_for(path: &Path) -> String {
    path.file_name().map_or_else(
        || "file".to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}
fn build_one_slice(
    index: usize,
    start: usize,
    end: usize,
    channels: &[Vec<f32>],
    sample_rate: u32,
    transform: SliceTransform,
    stem: &str,
) -> Result<SliceFile, AudioSlicerError> {
    let channels_n = channels.len();
    if matches!(transform, SliceTransform::None) && channels_n > 0 {
        let frames = end - start;
        let mut interleaved = vec![0.0_f32; frames * channels_n];
        let parallel_chunks = if frames >= 250_000 && (channels_n == 1 || channels_n == 2) {
            std::thread::available_parallelism()
                .map_or(1, std::num::NonZeroUsize::get)
                .min(32)
                .min(frames.div_ceil(50_000))
        } else {
            1
        };
        if parallel_chunks > 1 && channels_n == 1 {
            let source = &channels[0][start..end];
            let per_chunk = frames.div_ceil(parallel_chunks);
            std::thread::scope(|scope| {
                for (chunk_index, out) in interleaved.chunks_mut(per_chunk).enumerate() {
                    let offset = chunk_index * per_chunk;
                    let source_chunk = &source[offset..offset + out.len()];
                    let _ = scope.spawn(move || out.copy_from_slice(source_chunk));
                }
            });
        } else if channels_n == 1 {
            interleaved.copy_from_slice(&channels[0][start..end]);
        } else if channels_n == 2 && parallel_chunks > 1 {
            let (left, right) = (&channels[0][start..end], &channels[1][start..end]);
            let per_chunk = frames.div_ceil(parallel_chunks);
            std::thread::scope(|scope| {
                for (chunk_index, out) in interleaved.chunks_mut(per_chunk * 2).enumerate() {
                    let offset = chunk_index * per_chunk;
                    let count = out.len() / 2;
                    let left_chunk = &left[offset..offset + count];
                    let right_chunk = &right[offset..offset + count];
                    let _ = scope.spawn(move || {
                        for (frame, (&l, &r)) in
                            left_chunk.iter().zip(right_chunk.iter()).enumerate()
                        {
                            out[frame * 2] = l;
                            out[frame * 2 + 1] = r;
                        }
                    });
                }
            });
        } else if channels_n == 2 {
            let (left, right) = (&channels[0][start..end], &channels[1][start..end]);
            for (frame, (&l, &r)) in left.iter().zip(right.iter()).enumerate() {
                interleaved[frame * 2] = l;
                interleaved[frame * 2 + 1] = r;
            }
        } else {
            for (channel_idx, channel) in channels.iter().enumerate() {
                for (frame, &sample) in channel[start..end].iter().enumerate() {
                    interleaved[frame * channels_n + channel_idx] = sample;
                }
            }
        }
        apply_fades_interleaved(&mut interleaved, channels_n, sample_rate);
        return Ok(SliceFile {
            name: format!("{stem}_{index:03}.wav"),
            channels: channels_n,
            sample_rate,
            interleaved,
        });
    }
    let mut transformed: Vec<Vec<f32>> = Vec::with_capacity(channels.len());
    for channel in channels {
        let mut piece = transform_slice(&channel[start..end], sample_rate, transform)?;
        apply_fades(&mut piece, sample_rate);
        transformed.push(piece);
    }
    Ok(SliceFile {
        name: format!("{stem}_{index:03}.wav"),
        channels: transformed.len(),
        sample_rate,
        interleaved: interleave(&transformed),
    })
}

fn build_slice_files_from_spans(
    spans: &[(usize, usize)],
    channels: &[Vec<f32>],
    sample_rate: u32,
    transform: SliceTransform,
    stem: &str,
) -> Result<Vec<SliceFile>, AudioSlicerError> {
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .min(spans.len());
    let total_frames: usize = spans
        .iter()
        .map(|&(start, end)| end.saturating_sub(start))
        .sum();
    let parallel_worthwhile = workers > 1
        && (!matches!(transform, SliceTransform::None)
            || (spans.len() >= 2 && total_frames >= 48_000));
    if !parallel_worthwhile {
        let mut files = Vec::with_capacity(spans.len());
        for (index, &(start, end)) in spans.iter().enumerate() {
            files.push(build_one_slice(
                index,
                start,
                end,
                channels,
                sample_rate,
                transform,
                stem,
            )?);
        }
        return Ok(files);
    }
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let mut slots: Vec<Option<Result<SliceFile, AudioSlicerError>>> =
        (0..spans.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 1..workers {
            handles.push(scope.spawn(|| {
                let mut local = Vec::new();
                loop {
                    if failed.load(Ordering::Acquire) {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= spans.len() {
                        break;
                    }
                    let (start, end) = spans[index];
                    let res =
                        build_one_slice(index, start, end, channels, sample_rate, transform, stem);
                    if res.is_err() {
                        failed.store(true, Ordering::Release);
                    }
                    local.push((index, res));
                }
                local
            }));
        }
        loop {
            if failed.load(Ordering::Acquire) {
                break;
            }
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= spans.len() {
                break;
            }
            let (start, end) = spans[index];
            let res = build_one_slice(index, start, end, channels, sample_rate, transform, stem);
            if res.is_err() {
                failed.store(true, Ordering::Release);
            }
            slots[index] = Some(res);
        }
        for handle in handles {
            if let Ok(local) = handle.join() {
                for (index, res) in local {
                    slots[index] = Some(res);
                }
            }
        }
    });
    let mut files = Vec::with_capacity(spans.len());
    for (index, slot) in slots.into_iter().enumerate() {
        match slot {
            Some(Ok(file)) => files.push(file),
            Some(Err(err)) => return Err(err),
            None => {
                // Early exit due to another worker failing; check remaining slots or fallback
                let (start, end) = spans[index];
                files.push(build_one_slice(
                    index,
                    start,
                    end,
                    channels,
                    sample_rate,
                    transform,
                    stem,
                )?);
            }
        }
    }
    Ok(files)
}

/// 读一份 WAV 并混成单声道（人声精修 / 音频转 MIDI 的文件入口；
/// 与切片同一道 256 MiB 门，拒绝不截断）。返回 `(样本, 采样率)`。
pub fn load_wav_mono(path: &Path) -> Result<(Vec<f32>, u32), AudioSlicerError> {
    let _metadata = validate_audio_file(path, MAX_AUDIO_FILE_BYTES)?;
    let (format, buffer) = read_plain_wav(path).map_err(|error| AudioSlicerError::Decode {
        path: path.to_path_buf(),
        reason: error.to_string(),
    })?;
    let channels = pcm_to_f32_channels(&format, &buffer);
    if channels.first().map_or(0, Vec::len) == 0 {
        return Err(AudioSlicerError::EmptyAudio {
            path: path.to_path_buf(),
        });
    }
    Ok((mixdown_mono(&channels), format.sample_rate))
}

/// 读取 WAV 后的单声道投影读数（声道数 + 诊断 + 样本）。
pub struct WavMonoLoadInfo {
    /// 混缩后的单声道样本。
    pub mono: Vec<f32>,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 输入文件的原始声道数。
    pub channels: usize,
    /// 静音/反相抵消/弱信号诊断标签。
    pub diagnostic: &'static str,
}

/// `polish_vocal` 专用输入预检：返回字节数；接受到 [`MAX_VOCAL_POLISH_FILE_BYTES`]，
/// 超限返回 [`AudioSlicerError::TooLarge`]（不静默截断）。
pub fn validate_vocal_polish_input(path: &Path) -> Result<u64, AudioSlicerError> {
    Ok(validate_audio_file(path, MAX_VOCAL_POLISH_FILE_BYTES)?.len())
}

/// 读取 WAV 并返回混缩单声道 + 声道数 + 诊断标签（256 MiB 通用门）。
pub fn load_wav_mono_with_info(path: &Path) -> Result<WavMonoLoadInfo, AudioSlicerError> {
    let _metadata = validate_audio_file(path, MAX_AUDIO_FILE_BYTES)?;
    decode_wav_mono_with_info(path)
}

/// 读取 WAV 并返回混缩单声道 + 声道数 + 诊断标签（`polish_vocal` 长章节门）。
pub fn load_wav_mono_with_info_for_polish(
    path: &Path,
) -> Result<WavMonoLoadInfo, AudioSlicerError> {
    let _metadata = validate_audio_file(path, MAX_VOCAL_POLISH_FILE_BYTES)?;
    decode_wav_mono_with_info(path)
}

/// 已通过大小门后的 WAV 解码 + 单声道投影 + 诊断。
fn decode_wav_mono_with_info(path: &Path) -> Result<WavMonoLoadInfo, AudioSlicerError> {
    let (format, buffer) = read_plain_wav(path).map_err(|error| AudioSlicerError::Decode {
        path: path.to_path_buf(),
        reason: error.to_string(),
    })?;
    let channels = pcm_to_f32_channels(&format, &buffer);
    if channels.first().map_or(0, Vec::len) == 0 {
        return Err(AudioSlicerError::EmptyAudio {
            path: path.to_path_buf(),
        });
    }
    let mut raw_peak = 0.0_f32;
    let mut max_ch_rms = 0.0_f32;
    for ch in &channels {
        let mut sum_sq = 0.0_f64;
        for &s in ch {
            let a = s.abs();
            if a > raw_peak {
                raw_peak = a;
            }
            sum_sq += f64::from(s) * f64::from(s);
        }
        let rms = (sum_sq / ch.len() as f64).sqrt() as f32;
        if rms > max_ch_rms {
            max_ch_rms = rms;
        }
    }
    let mono = mixdown_mono(&channels);
    let mut mono_peak = 0.0_f32;
    let mut mono_sum_sq = 0.0_f64;
    for &s in &mono {
        let a = s.abs();
        if a > mono_peak {
            mono_peak = a;
        }
        mono_sum_sq += f64::from(s) * f64::from(s);
    }
    let mono_rms = (mono_sum_sq / mono.len() as f64).sqrt() as f32;
    let diagnostic = if mono_peak < 1e-5 && raw_peak < 1e-5 {
        "silentInput"
    } else if channels.len() >= 2 && max_ch_rms > 1e-4 && mono_rms < 0.05 * max_ch_rms {
        "phaseCancelledStereo"
    } else {
        "weakOrUnpitchedSignal"
    };
    Ok(WavMonoLoadInfo {
        mono,
        sample_rate: format.sample_rate,
        channels: channels.len(),
        diagnostic,
    })
}

/// 读取 WAV 并同时返回静音/立体声反相/弱信号诊断标签（仅供 `audio_to_midi` 空结果诊断）。
pub fn load_wav_mono_with_diagnostic(
    path: &Path,
) -> Result<(Vec<f32>, u32, &'static str), AudioSlicerError> {
    let info = load_wav_mono_with_info(path)?;
    Ok((info.mono, info.sample_rate, info.diagnostic))
}

/// 单声道样本写成 32 位浮点 WAV（临时文件 → 改名；失败不留部分产物）。
pub fn write_wav_mono(
    path: &Path,
    samples: &[f32],
    sample_rate: u32,
) -> Result<(), AudioSlicerError> {
    if samples.iter().any(|s| !s.is_finite()) {
        return Err(AudioSlicerError::Transform {
            reason: "output contains non-finite samples (NaN/Inf)".to_owned(),
        });
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| AudioSlicerError::Write {
            path: parent.to_path_buf(),
            reason: error.to_string(),
        })?;
    }
    let file_name = path.file_name().map_or("out.wav".to_string(), |name| {
        name.to_string_lossy().into_owned()
    });
    let temp = path.with_file_name(format!("{file_name}.tmp-{}", std::process::id()));
    let format = PcmFormat::float(1, sample_rate, 32);
    write_plain_wav(&temp, &format, &PcmBuffer::Float32(samples.to_vec())).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        AudioSlicerError::Write {
            path: temp.clone(),
            reason: error.to_string(),
        }
    })?;
    std::fs::rename(&temp, path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        AudioSlicerError::Write {
            path: path.to_path_buf(),
            reason: error.to_string(),
        }
    })
}

/// 显式切点（秒）→ 帧边界 `[0] + 切点 + [frames]`（严格升序去重）。
fn explicit_boundaries(
    cuts: &[f64],
    frames: usize,
    sample_rate: u32,
) -> Result<Vec<usize>, AudioSlicerError> {
    let duration_s = frames as f64 / sample_rate as f64;
    let mut points: Vec<usize> = Vec::with_capacity(cuts.len());
    let mut previous_seconds: Option<f64> = None;
    for &seconds in cuts {
        if !seconds.is_finite() {
            return Err(AudioSlicerError::InvalidCut {
                seconds,
                reason: "不是有限数",
            });
        }
        if seconds <= 0.0 {
            return Err(AudioSlicerError::InvalidCut {
                seconds,
                reason: "须 > 0（0 秒已是首片起点，显式切点 0 会退化成空操作）",
            });
        }
        if seconds >= duration_s {
            return Err(AudioSlicerError::InvalidCut {
                seconds,
                reason: "须 < 总时长（总时长处即文件终点，不是切点）",
            });
        }
        if let Some(previous) = previous_seconds
            && seconds <= previous
        {
            return Err(AudioSlicerError::InvalidCut {
                seconds,
                reason: if seconds == previous {
                    "重复切点（cuts 必须严格递增，不做静默去重）"
                } else {
                    "乱序切点（cuts 必须严格递增，不做静默排序）"
                },
            });
        }
        previous_seconds = Some(seconds);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let at = (seconds * sample_rate as f64).round() as usize;
        if at == 0 {
            return Err(AudioSlicerError::InvalidCut {
                seconds,
                reason: "换算后落在文件起点（退化切点，会产生零长片段）",
            });
        }
        if at >= frames {
            return Err(AudioSlicerError::InvalidCut {
                seconds,
                reason: "换算后落在文件终点",
            });
        }
        if let Some(&previous_at) = points.last()
            && at <= previous_at
        {
            return Err(AudioSlicerError::InvalidCut {
                seconds,
                reason: "换算到采样帧后与前一/相邻切点重合（会产生空片，不做静默去重）",
            });
        }
        points.push(at);
    }
    let mut boundaries = Vec::with_capacity(points.len() + 2);
    boundaries.push(0);
    boundaries.extend(points);
    boundaries.push(frames);
    Ok(boundaries)
}

/// PCM 缓冲 → 每声道 `f32`（交错展开；Int16/Int24 按满幅归一化）。
fn pcm_to_f32_channels(format: &PcmFormat, buffer: &PcmBuffer) -> Vec<Vec<f32>> {
    let n = usize::from(format.channels).max(1);
    let total = match buffer {
        PcmBuffer::Int16(s) => s.len(),
        PcmBuffer::Int24(s) => s.len(),
        PcmBuffer::Float32(s) => s.len(),
    };
    let cap = total.div_ceil(n);
    match (n, buffer) {
        (1, PcmBuffer::Int16(samples)) => {
            vec![samples.iter().map(|&s| f32::from(s) / 32768.0).collect()]
        }
        (1, PcmBuffer::Int24(samples)) => {
            vec![samples.iter().map(|&s| s as f32 / 8_388_608.0).collect()]
        }
        (1, PcmBuffer::Float32(samples)) => vec![samples.clone()],
        (2, PcmBuffer::Int16(samples)) => {
            let mut left = Vec::with_capacity(cap);
            let mut right = Vec::with_capacity(cap);
            let (pairs, rem) = samples.as_chunks::<2>();
            for &[l, r] in pairs {
                left.push(f32::from(l) / 32768.0);
                right.push(f32::from(r) / 32768.0);
            }
            if let Some(&l) = rem.first() {
                left.push(f32::from(l) / 32768.0);
            }
            vec![left, right]
        }
        (2, PcmBuffer::Int24(samples)) => {
            let mut left = Vec::with_capacity(cap);
            let mut right = Vec::with_capacity(cap);
            let (pairs, rem) = samples.as_chunks::<2>();
            for &[l, r] in pairs {
                left.push(l as f32 / 8_388_608.0);
                right.push(r as f32 / 8_388_608.0);
            }
            if let Some(&l) = rem.first() {
                left.push(l as f32 / 8_388_608.0);
            }
            vec![left, right]
        }
        (2, PcmBuffer::Float32(samples)) => {
            let mut left = Vec::with_capacity(cap);
            let mut right = Vec::with_capacity(cap);
            let (pairs, rem) = samples.as_chunks::<2>();
            for &[l, r] in pairs {
                left.push(l);
                right.push(r);
            }
            if let Some(&l) = rem.first() {
                left.push(l);
            }
            vec![left, right]
        }
        (_, PcmBuffer::Int16(samples)) => {
            let mut out: Vec<Vec<f32>> = (0..n).map(|_| Vec::with_capacity(cap)).collect();
            let chunks = samples.chunks_exact(n);
            let rem = chunks.remainder();
            for frame in chunks {
                for (ch, &sample) in out.iter_mut().zip(frame) {
                    ch.push(f32::from(sample) / 32768.0);
                }
            }
            for (ch, &sample) in out.iter_mut().zip(rem) {
                ch.push(f32::from(sample) / 32768.0);
            }
            out
        }
        (_, PcmBuffer::Int24(samples)) => {
            let mut out: Vec<Vec<f32>> = (0..n).map(|_| Vec::with_capacity(cap)).collect();
            let chunks = samples.chunks_exact(n);
            let rem = chunks.remainder();
            for frame in chunks {
                for (ch, &sample) in out.iter_mut().zip(frame) {
                    ch.push(sample as f32 / 8_388_608.0);
                }
            }
            for (ch, &sample) in out.iter_mut().zip(rem) {
                ch.push(sample as f32 / 8_388_608.0);
            }
            out
        }
        (_, PcmBuffer::Float32(samples)) => {
            let mut out: Vec<Vec<f32>> = (0..n).map(|_| Vec::with_capacity(cap)).collect();
            let chunks = samples.chunks_exact(n);
            let rem = chunks.remainder();
            for frame in chunks {
                for (ch, &sample) in out.iter_mut().zip(frame) {
                    ch.push(sample);
                }
            }
            for (ch, &sample) in out.iter_mut().zip(rem) {
                ch.push(sample);
            }
            out
        }
    }
}

/// 多声道混单声道（逐帧取均值，只用于 onset 检测）。
fn mixdown_mono(channels: &[Vec<f32>]) -> Vec<f32> {
    match channels {
        [] => Vec::new(),
        [only] => only.iter().map(|&s| s + 0.0).collect(),
        [left, right] => left
            .iter()
            .zip(right.iter())
            .map(|(&l, &r)| (l + r) * 0.5)
            .collect(),
        _ => {
            let frames = channels[0].len();
            let mut mono = vec![0.0f32; frames];
            for channel in channels {
                for (dst, &sample) in mono.iter_mut().zip(channel.iter()) {
                    *dst += sample;
                }
            }
            let count = channels.len() as f32;
            for sample in &mut mono {
                *sample /= count;
            }
            mono
        }
    }
}

/// 每声道样本 → 交错（帧主序），与输入声道数一致。
fn interleave(channels: &[Vec<f32>]) -> Vec<f32> {
    match channels {
        [] => Vec::new(),
        [only] => only.clone(),
        [left, right] => {
            let frames = left.len();
            let mut out = Vec::with_capacity(frames * 2);
            for (&l, &r) in left.iter().zip(right.iter()) {
                out.push(l);
                out.push(r);
            }
            out
        }
        _ => {
            let frames = channels[0].len();
            let mut out = Vec::with_capacity(frames * channels.len());
            for frame in 0..frames {
                for channel in channels {
                    out.push(channel[frame]);
                }
            }
            out
        }
    }
}

/// 对一片单声道音频施加三变形（`None` = 原样返回；`shift`/`stretch`
fn transform_slice(
    samples: &[f32],
    sample_rate: u32,
    transform: SliceTransform,
) -> Result<Vec<f32>, AudioSlicerError> {
    let branch = match transform {
        SliceTransform::None => return Ok(samples.to_vec()),
        SliceTransform::Tape { .. } => "tape",
        SliceTransform::Shift { .. } => "shift",
        SliceTransform::Stretch { .. } => "stretch",
    };
    if sample_rate < MIN_TRANSFORM_SAMPLE_RATE {
        return Err(AudioSlicerError::Transform {
            reason: format!(
                "采样率 {sample_rate} Hz < {MIN_TRANSFORM_SAMPLE_RATE} Hz，{branch} 器件拒绝"
            ),
        });
    }
    const MIN_TRANSFORM_SLICE_FRAMES: usize = 1024;
    match transform {
        SliceTransform::None => Ok(samples.to_vec()),
        SliceTransform::Tape { rate } => Ok(tape_varispeed(samples, rate)?),
        SliceTransform::Shift { cents } => {
            if samples.len() < MIN_TRANSFORM_SLICE_FRAMES {
                return Err(AudioSlicerError::Transform {
                    reason: format!(
                        "slice too short for shift ({} frames < {MIN_TRANSFORM_SLICE_FRAMES} minimum)",
                        samples.len()
                    ),
                });
            }
            let config = PitchShiftConfig {
                shift_cents: cents,
                transition_fade_s: 0.0,
                preserve_formants: cents.abs() > 10.0,
                ..PitchShiftConfig::default()
            };
            let mut shifter = PitchShifter::new(sample_rate as f32, config);
            let n_chunks = samples.len().div_ceil(config.chunk_samples);
            let voiced = vec![true; n_chunks];
            let (out, _) = shifter.process(samples, &voiced);
            Ok(out)
        }
        SliceTransform::Stretch { rate } => {
            if samples.len() < MIN_TRANSFORM_SLICE_FRAMES {
                return Err(AudioSlicerError::Transform {
                    reason: format!(
                        "slice too short for stretch ({} frames < {MIN_TRANSFORM_SLICE_FRAMES} minimum)",
                        samples.len()
                    ),
                });
            }
            let in_s = samples.len() as f64 / sample_rate as f64;
            let out_s = in_s * f64::from(rate);
            let map = PiecewiseTimeMap::new(vec![(0.0, 0.0), (out_s, in_s)]);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let target_len = (samples.len() as f64 * f64::from(rate)).round() as usize;
            let (out, _) = render_continuous_timemap(
                samples,
                sample_rate,
                &map,
                target_len,
                StretchConfig::PresetDefault,
                None,
            );
            Ok(out)
        }
    }
}

/// 人声精修与逐音符 EQ 组合处理（把 `yeban_dsp::vocal_refine`、`yeban_dsp::vocal_per_note_eq`
/// 与 `yeban_dsp::gate::NoiseGate` 统一接到应用层管线）。
#[derive(Clone, Debug, PartialEq)]
pub struct VocalPolishReport {
    /// 被噪声门实际压低（gain < 0.999）的样本数；不再等于总样本数。
    pub gated_samples: usize,
    /// 检测到的气口/呼吸段数量。
    pub breath_spans: usize,
    /// 逐音符 EQ 实际生效的频段条目数。
    pub eq_applied_bands: usize,
    /// 输入 RMS（dBFS，静音底 -120）。
    pub input_rms_dbfs: f32,
    /// 谱减降噪后、噪声门前 RMS（dBFS）。
    pub denoised_rms_dbfs: f32,
    /// 最终输出 RMS（dBFS）。
    pub output_rms_dbfs: f32,
    /// 噪声剖面置信度（0..=1；连续语音无停顿应接近 0）。
    pub noise_profile_confidence: f32,
}

fn rms_dbfs(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -120.0;
    }
    let mean_sq = samples
        .iter()
        .map(|s| f64::from(*s) * f64::from(*s))
        .sum::<f64>()
        / (samples.len() as f64);
    10.0 * ((mean_sq + 1e-12).log10()) as f32
}

/// 对单声道人声缓冲依次执行可选谱减降噪、噪声门清理、气口检测与逐音符 EQ 渲染。
pub fn polish_vocal_mono(
    input: &[f32],
    sample_rate: u32,
    gate_params: yeban_dsp::gate::NoiseGateParams,
    breath_gaps_s: &[(f64, f64)],
    notes: &[yeban_dsp::vocal_refine::RefinedNote],
    note_eq_bands: &[yeban_dsp::vocal_per_note_eq::NoteEqBand],
) -> (Vec<f32>, VocalPolishReport) {
    polish_vocal_mono_with_denoise(
        input,
        sample_rate,
        gate_params,
        None,
        breath_gaps_s,
        notes,
        note_eq_bands,
    )
}

/// Apply optional STFT spectral denoising, noise gate, breath detection, and per-note EQ.
pub fn polish_vocal_mono_with_denoise(
    input: &[f32],
    sample_rate: u32,
    gate_params: yeban_dsp::gate::NoiseGateParams,
    denoise: Option<SpectralDenoiseConfig>,
    breath_gaps_s: &[(f64, f64)],
    notes: &[yeban_dsp::vocal_refine::RefinedNote],
    note_eq_bands: &[yeban_dsp::vocal_per_note_eq::NoteEqBand],
) -> (Vec<f32>, VocalPolishReport) {
    let input_rms = rms_dbfs(input);
    let (mut gated, noise_confidence) = match denoise {
        Some(cfg) if cfg.strength > 0.0 => {
            let (out, stats) =
                yeban_dsp::denoise::spectral_denoise_mono_with_stats(input, sample_rate, &cfg);
            (out, stats.noise_confidence)
        }
        _ => (input.to_vec(), 1.0),
    };
    let denoised_rms = rms_dbfs(&gated);
    let mut gate = yeban_dsp::gate::NoiseGate::new(gate_params, sample_rate as f32);
    let mut gated_count = 0usize;
    for sample in &mut gated {
        let gain = gate.process_gain(*sample, *sample);
        if gain < 0.999 {
            gated_count += 1;
        }
        *sample *= gain;
    }
    let breaths = yeban_dsp::vocal_refine::breath_spans(&gated, sample_rate, breath_gaps_s);
    let (out, receipt) = yeban_dsp::vocal_per_note_eq::apply_per_note_eq(
        &gated,
        sample_rate,
        notes,
        note_eq_bands,
        yeban_dsp::vocal_per_note_eq::PerNoteEqConfig::default(),
    );
    let report = VocalPolishReport {
        gated_samples: gated_count,
        breath_spans: breaths.len(),
        eq_applied_bands: receipt.applied,
        input_rms_dbfs: input_rms,
        denoised_rms_dbfs: denoised_rms,
        output_rms_dbfs: rms_dbfs(&out),
        noise_profile_confidence: noise_confidence,
    };
    (out, report)
}

/// 音频转 MIDI 提取出的量化音符（960 PPQ）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtractedMidiNote {
    /// 起点（960 PPQ Tick）。
    pub start_tick: u64,
    /// 时值（960 PPQ Tick，至少 1 Tick）。
    pub duration_ticks: u64,
    /// MIDI 音高（`0..=127`）。
    pub pitch: u8,
    /// 由段落 RMS 能量换算的 MIDI 力度（`1..=127`）。
    pub velocity: u8,
    /// 基频提取置信度（`0.0..=1.0`）。
    pub confidence: f64,
}

/// Tighten coarse vocal_refine note bounds (`pre_s`/`off_s`, which include a 42.67ms Hann window)
/// using a fine short-time RMS envelope (2ms window, 1ms hop, -12 dB relative threshold).
fn refine_note_bounds_rms(
    mono: &[f32],
    sample_rate: u32,
    coarse_start_s: f64,
    coarse_end_s: f64,
) -> (f64, f64) {
    let sr = f64::from(sample_rate);
    let s0 = (coarse_start_s.max(0.0) * sr).floor() as usize;
    let s1 = ((coarse_end_s.max(coarse_start_s) * sr).ceil() as usize).min(mono.len());
    let win = ((sample_rate as usize) * 2 / 1000).max(8);
    let hop = ((sample_rate as usize) / 1000).max(4);
    if s1 <= s0 + win {
        return (coarse_start_s, coarse_end_s);
    }
    let slice = &mono[s0..s1];
    let mut frames = Vec::with_capacity((slice.len() - win) / hop + 1);
    let mut peak_rms = 0.0_f64;
    let mut pos = 0usize;
    while pos + win <= slice.len() {
        let mut sum_sq = 0.0_f64;
        for &x in &slice[pos..pos + win] {
            sum_sq += f64::from(x) * f64::from(x);
        }
        let rms = (sum_sq / win as f64).sqrt();
        if rms > peak_rms {
            peak_rms = rms;
        }
        frames.push((pos, rms));
        pos += hop;
    }
    if peak_rms <= 1e-6 || frames.is_empty() {
        return (coarse_start_s, coarse_end_s);
    }
    let threshold = 0.25 * peak_rms;
    let first = frames.iter().find(|&&(_, r)| r >= threshold);
    let last = frames.iter().rev().find(|&&(_, r)| r >= threshold);
    match (first, last) {
        (Some(&(f_pos, _)), Some(&(l_pos, _))) if l_pos >= f_pos => {
            let start_s = (s0 + f_pos) as f64 / sr;
            let end_s = (s0 + l_pos + win).min(s1) as f64 / sr;
            (start_s, end_s.max(start_s + 1.0 / sr))
        }
        _ => (coarse_start_s, coarse_end_s),
    }
}

/// Check fundamental (`k=1`) and harmonic (`k=1..=6`) energy support at `f0_hz` using exact
/// Hann-windowed Goertzel evaluation against total signal energy (Parseval's theorem).
/// Prevents missing-fundamental or inharmonic dual-tone phantoms from reporting confidence 1.0.
fn spectral_pitch_confidence_scale(
    mono: &[f32],
    sample_rate: u32,
    start_s: f64,
    end_s: f64,
    f0_hz: f64,
) -> f64 {
    let sr = f64::from(sample_rate);
    let s0 = (start_s.max(0.0) * sr).floor() as usize;
    let s1 = ((end_s.max(start_s) * sr).ceil() as usize).min(mono.len());
    let len = s1.saturating_sub(s0).min(4096);
    if len < 64 || !f0_hz.is_finite() || f0_hz <= 0.0 || f0_hz >= sr * 0.45 {
        return 1.0;
    }
    let mid = (s0 + s1) / 2;
    let start = mid.saturating_sub(len / 2).min(mono.len() - len);
    let window = &mono[start..start + len];
    let n = len as f64;
    let step_angle = 2.0 * std::f64::consts::PI / n;
    let step_cos = step_angle.cos();
    let step_sin = step_angle.sin();
    let mut win_cos = 1.0_f64;
    let mut win_sin = 0.0_f64;
    let mut win_sum = 0.0_f64;
    let mut win_sq_sum = 0.0_f64;
    let mut total_energy = 0.0_f64;
    let mut freqs_count = 0usize;
    let mut coeffs = [0.0_f64; 6];
    let mut q1 = [0.0_f64; 6];
    let mut q2 = [0.0_f64; 6];
    for k in 1..=6u32 {
        let fk = f0_hz * f64::from(k);
        if fk >= sr * 0.48 {
            break;
        }
        coeffs[freqs_count] = 2.0 * (2.0 * std::f64::consts::PI * fk / sr).cos();
        freqs_count += 1;
    }
    // Single fused pass computes Hann window (2-mul recurrence), energy, and up to 6 Goertzel bins.
    for &x in window {
        let xf = f64::from(x);
        let w = 0.5 * (1.0 - win_cos);
        let v = xf * w;
        win_sum += w;
        win_sq_sum += w * w;
        total_energy += xf * xf;
        for h in 0..freqs_count {
            let q0 = coeffs[h] * q1[h] - q2[h] + v;
            q2[h] = q1[h];
            q1[h] = q0;
        }
        let next_cos = win_cos * step_cos - win_sin * step_sin;
        let next_sin = win_sin * step_cos + win_cos * step_sin;
        win_cos = next_cos;
        win_sin = next_sin;
    }
    if total_energy <= 1e-12 || win_sq_sum <= 1e-12 {
        return 0.0;
    }
    let avg_power = total_energy / n;
    let inv_win_sum_sq = 2.0 / (win_sum * win_sum);
    let mut f0_ratio = 0.0_f64;
    let mut harmonic_ratio = 0.0_f64;
    for h in 0..freqs_count {
        let mag_sq = q1[h] * q1[h] + q2[h] * q2[h] - coeffs[h] * q1[h] * q2[h];
        let ratio = ((mag_sq * inv_win_sum_sq) / avg_power).clamp(0.0, 1.0);
        if h == 0 {
            f0_ratio = ratio;
        }
        harmonic_ratio += ratio;
    }
    let harmonic_ratio = harmonic_ratio.clamp(0.0, 1.0);
    if f0_ratio < 0.05 || harmonic_ratio < 0.35 {
        (harmonic_ratio.min(f0_ratio.max(0.05) * 4.0)).clamp(0.0, 0.35)
    } else {
        harmonic_ratio
    }
}

/// 音频转 MIDI：基于 `yeban_dsp::vocal_refine::AnalyzedTrack` 一次并行帧分析后逐段提取单音基频、起止时间与力度。
#[must_use]
pub fn audio_to_midi_notes(
    mono: &[f32],
    sample_rate: u32,
    bpm: f64,
    coarse_onsets_s: &[f64],
) -> Vec<ExtractedMidiNote> {
    if mono.is_empty()
        || sample_rate == 0
        || !bpm.is_finite()
        || bpm <= 0.0
        || coarse_onsets_s.is_empty()
    {
        return Vec::new();
    }
    let total_s = mono.len() as f64 / f64::from(sample_rate);
    let ticks_per_sec = (bpm / 60.0) * yeban_model::PPQ as f64;
    let analyzed = yeban_dsp::vocal_refine::AnalyzedTrack::analyze(mono, sample_rate);
    let extract_one = |idx: usize| -> Option<ExtractedMidiNote> {
        let onset_s = coarse_onsets_s[idx];
        let prev_bound = if idx == 0 {
            0.0
        } else {
            coarse_onsets_s[idx - 1]
        };
        let next_bound = coarse_onsets_s.get(idx + 1).copied().unwrap_or(total_s);
        let refined = analyzed.refine_note(onset_s, prev_bound, next_bound);
        if !refined.anchored || refined.f0_median_hz <= 0.0 || refined.off_s <= refined.pre_s {
            return None;
        }
        let midi_f = 69.0 + 12.0 * (refined.f0_median_hz / 440.0).log2();
        if !midi_f.is_finite() {
            return None;
        }
        let (start_s, end_s) =
            refine_note_bounds_rms(mono, sample_rate, refined.pre_s, refined.off_s);
        let pitch = midi_f.round().clamp(0.0, 127.0) as u8;
        let start_tick = (start_s.max(0.0) * ticks_per_sec).round() as u64;
        let end_tick = (end_s.max(start_s) * ticks_per_sec).round() as u64;
        let duration_ticks = end_tick.saturating_sub(start_tick).max(1);

        let s0 = ((start_s.max(0.0) * f64::from(sample_rate)) as usize).min(mono.len());
        let s1 = ((end_s.max(start_s) * f64::from(sample_rate)) as usize).min(mono.len());
        let rms = if s1 > s0 {
            let sum_sq: f64 = mono[s0..s1]
                .iter()
                .map(|&x| f64::from(x) * f64::from(x))
                .sum();
            (sum_sq / (s1 - s0) as f64).sqrt()
        } else {
            0.25
        };
        let velocity = (rms.sqrt() * 127.0).round().clamp(1.0, 127.0) as u8;
        let spectral_scale = spectral_pitch_confidence_scale(
            mono,
            sample_rate,
            start_s,
            end_s,
            refined.f0_median_hz,
        );
        let confidence = (refined.confidence * spectral_scale).clamp(0.0, 1.0);
        Some(ExtractedMidiNote {
            start_tick,
            duration_ticks,
            pitch,
            velocity,
            confidence,
        })
    };

    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .min(coarse_onsets_s.len() / 4);
    if coarse_onsets_s.len() < 16 || workers <= 1 {
        let mut notes = Vec::with_capacity(coarse_onsets_s.len());
        for idx in 0..coarse_onsets_s.len() {
            if let Some(note) = extract_one(idx) {
                notes.push(note);
            }
        }
        return notes;
    }

    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let mut slots: Vec<Option<ExtractedMidiNote>> = vec![None; coarse_onsets_s.len()];
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 1..workers {
            handles.push(scope.spawn(|| {
                let mut local = Vec::new();
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= coarse_onsets_s.len() {
                        break;
                    }
                    if let Some(note) = extract_one(idx) {
                        local.push((idx, note));
                    }
                }
                local
            }));
        }
        loop {
            let idx = next.fetch_add(1, Ordering::Relaxed);
            if idx >= coarse_onsets_s.len() {
                break;
            }
            slots[idx] = extract_one(idx);
        }
        for handle in handles {
            if let Ok(local) = handle.join() {
                for (idx, note) in local {
                    slots[idx] = Some(note);
                }
            }
        }
    });
    slots.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 判据（T-FIX-2019754 F2）：三种变形的采样率下限必须统一。
    ///
    /// 旧口径只有 `shift` 挡 1000 Hz 以下，`tape`/`stretch` 照跑 —— 同一份输入换一种
    /// 变形就走另一条路。红对照：删掉 `transform_slice` 顶部的共用护栏，`tape`/`stretch`
    /// 两条断言必红（它们会返回 `Ok`）。
    #[test]
    fn transform_sample_rate_floor_is_shared_by_all_branches() {
        let samples: Vec<f32> = (0..4096)
            .map(|index| (core::f64::consts::TAU * 220.0 * f64::from(index) / 1000.0).sin() as f32)
            .collect();
        let branches = [
            ("tape", SliceTransform::Tape { rate: 2.0 }),
            ("shift", SliceTransform::Shift { cents: 100.0 }),
            ("stretch", SliceTransform::Stretch { rate: 2.0 }),
        ];
        for (name, transform) in branches {
            let low = transform_slice(&samples, 800, transform)
                .expect_err(&format!("{name} 在 800 Hz 必须被拒"));
            let reason = match low {
                AudioSlicerError::Transform { reason } => reason,
                other => panic!("{name}: 期望 Transform 错误，实得 {other:?}"),
            };
            assert!(
                reason.contains("器件拒绝") && reason.contains(name),
                "{name}: 错误必须点名分支与下限，实得 {reason}"
            );
            let ok = transform_slice(&samples, MIN_TRANSFORM_SAMPLE_RATE, transform);
            assert!(ok.is_ok(), "{name}: 下限本身必须放行，实得 {ok:?}");
        }
        assert!(
            transform_slice(&samples, 1, SliceTransform::None).is_ok(),
            "不 变 形不该受下限约束"
        );
    }

    #[test]
    fn write_slice_plan_rollback_preserves_preexisting_files() {
        let dir =
            std::env::temp_dir().join(format!("yeban-sample-edit-rollback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        let preexisting = dir.join("s_000.wav");
        std::fs::write(&preexisting, b"preexisting-keep").expect("write preexisting");
        // Make sfz_path an existing directory so write_file_atomically fails and triggers rollback.
        let sfz_blocker = dir.join("s.sfz");
        std::fs::create_dir_all(&sfz_blocker).expect("mkdir sfz blocker");

        let plan = SlicePlan {
            input: dir.join("s.wav"),
            out_dir: dir.clone(),
            sfz_path: sfz_blocker,
            transform: SliceTransform::None,
            base_key: 60,
            dropped_leading_frames: 0,
            files: vec![
                SliceFile {
                    name: "s_000.wav".to_owned(),
                    channels: 1,
                    sample_rate: 48_000,
                    interleaved: vec![0.0; 16],
                },
                SliceFile {
                    name: "s_001.wav".to_owned(),
                    channels: 1,
                    sample_rate: 48_000,
                    interleaved: vec![0.0; 16],
                },
            ],
            sfz: String::from("// sfz"),
        };
        let err = write_slice_plan(&plan).expect_err("sfz blocker dir must fail write");
        assert!(matches!(err, AudioSlicerError::Write { .. }));
        assert!(
            preexisting.exists(),
            "rollback must not delete pre-existing file"
        );
        assert_eq!(
            std::fs::read(&preexisting).expect("read restored preexisting"),
            b"preexisting-keep",
            "rollback must restore pre-existing content, not merely leave a stub"
        );
        assert!(
            !dir.join("s_001.wav").exists(),
            "rollback must remove newly created slice"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn slice_fixture(tag: &str, seconds: usize) -> (PathBuf, PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("yeban-sample-edit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir fixture");
        let input = dir.join("s.wav");
        let samples: Vec<f32> = (0..48_000 * seconds)
            .map(|index| {
                (core::f64::consts::TAU * 220.0 * index as f64 / 48_000.0).sin() as f32 * 0.2
            })
            .collect();
        write_wav_mono(&input, &samples, 48_000).expect("write fixture wav");
        let out_dir = dir.join("slices");
        (dir, input, out_dir)
    }

    #[test]
    fn repeated_shrink_and_clear_remove_stale_slices_and_keep_sfz_consistent() {
        let (dir, input, out_dir) = slice_fixture("stale", 2);
        let mut options = SliceOptions {
            transform: SliceTransform::None,
            cuts: Some(vec![0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75]),
            ..SliceOptions::default()
        };
        let first = slice_audio_file(&input, &out_dir, &options).expect("first slice");
        assert_eq!(first.slices, 8);
        let first_bytes: u64 = std::fs::read_dir(&out_dir)
            .expect("read dir")
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "wav"))
            .map(|entry| entry.metadata().map_or(0, |meta| meta.len()))
            .sum();
        let new_peak = first_bytes;

        options.cuts = Some(vec![0.5, 1.0]);
        let second = slice_audio_file(&input, &out_dir, &options).expect("shrink slice");
        assert_eq!(second.slices, 3);
        assert_eq!(second.stale_slices_removed, 5, "stale slice count");
        assert_eq!(second.stale_residual_files, 0);
        let wavs: Vec<String> = std::fs::read_dir(&out_dir)
            .expect("read dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".wav"))
            .collect();
        assert_eq!(wavs.len(), 3, "only current slices may remain: {wavs:?}");
        assert!(wavs.contains(&"s_000.wav".to_string()));
        assert!(wavs.contains(&"s_001.wav".to_string()));
        assert!(wavs.contains(&"s_002.wav".to_string()));
        let sfz = std::fs::read_to_string(out_dir.join("s.sfz")).expect("read sfz");
        assert_eq!(sfz.matches("<region>").count(), 3, "{sfz}");

        options.cuts = Some(Vec::new());
        let cleared = slice_audio_file(&input, &out_dir, &options).expect("clear slices");
        assert_eq!(cleared.slices, 1);
        assert_eq!(
            cleared.stale_slices_removed, 2,
            "stale slice count after clear"
        );
        let wavs: Vec<String> = std::fs::read_dir(&out_dir)
            .expect("read dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".wav"))
            .collect();
        assert_eq!(wavs, vec!["s_000.wav".to_string()]);
        let sfz = std::fs::read_to_string(out_dir.join("s.sfz")).expect("read sfz");
        assert_eq!(sfz.matches("<region>").count(), 1, "{sfz}");
        let final_bytes: u64 = std::fs::read_dir(&out_dir)
            .expect("read dir")
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "wav"))
            .map(|entry| entry.metadata().map_or(0, |meta| meta.len()))
            .sum();
        assert!(
            final_bytes < new_peak,
            "clear must not grow directory bytes: final={final_bytes} peak={new_peak}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preflight_reads_wav_header_and_rejects_invalid_cut_before_decode() {
        let (dir, input, out_dir) = slice_fixture("preflight", 1);
        let bad = SliceOptions {
            cuts: Some(vec![9_999.0]),
            ..SliceOptions::default()
        };
        let err = preflight_slice_audio_targets(&input, &out_dir, &bad)
            .expect_err("cut beyond duration must fail in header preflight");
        assert!(
            matches!(err, AudioSlicerError::InvalidCut { .. }),
            "{err:?}"
        );
        let good = SliceOptions {
            cuts: Some(vec![0.25, 0.5]),
            ..SliceOptions::default()
        };
        let preflight =
            preflight_slice_audio_targets(&input, &out_dir, &good).expect("preflight ok");
        assert_eq!(preflight.targets.len(), 3);
        assert_eq!(preflight.targets[0], out_dir.join("s_000.wav"));
        assert_eq!(preflight.targets[2], out_dir.join("s_002.wav"));
        assert_eq!(preflight.sfz_path, out_dir.join("s.sfz"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_to_midi_tightens_dry_sine_bounds_and_caps_dual_tone_confidence() {
        let sr = 48_000u32;
        let len = sr as usize; // 1.0s
        let mut dry = vec![0.0_f32; len];
        let start = (0.30 * sr as f64) as usize;
        let end = (0.80 * sr as f64) as usize;
        for (i, sample) in dry[start..end].iter_mut().enumerate() {
            *sample =
                0.5 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / sr as f64).sin() as f32;
        }
        let notes = audio_to_midi_notes(&dry, sr, 120.0, &[0.30]);
        assert_eq!(notes.len(), 1, "expected 1 note from dry sine");
        let n = &notes[0];
        assert_eq!(n.pitch, 69);
        assert!(
            (n.start_tick as i64 - 576).abs() <= 8,
            "start_tick should be close to 576, got {}",
            n.start_tick
        );
        assert!(
            (n.duration_ticks as i64 - 960).abs() <= 16,
            "duration_ticks should be close to 960, got {}",
            n.duration_ticks
        );
        assert!(
            n.confidence > 0.8,
            "dry sine should keep high confidence: {}",
            n.confidence
        );

        for (f1, f2) in [(440.0_f64, 659.25_f64), (440.0_f64, 523.25_f64)] {
            let mut dual = vec![0.0_f32; len];
            for (i, sample) in dual[start..end].iter_mut().enumerate() {
                let t = i as f64 / sr as f64;
                *sample = 0.35
                    * ((2.0 * std::f64::consts::PI * f1 * t).sin()
                        + (2.0 * std::f64::consts::PI * f2 * t).sin()) as f32;
            }
            let dual_notes = audio_to_midi_notes(&dual, sr, 120.0, &[0.30]);
            if let Some(dn) = dual_notes.first() {
                assert!(
                    dn.confidence < 0.5,
                    "dual tone ({f1}+{f2}) must not report high confidence, got {} (pitch {})",
                    dn.confidence,
                    dn.pitch
                );
            }
        }
    }
}
