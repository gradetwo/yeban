//! `yeban_load_sfz` 与 `yeban_render_sfz_wav` 的实现：**SFZ 音色真的出声**。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use yeban_decode::{DecodeError, probe_path as probe_media_header};
use yeban_model::{AssetHash, AutomationTarget, ClipContent, EntityId, PPQ, YebanProjectV1};
use yeban_render::wav::{
    WavError, probe_plain_wav, read_plain_wav_f32, read_plain_wav_f32_from_bytes,
};
use yeban_sfz::PlayDirection;
use yeban_sfz::SampleEnd;
use yeban_sfz::Warning;
use yeban_sfz::instrument::{
    AMPLITUDE_DEFAULT_PERCENT, CcGate, FilterType, Instrument, OffMode, Region, Trigger,
    TriggerEvent, amp_random_gain, rt_decay_gain, trigger_rand,
};
use yeban_sfz::modulation::{
    AmpegParam, CcMod, ModTarget, bake_cc_mods, tune_ratio_with_baked, volume_ratio_with_baked,
};
use yeban_sfz::parser::{
    IncludeHit, IncludeIssue, IncludeIssueKind, IncludeResolver, ParseLimits, SfzSource,
    parse_sources, parse_sources_with_external_shift, parse_text, parse_text_with_external_shift,
};
use yeban_sfz::playback::{LoopWindow, RenderRates};

use super::error::{Fault, bounded_value_echo};
use super::render;
use super::render_math as math;
use crate::tools::ErrorCode;

/// 装载实参的默认样本采样率（Hz）。
pub const DEFAULT_SAMPLE_HZ: f32 = 48_000.0;

/// 渲染实参的默认输出采样率（Hz）。
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// 渲染实参的默认样本频率（Hz）——与 `yeban-app --sfz` 的探测音同一个值。
pub const DEFAULT_TONE_HZ: f32 = 440.0;

/// 样本来源的**如实**文案（⛔ 不是采样文件名）。
pub const SAMPLE_SOURCE: &str = yeban_sfz::IN_MEMORY_SINE_SOURCE;

/// 正弦回退的**适用范围**文案（报告缺口 `G4`）。
pub const SINE_FALLBACK_SCOPE: &str =
    "仅 yeban_render_sfz_wav 试听路径; 采样器轨不回退, 缺样本即整轨静音";

/// ⭐ 内建静音伪样本的来源/状态文案（任务单 `#218`）。
pub const BUILTIN_SILENCE_SOURCE: &str = "builtin-silence(*silence)";

/// 每个音符末尾的淡出帧数（去咔哒；与渲染侧振幅包络同族的最小实现——包络走引擎的 `release_s`）。
const NOTE_FADE_FRAMES: u64 = 64;

/// ⭐ `trigger=release` / `release_key` 的**离线尾巴长度**（秒）。
const RELEASE_TAIL_SECONDS: f32 = 2.0;

/// 单个样本文件的**读取上限**（字节）。
pub const MAX_SAMPLE_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// 一次装载 / 一次渲染的**缺省**文件数上界（去重后**不同**文件数）。
pub const MAX_SAMPLE_FILES_READ: usize = 1024;

/// 一次装载 / 一次渲染的**缺省**帧数上界（所有文件**合计**，按**解码后**的规模算）。
pub const MAX_SAMPLE_FRAMES_TOTAL: u64 = 134_217_728;

/// 一次装载 / 一次渲染的**样本读取预算**（运行期可配置，⛔ 不是编译期常量）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleLimits {
    /// 不同样本文件数上界（`0` ＝ 不限）。
    pub max_files: usize,
    /// 累计解码帧数上界（`0` ＝ 不限）。
    pub max_frames: u64,
}

impl Default for SampleLimits {
    fn default() -> Self {
        Self {
            max_files: MAX_SAMPLE_FILES_READ,
            max_frames: MAX_SAMPLE_FRAMES_TOTAL,
        }
    }
}

impl SampleLimits {
    /// 用调用方给的值（`None` ＝ 用默认值）解析出一份预算。
    #[must_use]
    pub fn resolve(max_files: Option<usize>, max_frames: Option<u64>) -> Self {
        let defaults = Self::default();
        Self {
            max_files: max_files.unwrap_or(defaults.max_files),
            max_frames: max_frames.unwrap_or(defaults.max_frames),
        }
    }

    /// 文件数是否已到上限（`0` ＝ 不限 ⇒ 恒 `false`）。
    #[must_use]
    pub const fn files_exhausted(self, count: usize) -> bool {
        self.max_files != 0 && count >= self.max_files
    }

    /// 再读 `frames` 帧是否会超上限（`0` ＝ 不限 ⇒ 恒 `false`）。
    #[must_use]
    pub const fn frames_exceeded(self, loaded: u64, frames: u64) -> bool {
        self.max_frames != 0 && loaded.saturating_add(frames) > self.max_frames
    }

    /// 读数的 JSON 形态（响应里回显"这一次用的是哪一条预算"）。
    #[must_use]
    pub fn to_value(self) -> serde_json::Value {
        let limit = |value: u64| {
            if value == 0 {
                serde_json::Value::Null
            } else {
                serde_json::Value::from(value)
            }
        };
        serde_json::json!({
            "maxSampleFiles": limit(self.max_files as u64),
            "maxSampleFrames": limit(self.max_frames),
            "unlimited": self.max_files == 0 && self.max_frames == 0,
        })
    }
}

/// 样本失败文案里**文件数上限命中**的识别标记（构造点在 [`cache_get`]）。
pub const FILE_LIMIT_REASON_MARK: &str = "达到本次调用的上限";

/// 样本失败文案里**帧数上限命中**的识别标记（构造点在 [`cache_get`]）。
pub const FRAME_LIMIT_REASON_MARK: &str = "会超过本次调用的上限";

/// 样本失败文案里**单文件字节上限命中**的识别标记（构造点在
pub const SIZE_LIMIT_REASON_MARK: &str = "超过单文件上限";

/// 一条样本失败命中的是哪条上限（分类不出 ⇒ 不是上限问题，是文件本身读不到）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TruncationCause {
    /// 不同文件数上限（[`SampleLimits::max_files`]，运行期 `maxSampleFiles`）。
    FileCount,
    /// 累计解码帧数上限（[`SampleLimits::max_frames`]，运行期 `maxSampleFrames`）。
    FrameTotal,
    /// 单文件字节上限（[`MAX_SAMPLE_FILE_BYTES`]，格式护栏，⛔ 不可经参数改）。
    FileBytes,
}

/// 把一条样本失败原因分类：命中上限 ⇒ `Some(cause)`；其余（文件不存在 /
#[must_use]
pub fn classify_sample_failure(reason: &str) -> Option<TruncationCause> {
    if reason.contains(FILE_LIMIT_REASON_MARK) {
        Some(TruncationCause::FileCount)
    } else if reason.contains(FRAME_LIMIT_REASON_MARK) {
        Some(TruncationCause::FrameTotal)
    } else if reason.contains(SIZE_LIMIT_REASON_MARK) {
        Some(TruncationCause::FileBytes)
    } else {
        None
    }
}

/// 一次装载 / 渲染里**因上限被跳过**的结构化记账（按上限分计，⛔ 不是把
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SampleTruncation {
    /// 因**文件数上限**没读的**不同**文件数。
    pub files_at_file_limit: usize,
    /// 因**帧数上限**被拒的**不同**文件数（文件已解码、但装不进预算）。
    pub files_at_frame_limit: usize,
    /// 因**单文件字节上限**被拒的**不同**文件数。
    pub files_over_size_limit: usize,
}

impl SampleTruncation {
    /// 是否命中过任何一条上限。
    #[must_use]
    pub const fn any(&self) -> bool {
        self.files_at_file_limit > 0
            || self.files_at_frame_limit > 0
            || self.files_over_size_limit > 0
    }

    /// 因上限没读到的**不同**文件总数（三条之和）。
    #[must_use]
    pub const fn total_files(&self) -> usize {
        self.files_at_file_limit + self.files_at_frame_limit + self.files_over_size_limit
    }

    /// 记一次命中（[`cache_get`] 专用）。
    fn record(&mut self, cause: TruncationCause) {
        match cause {
            TruncationCause::FileCount => self.files_at_file_limit += 1,
            TruncationCause::FrameTotal => self.files_at_frame_limit += 1,
            TruncationCause::FileBytes => self.files_over_size_limit += 1,
        }
    }

    /// 响应里的结构化形态：总跳过数 ＋ 逐条命中的上限（**名 ＋ 本次生效值
    #[must_use]
    pub fn to_value(&self, limits: SampleLimits) -> serde_json::Value {
        let mut hits = Vec::new();
        if self.files_at_file_limit > 0 {
            hits.push(serde_json::json!({
                "limit": "maxSampleFiles",
                "limitValue": limits.max_files,
                "filesSkipped": self.files_at_file_limit,
                "remedy": "传 maxSampleFiles 提高 (0 = 不限)",
            }));
        }
        if self.files_at_frame_limit > 0 {
            hits.push(serde_json::json!({
                "limit": "maxSampleFrames",
                "limitValue": limits.max_frames,
                "filesSkipped": self.files_at_frame_limit,
                "remedy": "传 maxSampleFrames 提高 (0 = 不限)",
            }));
        }
        if self.files_over_size_limit > 0 {
            hits.push(serde_json::json!({
                "limit": "maxSampleFileBytes",
                "limitValue": MAX_SAMPLE_FILE_BYTES,
                "filesSkipped": self.files_over_size_limit,
                "remedy": "单文件上限是格式护栏, 不可经参数修改: 把超限文件切小或转码后再装载",
            }));
        }
        serde_json::json!({
            "filesSkipped": self.total_files(),
            "hits": hits,
        })
    }
}

/// 内存正弦回退的频率（Hz）——与 `app` 侧 `region_sample_for` 的回退同值。
pub const FALLBACK_SINE_HZ: f32 = 440.0;

/// 内存正弦回退的采样率（Hz）——与 `app` 侧同值。
pub const FALLBACK_SINE_HZ_RATE: f32 = 48_000.0;

/// 读一个样本文件的结果（**保声道**：交错 PCM，归一化到 `[-1, 1]`）。
#[derive(Clone, Debug, PartialEq)]
pub struct SampleFileReading {
    /// 交错 PCM（帧 × 声道；单声道文件就是每帧一个样本，与改前逐位相同）。
    pub pcm: Arc<Vec<f32>>,
    /// 声道数（1 ＝ 单声道、2 ＝ 立体声；>2 在读取处已响亮拒绝，不会到这里）。
    pub channels: u16,
    /// 文件自身的采样率（Hz）。
    pub sample_hz: f32,
    /// 帧数（**每声道**帧数 ＝ `pcm.len() / channels`，与装载预算口径一致）。
    pub frames: u64,
    /// 如实描述（`file(<path> frames=N channels=C rate=R)`）。
    pub describe: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SampleDiskKey {
    path: PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

const SAMPLE_CACHE_MAX_ENTRIES: usize = 2048;

struct SampleDiskCache {
    map: std::collections::HashMap<SampleDiskKey, (u64, SampleFileReading)>,
    clock: u64,
}

impl SampleDiskCache {
    fn new() -> Self {
        Self {
            map: std::collections::HashMap::new(),
            clock: 0,
        }
    }

    fn insert(&mut self, key: SampleDiskKey, reading: SampleFileReading) {
        self.clock = self.clock.wrapping_add(1);
        if self.map.len() >= SAMPLE_CACHE_MAX_ENTRIES && !self.map.contains_key(&key) {
            // Evict oldest quarter instead of thrashing the whole cache at once.
            let drop_count = SAMPLE_CACHE_MAX_ENTRIES / 4;
            let mut entries: Vec<(u64, SampleDiskKey)> = self
                .map
                .iter()
                .map(|(k, (seq, _))| (*seq, k.clone()))
                .collect();
            entries.select_nth_unstable_by_key(drop_count, |(seq, _)| *seq);
            for (_, k) in entries.into_iter().take(drop_count) {
                self.map.remove(&k);
            }
        }
        self.map.insert(key, (self.clock, reading));
    }
}

fn decoded_sample_cache() -> &'static std::sync::RwLock<SampleDiskCache> {
    static CACHE: std::sync::OnceLock<std::sync::RwLock<SampleDiskCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::RwLock::new(SampleDiskCache::new()))
}

struct EmbeddedPcmCache {
    map: std::collections::HashMap<AssetHash, (u64, SampleFileReading)>,
    clock: u64,
}

impl EmbeddedPcmCache {
    fn new() -> Self {
        Self {
            map: std::collections::HashMap::new(),
            clock: 0,
        }
    }

    fn insert(&mut self, key: AssetHash, reading: SampleFileReading) {
        self.clock = self.clock.wrapping_add(1);
        if self.map.len() >= SAMPLE_CACHE_MAX_ENTRIES && !self.map.contains_key(&key) {
            let drop_count = SAMPLE_CACHE_MAX_ENTRIES / 4;
            let mut entries: Vec<(u64, AssetHash)> = self
                .map
                .iter()
                .map(|(k, (seq, _))| (*seq, k.clone()))
                .collect();
            entries.select_nth_unstable_by_key(drop_count, |(seq, _)| *seq);
            for (_, k) in entries.into_iter().take(drop_count) {
                self.map.remove(&k);
            }
        }
        self.map.insert(key, (self.clock, reading));
    }
}

fn decoded_embedded_cache() -> &'static std::sync::RwLock<EmbeddedPcmCache> {
    static CACHE: std::sync::OnceLock<std::sync::RwLock<EmbeddedPcmCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::RwLock::new(EmbeddedPcmCache::new()))
}

/// 样本路径不是普通文件时的响亮拒绝文案（T-FIX-2020876）。`metadata`
/// 跟随 symlink 判定目标：FIFO / 设备 / 套接字 / 目录在 `open()` 之前
/// 拒绝，否则打开 FIFO 会永久阻塞 load/bind/render。目录保留既有文案。
fn non_regular_sample_reason(path: &Path, metadata: &std::fs::Metadata) -> Option<String> {
    if metadata.is_dir() {
        Some(format!("{} 是一个目录", path.display()))
    } else if !metadata.is_file() {
        Some(format!(
            "{} is not a regular file (FIFO/device/socket sample rejected before open)",
            path.display()
        ))
    } else {
        None
    }
}

/// 读一份样本文件（先过**单文件字节上限**，再命中进程内 mtime+size 缓存或交给共享读取器）。
pub fn read_sample_file(path: &Path) -> Result<SampleFileReading, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("{} ({})", path.display(), error.kind()))?;
    if let Some(reason) = non_regular_sample_reason(path, &metadata) {
        return Err(reason);
    }
    if metadata.len() > MAX_SAMPLE_FILE_BYTES {
        return Err(format!(
            "{} 有 {} 字节, 超过单文件上限 {} 字节 (拒绝读取, ⛔ 不截断)",
            path.display(),
            metadata.len(),
            MAX_SAMPLE_FILE_BYTES
        ));
    }
    let cache_key = SampleDiskKey {
        path: path.to_path_buf(),
        len: metadata.len(),
        modified: metadata.modified().ok(),
    };
    if let Ok(guard) = decoded_sample_cache().read()
        && let Some((_, hit)) = guard.map.get(&cache_key)
    {
        return Ok(hit.clone());
    }
    let (pcm, channels, sample_rate, describe) = if is_plain_wav_suffix(path) {
        let (pcm, channels, sample_rate, describe) =
            read_plain_wav_f32(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if channels > 2 {
            return Err(unsupported_channel_count(
                &path.display().to_string(),
                channels,
            ));
        }
        (pcm, channels, sample_rate, describe)
    } else {
        let asset = yeban_decode::decode_path(path, &yeban_decode::DecodeOptions::default())
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let channels = asset.channels();
        if channels > 2 {
            return Err(unsupported_channel_count(
                &path.display().to_string(),
                channels,
            ));
        }
        let pcm: Vec<f32> = asset.samples().to_vec();
        let describe = format!(
            "file({} frames={} channels={} rate={})",
            path.display(),
            pcm.len() / usize::from(channels.max(1)),
            channels,
            asset.sample_rate()
        );
        (pcm, channels, asset.sample_rate(), describe)
    };
    let frames = u64::try_from(pcm.len() / usize::from(channels.max(1))).unwrap_or(u64::MAX);
    let reading = SampleFileReading {
        pcm: Arc::new(pcm),
        channels,
        sample_hz: sample_rate as f32,
        frames,
        describe,
    };
    if let Ok(mut guard) = decoded_sample_cache().write() {
        guard.insert(cache_key, reading.clone());
    }
    Ok(reading)
}

/// 声道数 >2 的**响亮拒绝**文案（与 app 的 `sfz_load::unsupported_channel_count`
fn unsupported_channel_count(display: &str, channels: u16) -> String {
    format!(
        "`{display}`: unsupported channel count {channels} (only mono and stereo sample files are supported)"
    )
}

/// 后缀是不是**既有 hound WAV 腿**的那一族（`wav` / `wave`，大小写不敏感）。
#[must_use]
pub(crate) fn is_plain_wav_suffix(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("wav") || extension.eq_ignore_ascii_case("wave")
        })
}

/// ⭐ 第五份报告 A-2：一个被引用样本的**处置**（互斥五档，按 `sample=` 有效
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleDisposition {
    /// 真的读到并解码成功（进了提供表）。
    Loaded,
    /// **没读**：按需装载判定本区域不会发声而跳过，或读盘预算拒绝再读。
    NotLoaded,
    /// 读了，但**文件不存在**（内嵌腿 = 映射表无此键 / CAS 池无此资产）。
    NotFound,
    /// 文件在，但**格式不受支持**（容器认不出 / 编解码器未启用 / 位深不支持 /
    Unsupported,
    /// 文件在、格式也认得，但**读不动**（内容损坏、超单文件字节门等）。
    Other,
    /// **沙箱拒绝**：`sample=` 路径逃逸 SFZ 根目录，读盘之前已被拦下。
    Escape,
}

impl SampleDisposition {
    /// 合并优先级（同一路径被多个区域引用时取**信息量最高**的那次结果）：
    fn rank(self) -> u8 {
        match self {
            Self::Loaded => 3,
            Self::NotFound | Self::Unsupported | Self::Other | Self::Escape => 2,
            Self::NotLoaded => 1,
        }
    }
}

/// 把一次处置记进表（按 [`SampleDisposition::rank`] 合并，见该处说明）。
fn record_sample_disposition(
    table: &mut BTreeMap<String, SampleDisposition>,
    path: String,
    disposition: SampleDisposition,
) {
    match table.get(&path) {
        Some(existing) if existing.rank() >= disposition.rank() => {}
        _ => {
            table.insert(path, disposition);
        }
    }
}

/// 文件头是不是 WAV 家族（`RIFF`/`RF64` ＋ `WAVE`；与 app 的
fn looks_like_wav_family(path: &Path) -> bool {
    use std::io::Read as _;
    if !path.is_file() {
        return false;
    }
    let mut file = ok_or_return!(std::fs::File::open(path), false);
    let mut head = [0u8; 12];
    if file.read_exact(&mut head).is_err() {
        return false;
    }
    (&head[0..4] == b"RIFF" || &head[0..4] == b"RF64") && &head[8..12] == b"WAVE"
}

/// ⭐ 第五份报告 A-2：把一次**读失败**归档（⛔ 不返回 `Loaded`）。
fn classify_failed_read(resolved: &Path, reason: &str) -> SampleDisposition {
    if reason.contains("不再读盘") || reason.contains("拒绝再读") {
        return SampleDisposition::NotLoaded;
    }
    if reason.contains("内嵌映射表里没有样本") || reason.contains("不在会话 CAS 池里")
    {
        return SampleDisposition::NotFound;
    }
    if reason.contains("unrecognized or unsupported container format")
        || reason.contains("codec not enabled in this build")
        || reason.contains("不支持的位深")
        || reason.contains("UnsupportedDepth")
        || ((reason.contains("hound 失败") || reason.contains("Hound("))
            && !looks_like_wav_family(resolved))
    {
        return SampleDisposition::Unsupported;
    }
    if !resolved.exists() {
        return SampleDisposition::NotFound;
    }
    SampleDisposition::Other
}

/// SFZ 入口文件本身是 symlink 时的有效路径（T-FIX-2020694）：与目录
/// symlink 同一策略——跟随到目标，`#include` 沙箱与 `sample=` 相对
/// 解析都以目标所在目录为基准。旧实现以链接所在目录为沙箱，指向
/// 目录外的合法 SFZ 被误报为 `#include` 逃逸解析失败；经目录
/// symlink 到达同一目标却有效，两路自相矛盾。沙箱本身不放松：
/// 目标文本里的 `#include` 逃出目标目录仍拒绝。非 symlink 或
/// canonicalize 失败（断链）时原样返回，错误仍由后续读取响亮报。
fn effective_sfz_path(sfz_path: &Path) -> PathBuf {
    if std::fs::symlink_metadata(sfz_path).is_ok_and(|metadata| metadata.file_type().is_symlink())
        && let Ok(canonical) = std::fs::canonicalize(sfz_path)
    {
        return canonical;
    }
    sfz_path.to_path_buf()
}

/// `sample=` 的路径解析：先做词法沙箱检查，再相对 SFZ 文件所在目录解析，最后
pub fn resolve_sample_path(sfz_path: &Path, sample: &str) -> Result<PathBuf, yeban_sfz::SfzError> {
    let effective = effective_sfz_path(sfz_path);
    let base = effective
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let root = yeban_sfz::instrument::library_root_for_sfz(&effective);
    let normalized = normalize_sample_path(sample);
    yeban_sfz::instrument::resolve_sample_under_roots(base, &root, normalized.as_ref())
}

/// 把 SFZ 样本路径里的 Windows 分隔符 `\` 归一成 `/`（与 app 的
#[must_use]
fn normalize_sample_path(sample: &str) -> std::borrow::Cow<'_, str> {
    if sample.contains('\\') {
        std::borrow::Cow::Owned(sample.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(sample)
    }
}

/// 归一之后，`C:/…` 形式（盘符 ＋ 分隔符）算**绝对路径** —— 即使宿主是 Unix。
#[must_use]
fn is_windows_drive_absolute(sample: &Path) -> bool {
    sample.to_str().is_some_and(|text| {
        let bytes = text.as_bytes();
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
    })
}

/// 缓存里那张**路径 → 读取结果**表（`BTreeMap` ⇒ 路径字典序 ⇒ 确定性）。
type SampleEntries = BTreeMap<PathBuf, Result<SampleFileReading, String>>;

/// 一次调用里的**样本文件缓存**（去重 + 上界 + 逐条如实记账）。
#[derive(Debug, Default)]
pub struct SampleCache {
    entries: SampleEntries,
    frames_loaded: u64,
    truncated: bool,
    truncation: SampleTruncation,
    limits: SampleLimits,
}

impl SampleCache {
    /// 空缓存（用[`SampleLimits::default`]）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 空缓存，指定预算。
    #[must_use]
    pub fn with_limits(limits: SampleLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// 取一份样本（命中缓存则**不**重复读盘）。
    pub fn get(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        let Self {
            entries,
            frames_loaded,
            truncated,
            truncation,
            limits,
        } = self;
        cache_get(
            path,
            entries,
            frames_loaded,
            truncated,
            truncation,
            *limits,
            read_sample_file,
        )
    }

    /// 读成功的**不同**文件数。
    #[must_use]
    pub fn files_read(&self) -> usize {
        self.entries.values().filter(|entry| entry.is_ok()).count()
    }

    /// 读失败的**不同**文件数。
    #[must_use]
    pub fn files_failed(&self) -> usize {
        self.entries.values().filter(|entry| entry.is_err()).count()
    }

    /// 是否命中过任何上界。
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.truncated
    }

    /// 因上限被跳过的结构化记账（按上限分计）。
    #[must_use]
    pub const fn truncation(&self) -> SampleTruncation {
        self.truncation
    }

    /// 已解码的总帧数。
    #[must_use]
    pub const fn frames_loaded(&self) -> u64 {
        self.frames_loaded
    }

    /// 逐条缓存项的只读迭代（路径 → 结果；`BTreeMap` ⇒ 路径字典序 ⇒ 确定性）。
    pub fn entries_iter(
        &self,
    ) -> impl Iterator<Item = (&PathBuf, &Result<SampleFileReading, String>)> {
        self.entries.iter()
    }

    /// 逐条来源描述（成功与失败都收；顺序 = 路径字典序 ⇒ 确定性）。
    #[must_use]
    pub fn descriptions(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|(path, entry)| match entry {
                Ok(reading) => reading.describe.clone(),
                Err(reason) => format!("unreadable({path}): {reason}", path = path.display()),
            })
            .collect()
    }
}

/// 读一份样本时的**共同记账**（[`SampleCache`] 与 [`TrackSampleCache`] 共用同一份实现）。
#[allow(clippy::too_many_arguments)]
fn cache_get(
    path: &Path,
    entries: &mut SampleEntries,
    frames_loaded: &mut u64,
    truncated: &mut bool,
    truncation: &mut SampleTruncation,
    limits: SampleLimits,
    read: impl FnOnce(&Path) -> Result<SampleFileReading, String>,
) -> Result<SampleFileReading, String> {
    if let Some(hit) = entries.get(path) {
        return hit.clone();
    }
    if limits.files_exhausted(entries.len()) {
        *truncated = true;
        truncation.record(TruncationCause::FileCount);
        let reason = format!(
            "已有 {} 个不同样本文件, 达到本次调用的上限 {} ⇒ 不再读盘 (⛔ 不静默截断; \
             可用实参 maxSampleFiles 提高, 0 = 不限)",
            entries.len(),
            limits.max_files
        );
        entries.insert(path.to_path_buf(), Err(reason.clone()));
        return Err(reason);
    }
    let outcome = match read(path) {
        Ok(reading) => {
            if limits.frames_exceeded(*frames_loaded, reading.frames) {
                *truncated = true;
                truncation.record(TruncationCause::FrameTotal);
                Err(format!(
                    "累计样本帧数会超过本次调用的上限 {} 帧 (已读 {}, 本文件 {} 帧), 拒绝再读 {} \
                     (⛔ 不静默截断; 可用实参 maxSampleFrames 提高, 0 = 不限)",
                    limits.max_frames,
                    *frames_loaded,
                    reading.frames,
                    path.display()
                ))
            } else {
                *frames_loaded = frames_loaded.saturating_add(reading.frames);
                Ok(reading)
            }
        }
        Err(reason) => {
            if let Some(cause) = classify_sample_failure(&reason) {
                *truncated = true;
                truncation.record(cause);
            }
            Err(reason)
        }
    };
    entries.insert(path.to_path_buf(), outcome.clone());
    outcome
}

/// [`load_with`] 的**只读样本视图**：让"装载"既能用一次性缓存（[`SampleCache`]），
pub trait SampleReads {
    /// 取一份样本（命中 ⇒ **不**重复读盘）。
    fn get(&mut self, path: &Path) -> Result<SampleFileReading, String>;
    /// 把一条 `sample=` 解析成交给 [`SampleReads::get`] 的路径。
    fn resolve_sample(&self, sfz_path: &Path, raw: &str) -> Result<PathBuf, yeban_sfz::SfzError> {
        resolve_sample_path(sfz_path, raw)
    }
    /// 一条声明样本**现在可不可得**（只探存在、不读字节；T-FIX-2020567：
    /// demand-load 跳过的区域也要分清「没触发但文件在」与「文件根本不在」，
    /// 后者是缺失、必须披露，不能与未加载混为一谈）。
    fn sample_available(&self, sfz_path: &Path, raw: &str) -> bool {
        self.resolve_sample(sfz_path, raw)
            .is_ok_and(|resolved| resolved.is_file())
    }
    /// 声明样本存在但不是普通文件（FIFO/设备/目录，symlink 跟随判定）时
    /// 的拒绝文案；不存在或普通文件为 `None`。demand-load 跳过的区域
    /// 也要披露它（T-FIX-2020876：lazy 不得 warnings 空假成功）。
    /// 内嵌腿不读盘，覆写为恒 `None`。
    fn non_regular_sample(&self, sfz_path: &Path, raw: &str) -> Option<String> {
        let resolved = self.resolve_sample(sfz_path, raw).ok()?;
        let metadata = std::fs::metadata(&resolved).ok()?;
        non_regular_sample_reason(&resolved, &metadata)
            .map(|reason| format!("unreadable({}): {reason}", resolved.display()))
    }
    /// 本次调用已经过的**路径 → 结果**表（装载读数的唯一来源）。
    fn entries(&self) -> &SampleEntries;
    /// 是否命中过任何上界。
    fn truncated(&self) -> bool;
    /// 因上限被跳过的结构化记账（按上限分计）。
    fn truncation(&self) -> SampleTruncation;
    /// 本次调用累计解码帧数（上界③的记账值）。
    fn frames_loaded(&self) -> u64;
    /// 这次读取用的预算（回显用；⛔ 不从常量再读一遍 —— 那样会在"调用方覆盖过"时说错话）。
    fn limits(&self) -> SampleLimits;
}

impl SampleReads for SampleCache {
    fn get(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        SampleCache::get(self, path)
    }

    fn entries(&self) -> &SampleEntries {
        &self.entries
    }

    fn truncated(&self) -> bool {
        self.truncated
    }

    fn truncation(&self) -> SampleTruncation {
        self.truncation
    }

    fn frames_loaded(&self) -> u64 {
        self.frames_loaded
    }

    fn limits(&self) -> SampleLimits {
        self.limits
    }
}

/// ⭐ `#276`：**一次渲染调用内**已解码样本的共享池。
#[derive(Debug, Default)]
pub struct SampleStore {
    decoded: SampleEntries,
}

impl SampleStore {
    /// 空池。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 池里没有 ⇒ 真读一次并记住（成功与失败都记）；池里有 ⇒ 直接复用。
    fn read(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        if let Some(hit) = self.decoded.get(path) {
            return hit.clone();
        }
        let outcome = read_sample_file(path);
        self.decoded.insert(path.to_path_buf(), outcome.clone());
        outcome
    }

    /// 本次渲染**真的解码成功**的不同文件数（判据读数；⛔ 不是某条轨的装载读数）。
    #[must_use]
    pub fn decoded_files(&self) -> usize {
        self.decoded.values().filter(|entry| entry.is_ok()).count()
    }
}

/// 一条轨在共享池上的**预算视图**（记账口径与 [`SampleCache`] 逐条相同）。
#[derive(Debug)]
pub struct TrackSampleCache<'a> {
    store: &'a mut SampleStore,
    entries: SampleEntries,
    frames_loaded: u64,
    truncated: bool,
    truncation: SampleTruncation,
    limits: SampleLimits,
}

impl<'a> TrackSampleCache<'a> {
    /// 在共享池上开一条轨的预算视图（[`SampleLimits::default`]）。
    #[must_use]
    pub fn new(store: &'a mut SampleStore) -> Self {
        Self::with_limits(store, SampleLimits::default())
    }

    /// 在共享池上开一条轨的预算视图，指定预算（渲染实参透传的那一份）。
    #[must_use]
    pub fn with_limits(store: &'a mut SampleStore, limits: SampleLimits) -> Self {
        Self {
            store,
            entries: SampleEntries::new(),
            frames_loaded: 0,
            truncated: false,
            truncation: SampleTruncation::default(),
            limits,
        }
    }
}

impl SampleReads for TrackSampleCache<'_> {
    fn get(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        let Self {
            store,
            entries,
            frames_loaded,
            truncated,
            truncation,
            limits,
        } = self;
        cache_get(
            path,
            entries,
            frames_loaded,
            truncated,
            truncation,
            *limits,
            |resolved| store.read(resolved),
        )
    }

    fn entries(&self) -> &SampleEntries {
        &self.entries
    }

    fn truncated(&self) -> bool {
        self.truncated
    }

    fn truncation(&self) -> SampleTruncation {
        self.truncation
    }

    fn frames_loaded(&self) -> u64 {
        self.frames_loaded
    }

    fn limits(&self) -> SampleLimits {
        self.limits
    }
}

/// SFZ 装载/导出的错误码（全部取自 `ADR-0001` D25 的 20 值联集，⛔ 不发明新码）。
const CODE_IO: ErrorCode = ErrorCode::IoError;
const CODE_RANGE: ErrorCode = ErrorCode::InvalidParameterRange;
const CODE_RENDER: ErrorCode = ErrorCode::RenderFailed;

/// 一条区域的只读摘要。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionSummary {
    /// 区域下标（文件里的顺序）。
    pub index: usize,
    /// `sample=` 的原始取值（**原样登记**；它指向的文件读到没有，见 `sample_file_state`）。
    pub sample: String,
    /// 键下限（`lokey`）。
    pub key_low: i32,
    /// 键上限（`hikey`）。
    pub key_high: i32,
    /// 力度下限（`lovel`）。
    pub velocity_low: u8,
    /// 力度上限（`hivel`）。
    pub velocity_high: u8,
    /// 根音（`pitch_keycenter`）。
    pub pitch_keycenter: i32,
    /// ⭐ 滤波类型（`fil_type` 的规范名，见 [`FilterType::name`]；缺省
    pub filter_type: FilterType,
    /// ⭐ 滤波增益（`fil_gain`，dB，原样；缺省 0）。
    pub filter_gain_db: f32,
    /// 是否由音符触发（`key=-1` 时为 `false`）。
    pub trigger_by_note: bool,
    /// 该区域是否要求循环（`loop_mode` 命中且窗口有效）——本实现**不**展开循环。
    pub loops: bool,
    /// ⭐ `sample=` 是**内建静音伪样本** `*silence`（任务单 `#218`）。
    pub builtin_silence: bool,
    /// `sample=` 指向的文件的**读取真相**：`file(<path> frames=N rate=R)`（读到了）
    pub sample_file_state: String,
    /// ⭐ CC 门控（`loccN` / `hiccN` 归约后的闭区间，解析产物 [`Region::cc_gates`]
    pub cc_gates: Vec<CcGate>,
    /// ⭐ CC 触发门（`on_loccN` / `on_hiccN` 归约后的闭区间，解析产物
    pub cc_triggers: Vec<CcGate>,
    /// ⭐ `amplitude` 基值（线性百分比，缺省 [`AMPLITUDE_DEFAULT_PERCENT`] = 100）。
    pub amplitude: f32,
    /// ⭐ `amplitude` 族的 CC 调制项（[`Region::cc_modulations`] 里
    pub amplitude_cc_mods: Vec<CcMod>,
    /// keyswitch 门控（`sw_last`/`sw_default`/`sw_lokey`/`sw_hikey`/`sw_down`/
    /// `sw_up`/`sw_previous` + `sw_label`，解析产物原样；无门控时全空）。
    pub keyswitch: KeyswitchSummary,
}

/// 一条区域的 keyswitch 映射摘要（T-FIX-2020921：此前 MCP 回执完全不披露，
/// 调用方无从知道哪个键切哪层、开机当前层是哪层）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyswitchSummary {
    ///  原样登记。
    pub sw_last: Option<u8>,
    ///  原样登记。
    pub sw_default: Option<u8>,
    ///  原样登记。
    pub sw_lokey: u8,
    ///  原样登记。
    pub sw_hikey: u8,
    ///  原样登记。
    pub sw_down: Option<u8>,
    ///  原样登记。
    pub sw_up: Option<u8>,
    ///  原样登记。
    pub sw_previous: Option<u8>,
    ///  原样登记。
    pub label: Option<String>,
}

impl KeyswitchSummary {
    fn is_gated(&self) -> bool {
        self.sw_last.is_some()
            || self.sw_down.is_some()
            || self.sw_up.is_some()
            || self.sw_previous.is_some()
            || self.label.is_some()
    }
    fn to_value(&self) -> serde_json::Value {
        if !self.is_gated() {
            return serde_json::Value::Null;
        }
        serde_json::json!({
            "swLast": self.sw_last,
            "swDefault": self.sw_default,
            "swRange": [self.sw_lokey, self.sw_hikey],
            "swDown": self.sw_down,
            "swUp": self.sw_up,
            "swPrevious": self.sw_previous,
            "label": self.label,
        })
    }
}

impl RegionSummary {
    fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "index": self.index,
            "sample": self.sample,
            "keyRange": [self.key_low, self.key_high],
            "velocityRange": [self.velocity_low, self.velocity_high],
            "pitchKeycenter": self.pitch_keycenter,
            "filterType": self.filter_type.name(),
            "filterImplemented": self.filter_type.is_implemented(),
            "filterGainDb": self.filter_gain_db,
            "triggerByNote": self.trigger_by_note,
            "loops": self.loops,
            "builtinSilence": self.builtin_silence,
            "sampleFileState": self.sample_file_state,
            "ccGates": self.cc_gates.iter().map(|gate| serde_json::json!({
                "cc": gate.cc,
                "lo": gate.lo,
                "hi": gate.hi,
            })).collect::<Vec<_>>(),
            "ccTriggers": self.cc_triggers.iter().map(|gate| serde_json::json!({
                "cc": gate.cc,
                "lo": gate.lo,
                "hi": gate.hi,
            })).collect::<Vec<_>>(),
            "amplitude": self.amplitude,
            "amplitudeCcMods": self.amplitude_cc_mods.iter().map(|m| serde_json::json!({
                "cc": m.cc,
                "delta": m.delta,
                "curve": m.curve,
            })).collect::<Vec<_>>(),
            "keyswitch": self.keyswitch.to_value(),
        })
    }
}

/// ⭐ **乐器初值状态下的门控普查**（装载期一次算清，⛔ 不是渲染期判定）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CcGateCensus {
    /// 乐器初值下不可发声的区域总数（门控与振幅的**并集**，同一区域只计一次）。
    pub silent_regions: usize,
    /// 其中因 CC 门控不含初值而静音的区域数。
    pub gate_silent_regions: usize,
    /// 其中因有效振幅为 0 而静音的区域数。
    pub amplitude_silent_regions: usize,
    /// 其中振幅**静态为 0**（`amplitude=0` 且无振幅 CC 调制）的区域数：
    /// 任何 CC 都救不回来（ISS-MYA406GQ-0CB692），不得归因 CC 门控。
    pub static_amplitude_silent_regions: usize,
    /// 涉及的 CC 号（升序去重）：静音区域的门控 CC ＋ 振幅调制 CC。
    pub cc_numbers: Vec<u8>,
}

impl CcGateCensus {
    /// 回执形态（`response_data` / `preview` 的 `ccGateCensus` 键）。
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "silentAtDefaultCc": self.silent_regions,
            "byGate": self.gate_silent_regions,
            "byAmplitude": self.amplitude_silent_regions,
            "byStaticAmplitude": self.static_amplitude_silent_regions,
            "ccNumbers": self.cc_numbers,
        })
    }
}

/// `initialCc` 的回执形态：控制器号 → 值（JSON 对象键 = 十进制字符串；
pub fn initial_cc_value(initial_cc: &BTreeMap<u8, u8>) -> serde_json::Value {
    serde_json::Value::Object(
        initial_cc
            .iter()
            .map(|(controller, value)| (controller.to_string(), serde_json::Value::from(*value)))
            .collect(),
    )
}

/// 对一整件乐器做 [`CcGateCensus`] 普查（纯函数：只读解析产物，⛔ 不碰文件系统）。
#[must_use]
pub fn cc_gate_census(instrument: &Instrument<'_>) -> CcGateCensus {
    cc_gate_census_seeded(instrument, &BTreeMap::new())
}

/// Re-parse an SFZ file only to recompute `cc_seed_defaults` and `cc_census`
/// when reusing a cached digest with different `initialCc` values.
pub fn recompute_cc_metadata(
    path: &Path,
    initial_cc: &BTreeMap<u8, u8>,
) -> Result<(BTreeMap<u16, u8>, CcGateCensus), Fault> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        fault_json!(
            io_error,
            format!("读 SFZ 文件失败: {} ({error})", path.display()),
            "reason": "sfzReadFailed",
            "path": path.display().to_string(),
        )
    })?;
    let instrument = yeban_sfz::parser::parse_text(&text, &ParseLimits::default())
        .map_err(|error| sfz_fault(&error))?;
    let cc_census = if initial_cc.is_empty() {
        cc_gate_census(&instrument)
    } else {
        cc_gate_census_seeded(&instrument, initial_cc)
    };
    let cc_seed_defaults =
        yeban_sfz::instrument::merged_cc_defaults(instrument.cc_defaults(), initial_cc);
    Ok((cc_seed_defaults, cc_census))
}

/// Dependency-free `VoiceFilter`-equivalent filter for `yeban_render_sfz_wav`
/// preview parity with `yeban-engine`'s `yeban-dsp::voice_filter::VoiceFilter`
/// (no `yeban-dsp` dependency in `yeban-mcp`).
fn apply_preview_filter(
    fil_type: yeban_sfz::instrument::FilterType,
    cutoff_hz: f32,
    resonance_db: f32,
    gain_db: f32,
    sample_rate: f32,
    samples: &mut [f32],
) {
    use std::f32::consts::{FRAC_1_SQRT_2, PI, SQRT_2, TAU};
    use yeban_sfz::instrument::FilterType;
    if samples.is_empty()
        || !cutoff_hz.is_finite()
        || !sample_rate.is_finite()
        || sample_rate <= 0.0
    {
        return;
    }
    let fc = cutoff_hz.clamp(1.0, sample_rate * 0.495);
    let db = if resonance_db.is_finite() {
        resonance_db.clamp(0.0, 40.0)
    } else {
        0.0
    };
    let gain = if gain_db.is_finite() {
        gain_db.clamp(-96.0, 96.0)
    } else {
        0.0
    };
    let stages: usize = match fil_type {
        FilterType::Lowpass4p | FilterType::Highpass4p => 2,
        FilterType::Lowpass6p | FilterType::Highpass6p => 3,
        _ => 1,
    };
    let q = if db == 0.0 {
        1.0
    } else {
        10.0_f32.powf(db / (stages as f32) / 20.0)
    };
    let run_section = |buf: &mut [f32], b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32| {
        if !a0.is_finite() || a0 == 0.0 {
            return;
        }
        let inv_a0 = 1.0 / a0;
        let (nb0, nb1, nb2, na1, na2) = (
            b0 * inv_a0,
            b1 * inv_a0,
            b2 * inv_a0,
            a1 * inv_a0,
            a2 * inv_a0,
        );
        let (mut z1, mut z2) = (0.0_f32, 0.0_f32);
        for x in buf.iter_mut() {
            let inp = if x.is_finite() { *x } else { 0.0 };
            let y = nb0 * inp + z1;
            let y = if y.is_finite() { y } else { 0.0 };
            z1 = nb1 * inp - na1 * y + z2;
            z2 = nb2 * inp - na2 * y;
            *x = y;
        }
    };

    if matches!(fil_type, FilterType::Pink) {
        // Paul Kellet 3-pole parallel pink noise filter (matching `VoiceFilterKind::Pink`).
        let poles = [
            (0.997_65_f32, 0.099_046_f32),
            (0.963_f32, 0.296_516_f32),
            (0.57_f32, 1.052_691_f32),
        ];
        let mut s = [0.0_f32; 3];
        for x in samples.iter_mut() {
            let inp = if x.is_finite() { *x } else { 0.0 };
            let mut sum = 0.0_f32;
            for (slot, &(pa, pb)) in s.iter_mut().zip(&poles) {
                let y = pb * inp + pa * *slot;
                *slot = if y.is_finite() { y } else { 0.0 };
                sum += *slot;
            }
            *x = sum;
        }
        return;
    }

    let w0 = TAU * (fc / sample_rate);
    let (sin_w0, cos_w0) = (w0.sin(), w0.cos());
    let alpha_for = |qv: f32| sin_w0 / (2.0 * qv.max(0.05));
    let (b0, b1, b2, a0, a1, a2) = match fil_type {
        FilterType::Lowpass1p => {
            let p = (-TAU * fc / sample_rate).exp();
            (1.0 - p, 0.0, 0.0, 1.0, -p, 0.0)
        }
        FilterType::Highpass1p => {
            let p = (-TAU * fc / sample_rate).exp();
            (p, -p, 0.0, 1.0, -p, 0.0)
        }
        FilterType::Allpass1p => {
            let t = (PI * fc / sample_rate).tan();
            let a = (t - 1.0) / (t + 1.0);
            (a, 1.0, 0.0, 1.0, a, 0.0)
        }
        FilterType::Lowpass2p | FilterType::Lowpass4p | FilterType::Lowpass6p => {
            let alpha = alpha_for(q);
            (
                (1.0 - cos_w0) * 0.5,
                1.0 - cos_w0,
                (1.0 - cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            )
        }
        FilterType::Highpass2p | FilterType::Highpass4p | FilterType::Highpass6p => {
            let alpha = alpha_for(q);
            (
                (1.0 + cos_w0) * 0.5,
                -(1.0 + cos_w0),
                (1.0 + cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            )
        }
        FilterType::Bandpass2p => {
            let alpha = alpha_for(q);
            (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
        }
        FilterType::Bpf1p => {
            let alpha = alpha_for(FRAC_1_SQRT_2);
            (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
        }
        FilterType::Bandreject2p => {
            let alpha = alpha_for(q);
            (
                1.0,
                -2.0 * cos_w0,
                1.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            )
        }
        FilterType::Brf1p => {
            let alpha = alpha_for(FRAC_1_SQRT_2);
            (
                1.0,
                -2.0 * cos_w0,
                1.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            )
        }
        FilterType::Lpf2pSv | FilterType::Hpf2pSv | FilterType::Bpf2pSv | FilterType::Brf2pSv => {
            let g = (PI * fc / sample_rate).tan();
            let k = 1.0 / q.max(0.05);
            let d0 = 1.0 + k * g + g * g;
            let d1 = 2.0 * (g * g - 1.0);
            let d2 = 1.0 - k * g + g * g;
            let (nb0, nb1, nb2) = match fil_type {
                FilterType::Lpf2pSv => (g * g, 2.0 * g * g, g * g),
                FilterType::Hpf2pSv => (1.0, -2.0, 1.0),
                FilterType::Bpf2pSv => (g, 0.0, -g),
                _ => (1.0 + g * g, d1, 1.0 + g * g),
            };
            (nb0, nb1, nb2, d0, d1, d2)
        }
        FilterType::Peak2p => {
            // Match `VoiceFilterKind::Peak2p`: uses `resonance_db` with fixed Q = 1.0.
            let a_lin = 10.0_f32.powf(db / 40.0);
            let alpha = alpha_for(1.0);
            (
                1.0 + alpha * a_lin,
                -2.0 * cos_w0,
                1.0 - alpha * a_lin,
                1.0 + alpha / a_lin,
                -2.0 * cos_w0,
                1.0 - alpha / a_lin,
            )
        }
        FilterType::Peaking => {
            let a_lin = 10.0_f32.powf(gain / 40.0);
            let alpha = alpha_for(q);
            (
                1.0 + alpha * a_lin,
                -2.0 * cos_w0,
                1.0 - alpha * a_lin,
                1.0 + alpha / a_lin,
                -2.0 * cos_w0,
                1.0 - alpha / a_lin,
            )
        }
        FilterType::LowShelf => {
            let a_lin = 10.0_f32.powf(gain / 40.0);
            let alpha = sin_w0 * 0.5 * SQRT_2;
            let sq = 2.0 * a_lin.sqrt() * alpha;
            (
                a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w0 + sq),
                2.0 * a_lin * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w0),
                a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w0 - sq),
                (a_lin + 1.0) + (a_lin - 1.0) * cos_w0 + sq,
                -2.0 * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w0),
                (a_lin + 1.0) + (a_lin - 1.0) * cos_w0 - sq,
            )
        }
        FilterType::HighShelf => {
            let a_lin = 10.0_f32.powf(gain / 40.0);
            let alpha = sin_w0 * 0.5 * SQRT_2;
            let sq = 2.0 * a_lin.sqrt() * alpha;
            (
                a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w0 + sq),
                -2.0 * a_lin * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w0),
                a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w0 - sq),
                (a_lin + 1.0) - (a_lin - 1.0) * cos_w0 + sq,
                2.0 * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w0),
                (a_lin + 1.0) - (a_lin - 1.0) * cos_w0 - sq,
            )
        }
        FilterType::Comb => {
            // Match `VoiceFilterKind::Comb`: bandpass resonator at `q * 4.0`.
            let alpha = alpha_for(q * 4.0);
            (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
        }
        FilterType::Pink => unreachable!("Pink handled above"),
    };
    for _ in 0..stages {
        run_section(samples, b0, b1, b2, a0, a1, a2);
    }
}

/// Collect SFZ opcodes present on a region that standalone `yeban_render_sfz_wav` preview does not execute.
fn collect_preview_unapplied_opcodes(
    region: &Region<'_>,
    out: &mut std::collections::BTreeSet<&'static str>,
) {
    if region.delay > 0.0 {
        out.insert("delay");
    }
    if !region.delay_ccs.is_empty() {
        out.insert("delay_ccN");
    }
    let ks = region.keyswitch_gate();
    if ks.sw_last.is_some()
        || ks.sw_down.is_some()
        || ks.sw_up.is_some()
        || ks.sw_previous.is_some()
    {
        out.insert("sw_last/sw_down/sw_up/sw_previous");
    }
    if !region.lfos.is_empty() {
        out.insert("lfoN_*");
    }
    if region.fillfo.depth != 0.0 || !region.fillfo.depth_cc.is_empty() {
        out.insert("fillfo_*");
    }
    if region.fileg != yeban_sfz::eg::EgDef::EMPTY {
        out.insert("fileg_*");
    }
    if region.pitcheg != yeban_sfz::eg::EgDef::EMPTY {
        out.insert("pitcheg_*");
    }
    if region.amplfo.depth != 0.0 || !region.amplfo.depth_cc.is_empty() {
        out.insert("amplfo_*");
    }
    if region.pitchlfo.depth != 0.0 || !region.pitchlfo.depth_cc.is_empty() {
        out.insert("pitchlfo_*");
    }
    if region.eq.iter().any(|b| b.gain_db != 0.0) {
        out.insert("eqN_*");
    }
    if !region.var_mods.is_empty() {
        out.insert("varNN_*");
    }
}

/// ⭐ **带用户初始 CC 的门控普查**：探针 = 生效种子值（用户初始值 ?? 文件缺省）。
#[must_use]
pub fn cc_gate_census_seeded(
    instrument: &Instrument<'_>,
    initial_cc: &BTreeMap<u8, u8>,
) -> CcGateCensus {
    let probe = |cc: u8| {
        initial_cc
            .get(&cc)
            .copied()
            .or_else(|| instrument.cc_default(u16::from(cc)))
            .unwrap_or(0)
    };
    cc_gate_census_with_probe(instrument, &probe)
}

/// 在给定 CC 探针下对一整件乐器做 [`CcGateCensus`] 普查（纯函数：只读解析
fn cc_gate_census_with_probe(
    instrument: &Instrument<'_>,
    probe: &dyn Fn(u8) -> u8,
) -> CcGateCensus {
    let mut census = CcGateCensus::default();
    let mut cc_numbers: BTreeSet<u8> = BTreeSet::new();
    for region in instrument.regions() {
        let gate_hit = region
            .cc_gates
            .iter()
            .chain(&region.cc_triggers)
            .any(|gate| !(gate.lo <= probe(gate.cc) && probe(gate.cc) <= gate.hi));
        let amplitude_hit = instrument.amplitude_value_with_cc(region, probe).0 == 0.0;
        if gate_hit {
            census.gate_silent_regions += 1;
            for gate in region.cc_gates.iter().chain(&region.cc_triggers) {
                if !(gate.lo <= probe(gate.cc) && probe(gate.cc) <= gate.hi) {
                    cc_numbers.insert(gate.cc);
                }
            }
        }
        if amplitude_hit {
            census.amplitude_silent_regions += 1;
            let static_zero = region.amplitude == 0.0
                && !region
                    .cc_modulations()
                    .iter()
                    .any(|m| m.target == ModTarget::Amplitude && m.delta != 0.0);
            if static_zero {
                census.static_amplitude_silent_regions += 1;
            }
            for m in region
                .cc_modulations()
                .iter()
                .filter(|m| m.target == ModTarget::Amplitude)
            {
                cc_numbers.insert(m.cc);
            }
        }
        if gate_hit || amplitude_hit {
            census.silent_regions += 1;
        }
    }
    census.cc_numbers = cc_numbers.into_iter().collect();
    census
}

/// 一条**播放区间为空**的区域（`offset` 越过样本末尾，或 `end` 在 `offset` 之前）：
/// 样本文件读到了、区域也命中，但实际播放零帧（ISS-MYA2C0WK-658F61）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptySampleSpan {
    /// 区域下标（文件里的顺序）。
    pub region_index: usize,
    /// `sample=` 的原始取值。
    pub sample: String,
    /// 声明的 `offset`（采样点）。
    pub offset: u32,
    /// 声明的 `end`（含端点；`None` ＝ 未声明，播到样本末尾）。
    pub end: Option<u32>,
    /// 样本帧数（未解码时为 `None`，此时只有 `end < offset` 可判定）。
    pub sample_frames: Option<u64>,
}

impl EmptySampleSpan {
    fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "region": self.region_index,
            "sample": self.sample,
            "offset": self.offset,
            "end": self.end,
            "sampleFrames": self.sample_frames,
        })
    }
}

/// 区域的播放区间是否为空（装载报告的唯一判定）。
/// `end=-1`（[`SampleEnd::Silent`]）与内建静音是**有意**静音，不算空区间缺陷。
fn empty_sample_span(
    region_index: usize,
    region: &Region<'_>,
    sample_frames: Option<u64>,
) -> Option<EmptySampleSpan> {
    if region.is_builtin_silence() || matches!(region.end, SampleEnd::Silent) {
        return None;
    }
    let empty = match region.playback_span() {
        None => true,
        Some(span) => match sample_frames {
            Some(frames) => span.end.unwrap_or(frames).min(frames) <= span.start,
            None => false,
        },
    };
    empty.then(|| EmptySampleSpan {
        region_index,
        sample: region.sample.as_ref().to_owned(),
        offset: region.offset,
        end: match region.end {
            SampleEnd::Inclusive(end) => Some(end),
            _ => None,
        },
        sample_frames,
    })
}

/// 一次 SFZ 装载的**已解析**产物（`plan` 的产物；`apply` 把它放进会话 registry）。
#[derive(Clone, Debug)]
pub struct SfzLoad {
    /// 会话内 instrumentId。
    pub id: u64,
    /// 磁盘路径（响应里原样回显）。
    pub path: PathBuf,
    /// 文件字节数。
    pub bytes: u64,
    /// 文件内容的 SHA-256（`AssetHash` 的文本形态）。
    pub digest: String,
    /// SFZ 原文（根文件；会话 registry 的载荷之一）。
    pub text: String,
    /// ⭐ 已展开 `#include` 的片段序列（`Some` ⇒ `parse_sources`；`None` ⇒ 纯文本
    pub sources: Option<Arc<[SfzSource]>>,
    /// ⭐ 容错展开时被跳过的 include（空 ⇒ 全部目标都读到了）。
    pub include_issues: Vec<IncludeIssue>,
    /// ⭐ T-FIX-2005425：成功命中的 include（含实际落盘路径与入口/Programs 基准）。
    pub include_hits: Vec<IncludeHit>,
    /// ⭐ 解析器的非致命降级 / 钳位告警（未知 opcode、越界值钳位、丢弃的段等）。
    pub parser_warnings: Vec<Warning>,
    /// 区域摘要（顺序 = 文件里的顺序）。
    pub regions: Vec<RegionSummary>,
    /// ⭐ **引擎摊平口径**的静音区域数（缺样本 ＋ 内建静音；任务单 `#218` 起计数、
    pub silent_regions: usize,
    /// ⭐ 内建静音（`sample=*silence`）的**子集**（任务单 `#218`）。
    pub builtin_silent_regions: usize,
    /// ⭐ 播放区间为空的区域（[`empty_sample_span`]；已解码者同时计入
    /// [`Self::silent_regions`]，按需跳过解码者只在此登记并告警）。
    pub empty_span_regions: Vec<EmptySampleSpan>,
    /// ⭐ P1 按需装载：本次渲染因判定为不会发声而跳过解码的区域数。
    pub skipped_regions: usize,
    /// 是否复用了已装载的同一份内容（内容寻址 ⇒ 同文本同一个 instrumentId）。
    pub reused: bool,
    /// 请求的样本侧采样率（进报告；它只用于**回退正弦**与报告口径）。
    pub sample_hz: f32,
    /// 本次装载**真的读到**的样本文件来源描述（升序；空 = 一个都没读到）。
    pub sample_sources: Vec<String>,
    /// 读失败的样本文件（`unreadable(...)` 摘要，升序）。
    pub sample_failures: Vec<String>,
    /// ⭐ 第五份报告 A-2：每个被引用样本的**处置**（键 = `sample=` 有效路径
    pub sample_dispositions: BTreeMap<String, SampleDisposition>,
    /// 是否命中过读盘上界（文件数 / 累计帧数 / 单文件字节数）。
    pub sample_reads_truncated: bool,
    /// 累计解码帧数（所有读成功的文件之和）。
    pub sample_frames_loaded: u64,
    /// ⭐ 因上限被跳过的**结构化**记账（按上限分计；全 0 ＝ 没命中过上限）。
    pub sample_truncation: SampleTruncation,
    /// ⭐ 因上限命中而静音的区域数（[`Self::silent_regions`] 中可归因于预算
    pub budget_silent_regions: usize,
    /// ⭐ 本次装载**用的**预算（回显；`sampleReadsTruncated` 是不是"被这条预算"截的，
    pub limits: SampleLimits,
    /// ⭐ 生效种子状态下的门控普查（[`cc_gate_census`]，装载期与摘要同一次解析算出）。
    pub cc_census: CcGateCensus,
    /// ⭐ 用户显式初始 CC（`yeban_load_sfz.initialCc` / 预制 `cc` 段；空表 =
    pub initial_cc: BTreeMap<u8, u8>,
    /// ⭐ **生效 CC 种子缺省表** = 文件 `<control> set_ccN` ⊕ 用户初始 CC
    pub cc_seed_defaults: BTreeMap<u16, u8>,
}

/// 解析器告警的统一 JSON 形态（装载与 standalone 预览共用同一口径）。
fn parser_warning_value(warning: &Warning) -> serde_json::Value {
    serde_json::json!({
        "code": "sfzParserWarning",
        "severity": "warning",
        "blocking": false,
        "display": warning.to_string(),
        "detail": format!("{warning:?}"),
        "hint": "解析器对这份 SFZ 的某条声明做了降级或钳位；按 display 修正文件后重新装载。⛔ 不是装载失败，但⛔ 也不代表文件被原样执行。",
    })
}

impl SfzLoad {
    /// 装载的样本来源**汇总文案**（如实：读到就点名文件，读不到就说原因）。
    #[must_use]
    pub fn sample_source(&self) -> String {
        let silence_note = if self.builtin_silent_regions > 0 {
            format!("; {} 个区域内建静音", self.builtin_silent_regions)
        } else {
            String::new()
        };
        match (self.sample_sources.first(), self.sample_failures.first()) {
            (Some(first), _) => format!(
                "{first}{}{silence_note}",
                if self.sample_sources.len() > 1 {
                    format!("; 另 {} 个见 sampleSources", self.sample_sources.len() - 1)
                } else {
                    String::new()
                }
            ),
            (None, Some(reason)) => {
                format!("{SAMPLE_SOURCE} ({SINE_FALLBACK_SCOPE}) (回退: {reason}){silence_note}")
            }
            (None, None) if self.builtin_silent_regions > 0 => BUILTIN_SILENCE_SOURCE.to_owned(),
            (None, None) => format!("{SAMPLE_SOURCE} ({SINE_FALLBACK_SCOPE})"),
        }
    }

    /// ⭐ 第五份报告 A-2：处置 = [`SampleDisposition::NotFound`] 的样本路径
    #[must_use]
    pub fn not_found_sample_paths(&self) -> Vec<String> {
        self.paths_with_disposition(SampleDisposition::NotFound)
    }

    /// ⭐ 第五份报告 A-2：处置 = [`SampleDisposition::NotLoaded`] 的样本路径
    #[must_use]
    pub fn not_loaded_sample_paths(&self) -> Vec<String> {
        self.paths_with_disposition(SampleDisposition::NotLoaded)
    }

    /// ⭐ T-FIX-1137：处置 = [`SampleDisposition::Escape`] 的样本路径
    #[must_use]
    pub fn escaped_sample_paths(&self) -> Vec<String> {
        self.paths_with_disposition(SampleDisposition::Escape)
    }

    /// ⭐ T-FIX-1137：读失败里**沙箱拒绝**的路径数（单位：条）。
    #[must_use]
    pub fn unreadable_escape_count(&self) -> usize {
        self.sample_dispositions
            .values()
            .filter(|d| **d == SampleDisposition::Escape)
            .count()
    }

    /// ⭐ 第五份报告 A-2：读失败两档的计数 `(unsupported, other)`（单位：路径条数）。
    #[must_use]
    pub fn unreadable_counts(&self) -> (usize, usize) {
        let unsupported = self
            .sample_dispositions
            .values()
            .filter(|d| **d == SampleDisposition::Unsupported)
            .count();
        let other = self
            .sample_dispositions
            .values()
            .filter(|d| **d == SampleDisposition::Other)
            .count();
        (unsupported, other)
    }

    fn paths_with_disposition(&self, wanted: SampleDisposition) -> Vec<String> {
        self.sample_dispositions
            .iter()
            .filter(|(_, d)| **d == wanted)
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// **只读**地把原文（或已展开的片段序列）交给 `yeban-sfz` 的解析器
    pub fn with_instrument<R>(&self, f: impl FnOnce(&Instrument<'_>) -> R) -> Result<R, Fault> {
        parse_expanded(&self.text, self.sources.as_deref()).map(|instrument| f(&instrument))
    }

    /// ⭐ 被跳过的 `#include` 的 JSON 形态（`line` / `path` / `kind` / `tried` / `display`）。
    #[must_use]
    pub fn include_issues_value(&self) -> serde_json::Value {
        include_issues_value(&self.include_issues)
    }

    /// ⭐ T-FIX-2005425：成功命中的 `#include` 的 JSON 形态。
    #[must_use]
    pub fn include_hits_value(&self) -> serde_json::Value {
        include_hits_value(&self.include_hits)
    }

    /// 经 `Programs/` 回退命中的 include 条数。
    #[must_use]
    pub fn include_fallback_count(&self) -> usize {
        self.include_hits
            .iter()
            .filter(|hit| hit.base == yeban_sfz::IncludeBase::ProgramsDirectory)
            .count()
    }

    /// ⭐ G4（`[MCP-TOOL-EXT-SFZ-LOAD]`）：样本读不到时的**非阻塞警告**。
    #[must_use]
    pub fn samples_warning(&self) -> Option<serde_json::Value> {
        let failures: Vec<&String> = self
            .sample_failures
            .iter()
            .filter(|failure| classify_sample_failure(failure).is_none())
            .collect();
        if failures.is_empty() {
            return None;
        }
        let all_unreadable = self.sample_sources.is_empty();
        // T-FIX-2020821: scope the silence claim to what is actually
        // unreadable. Partially missing layers silence only the regions
        // that reference them; the rest of the track still sounds, so a
        // whole-track-silence hint would contradict the render receipt.
        let silence_scope = if all_unreadable {
            "把这件乐器绑到采样器轨（`setTrackSampler`）后 `yeban_render_master` 会**整轨数字静音**"
        } else {
            "把这件乐器绑到采样器轨（`setTrackSampler`）后，命中这些缺失样本的区域在 \
             `yeban_render_master` 里是数字静音（缺层），其余样本可读的区域照常发声"
        };
        Some(serde_json::json!({
            "code": "sfzSamplesUnreadable",
            "severity": "warning",
            "blocking": false,
            "count": failures.len(),
            "allSamplesUnreadable": all_unreadable,
            "examples": failures.iter().take(5).copied().cloned().collect::<Vec<_>>(),
            "hint": format!(
                "SFZ 定义解析并注册成功（`loaded:true` 说的只是这件事），但 {} 个样本文件读不到{}\
                 。{silence_scope}\
                 —— 采样器路径没有正弦回退（`yeban_render_sfz_wav` 的回退只覆盖那条导出路径）。\
                 官方仓库按登记式策略**不随包分发**采样字节：请照 `assets/samples/manifest.json` 里\
                 `instruments[].repo` + `pin`（或 `archive.url`）自行拉取，并按每条 `sha256` 校验后\
                 放到 SFZ `sample=` 相对路径解析得到的位置。\
                 ⛔ 本工具不下载、不代生成采样，音频一个字节都没造。",
                failures.len(),
                if all_unreadable { "（全部 —— 绑轨渲染即绝对静音）" } else { "" },
            ),
        }))
    }

    /// ⭐ 样本被**预算上限**跳过时的**非阻塞警告**（与 [`Self::samples_warning`] 同型）。
    #[must_use]
    pub fn budget_truncation_warning(&self) -> Option<serde_json::Value> {
        if !self.sample_truncation.any() {
            return None;
        }
        let truncation = self.sample_truncation.to_value(self.limits);
        let mut parts: Vec<String> = Vec::new();
        if self.sample_truncation.files_at_file_limit > 0 {
            parts.push(format!(
                "文件数上限 maxSampleFiles={} 跳过 {} 个文件",
                self.limits.max_files, self.sample_truncation.files_at_file_limit
            ));
        }
        if self.sample_truncation.files_at_frame_limit > 0 {
            parts.push(format!(
                "帧数上限 maxSampleFrames={} 跳过 {} 个文件",
                self.limits.max_frames, self.sample_truncation.files_at_frame_limit
            ));
        }
        if self.sample_truncation.files_over_size_limit > 0 {
            parts.push(format!(
                "单文件上限 {} 字节拒绝 {} 个文件",
                MAX_SAMPLE_FILE_BYTES, self.sample_truncation.files_over_size_limit
            ));
        }
        Some(serde_json::json!({
            "code": "sfzSampleBudgetTruncated",
            "severity": "warning",
            "blocking": false,
            "filesSkipped": self.sample_truncation.total_files(),
            "filesSkippedByFileLimit": self.sample_truncation.files_at_file_limit,
            "filesSkippedByFrameLimit": self.sample_truncation.files_at_frame_limit,
            "filesRejectedBySizeLimit": self.sample_truncation.files_over_size_limit,
            "silentRegions": self.budget_silent_regions,
            "sampleLimits": self.limits.to_value(),
            "hits": truncation["hits"].clone(),
            "hint": format!(
                "本次装载有 {} 个样本文件被**预算上限**跳过（{}），{} 个区域因此静音\
                 —— 采样器轨没有正弦回退，这些区域在母带里就是数字静音。\
                 文件本身在盘上、不是缺失：传 `maxSampleFiles` / `maxSampleFrames` 提高上限\
                 （`0` = 不限）即可全量装载；单文件上限是格式护栏、不可经参数修改，\
                 超限文件须切小或转码后再装载。⛔ 本警告不阻断：解析与注册已成功。",
                self.sample_truncation.total_files(),
                parts.join("；"),
                self.budget_silent_regions,
            ),
        }))
    }

    /// ⭐ 乐器初值下有区域不发声时的**非阻塞警告**（与 [`Self::samples_warning`] 同型）。
    #[must_use]
    pub fn cc_gate_warning(&self) -> Option<serde_json::Value> {
        if self.cc_census.silent_regions == 0 {
            return None;
        }
        let census = &self.cc_census;
        // ISS-MYA406GQ-0CB692：静态 amplitude=0 无 CC 可救，不得报成
        // CC 门控并指去加 MidiCc 泳道；只有门控 / CC 调制振幅才指 CC。
        let cc_caused = census.gate_silent_regions > 0
            || census.amplitude_silent_regions > census.static_amplitude_silent_regions;
        let mut hint = format!(
            "该乐器有 {} 个区域在乐器初值下不发声（门控 {} 个、振幅 {} 个，其中静态 amplitude=0 {} 个；涉及 CC {:?}）。",
            census.silent_regions,
            census.gate_silent_regions,
            census.amplitude_silent_regions,
            census.static_amplitude_silent_regions,
            census.cc_numbers,
        );
        if cc_caused {
            hint.push_str(
                "门控 / CC 调制振幅的区域要求控制器离开初值（`<control> set_ccN` 种子，未声明者为 0）才发声：\
                 需要 CC 校准 —— 给工程加对应的 `MidiCc` 自动化泳道（泳道值覆于种子之上）。",
            );
        }
        if census.static_amplitude_silent_regions > 0 {
            hint.push_str(
                "静态 amplitude=0 的区域与 CC 无关、任何控制器都救不回来：\
                 须改 SFZ 的 `amplitude` 为正值后重新装载。",
            );
        }
        hint.push_str("这不是装载失败：解析与注册已成功，本警告不阻断任何操作。");
        Some(serde_json::json!({
            "code": if cc_caused { "sfzCcGatedSilence" } else { "sfzAmplitudeZeroSilence" },
            "severity": "warning",
            "blocking": false,
            "count": census.silent_regions,
            "byGate": census.gate_silent_regions,
            "byAmplitude": census.amplitude_silent_regions,
            "byStaticAmplitude": census.static_amplitude_silent_regions,
            "ccNumbers": census.cc_numbers,
            "hint": hint,
        }))
    }

    /// ⭐ 播放区间为空（零帧）时的**非阻塞警告**（与 [`Self::samples_warning`] 同型）。
    #[must_use]
    pub fn empty_span_warning(&self) -> Option<serde_json::Value> {
        if self.empty_span_regions.is_empty() {
            return None;
        }
        Some(serde_json::json!({
            "code": "sfzEmptySampleSpan",
            "severity": "warning",
            "blocking": false,
            "count": self.empty_span_regions.len(),
            "regions": self.empty_span_regions.iter().take(5).map(EmptySampleSpan::to_value).collect::<Vec<_>>(),
            "hint": format!(
                "该乐器有 {} 个区域的播放区间为空（offset 越过样本末尾，或 end 在 offset 之前）\
                 ：样本读到了、区域也命中，但实际播放零帧，渲染出来是静音。\
                 按 regions 里的 offset/end/sampleFrames 修正 SFZ 后重新装载。\
                 ⛔ 这不是装载失败：解析与注册已成功，本警告不阻断任何操作。",
                self.empty_span_regions.len(),
            ),
        }))
    }

    /// 解析器逐条降级 / 钳位告警的 JSON 形态（`sfzParserWarning`）。
    #[must_use]
    pub fn parser_warnings_value(&self) -> Vec<serde_json::Value> {
        self.parser_warnings
            .iter()
            .map(parser_warning_value)
            .collect()
    }

    /// 本次装载的全部非阻塞警告（解析器降级/钳位 ＋ 样本读不到 ＋ 预算截断 ＋ CC 门控普查，顺序固定）。
    #[must_use]
    pub fn all_warnings(&self) -> Vec<serde_json::Value> {
        let mut warnings: Vec<serde_json::Value> = self.parser_warnings_value();
        if let Some(warning) = self.samples_warning() {
            warnings.push(warning);
        }
        if let Some(warning) = self.budget_truncation_warning() {
            warnings.push(warning);
        }
        if let Some(warning) = self.cc_gate_warning() {
            warnings.push(warning);
        }
        if let Some(warning) = self.empty_span_warning() {
            warnings.push(warning);
        }
        warnings
    }

    /// ⭐ **能力报告**（T-FIX-278）：规范内但本仓**未实现**的 `fil_type`。
    #[must_use]
    pub fn unsupported_filter_types(&self) -> Vec<serde_json::Value> {
        let mut by_type: std::collections::BTreeMap<&'static str, Vec<usize>> =
            std::collections::BTreeMap::new();
        for region in &self.regions {
            if !region.filter_type.is_implemented() {
                by_type
                    .entry(region.filter_type.name())
                    .or_default()
                    .push(region.index);
            }
        }
        by_type
            .into_iter()
            .map(|(name, regions)| {
                serde_json::json!({
                    "type": name,
                    "regionCount": regions.len(),
                    "regions": regions,
                    "supported": false,
                    "hint": format!(
                        "fil_type={name} 是 SFZ 规范值，但本仓尚未实现该滤波器拓扑 ⇒ 这些区域的滤波**直通**（采样与包络照常发声）；导入前请改用已实现类型，或在混音侧补等效 EQ。"
                    ),
                })
            })
            .collect()
    }

    /// keyswitch 映射与开机当前层（T-FIX-2020921）：按 `sw_last` 分组点名
    /// 每个奏法键对应的标签与区域，开机态（尚无按键）当前层按
    /// `sw_default` 判定；无任何 keyswitch 门控时 `None`（回执不加键）。
    #[must_use]
    pub fn keyswitch_value(&self) -> Option<serde_json::Value> {
        keyswitch_value_of(&self.regions)
    }
    /// 真调用响应的 `data`。
    #[must_use]
    pub fn response_data(&self) -> serde_json::Value {
        let mut data = serde_json::json!({
            "loaded": true,
            "instrumentId": self.id,
            "path": self.path.display().to_string(),
            "bytes": self.bytes,
            "sha256": self.digest,
            "regions": self.regions.len(),
            "silentRegionCount": self.silent_regions,
            "builtinSilentRegionCount": self.builtin_silent_regions,
            "emptySpanRegionCount": self.empty_span_regions.len(),
            "regionDetails": self.regions.iter().map(RegionSummary::to_value).collect::<Vec<_>>(),
            "includeIssues": self.include_issues_value(),
            "includeIssueCount": self.include_issues.len(),
            "includeHits": self.include_hits_value(),
            "includeFallbackCount": self.include_fallback_count(),
            "sampleSource": self.sample_source(),
            "sampleFilesRead": !self.sample_sources.is_empty(),
            "sampleFilesReadCount": self.sample_sources.len(),
            "sampleFilesFailedCount": self.sample_failures.len(),
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleFramesLoaded": self.sample_frames_loaded,
            "sampleLimits": self.limits.to_value(),
            "sampleTruncation": self.sample_truncation.to_value(self.limits),
            "budgetSilentRegionCount": self.budget_silent_regions,
            "sampleHz": self.sample_hz,
            "ccGateCensus": self.cc_census.to_value(),
            "warnings": self.all_warnings(),
            "sessionScoped": true,
            "contentAddressed": true,
            "reused": self.reused,
        });
        let unsupported = self.unsupported_filter_types();
        if !unsupported.is_empty() {
            data["unsupportedFilterTypes"] = serde_json::Value::Array(unsupported);
        }
        if !self.initial_cc.is_empty() {
            data["initialCc"] = initial_cc_value(&self.initial_cc);
        }
        if let Some(keyswitch) = self.keyswitch_value() {
            data["keyswitch"] = keyswitch;
        }
        data
    }

    /// `dryRun` 预览：同一批实测数字 + `wouldRegister`（**不注册**）。
    #[must_use]
    pub fn preview(&self) -> serde_json::Value {
        let mut data = serde_json::json!({
            "path": self.path.display().to_string(),
            "bytes": self.bytes,
            "sha256": self.digest,
            "regions": self.regions.len(),
            "silentRegionCount": self.silent_regions,
            "builtinSilentRegionCount": self.builtin_silent_regions,
            "emptySpanRegionCount": self.empty_span_regions.len(),
            "regionDetails": self.regions.iter().map(RegionSummary::to_value).collect::<Vec<_>>(),
            "includeIssues": self.include_issues_value(),
            "includeIssueCount": self.include_issues.len(),
            "includeHits": self.include_hits_value(),
            "includeFallbackCount": self.include_fallback_count(),
            "sampleSource": self.sample_source(),
            "sampleFilesRead": !self.sample_sources.is_empty(),
            "sampleFilesReadCount": self.sample_sources.len(),
            "sampleFilesFailedCount": self.sample_failures.len(),
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleFramesLoaded": self.sample_frames_loaded,
            "sampleLimits": self.limits.to_value(),
            "sampleTruncation": self.sample_truncation.to_value(self.limits),
            "budgetSilentRegionCount": self.budget_silent_regions,
            "sampleHz": self.sample_hz,
            "ccGateCensus": self.cc_census.to_value(),
            "warnings": self.all_warnings(),
            "wouldRegister": {
                "instrumentId": self.id,
                "sessionScoped": true,
                "contentAddressed": true,
                "reused": self.reused,
            },
        });
        let unsupported = self.unsupported_filter_types();
        if !unsupported.is_empty() {
            data["unsupportedFilterTypes"] = serde_json::Value::Array(unsupported);
        }
        if !self.initial_cc.is_empty() {
            data["initialCc"] = initial_cc_value(&self.initial_cc);
        }
        if let Some(keyswitch) = self.keyswitch_value() {
            data["keyswitch"] = keyswitch;
        }
        data
    }
}

/// [`SfzLoad::keyswitch_value`] 的聚合本体（纯函数，便于回归测试）。
fn keyswitch_value_of(regions: &[RegionSummary]) -> Option<serde_json::Value> {
    let gated: Vec<&RegionSummary> = regions
        .iter()
        .filter(|region| region.keyswitch.is_gated())
        .collect();
    if gated.is_empty() {
        return None;
    }
    let mut by_key: std::collections::BTreeMap<u8, (Option<String>, Vec<usize>)> =
        std::collections::BTreeMap::new();
    for region in &gated {
        if let Some(key) = region.keyswitch.sw_last {
            let entry = by_key.entry(key).or_insert_with(|| (None, Vec::new()));
            if entry.0.is_none() {
                entry.0.clone_from(&region.keyswitch.label);
            }
            entry.1.push(region.index);
        }
    }
    let default_key = gated.iter().find_map(|region| region.keyswitch.sw_default);
    let active: Vec<usize> = gated
        .iter()
        .filter(|region| {
            let ks = &region.keyswitch;
            ks.sw_down.is_none()
                && ks
                    .sw_last
                    .is_none_or(|expected| default_key == Some(expected))
        })
        .map(|region| region.index)
        .collect();
    let current_label =
        default_key.and_then(|key| by_key.get(&key).and_then(|(label, _)| label.clone()));
    Some(serde_json::json!({
        "range": [
            gated.iter().map(|r| r.keyswitch.sw_lokey).min().unwrap_or(0),
            gated.iter().map(|r| r.keyswitch.sw_hikey).max().unwrap_or(127),
        ],
        "mapping": by_key.into_iter().map(|(key, (label, regions))| serde_json::json!({
            "key": key,
            "label": label,
            "regionCount": regions.len(),
            "regions": regions,
        })).collect::<Vec<_>>(),
        "downKeys": gated.iter().filter_map(|r| r.keyswitch.sw_down).collect::<std::collections::BTreeSet<_>>(),
        "upKeys": gated.iter().filter_map(|r| r.keyswitch.sw_up).collect::<std::collections::BTreeSet<_>>(),
        "defaultKey": default_key,
        "currentLayer": {
            "key": default_key,
            "label": current_label,
            "state": "powerOnDefault",
            "activeRegionCount": active.len(),
            "activeRegions": active,
        },
    }))
}

/// 解析 SFZ 文本（**纯文本模式**：`#include` 被忽略，既有行为）。
pub fn parse(text: &str) -> Result<Instrument<'_>, Fault> {
    parse_expanded(text, None)
}

/// 只解析 SFZ（含 `#include` 展开）并取出**声明样本路径**，⛔ 不读样本字节。
pub(crate) fn declared_sample_paths(sfz_path: &Path) -> Result<Vec<String>, Fault> {
    let bytes = super::store::read_bounded(sfz_path, 16 * 1024 * 1024, "SFZ 文件")
        .map_err(|error| Fault::io_msg(format!("读取 SFZ 文件: {error:?}")))?;
    let text = String::from_utf8(bytes).map_err(|error| {
        Fault::invalid_param_msg(format!(
            "SFZ 文件不是合法 UTF-8 文本 (validUpTo={})",
            error.utf8_error().valid_up_to()
        ))
    })?;
    sfz_instrument_census(&text, sfz_path).map(|(_, declared)| declared)
}

/// 与 [`declared_sample_paths`] 同口径，但同时返回 **region 数**（目录普查与 load 真值一致：
/// 展开 `#include`，不被缺失 include 静默截成 0）。
pub(crate) fn sfz_instrument_census(
    text: &str,
    sfz_path: &Path,
) -> Result<(usize, Vec<String>), Fault> {
    let Some((sources, issues, _hits)) = resolve_include_sources(text, sfz_path)? else {
        let instrument = parse(text)?;
        return Ok((instrument.regions().len(), declared_paths_of(&instrument)));
    };
    // ISS-MXJE2719-F7B8F5：`#include` 目标缺失时**不再**退回「只解析根文本」——
    // 那条路会把被包含文件里声明的 region 全丢掉，返回空声明；`sample_status`
    // 于是走「声明 0」分支，用户看到 `sfzPresent=true / declared 0 / present 0`
    // 的「0/0 空库」，而不是「解析失败」。缺失的 include 是真实缺陷：响亮报
    // `IncludeNotFound`，点明缺失片段与行号，让调用方拿到 `parseError`。
    if let Some(fault) = missing_include_fault(&issues, sfz_path) {
        return Err(fault);
    }
    let instrument = parse_expanded(text, Some(&sources))?;
    Ok((instrument.regions().len(), declared_paths_of(&instrument)))
}

/// 从已解析乐器取**声明样本路径**（去内建静音与空 `sample=`，保持解析顺序）。
fn declared_paths_of(instrument: &Instrument<'_>) -> Vec<String> {
    instrument
        .regions()
        .iter()
        .filter(|region| !region.is_builtin_silence())
        .map(|region| region.sample_path().into_owned())
        .filter(|sample| !sample.trim().is_empty())
        .collect()
}

/// ISS-MXJE2719-F7B8F5：把「`#include` 目标不存在」的既有 issue 提成 [`Fault`]。
///
/// `#include` 展开是**容错**的（`resolve_text_lossy`：缺失的目标只记一条
/// [`IncludeIssue`] 继续走），列表面板因此一直在「悄悄少几个 region」与
/// 「整库声明 0」之间二选一。对 `yeban_list_presets` 的样本可用状态来说，
/// 「少片段」和「没样本」是两件事，必须区分开 ⇒ 这里把缺失提成领域错误。
///
/// ⛔ 只处理 [`IncludeIssueKind::NotFound`]：glob 无命中（`NoMatch`）在既有
/// 语义里是合法的可选片段，保持原样不报错。
fn missing_include_fault(issues: &[IncludeIssue], sfz_path: &Path) -> Option<Fault> {
    let missing: Vec<&IncludeIssue> = issues
        .iter()
        .filter(|issue| matches!(issue.kind, IncludeIssueKind::NotFound))
        .collect();
    let first = *missing.first()?;
    let listed: Vec<String> = missing
        .iter()
        .map(|issue| format!("{} (line {})", issue.path, issue.line))
        .collect();
    Some(fault_json!(
        domain_with_data,
        CODE_RANGE,
        format!(
            "SFZ 的 #include 目标不存在: IncludeNotFound `{}` (第 {} 行), 共 {} 处; \
             缺失片段不会被展开, 声明样本数不可信: `{}`",
            first.path,
            first.line,
            missing.len(),
            sfz_path.display()
        ),
        "reason": "sfzIncludeNotFound",
        "sfzPath": sfz_path.display().to_string(),
        "includeNotFound": listed,
        "missingIncludeCount": missing.len(),
    ))
}

/// T-FIX-661：从 SFZ（**含 `#include` 展开**）提取独占组关系，返回
pub(crate) fn choke_group_keys(sfz_path: &Path) -> Result<Vec<ChokeGroupKeys>, Fault> {
    let bytes = super::store::read_bounded(sfz_path, 16 * 1024 * 1024, "SFZ 文件")
        .map_err(|error| Fault::io_msg(format!("读取 SFZ 文件: {error:?}")))?;
    let text = String::from_utf8(bytes).map_err(|error| {
        Fault::invalid_param_msg(format!(
            "SFZ 文件不是合法 UTF-8 文本 (validUpTo={})",
            error.utf8_error().valid_up_to()
        ))
    })?;
    let keys_of = |lokey: i32, hikey: i32| -> Vec<u8> {
        (lokey.max(0)..=hikey.min(127))
            .map(|key| u8::try_from(key).unwrap_or(u8::MAX))
            .collect()
    };
    let collect = |instrument: &yeban_sfz::Instrument<'_>| -> Vec<ChokeGroupKeys> {
        let mut groups = Vec::new();
        for region in instrument.regions() {
            let off_by = region.off_by;
            if off_by == 0 {
                continue;
            }
            let trigger_keys = keys_of(region.lokey, region.hikey);
            let mut victim_keys = Vec::new();
            for victim in instrument.regions() {
                if victim.group == off_by {
                    victim_keys.extend(keys_of(victim.lokey, victim.hikey));
                }
            }
            groups.push((off_by, trigger_keys, victim_keys));
        }
        groups
    };
    let Some((sources, _issues, _hits)) = resolve_include_sources(&text, sfz_path)? else {
        return Ok(collect(&parse_expanded(&text, None)?));
    };
    Ok(collect(&parse_expanded(&text, Some(&sources))?))
}

/// 解析根文本或**已展开的片段序列**（本模块唯一的解析入口）。
fn parse_expanded<'a>(
    text: &'a str,
    sources: Option<&'a [SfzSource]>,
) -> Result<Instrument<'a>, Fault> {
    let limits = ParseLimits::default();
    match sources {
        Some(sources) => parse_sources(sources, &limits),
        None => parse_text(text, &limits),
    }
    .map_err(|error| sfz_fault(&error))
}

/// 把 `yeban-sfz` 的错误映射成 MCP 的领域错误（码取自 D25 联集，⛔ 不发明新码）。
fn sfz_fault(error: &yeban_sfz::SfzError) -> Fault {
    fault_json!(domain_with_data, CODE_RANGE, format!("SFZ 文本被解析器拒绝: {error}"), "reason": "sfzParseFailed",
            "parser": format!("{error:?}"),)
}

/// 一次 include 展开的结果：片段序列 ＋ 被跳过的 include ＋ 实际命中记录
type ResolvedIncludeSources = (Vec<SfzSource>, Vec<IncludeIssue>, Vec<IncludeHit>);

/// T-FIX-661：一个 SFZ 独占组 `(off_by, 触发键集, 受害键集)`。
type ChokeGroupKeys = (u32, Vec<u8>, Vec<u8>);

/// ⭐ 在**装载期**展开 `#include`（任务单 `#208`）。
fn resolve_include_sources(
    text: &str,
    path: &Path,
) -> Result<Option<ResolvedIncludeSources>, Fault> {
    // 入口是文件 symlink 时以目标目录为沙箱（T-FIX-2020694，见
    // effective_sfz_path）；否则入口 canonical 在沙箱外会被误报逃逸。
    let effective = effective_sfz_path(path);
    let base_dir = match effective.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let entry = some_or_return!(
        effective
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|entry| !entry.is_empty()),
        Ok(None)
    );
    let limits = ParseLimits::default();
    let resolver = IncludeResolver::new(base_dir, limits).map_err(|error| sfz_fault(&error))?;
    let resolution = resolver
        .resolve_text_lossy(entry, text)
        .map_err(|error| sfz_fault(&error))?;
    Ok(Some((
        resolution.sources,
        resolution.issues,
        resolution.hits,
    )))
}

/// `include_issues` 的 JSON 形态（`line` / `path` / `kind` / `tried` / `display`）。
fn include_hits_value(hits: &[IncludeHit]) -> serde_json::Value {
    serde_json::Value::Array(
        hits.iter()
            .map(|hit| {
                serde_json::json!({
                    "from": hit.from,
                    "line": hit.line,
                    "path": hit.path,
                    "resolved": hit.resolved,
                    "base": match hit.base {
                        yeban_sfz::IncludeBase::EntryDirectory => "entry",
                        yeban_sfz::IncludeBase::ProgramsDirectory => "Programs",
                    },
                })
            })
            .collect(),
    )
}

fn include_issues_value(issues: &[IncludeIssue]) -> serde_json::Value {
    serde_json::Value::Array(
        issues
            .iter()
            .map(|issue| {
                serde_json::json!({
                    "line": issue.line,
                    "path": issue.path,
                    "kind": match issue.kind {
                        IncludeIssueKind::NotFound => "notFound",
                        IncludeIssueKind::NoMatch => "noMatch",
                    },
                    "tried": issue.tried,
                    "display": issue.to_string(),
                })
            })
            .collect(),
    )
}

/// 解析 `maxSampleFiles` / `maxSampleFrames` 两个预算实参（两个工具共用同一份口径）。
pub fn parse_sample_limits(
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Result<SampleLimits, Fault> {
    let read = |field: &'static str| -> Result<Option<u64>, Fault> {
        match arguments.get(field) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| {
                fault_json!(domain_with_data, CODE_RANGE, format!("`{field}` 必须是非负整数 (0 = 不限), 实际收到 {number}"), "field": field, "received": number.to_string())
            }),
            Some(other) => Err(fault_json!(domain_with_data, CODE_RANGE, format!("`{field}` 必须是非负整数 (0 = 不限), 实际收到 {other}"), "field": field, "received": other.to_string())),
        }
    };
    let max_files =
        read("maxSampleFiles")?.map(|value| usize::try_from(value).unwrap_or(usize::MAX));
    let max_frames = read("maxSampleFrames")?;
    Ok(SampleLimits::resolve(max_files, max_frames))
}

/// 解析 `yeban_load_sfz` 的实参（**只做形状校验**，读文件在 [`load`] 里）。
pub fn parse_load_arguments(
    arguments: &serde_json::Map<String, serde_json::Value>,
    project_dir: Option<&std::path::Path>,
) -> Result<(PathBuf, f32), Fault> {
    let path = arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Fault::domain(CODE_RANGE, "`path` 必须是字符串 (SFZ 文件路径)"))?;
    if path.is_empty() {
        return Err(Fault::domain(CODE_RANGE, "`path` 不得为空串"));
    }
    let sample_hz = match arguments.get("sampleHz") {
        None => DEFAULT_SAMPLE_HZ,
        Some(value) => {
            let hz = value.as_f64().ok_or_else(|| {
                Fault::domain(
                    CODE_RANGE,
                    format!("`sampleHz` 必须是数字, 实际收到 {value}"),
                )
            })? as f32;
            if !hz.is_finite() || hz <= 0.0 {
                return Err(Fault::domain(
                    CODE_RANGE,
                    format!("`sampleHz` 必须是有限正数 (Hz), 实际收到 {hz}"),
                ));
            }
            hz
        }
    };
    Ok((resolve_load_path(path, project_dir), sample_hz))
}

/// 解析 `yeban_load_sfz` 的可选 `initialCc`（用户初始 CC：控制器号 → 值）。
pub fn parse_initial_cc(
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Result<BTreeMap<u8, u8>, Fault> {
    let raw = some_or_return!(arguments.get("initialCc"), Ok(BTreeMap::new()));
    if raw.is_null() {
        return Ok(BTreeMap::new());
    }
    let object = some_or_return!(
        raw.as_object(),
        Err(
            fault_json!(domain_with_data, CODE_RANGE, format!("`initialCc` 必须是对象（控制器号 → 值），实际收到 {raw}"), "field": "initialCc", "value": raw)
        )
    );
    let mut seen_keys: BTreeMap<u8, (&str, u8)> = BTreeMap::new();
    for (key, value) in object {
        let controller: u64 = key.parse().map_err(|_| {
            fault_json!(domain_with_data, CODE_RANGE, format!("`initialCc` 的键必须是十进制控制器号，实际收到 `{key}`"), "field": "initialCc", "controller": key)
        })?;
        if controller > u64::from(u8::MAX) {
            return Err(
                fault_json!(domain_with_data, CODE_RANGE, format!("`initialCc` 的控制器号 {controller} 装不进 u8（形状上界 255）"), "field": "initialCc", "controller": controller),
            );
        }
        let number = some_or_return!(
            value.as_u64(),
            Err(
                fault_json!(domain_with_data, CODE_RANGE, format!("`initialCc` 中控制器 {controller} 的值必须是整数，实际收到 {value}"), "field": "initialCc",
                    "controller": controller,
                    "value": value,)
            )
        );
        if number > u64::from(u8::MAX) {
            return Err(fault_json!(domain_with_data, CODE_RANGE, format!(
                    "`initialCc` 中控制器 {controller} 的值 {number} 装不进 u8（形状上界 255）"
                ), "field": "initialCc",
                    "controller": controller,
                    "value": number,));
        }
        let canonical = controller as u8;
        let resolved = number as u8;
        if let Some(&(previous_key, previous_value)) = seen_keys.get(&canonical) {
            return Err(fault_json!(
                domain_with_data,
                CODE_RANGE,
                format!(
                    "`initialCc` 的多个键指向同一控制器 {canonical}: `{previous_key}`（{canonical} → {previous_value}）与 `{key}`（{controller} → {resolved}）；拒绝静默覆盖，请每个控制器只保留一个键"
                ),
                "field": "initialCc",
                "reason": "duplicateInitialCcController",
                "controller": canonical,
                "duplicateKeys": [previous_key, key],
                "duplicateValues": [previous_value, resolved],
            ));
        }
        seen_keys.insert(canonical, (key.as_str(), resolved));
    }
    let out: BTreeMap<u8, u8> = seen_keys
        .into_iter()
        .map(|(controller, (_key, value))| (controller, value))
        .collect();
    yeban_model::preset::validate_initial_cc(&out).map_err(|error| {
        fault_json!(domain_with_data, CODE_RANGE, format!("`initialCc` 域校验失败：{error}"), "field": "initialCc")
    })?;
    Ok(out)
}

/// `path` → **真的存在**的那份文件；解析不出（四档都不中）⇒ 原样返回。
fn resolve_load_path(raw: &str, project_dir: Option<&std::path::Path>) -> PathBuf {
    let anchor = match project_dir {
        Some(dir) => dir.join("__active_project__.yeban"),
        None => PathBuf::from("__no_project__"),
    };
    match super::render::resolve_sampler_path(raw, &anchor) {
        Ok(resolved) => resolved,
        Err(_) => PathBuf::from(raw),
    }
}

/// 装载一份 SFZ：读文件 ⇒ SHA-256 ⇒ 解析 ⇒ 区域摘要。
pub fn load(
    path: &Path,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    limits: SampleLimits,
    initial_cc: &BTreeMap<u8, u8>,
) -> Result<SfzLoad, Fault> {
    let mut cache = SampleCache::with_limits(limits);
    load_with(
        path, sample_hz, assign_id, reused, &mut cache, None, initial_cc, 0,
    )
    .map(|(load, _)| load)
}

/// Parse and validate an SFZ instrument without eagerly decoding sample PCM frames.
pub fn load_lazy(
    path: &Path,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    limits: SampleLimits,
    initial_cc: &BTreeMap<u8, u8>,
) -> Result<SfzLoad, Fault> {
    let mut cache = SampleCache::with_limits(limits);
    let none_filter = DemandLoadFilter::none();
    load_with(
        path,
        sample_hz,
        assign_id,
        reused,
        &mut cache,
        Some(&none_filter),
        initial_cc,
        0,
    )
    .map(|(load, _)| load)
}

/// 绑定预检的轻量探针：只读 SFZ 文本、样本路径与文件头，不解码样本帧。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SfzProbe {
    /// 读不到的样本，按 `sample=` 原样字符串去重。
    pub issues: Vec<SfzProbeIssue>,
    /// 解析器逐条降级/钳位告警（`Display` 文案）。
    pub parser_warnings: Vec<String>,
    /// 全部可被音符触发的非静音 region 的合并键域 `(最低, 最高)`；无 region 为 `None`。
    pub key_range: Option<(i32, i32)>,
    /// CC 门控在乐器初值（`<control> set_ccN`，未声明者为 `0`）下的静音统计 [P1-12]。
    pub cc_census: CcGateCensus,
}

/// 一条轻量探针失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SfzProbeIssue {
    /// `Region::sample_path()` 的有效路径原样串。
    pub sample: String,
    /// 失败分类（与 [`SampleDisposition`] 的三个失败态同义）。
    pub reason: ProbeIssueReason,
    /// 人读细节；含样本路径，供回执点名。
    pub detail: String,
}

/// 轻量探针的失败分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeIssueReason {
    /// 路径解析后目标文件不存在。
    Missing,
    /// 容器/编解码/位深/声道数不在本仓支持范围。
    Unsupported,
    /// 文件在，但文件头读不动或无法判定格式。
    Unreadable,
}

impl ProbeIssueReason {
    /// 绑定/保存回执里的既有 reason 词。
    #[must_use]
    pub const fn warning_reason(self) -> &'static str {
        match self {
            Self::Missing => "sample_missing",
            Self::Unsupported => "sample_unsupported",
            Self::Unreadable => "sample_unreadable",
        }
    }
}

/// 只读文件头地预检一份 SFZ 的全部有效样本路径。
pub fn probe_samples(path: &Path) -> Result<SfzProbe, Fault> {
    let document = read_sfz_document(path)?;
    let instrument = match document.resolution.as_ref() {
        Some((sources, _, _)) => parse_expanded(&document.text, Some(sources.as_slice())),
        None => parse_expanded(&document.text, None),
    }?;
    let mut issues: BTreeMap<String, SfzProbeIssue> = BTreeMap::new();
    let mut key_range: Option<(i32, i32)> = None;
    for region in instrument.regions() {
        if region.is_builtin_silence() {
            continue;
        }
        if region.trigger_by_note {
            key_range = Some(match key_range {
                Some((low, high)) => (low.min(region.lokey), high.max(region.hikey)),
                None => (region.lokey, region.hikey),
            });
        }
        let sample = region.sample_path();
        if sample.trim().is_empty() {
            continue;
        }
        let raw = sample.into_owned();
        let probe = match resolve_sample_path(path, &raw) {
            Err(error) => Err((
                ProbeIssueReason::Unreadable,
                format!("rejected({raw}): {error}"),
            )),
            Ok(resolved) => probe_sample_header(&resolved).map_err(|(reason, detail)| {
                (
                    reason,
                    format!("unreadable({}): {detail}", resolved.display()),
                )
            }),
        };
        if let Err((reason, detail)) = probe {
            issues.entry(raw.clone()).or_insert(SfzProbeIssue {
                sample: raw,
                reason,
                detail,
            });
        }
    }
    let cc_census = cc_gate_census(&instrument);
    Ok(SfzProbe {
        issues: issues.into_values().collect(),
        // ISS-MYAOAV2S-74832E：探针面同样点名被跳过的 #include。
        parser_warnings: document
            .resolution
            .as_ref()
            .map(|(_, issues, _)| {
                issues
                    .iter()
                    .map(|issue| issue.to_warning().to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into_iter()
            .chain(instrument.warnings().iter().map(ToString::to_string))
            .collect(),
        key_range,
        cc_census,
    })
}

/// 单个样本文件的文件头探针。
fn probe_sample_header(path: &Path) -> Result<(), (ProbeIssueReason, String)> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        let reason = if error.kind() == std::io::ErrorKind::NotFound {
            ProbeIssueReason::Missing
        } else {
            ProbeIssueReason::Unreadable
        };
        (reason, error.to_string())
    })?;
    if let Some(reason) = non_regular_sample_reason(path, &metadata) {
        return Err((ProbeIssueReason::Unreadable, reason));
    }
    if metadata.len() > MAX_SAMPLE_FILE_BYTES {
        return Err((
            ProbeIssueReason::Unreadable,
            format!(
                "文件超过单样本上限 {} bytes（实际 {}）",
                MAX_SAMPLE_FILE_BYTES,
                metadata.len()
            ),
        ));
    }
    if is_plain_wav_suffix(path) {
        return match probe_plain_wav(path) {
            Ok(probe) if probe.channels <= 2 => Ok(()),
            Ok(probe) => Err((
                ProbeIssueReason::Unsupported,
                format!("不支持的声道数 {}（只支持 1/2 声道）", probe.channels),
            )),
            Err(WavError::UnsupportedDepth(bits)) => Err((
                ProbeIssueReason::Unsupported,
                format!("不支持的 WAV 位深 {bits}"),
            )),
            Err(error) => {
                if looks_like_wav_family(path) {
                    Err((ProbeIssueReason::Unreadable, error.to_string()))
                } else {
                    Err((ProbeIssueReason::Unsupported, error.to_string()))
                }
            }
        };
    }
    match probe_media_header(path) {
        Ok(probe) if probe.channels <= 2 => Ok(()),
        Ok(probe) => Err((
            ProbeIssueReason::Unsupported,
            format!("不支持的声道数 {}（只支持 1/2 声道）", probe.channels),
        )),
        Err(
            DecodeError::UnsupportedFormat
            | DecodeError::UnsupportedCodec { .. }
            | DecodeError::TooManyStreamChannels { .. },
        ) => Err((
            ProbeIssueReason::Unsupported,
            "格式/编解码不受支持".to_owned(),
        )),
        Err(DecodeError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Err((ProbeIssueReason::Missing, error.to_string()))
        }
        Err(error) => Err((ProbeIssueReason::Unreadable, error.to_string())),
    }
}

/// 提供表的一行：`sample=` 的**原样字符串** ＋ 该文件的读取结果（读不到 ⇒ `Err`）。
pub type SampledProviderEntry = (String, Result<SampleFileReading, String>);

/// 引擎摊平用的**提供表**（按区域首见顺序、按 `sample=` 原样字符串去重）。
pub type SampledProviderTable = Vec<SampledProviderEntry>;

/// [`load`] 的**共享样本池 ＋ 提供表**版本（⭐ `#276`）。
#[derive(Clone)]
pub struct DemandLoadFilter {
    /// 本轨全部 MIDI 音符的 `(pitch, velocity)`（含静音摆放的音符，见超集安全）。
    notes: Vec<(u8, u8)>,
    /// 1-based MIDI channels present on this track (defaults to `{1}` when empty).
    channels: BTreeSet<u8>,
    /// 本轨音符总数（`Legato` 门控用）。
    total_notes: usize,
    /// 每路控制器的离线探针可达整数区间 `[lo, hi]`（已 clamp 到 `0..=127`）。
    cc_reachable: BTreeMap<u8, (u8, u8)>,
}

impl DemandLoadFilter {
    /// Stable fingerprint of the demand filter inputs, used to key inter-render SFZ caches.
    #[must_use]
    pub fn cache_fingerprint(&self) -> String {
        format!(
            "notes={:?};channels={:?};total={};cc={:?}",
            self.notes, self.channels, self.total_notes, self.cc_reachable
        )
    }

    /// Empty filter that matches no regions (used by `lazy: true` SFZ loads).
    #[must_use]
    pub fn none() -> Self {
        Self {
            notes: Vec::new(),
            channels: BTreeSet::new(),
            total_notes: 0,
            cc_reachable: BTreeMap::new(),
        }
    }

    /// 从真实工程与本轨身份构造判定器。
    #[must_use]
    pub fn from_project_track(project: &YebanProjectV1, track: EntityId) -> Self {
        let mut notes = Vec::new();
        let mut channels = BTreeSet::new();
        if let Some(track_v3) = project.tracks.get(&track) {
            // 音符按工程原始音高进入匹配：八度覆盖在 SFZ 解析期移的是 region 键位，
            // 不是音符；这里再移音符会让带覆盖的轨过滤不到任何 region（样本被剪）。
            for placement in track_v3.clips.values() {
                if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                    && let ClipContent::Midi { notes: midi_notes } = &entry.content
                {
                    for note in midi_notes.values() {
                        notes.push((note.pitch, note.velocity));
                        channels.insert(note.channel.map_or(1, |ch| ch.saturating_add(1).min(16)));
                    }
                }
            }
        }
        if channels.is_empty() {
            channels.insert(1);
        }
        let total_notes = notes.len();
        let mut curve_range: BTreeMap<u8, (f32, f32)> = BTreeMap::new();
        let mut cascade_range: BTreeMap<u8, (f32, f32)> = BTreeMap::new();
        let mut cascade_nonzero: BTreeSet<u8> = BTreeSet::new();
        if let Some(track_v3) = project.tracks.get(&track) {
            for (target, lane) in &track_v3.automation_lanes {
                if let AutomationTarget::MidiCc {
                    track_id,
                    controller,
                    ..
                } = target
                    && *track_id == track
                    && *controller <= 127
                    && lane.read_enabled
                    && !lane.points.is_empty()
                {
                    let mut lo = f32::MAX;
                    let mut hi = f32::MIN;
                    for point in lane.points.values() {
                        lo = lo.min(point.value);
                        hi = hi.max(point.value);
                    }
                    curve_range.insert(*controller, (lo, hi));
                }
            }
        }
        for track_v3 in project.tracks.values() {
            for (lane_target, lane) in &track_v3.automation_lanes {
                let AutomationTarget::Macro {
                    track_id: macro_track_id,
                    macro_index,
                } = lane_target
                else {
                    continue;
                };
                if !lane.read_enabled || lane.points.is_empty() {
                    continue;
                }
                let macro_track = some_or_continue!(project.tracks.get(macro_track_id));
                let macro_param = some_or_continue!(macro_track.macros.get(*macro_index));
                let mut lo = f32::MAX;
                let mut hi = f32::MIN;
                let mut any_nonzero = false;
                for point in lane.points.values() {
                    lo = lo.min(point.value);
                    hi = hi.max(point.value);
                    any_nonzero |= point.value != 0.0;
                }
                for mapping in &macro_param.mappings {
                    if let AutomationTarget::MidiCc {
                        track_id,
                        controller,
                        ..
                    } = mapping.target
                        && track_id == track
                        && controller <= 127
                        && mapping.depth != 0.0
                    {
                        let (off_lo, off_hi) =
                            cascade_range.entry(controller).or_insert((0.0, 0.0));
                        let a = mapping.depth * lo;
                        let b = mapping.depth * hi;
                        *off_lo += a.min(b);
                        *off_hi += a.max(b);
                        if any_nonzero {
                            cascade_nonzero.insert(controller);
                        }
                    }
                }
            }
        }
        let mut cc_reachable: BTreeMap<u8, (u8, u8)> = BTreeMap::new();
        let controllers: BTreeSet<u8> = curve_range
            .keys()
            .copied()
            .chain(cascade_range.keys().copied())
            .collect();
        for controller in controllers {
            let has_curve = curve_range.contains_key(&controller);
            let has_cascade = cascade_nonzero.contains(&controller);
            if !has_curve && !has_cascade {
                continue;
            }
            let (mut raw_lo, mut raw_hi) = if has_curve {
                curve_range[&controller]
            } else {
                (0.0, 0.0)
            };
            if has_cascade {
                let (off_lo, off_hi) = cascade_range[&controller];
                raw_lo += off_lo;
                raw_hi += off_hi;
            }
            let lo = raw_lo.clamp(0.0, 127.0).round() as u8;
            let hi = raw_hi.clamp(0.0, 127.0).round() as u8;
            cc_reachable.insert(controller, (lo, hi));
        }
        Self {
            notes,
            channels,
            total_notes,
            cc_reachable,
        }
    }

    /// 并入一份乐器自带的 `set_ccN` 种子表（`Instrument::cc_defaults()`），返回新判定器。
    #[must_use]
    pub fn with_cc_seeds(&self, defaults: &BTreeMap<u16, u8>) -> Self {
        let mut next = self.clone();
        for (cc, value) in defaults {
            if *cc <= 127 {
                let cc = u8::try_from(*cc).expect("≤127 必能进 u8");
                next.cc_reachable.entry(cc).or_insert((*value, *value));
            }
        }
        next
    }

    /// 该区域在本次离线渲染里会不会发声（见结构体文档的语义逐条）。
    #[must_use]
    pub fn wants(&self, region: &Region<'_>) -> bool {
        if !self
            .channels
            .iter()
            .any(|&ch| ch >= region.lochan && ch <= region.hichan)
        {
            return false;
        }
        // keyswitch 可达性（T-FIX-2016973，与引擎运行时口径一致）：门控区不再
        // 一律判永不发声——本轨音符里出现过对应按键即可达（按下切奏法 /
        // 按住期间发声）；`sw_up` 在未按住时发声，恒可达。判定几何与引擎
        // 共用 `KeyswitchGate`，此处只判"状态能不能被本轨音符产生"。
        let gate = region.keyswitch_gate();
        if let Some(expected) = gate.sw_last
            && gate.sw_default != Some(expected)
            && !self.notes.iter().any(|&(pitch, _)| pitch == expected)
        {
            return false;
        }
        if let Some(held) = gate.sw_down
            && !self.notes.iter().any(|&(pitch, _)| pitch == held)
        {
            return false;
        }
        for gate in region.cc_gates.iter().chain(&region.cc_triggers) {
            let (lo, hi) = self.cc_reachable.get(&gate.cc).copied().unwrap_or((0, 0));
            if hi < gate.lo || lo > gate.hi {
                return false;
            }
        }
        // CC 触发区域（`on_loccN`/`on_hiccN`，T-FIX-2021099）：由 MidiCc
        // 泳道跨门触发，不依赖音符——`key=-1`（trigger_by_note=false）或
        // 本轨音符键位未命中都不得把样本剪掉，否则引擎摊平得到 NO_SAMPLE，
        // 跨门触发静默无声。门控可达性已在上方逐门判过；这里再要求每个
        // 触发控制器确有 CC 来源（泳道/宏级联/set_cc 种子），无来源时
        // 值恒定、无跨门，保持不解码。
        if !region.cc_triggers.is_empty()
            && region
                .cc_triggers
                .iter()
                .all(|gate| self.cc_reachable.contains_key(&gate.cc))
        {
            return true;
        }
        if !region.trigger_by_note {
            return false;
        }
        let key_vel_hit = self.notes.iter().any(|&(pitch, velocity)| {
            i32::from(pitch) >= region.lokey
                && i32::from(pitch) <= region.hikey
                && velocity >= region.lovel
                && velocity <= region.hivel
        });
        if !key_vel_hit {
            return false;
        }
        match region.trigger {
            Trigger::Attack | Trigger::First | Trigger::Release | Trigger::ReleaseKey => true,
            Trigger::Legato => self.total_notes >= 2,
        }
    }
}

/// 磁盘 SFZ 的原文、字节数、摘要与 `#include` 展开结果。
struct SfzDocument {
    text: String,
    byte_len: u64,
    digest: String,
    resolution: Option<ResolvedIncludeSources>,
}

/// 读一份磁盘 SFZ 并展开 `#include`（只读文本，⛔ 不碰样本）。
fn read_sfz_document(path: &Path) -> Result<SfzDocument, Fault> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        fault_json!(domain_with_data, CODE_IO, format!("读 SFZ 文件失败: {} ({error})", path.display()), "reason": "sfzReadFailed",
                "path": path.display().to_string(),
                "ioError": error.kind().to_string(),)
    })?;
    if metadata.is_dir() {
        return Err(
            fault_json!(domain_with_data, CODE_IO, format!("SFZ 路径是一个目录, 不是文件: {}", path.display()), "reason": "sfzPathIsDirectory",
                "path": path.display().to_string(),),
        );
    }
    let bytes = super::store::read_bounded_io(path, 16 * 1024 * 1024).map_err(|error| {
        fault_json!(domain_with_data, CODE_IO, format!("读 SFZ 文件失败: {} ({error})", path.display()), "reason": "sfzReadFailed",
                "path": path.display().to_string(),
                "ioError": error.kind().to_string(),)
    })?;
    let text = String::from_utf8(bytes.clone()).map_err(|error| {
        fault_json!(domain_with_data, CODE_RANGE, format!("SFZ 文件不是合法 UTF-8 文本: {}", path.display()), "reason": "sfzNotUtf8",
                "path": path.display().to_string(),
                "validUpTo": error.utf8_error().valid_up_to(),)
    })?;
    let digest = AssetHash::of_bytes(&bytes).as_str().to_owned();
    let resolution = resolve_include_sources(&text, path)?;
    Ok(SfzDocument {
        text,
        byte_len: metadata.len(),
        digest,
        resolution,
    })
}

/// 与 [`load`] 在**同一次解析**里多产出一件东西：引擎摊平要的那张
#[allow(clippy::too_many_arguments)]
pub fn load_with(
    path: &Path,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    cache: &mut dyn SampleReads,
    wanted: Option<&DemandLoadFilter>,
    initial_cc: &BTreeMap<u8, u8>,
    external_shift: i32,
) -> Result<(SfzLoad, SampledProviderTable), Fault> {
    let document = read_sfz_document(path)?;
    load_with_resolved(
        document.text,
        document.byte_len,
        document.digest,
        path,
        document.resolution,
        sample_hz,
        assign_id,
        reused,
        cache,
        wanted,
        initial_cc,
        external_shift,
    )
}

/// [`load_with`] 与 [`load_with_embedded`] 共用的装载体：SFZ 文本已在手里，
#[allow(clippy::too_many_arguments)]
fn load_with_resolved(
    text: String,
    byte_len: u64,
    digest: String,
    sfz_path: &Path,
    resolution: Option<ResolvedIncludeSources>,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    cache: &mut dyn SampleReads,
    wanted: Option<&DemandLoadFilter>,
    initial_cc: &BTreeMap<u8, u8>,
    external_shift: i32,
) -> Result<(SfzLoad, SampledProviderTable), Fault> {
    let (
        regions,
        silent_regions,
        builtin_silent_regions,
        empty_span_regions,
        skipped_regions,
        sample_sources,
        sample_failures,
        sample_dispositions,
        sample_reads_truncated,
        sample_frames_loaded,
        sample_truncation,
        budget_silent_regions,
        provider,
        cc_census,
        cc_seed_defaults,
        parser_warnings,
    ) = {
        let parse_limits = ParseLimits::default();
        let instrument = match resolution.as_ref() {
            Some((sources, _, _)) => {
                parse_sources_with_external_shift(sources.as_slice(), &parse_limits, external_shift)
            }
            None => parse_text_with_external_shift(&text, &parse_limits, external_shift),
        }
        .map_err(|error| sfz_fault(&error))?;
        // ISS-MYAOAV2S-74832E：容错展开跳过的 #include（缺失 / glob 无命中）
        // 必须并入 parser warnings 点名文件——纯缺失形在下方 0-region
        // 错误的 warnings 里、混合形在成功响应的 warnings 里，都不得为空。
        let parser_warnings: Vec<Warning> = resolution
            .as_ref()
            .map(|(_, issues, _)| {
                issues
                    .iter()
                    .map(IncludeIssue::to_warning)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into_iter()
            .chain(instrument.warnings().iter().cloned())
            .collect();
        if instrument.regions().is_empty() {
            let warnings: Vec<String> = parser_warnings.iter().map(ToString::to_string).collect();
            return Err(fault_json!(
                domain_with_data,
                CODE_RANGE,
                format!(
                    "SFZ 文件没有任何可发声的 <region>（0 regions），拒绝静默成功装载: {}",
                    sfz_path.display()
                ),
                "reason": "sfzNoRegions",
                "path": sfz_path.display().to_string(),
                "regionCount": 0,
                "warnings": warnings,
            ));
        }
        let wanted_owned;
        let wanted = match wanted {
            Some(filter) => {
                wanted_owned = filter.with_cc_seeds(instrument.cc_defaults());
                Some(&wanted_owned)
            }
            None => None,
        };
        let cc_census = if initial_cc.is_empty() {
            cc_gate_census(&instrument)
        } else {
            cc_gate_census_seeded(&instrument, initial_cc)
        };
        let cc_seed_defaults =
            yeban_sfz::instrument::merged_cc_defaults(instrument.cc_defaults(), initial_cc);
        let mut regions: Vec<RegionSummary> = Vec::new();
        let mut provider: SampledProviderTable = Vec::new();
        let mut provider_seen: BTreeSet<String> = BTreeSet::new();
        let mut dispositions: BTreeMap<String, SampleDisposition> = BTreeMap::new();
        let mut rejected_sample_failures: Vec<String> = Vec::new();
        let mut skipped_sample_failures: Vec<String> = Vec::new();
        let mut silent_regions = 0usize;
        let mut builtin_silent_regions = 0usize;
        let mut empty_span_regions: Vec<EmptySampleSpan> = Vec::new();
        let mut skipped_regions = 0usize;
        let mut budget_silent_regions = 0usize;
        for (index, region) in instrument.regions().iter().enumerate() {
            let mut summary = summarize(index, region);
            if let Some(filter) = wanted
                && !filter.wants(region)
            {
                if let Some(empty) = empty_sample_span(index, region, None) {
                    empty_span_regions.push(empty);
                }
                summary.sample_file_state = "skippedDemandLoad".to_owned();
                skipped_regions += 1;
                if !summary.builtin_silence {
                    let path = region.sample_path();
                    if !path.trim().is_empty() {
                        // T-FIX-2020567：未触发 ≠ 未缺失。声明样本根本不可得时
                        // 记 NotFound（进 missingSamplePaths 与顶层警告），
                        // 文件在、只是没触发才记 NotLoaded。
                        // T-FIX-2020876：存在但不是普通文件（FIFO/设备/目录）
                        // 不是"缺失"也不是"未触发"——记 Other 并进
                        // sample_failures，lazy 装载也要警告披露。
                        let disposition =
                            if let Some(reason) = cache.non_regular_sample(sfz_path, &path) {
                                if !skipped_sample_failures.contains(&reason) {
                                    skipped_sample_failures.push(reason);
                                }
                                SampleDisposition::Other
                            } else if cache.sample_available(sfz_path, &path) {
                                SampleDisposition::NotLoaded
                            } else {
                                SampleDisposition::NotFound
                            };
                        record_sample_disposition(
                            &mut dispositions,
                            path.into_owned(),
                            disposition,
                        );
                    }
                }
                regions.push(summary);
                continue;
            }
            let silent = if summary.builtin_silence {
                builtin_silent_regions += 1;
                summary.sample_file_state = BUILTIN_SILENCE_SOURCE.to_owned();
                true
            } else {
                let sample = region.sample_path();
                if sample.trim().is_empty() {
                    summary.sample_file_state = "noSampleOpcode".to_owned();
                    true
                } else {
                    let raw_path = sample.into_owned();
                    match cache.resolve_sample(sfz_path, &raw_path) {
                        Err(error) => {
                            summary.sample_file_state =
                                format!("rejected(samplePathOutsideRoot): {error}");
                            rejected_sample_failures.push(format!("rejected({raw_path}): {error}"));
                            record_sample_disposition(
                                &mut dispositions,
                                raw_path.clone(),
                                SampleDisposition::Escape,
                            );
                            if provider_seen.insert(raw_path.clone()) {
                                provider.push((
                                    raw_path,
                                    Err(format!("rejected(samplePathOutsideRoot): {error}")),
                                ));
                            }
                            true
                        }
                        Ok(resolved) => {
                            let outcome = cache.get(&resolved);
                            if provider_seen.insert(raw_path.clone()) {
                                provider.push((raw_path.clone(), outcome.clone()));
                            }
                            match outcome {
                                Ok(reading) => {
                                    summary.sample_file_state = reading.describe;
                                    record_sample_disposition(
                                        &mut dispositions,
                                        raw_path.clone(),
                                        SampleDisposition::Loaded,
                                    );
                                    match empty_sample_span(index, region, Some(reading.frames)) {
                                        Some(empty) => {
                                            empty_span_regions.push(empty);
                                            true
                                        }
                                        None => false,
                                    }
                                }
                                Err(reason) => {
                                    if classify_sample_failure(&reason).is_some() {
                                        budget_silent_regions += 1;
                                    }
                                    summary.sample_file_state =
                                        format!("unreadable({}): {reason}", resolved.display());
                                    record_sample_disposition(
                                        &mut dispositions,
                                        raw_path.clone(),
                                        classify_failed_read(&resolved, &reason),
                                    );
                                    true
                                }
                            }
                        }
                    }
                }
            };
            if silent {
                silent_regions += 1;
            }
            regions.push(summary);
        }
        let mut sample_sources: Vec<String> = cache
            .entries()
            .values()
            .filter_map(|entry| entry.as_ref().ok().map(|reading| reading.describe.clone()))
            .collect();
        sample_sources.sort_unstable();
        let mut sample_failures: Vec<String> = cache
            .entries()
            .iter()
            .filter_map(|(path, entry)| {
                entry
                    .as_ref()
                    .err()
                    .map(|reason| format!("unreadable({}): {reason}", path.display()))
            })
            .collect();
        sample_failures.extend(rejected_sample_failures);
        sample_failures.extend(skipped_sample_failures);
        sample_failures.sort_unstable();
        (
            regions,
            silent_regions,
            builtin_silent_regions,
            empty_span_regions,
            skipped_regions,
            sample_sources,
            sample_failures,
            dispositions,
            cache.truncated(),
            cache.frames_loaded(),
            cache.truncation(),
            budget_silent_regions,
            provider,
            cc_census,
            cc_seed_defaults,
            parser_warnings,
        )
    };
    let (sources, include_issues, include_hits) = match resolution {
        Some((sources, issues, hits)) => (Some(Arc::from(sources)), issues, hits),
        None => (None, Vec::new(), Vec::new()),
    };
    Ok((
        SfzLoad {
            id: assign_id,
            path: sfz_path.to_path_buf(),
            bytes: byte_len,
            digest,
            text,
            sources,
            include_issues,
            include_hits,
            regions,
            silent_regions,
            builtin_silent_regions,
            empty_span_regions,
            skipped_regions,
            reused,
            sample_hz,
            sample_sources,
            sample_failures,
            sample_dispositions,
            sample_reads_truncated,
            sample_frames_loaded,
            sample_truncation,
            budget_silent_regions,
            limits: cache.limits(),
            cc_census,
            parser_warnings,
            initial_cc: initial_cc.clone(),
            cc_seed_defaults,
        },
        provider,
    ))
}

/// 内嵌映射表的样本键：绑定目录 + `sample=` 原串的词法拼接。
#[must_use]
pub(crate) fn embedded_sample_key(binding_path: &str, raw_sample: &str) -> String {
    let raw = raw_sample.replace('\\', "/");
    if raw.starts_with('/') || is_windows_drive_absolute(Path::new(&raw)) {
        return collapse_embedded_path(&raw);
    }
    let base = binding_path.replace('\\', "/");
    let base_dir = match base.rfind('/') {
        Some(index) => &base[..index],
        None => "",
    };
    if base_dir.is_empty() {
        collapse_embedded_path(&raw)
    } else {
        collapse_embedded_path(&format!("{base_dir}/{raw}"))
    }
}

/// 内嵌腿的 `sample=` 解析：绑定路径（渲染根相对）＋原串的词法拼接。
pub(crate) fn resolve_embedded_sample_path(
    sfz_path: &Path,
    raw: &str,
) -> Result<PathBuf, yeban_sfz::SfzError> {
    if raw.contains('\0') {
        return Err(yeban_sfz::SfzError::SampleInvalidPath {
            path: raw.to_owned(),
        });
    }
    Ok(PathBuf::from(embedded_sample_key(
        &sfz_path.to_string_lossy(),
        raw,
    )))
}

/// 词法折叠一条 `/` 分隔路径：`.` 丢弃、`..` 弹一格（到顶为止）、空段丢弃；
#[must_use]
fn collapse_embedded_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let absolute = normalized.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in normalized.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// 从 CAS 字节解码一份样本（与 [`read_sample_file`] 同一条格式口径，⛔ 不另写一份）。
pub(crate) fn decode_sample_bytes(
    bytes: &[u8],
    display: &str,
) -> Result<SampleFileReading, String> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_SAMPLE_FILE_BYTES {
        return Err(format!(
            "{display} 有 {len} 字节, 超过单文件上限 {MAX_SAMPLE_FILE_BYTES} 字节 (拒绝读取, ⛔ 不截断)"
        ));
    }
    let (pcm, channels, sample_rate, describe) = if is_plain_wav_suffix(Path::new(display)) {
        let (pcm, channels, sample_rate, describe) = read_plain_wav_f32_from_bytes(bytes, display)
            .map_err(|error| format!("{display}: {error:?}"))?;
        if channels > 2 {
            return Err(unsupported_channel_count(display, channels));
        }
        (pcm, channels, sample_rate, describe)
    } else {
        let asset = yeban_decode::decode_bytes(bytes, &yeban_decode::DecodeOptions::default())
            .map_err(|error| format!("{display}: {error}"))?;
        let channels = asset.channels();
        if channels > 2 {
            return Err(unsupported_channel_count(display, channels));
        }
        let pcm: Vec<f32> = asset.samples().to_vec();
        let describe = format!(
            "file({display} frames={} channels={} rate={})",
            pcm.len() / usize::from(channels.max(1)),
            channels,
            asset.sample_rate()
        );
        (pcm, channels, asset.sample_rate(), describe)
    };
    let frames = u64::try_from(pcm.len() / usize::from(channels.max(1))).unwrap_or(u64::MAX);
    Ok(SampleFileReading {
        pcm: Arc::new(pcm),
        channels,
        sample_hz: sample_rate as f32,
        frames,
        describe,
    })
}

/// 从会话 CAS 池读一份内嵌样本（`key` → 哈希 → 进程级 LRU 缓存 → 字节解码）。
fn read_embedded_sample(
    map: &BTreeMap<String, String>,
    assets: &dyn super::render::AssetStore,
    key: &str,
) -> Result<SampleFileReading, String> {
    let hash_text = map
        .get(key)
        .ok_or_else(|| format!("内嵌映射表里没有样本 `{key}`（容器与映射表不一致）"))?;
    let hash = AssetHash::parse(hash_text)
        .map_err(|error| format!("内嵌映射表里样本 `{key}` 的哈希 `{hash_text}` 非法: {error}"))?;
    if let Ok(guard) = decoded_embedded_cache().read()
        && let Some((_, hit)) = guard.map.get(&hash)
    {
        return Ok(hit.clone());
    }
    let bytes = assets.asset(&hash).ok_or_else(|| {
        format!("内嵌样本 `{key}` 的资产 `{hash}` 不在会话 CAS 池里（容器缺资产条目）")
    })?;
    let reading = decode_sample_bytes(bytes, key)?;
    if let Ok(mut guard) = decoded_embedded_cache().write() {
        guard.insert(hash, reading.clone());
    }
    Ok(reading)
}

/// 内嵌样本缓存：[`SampleReads`] 的 CAS 实现。
pub(crate) struct EmbeddedSampleCache<'a> {
    map: &'a BTreeMap<String, String>,
    assets: &'a dyn super::render::AssetStore,
    entries: SampleEntries,
    frames_loaded: u64,
    truncated: bool,
    truncation: SampleTruncation,
    limits: SampleLimits,
}

impl<'a> EmbeddedSampleCache<'a> {
    /// 空缓存，指定预算（渲染实参透传的那一份，与盘上腿同一条）。
    #[must_use]
    pub(crate) fn with_limits(
        map: &'a BTreeMap<String, String>,
        assets: &'a dyn super::render::AssetStore,
        limits: SampleLimits,
    ) -> Self {
        Self {
            map,
            assets,
            entries: SampleEntries::new(),
            frames_loaded: 0,
            truncated: false,
            truncation: SampleTruncation::default(),
            limits,
        }
    }
}

impl SampleReads for EmbeddedSampleCache<'_> {
    fn resolve_sample(&self, sfz_path: &Path, raw: &str) -> Result<PathBuf, yeban_sfz::SfzError> {
        resolve_embedded_sample_path(sfz_path, raw)
    }

    fn non_regular_sample(&self, _sfz_path: &Path, _raw: &str) -> Option<String> {
        None
    }

    fn sample_available(&self, sfz_path: &Path, raw: &str) -> bool {
        let Ok(resolved) = self.resolve_sample(sfz_path, raw) else {
            return false;
        };
        let key = collapse_embedded_path(&resolved.to_string_lossy());
        self.map
            .get(&key)
            .and_then(|hash_text| AssetHash::parse(hash_text).ok())
            .is_some_and(|hash| self.assets.asset(&hash).is_some())
    }

    fn get(&mut self, path: &Path) -> Result<SampleFileReading, String> {
        let key = collapse_embedded_path(&path.to_string_lossy());
        let key_path = PathBuf::from(&key);
        let map = self.map;
        let assets = self.assets;
        cache_get(
            &key_path,
            &mut self.entries,
            &mut self.frames_loaded,
            &mut self.truncated,
            &mut self.truncation,
            self.limits,
            |resolved| read_embedded_sample(map, assets, &resolved.to_string_lossy()),
        )
    }

    fn entries(&self) -> &SampleEntries {
        &self.entries
    }

    fn truncated(&self) -> bool {
        self.truncated
    }

    fn truncation(&self) -> SampleTruncation {
        self.truncation
    }

    fn frames_loaded(&self) -> u64 {
        self.frames_loaded
    }

    fn limits(&self) -> SampleLimits {
        self.limits
    }
}

/// 内嵌腿装载：SFZ 文本与样本字节**全部来自会话 CAS 池**，⛔ 不读盘。
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_with_embedded(
    text: String,
    digest: String,
    binding_path: &str,
    map: &BTreeMap<String, String>,
    assets: &dyn super::render::AssetStore,
    sample_hz: f32,
    assign_id: u64,
    reused: bool,
    limits: SampleLimits,
    wanted: Option<&DemandLoadFilter>,
    external_shift: i32,
) -> Result<(SfzLoad, SampledProviderTable), Fault> {
    let file_name = Path::new(binding_path)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            fault_json!(domain_with_data, CODE_IO, format!("内嵌采样器绑定路径没有文件名，无法装载: `{binding_path}`"), "reason": "samplerUnreadable",
                    "path": binding_path,)
        })?;
    if embedded_text_has_include(&text, file_name)? {
        return Err(fault_json!(domain_with_data, CODE_IO, format!(
                "内嵌采样器定义文件含 `#include`，无法只凭容器装载: `{binding_path}`（保存侧从不内嵌这类 SFZ；请用磁盘上的原文件渲染）"
            ), "reason": "samplerUnreadable",
                "path": binding_path,));
    }
    let byte_len = u64::try_from(text.len()).unwrap_or(u64::MAX);
    let mut cache = EmbeddedSampleCache::with_limits(map, assets, limits);
    load_with_resolved(
        text,
        byte_len,
        digest,
        Path::new(binding_path),
        None,
        sample_hz,
        assign_id,
        reused,
        &mut cache,
        wanted,
        &BTreeMap::new(),
        external_shift,
    )
}

/// 探测一段 SFZ 文本是否含 `#include`：内存快速短路，零 `/tmp` 目录开销。
fn embedded_text_has_include(text: &str, file_name: &str) -> Result<bool, Fault> {
    if !text
        .as_bytes()
        .windows(8)
        .any(|w| w.eq_ignore_ascii_case(b"#include"))
    {
        return Ok(false);
    }
    let dir = std::env::temp_dir().join(format!(
        "yeban-embed-include-probe-{}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).map_err(|error| {
        Fault::domain(CODE_IO, format!("建内嵌 `#include` 探测目录失败: {error}"))
    })?;
    let probe = dir.join(file_name);
    let outcome = (|| {
        std::fs::write(&probe, text).map_err(|error| {
            Fault::domain(CODE_IO, format!("写内嵌 `#include` 探测文件失败: {error}"))
        })?;
        let resolution = resolve_include_sources(text, &probe)?;
        Ok(resolution.is_some_and(|(sources, issues, _)| sources.len() > 1 || !issues.is_empty()))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// 样本键集：`(sample= 原串, 内嵌映射键)` 去重排序集。
pub(crate) type SampleKeySet = std::collections::BTreeSet<(String, String)>;

/// [`sample_keys`] 的产物：可内嵌的样本键集（`None` = 因 include 等跳过内嵌）
/// ＋ 必须披露的 SFZ 解析告警（缺失 `#include` 被跳过等）。
pub(crate) struct SampleKeyScan {
    pub(crate) keys: Option<(SampleKeySet, SampleKeySet)>,
    pub(crate) include_warnings: Vec<String>,
}

/// 一次解析同时算两份样本键集：`triggered` = 当前谱子逐音实际触发的
/// （内嵌收集的对象）；`declared` = SFZ 全部区域声明的（T-FIX-2020567：
/// 保存/预检的缺失披露按声明全集算，未触发的缺层样本不得静默假 ok）。
pub(crate) fn sample_keys(
    text: &str,
    sfz_disk_path: Option<&Path>,
    binding_path: &str,
    filter: &DemandLoadFilter,
    external_shift: i32,
) -> Result<SampleKeyScan, Fault> {
    let triggered = |instrument: &Instrument<'_>| {
        let filter = filter.with_cc_seeds(instrument.cc_defaults());
        let mut triggered: BTreeSet<(String, String)> = BTreeSet::new();
        let mut declared: BTreeSet<(String, String)> = BTreeSet::new();
        for region in instrument.regions().iter() {
            if region.is_builtin_silence() {
                continue;
            }
            let raw = region.sample_path().into_owned();
            if raw.trim().is_empty() {
                continue;
            }
            let entry = (raw.clone(), embedded_sample_key(binding_path, &raw));
            if filter.wants(region) {
                triggered.insert(entry.clone());
            }
            declared.insert(entry);
        }
        (triggered, declared)
    };
    match sfz_disk_path {
        Some(disk) => {
            let resolution = resolve_include_sources(text, disk)?;
            let include_warnings: Vec<String> = resolution
                .as_ref()
                .map(|(_, issues, _)| {
                    issues
                        .iter()
                        .map(|issue| issue.to_warning().to_string())
                        .collect()
                })
                .unwrap_or_default();
            if let Some((sources, issues, _hits)) = &resolution
                && (sources.len() > 1 || !issues.is_empty())
            {
                return Ok(SampleKeyScan {
                    keys: None,
                    include_warnings,
                });
            }
            let limits = ParseLimits::default();
            let instrument = match resolution.as_ref() {
                Some((sources, _, _)) => {
                    parse_sources_with_external_shift(sources.as_slice(), &limits, external_shift)
                }
                None => parse_text_with_external_shift(text, &limits, external_shift),
            }
            .map_err(|error| sfz_fault(&error))?;
            Ok(SampleKeyScan {
                keys: Some(triggered(&instrument)),
                include_warnings,
            })
        }
        None => {
            let file_name = Path::new(binding_path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if file_name.is_empty() || embedded_text_has_include(text, file_name)? {
                return Ok(SampleKeyScan {
                    keys: None,
                    include_warnings: Vec::new(),
                });
            }
            let instrument =
                parse_text_with_external_shift(text, &ParseLimits::default(), external_shift)
                    .map_err(|error| sfz_fault(&error))?;
            Ok(SampleKeyScan {
                keys: Some(triggered(&instrument)),
                include_warnings: Vec::new(),
            })
        }
    }
}

/// 一条区域的摘要（字段直接读 `yeban-sfz` 的公开字段，⛔ 不重写键/力度判定）。
fn summarize(index: usize, region: &Region<'_>) -> RegionSummary {
    RegionSummary {
        index,
        sample: region.sample.as_ref().to_owned(),
        key_low: region.lokey,
        key_high: region.hikey,
        velocity_low: region.lovel,
        velocity_high: region.hivel,
        pitch_keycenter: region.pitch_keycenter,
        filter_type: region.fil_type,
        filter_gain_db: region.fil_gain,
        trigger_by_note: region.trigger_by_note,
        loops: region
            .playback_spec(
                index_to_u8(region.pitch_keycenter),
                100,
                RenderRates::default(),
            )
            .loops(),
        builtin_silence: region.is_builtin_silence(),
        sample_file_state: "notProbed".to_owned(),
        cc_gates: region.cc_gates.clone(),
        cc_triggers: region.cc_triggers.clone(),
        amplitude: region.amplitude,
        amplitude_cc_mods: region
            .cc_modulations()
            .iter()
            .copied()
            .filter(|m| m.target == ModTarget::Amplitude)
            .collect(),
        keyswitch: KeyswitchSummary {
            sw_last: region.sw_last,
            sw_default: region.sw_default,
            sw_lokey: region.sw_lokey,
            sw_hikey: region.sw_hikey,
            sw_down: region.sw_down,
            sw_up: region.sw_up,
            sw_previous: region.sw_previous,
            label: region.labels.keyswitch_label.as_deref().map(str::to_owned),
        },
    }
}

/// `pitch_keycenter` 是 `i32`（规范允许 `key=-1` 这类极端写法），摘要只需要一个
fn index_to_u8(value: i32) -> u8 {
    u8::try_from(value.clamp(0, 127)).unwrap_or(60)
}

/// 一次已校验的 SFZ 导出请求（**还没有渲染**）。
#[derive(Clone, Debug, PartialEq)]
pub struct SfzWavRequest {
    /// 会话内 instrumentId。
    pub instrument_id: u64,
    /// 输出路径。
    pub path: PathBuf,
    /// 输出总帧数（> 0）。
    pub frames: u64,
    /// 输出采样率（Hz）。
    pub sample_rate: u32,
    /// 整段统一的力度覆盖（0..=127）；`None` = 每个音符用工程里自己的力度。
    pub velocity: Option<u8>,
    /// 内存正弦样本的频率（Hz）。
    pub tone_hz: f32,
    /// 只渲染这一个音高；`None` = 渲染活跃工程 MIDI 片段里的全部音符。
    pub note: Option<u8>,
}

impl SfzWavRequest {
    /// 诚实描述这次请求（响应里原样回显）。
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "instrumentId": self.instrument_id,
            "path": self.path.display().to_string(),
            "frames": self.frames,
            "sampleRate": self.sample_rate,
            "velocity": self.velocity,
            "toneHz": self.tone_hz,
            "note": self.note,
            "bitDepth": render::OUTPUT_BIT_DEPTH,
            "channels": render::MASTER_CHANNELS,
        })
    }
}

/// 解析并**校验** `yeban_render_sfz_wav` 的实参。
pub fn validate(
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Result<SfzWavRequest, Fault> {
    let instrument_id = match arguments.get("instrumentId") {
        Some(value) => value.as_u64().filter(|id| *id >= 1).ok_or_else(|| {
            Fault::domain(
                CODE_RANGE,
                format!("`instrumentId` 必须是 >= 1 的整数, 实际收到 {value}"),
            )
        })?,
        None => {
            return Err(Fault::domain(
                CODE_RANGE,
                "缺少必填实参 `instrumentId` (先调 yeban_load_sfz)",
            ));
        }
    };
    let path = arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Fault::domain(CODE_RANGE, "`path` 必须是字符串 (输出 WAV 路径)"))?;
    if path.is_empty() {
        return Err(Fault::domain(CODE_RANGE, "`path` 不得为空串"));
    }
    let frames = match arguments.get("frames") {
        Some(value) => value.as_u64().filter(|frames| *frames > 0).ok_or_else(|| {
            Fault::domain(
                CODE_RANGE,
                format!("`frames` 必须是 > 0 的整数, 实际收到 {value}"),
            )
        })?,
        None => {
            return Err(Fault::domain(
                CODE_RANGE,
                "缺少必填实参 `frames` (输出总帧数)",
            ));
        }
    };
    if frames > render::MAX_RENDER_FRAMES {
        return Err(fault_json!(domain_with_data, CODE_RANGE, format!(
                "`frames` 超出单次上限 ({} 帧 = 1 小时 @48 kHz), 实际 {frames}",
                render::MAX_RENDER_FRAMES
            ), "reason": "framesExceedCap",
                "frames": frames,
                "maxFrames": render::MAX_RENDER_FRAMES,));
    }
    /// 输出采样率入口预算：避免微小输出帧数乘以无限大采样率造成 OOM。
    const MIN_SAMPLE_RATE: u32 = 8_000;
    const MAX_SAMPLE_RATE: u32 = yeban_model::SampleRate::Hz192000.hz();
    let sample_rate = match arguments.get("sampleRate") {
        None => DEFAULT_SAMPLE_RATE,
        Some(value) => value
            .as_u64()
            .and_then(|rate| u32::try_from(rate).ok())
            .filter(|rate| (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(rate))
            .ok_or_else(|| {
                Fault::domain_with_data(
                    CODE_RANGE,
                    format!(
                        "`sampleRate` 必须是 {MIN_SAMPLE_RATE}..={MAX_SAMPLE_RATE} 的整数 (Hz), 实际收到 {value}"
                    ),
                    serde_json::json!({
                        "reason": "sampleRateOutOfRange",
                        "field": "sampleRate",
                        "received": value,
                        "min": MIN_SAMPLE_RATE,
                        "max": MAX_SAMPLE_RATE,
                    }),
                )
            })?,
    };
    let velocity = match arguments.get("velocity") {
        None => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|velocity| u8::try_from(velocity).ok())
                .filter(|velocity| *velocity <= 127)
                .ok_or_else(|| {
                    Fault::domain(
                        CODE_RANGE,
                        format!(
                            "`velocity` 必须是 0..=127 的整数, 实际收到 {}",
                            bounded_value_echo(value)
                        ),
                    )
                })?,
        ),
    };
    let tone_hz = match arguments.get("toneHz") {
        None => DEFAULT_TONE_HZ,
        Some(value) => {
            let hz = value.as_f64().ok_or_else(|| {
                Fault::domain(CODE_RANGE, format!("`toneHz` 必须是数字, 实际收到 {value}"))
            })? as f32;
            if !hz.is_finite() || hz <= 0.0 {
                return Err(Fault::domain(
                    CODE_RANGE,
                    format!("`toneHz` 必须是有限正数 (Hz), 实际收到 {hz}"),
                ));
            }
            hz
        }
    };
    let note = match arguments.get("note") {
        None => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|note| u8::try_from(note).ok())
                .filter(|note| *note <= 127)
                .ok_or_else(|| {
                    Fault::domain(
                        CODE_RANGE,
                        format!("`note` 必须是 0..=127 的整数, 实际收到 {value}"),
                    )
                })?,
        ),
    };
    Ok(SfzWavRequest {
        instrument_id,
        path: PathBuf::from(path),
        frames,
        sample_rate,
        velocity,
        tone_hz,
        note,
    })
}

/// 一次导出的产物（`plan` 里渲染 + 量化完成；`apply` 只落盘）。
#[derive(Clone, Debug)]
pub struct SfzWavArtifact {
    /// 请求（响应里原样回显）。
    pub request: SfzWavRequest,
    /// 输出路径（与 `request.path` 相同；单独存一份便于 `apply` 直接用）。
    pub path: PathBuf,
    /// 24-bit WAV 字节（由 `render::write_master_container` 编码 ⇒ 与
    pub bytes: Vec<u8>,
    /// 容器头字节数（编码器的读数）。
    pub header_bytes: usize,
    /// 载荷字节数（= 帧 × 声道 × 3）。
    pub payload_bytes: usize,
    /// 渲染出的帧数（**实测**，不是估算）。
    pub frames: u64,
    /// 浮点母带的峰值（抖动之前）。
    pub peak: f32,
    /// 工程里被排程的音符数（`note` 过滤之后）。
    pub notes_scheduled: u64,
    /// 区域选择**没有命中**的音符数（合法：该音高在这份 SFZ 里不发声）。
    pub notes_unmatched: u64,
    /// 命中的区域下标（去重升序）。
    pub regions_used: Vec<usize>,
    /// 工程 MIDI 里被概率判为不触发的音符数（读数）。
    pub notes_silenced: u64,
    /// 是否有音符落在要求的循环区域上（本实现**不**展开循环 ⇒ 该音符只响一遍）。
    pub notes_looping: u64,
    /// 本次渲染实际使用的样本预算上限（`ISS-MXVT1CDX-1553D9`）。
    pub limits: SampleLimits,
    /// ⭐ 落在**内建静音**区域（`sample=*silence`）上的音符数（任务单 `#218`）。
    pub notes_using_builtin_silence: u64,
    /// 用**文件样本**发声的音符数。
    pub notes_using_file_sample: u64,
    /// 命中区域播放区间为空（零帧）的音符数（ISS-MYA2C0WK-658F61）。
    pub notes_using_empty_span: u64,
    /// 回退到**内存正弦**的音符数。
    pub notes_using_sine_fallback: u64,
    /// 音高有覆盖但力度在 `[lovel, hivel]` 外的音符数（ISS-MYA406GQ-0CB692）。
    pub notes_velocity_out_of_range: u64,
    /// 力度为 0 的排程音符数（ISS-MYA406GQ-0CB692）。
    pub notes_zero_velocity: u64,
    /// 命中区域有效振幅为 0 而无声的音符数（ISS-MYA406GQ-0CB692）。
    pub notes_amplitude_silenced: u64,
    /// 真的读到的样本文件来源（升序去重）。
    pub sample_sources: Vec<String>,
    /// 读失败的样本文件（升序去重）。
    pub sample_failures: Vec<String>,
    /// 是否命中过读盘上界。
    pub sample_reads_truncated: bool,
    /// ⭐ 因上限被跳过的结构化记账（渲染恒用缺省预算 ⇒ 按缺省值回显上限）。
    pub sample_truncation: SampleTruncation,
    /// 累计解码帧数。
    pub sample_frames_loaded: u64,
    /// 命中区域声明了 `amplitude` 一族的音符数。
    pub notes_with_amplitude: u64,
    /// 命中区域声明了 `tune` 的 CC 调制的音符数。
    pub notes_with_tune_cc: u64,
    /// 命中区域声明了 `volume` 的 CC 调制的音符数。
    pub notes_with_volume_cc: u64,
    /// 命中区域声明了 `offset` / `end` 播放区间的音符数。
    pub notes_with_sample_span: u64,
    /// ⭐ `#273`：**多于一条区域命中**同一音符的音符数（本工具只取第一条，引擎叠加全部）。
    pub notes_with_multiple_regions: u64,
    /// ⭐ 本轮：带**非中性 `pan`** 的音符数（`> 0` ⇒ 登记 `sfzPan`）。
    pub notes_with_pan: u64,
    /// Notes whose matched region uses `pitcheg` / `amplfo` / `pitchlfo` (not applied in standalone preview).
    pub notes_with_eg_or_lfo: u64,
    /// Unapplied opcode families detected across matched regions during standalone preview rendering.
    pub preview_unapplied_opcodes: Vec<&'static str>,
    /// 装载该乐器时的解析器降级/钳位告警（与 `yeban_load_sfz` 同源，预览不得静默吞掉）。
    pub parser_warnings: Vec<Warning>,
    /// ⭐ 活跃工程 MIDI 片段里的**原始音符数**（⛔ 未过 `note` 音高过滤、未过概率门）。
    pub notes_in_project: u64,
    /// ⭐ 排程里**真的落在输出窗口内**（`start_frame < frames`）的音符数。
    pub notes_in_window: u64,
    /// ⭐ 输出窗口内**一个发声音符都没有**时的结构化原因（`None` = 窗口内有音符）。
    pub empty_schedule_reason: Option<&'static str>,
}

impl SfzWavArtifact {
    /// 本次渲染**明确没做**的键（⛔ 不报已经做到的键）。
    #[must_use]
    pub fn unsupported_keys(&self) -> Vec<&'static str> {
        let mut keys = vec!["deviceChainDsp", "automationLanes"];
        if self.notes_using_file_sample == 0 {
            keys.insert(0, "samplerFileDecode");
        }
        if self.notes_with_amplitude > 0 {
            keys.push("sfzAmplitude");
        }
        if self.notes_with_pan > 0 {
            keys.push("sfzPan");
        }
        if self.notes_with_eg_or_lfo > 0 {
            keys.push("sfzPitchEgOrLfo");
        }
        keys
    }

    /// 音源**汇总文案**（如实：有文件样本就点名，全回退就说回退，内建静音单独点名）。
    #[must_use]
    pub fn sample_source(&self) -> String {
        let silence_note = if self.notes_using_builtin_silence > 0 {
            format!("; {} 个音符内建静音", self.notes_using_builtin_silence)
        } else {
            String::new()
        };
        match (self.sample_sources.first(), self.sample_failures.first()) {
            (Some(first), _) => format!(
                "{first}{}{}{silence_note}",
                if self.sample_sources.len() > 1 {
                    format!("; 另 {} 个见 sampleSources", self.sample_sources.len() - 1)
                } else {
                    String::new()
                },
                if self.notes_using_sine_fallback > 0 {
                    format!("; {} 个音符回退内存正弦", self.notes_using_sine_fallback)
                } else {
                    String::new()
                }
            ),
            (None, Some(reason)) => {
                format!("{SAMPLE_SOURCE} (回退: {reason}){silence_note}")
            }
            (None, None) if self.notes_using_builtin_silence > 0 => {
                BUILTIN_SILENCE_SOURCE.to_owned()
            }
            (None, None) => SAMPLE_SOURCE.to_owned(),
        }
    }

    /// `dryRun` 预览（同一批实测数字 + `wouldWrite`；**不落盘**）。
    #[must_use]
    pub fn preview(&self) -> serde_json::Value {
        serde_json::json!({
            "renderer": "yeban-render",
            "request": self.request.to_value(),
            "sampleSource": self.sample_source(),
            "sampleFilesRead": !self.sample_sources.is_empty(),
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleTruncation": self.sample_truncation.to_value(self.limits),
            "sampleFramesLoaded": self.sample_frames_loaded,
            "notesUsingFileSample": self.notes_using_file_sample,
            "notesUsingEmptySpan": self.notes_using_empty_span,
            "notesUsingBuiltinSilence": self.notes_using_builtin_silence,
            "notesUsingSineFallback": self.notes_using_sine_fallback,
            "notesScheduled": self.notes_scheduled,
            "notesUnmatched": self.notes_unmatched,
            "notesSilenced": self.notes_silenced,
            "notesLooping": self.notes_looping,
            "regionsUsed": self.regions_used,
            "peak": self.peak,
            "wouldWrite": {
                "path": self.path.display().to_string(),
                "format": "wav",
                "frames": self.frames,
                "bytes": self.bytes.len(),
                "headerBytes": self.header_bytes,
                "payloadBytes": self.payload_bytes,
                "sha256": AssetHash::of_bytes(&self.bytes).as_str(),
                "bitDepth": render::OUTPUT_BIT_DEPTH,
                "channels": render::MASTER_CHANNELS,
            },
        })
    }

    /// 真调用响应的 `data`。
    #[must_use]
    pub fn response_data(&self) -> serde_json::Value {
        let mut data = serde_json::json!({
            "rendered": true,
            "renderer": "yeban-render",
            "request": self.request.to_value(),
            "path": self.path.display().to_string(),
            "format": "wav",
            "bitDepth": render::OUTPUT_BIT_DEPTH,
            "channels": render::MASTER_CHANNELS,
            "sampleRate": self.request.sample_rate,
            "frames": self.frames,
            "bytes": self.bytes.len(),
            "headerBytes": self.header_bytes,
            "payloadBytes": self.payload_bytes,
            "sha256": AssetHash::of_bytes(&self.bytes).as_str(),
            "peak": self.peak,
            "notesScheduled": self.notes_scheduled,
            "notesUnmatched": self.notes_unmatched,
            "notesSilenced": self.notes_silenced,
            "notesLooping": self.notes_looping,
            "regionsUsed": self.regions_used,
            "sampleSource": self.sample_source(),
            "sampleFilesRead": !self.sample_sources.is_empty(),
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleTruncation": self.sample_truncation.to_value(self.limits),
            "sampleFramesLoaded": self.sample_frames_loaded,
            "notesUsingFileSample": self.notes_using_file_sample,
            "notesUsingEmptySpan": self.notes_using_empty_span,
            "notesUsingBuiltinSilence": self.notes_using_builtin_silence,
            "notesUsingSineFallback": self.notes_using_sine_fallback,
            "dither": "TPDF (ARCH-FMT-001)",
            "bwf": false,
            "bext": "none (本工具不写 bext/时间戳 ⇒ 同一请求逐字节可复现)",
            "atomic": true,
            "strategy": "同目录 .tmp-{ulid} + File::sync_all + rename (ARCH-SEC-004)",
            "unsupported": self.unsupported_keys(),
        });
        if self.notes_in_window == 0 {
            let reason = self.empty_schedule_reason.unwrap_or("noNotesInWindow");
            if let Some(obj) = data.as_object_mut() {
                obj.insert(
                    "notesEmpty".to_string(),
                    serde_json::json!({
                        "reason": reason,
                        "notesInProject": self.notes_in_project,
                        "notesScheduled": self.notes_scheduled,
                        "notesInWindow": self.notes_in_window,
                        "frames": self.frames,
                        "noteFilter": self.request.note,
                        "silencedByProbability": self.notes_silenced,
                        "hint": concat!(
                            "本工具导出的是**活跃工程里已排程的 MIDI 音符**；`note` 是音高过滤器，不是单音试听器。",
                            "工程里没有 MIDI、没有该音高的音符、或音符都排在输出窗口之后时，",
                            "输出仍是合法 WAV，但全部为零帧（peak 0.0）。",
                            "要试听单音，请先在工程里建一条带这个音高音符的 MIDI 轨；要听整曲片段，请把 `frames` 给到覆盖首句。",
                        ),
                    }),
                );
            }
        }
        if self.notes_scheduled > 0
            && self.notes_in_window > 0
            && self.notes_using_file_sample == 0
            && self.notes_using_sine_fallback == 0
        {
            let all_builtin_silence = self.notes_using_builtin_silence == self.notes_scheduled;
            let all_empty_span = self.notes_using_empty_span == self.notes_scheduled;
            let all_velocity_out_of_range =
                self.notes_velocity_out_of_range == self.notes_scheduled;
            let all_zero_velocity = self.notes_zero_velocity == self.notes_scheduled;
            let all_amplitude_silenced = self.notes_amplitude_silenced == self.notes_scheduled;
            // ISS-MYA406GQ-0CB692：hint 必须点实际成因（velocity / amplitude），
            // 不得一律 blame 音高不覆盖或 sample=*silence 区域。
            let silent_reason = if all_velocity_out_of_range {
                "allNotesVelocityOutOfRange"
            } else if all_zero_velocity {
                "allNotesZeroVelocity"
            } else if all_amplitude_silenced {
                "allNotesAmplitudeZero"
            } else if all_builtin_silence {
                "allNotesBuiltinSilence"
            } else if all_empty_span {
                "allNotesEmptySampleSpan"
            } else {
                "allNotesSilent"
            };
            let hint = if all_velocity_out_of_range {
                "全部排程音符的音高都有区域覆盖，但力度（velocity）落在覆盖区域的 \
                 [lovel, hivel] 之外，故无区域命中、输出是合法的全静音 WAV（peak 0.0）。\
                 要出声请把 velocity 调进区域的 lovel..hivel，或放宽 SFZ 的 lovel/hivel 后重新装载。"
            } else if all_zero_velocity {
                "全部排程音符的 velocity 都是 0：增益恒为 0，输出是合法的全静音 WAV（peak 0.0），\
                 与样本 / 区域无关。要出声请给音符非零 velocity（或去掉 velocity:0 覆盖）。"
            } else if all_amplitude_silenced {
                "全部排程音符命中的区域有效振幅（amplitude）为 0，输出是合法的全静音 WAV（peak 0.0）。\
                 静态 amplitude=0 与 CC 无关：须改 SFZ 的 amplitude 为正值后重新装载；\
                 若振幅由 *_oncc 调制到 0，则给对应 CC 非初值。"
            } else if all_empty_span {
                "全部排程音符命中的区域播放区间都为空（offset 越过样本末尾，或 end 在 \
                 offset 之前）：样本读到了但播放零帧，输出是合法的全静音 WAV（peak 0.0）。\
                 要出声请按装载报告的 sfzEmptySampleSpan 警告修正 offset/end 后重新装载。"
            } else if all_builtin_silence {
                "全部排程音符都落在 sample=*silence 区域上：输出是合法的全静音 WAV（peak 0.0）。\
                 要出声请改用带文件样本的区域，或把音符移到有样本的音高上。"
            } else if self.notes_unmatched == self.notes_scheduled {
                "全部排程音符都没有区域命中：这份 SFZ 不覆盖这些音高，输出是合法的全静音 \
                 WAV（peak 0.0）。要出声请补区域，或把音符移到已有区域的音高上。"
            } else {
                "排程音符全部无声（部分落在 sample=*silence 区域上、其余没有区域命中）：\
                 输出是合法的全静音 WAV（peak 0.0）。要出声请补区域，或把音符移到有文件样本的音高上。"
            };
            if let Some(obj) = data.as_object_mut() {
                obj.insert(
                    "silentRender".to_string(),
                    serde_json::json!({
                        "reason": silent_reason,
                        "notesScheduled": self.notes_scheduled,
                        "notesInWindow": self.notes_in_window,
                        "notesUsingBuiltinSilence": self.notes_using_builtin_silence,
                        "notesUsingEmptySpan": self.notes_using_empty_span,
                        "notesUnmatched": self.notes_unmatched,
                        "notesVelocityOutOfRange": self.notes_velocity_out_of_range,
                        "notesZeroVelocity": self.notes_zero_velocity,
                        "notesAmplitudeSilenced": self.notes_amplitude_silenced,
                        "notesSilenced": self.notes_silenced,
                        "noteFilter": self.request.note,
                        "hint": hint,
                    }),
                );
            }
        }
        let mut warnings: Vec<serde_json::Value> = self
            .parser_warnings
            .iter()
            .map(parser_warning_value)
            .collect();
        if !self.sample_failures.is_empty() {
            // T-FIX-2020567：命中缺层样本的音符渲染成数字静音时，回执必须
            // 点名读不到的样本，不得 warnings=null 静默假 ok。
            warnings.push(serde_json::json!({
                "code": "sfzSamplesUnreadable",
                "severity": "warning",
                "blocking": false,
                "count": self.sample_failures.len(),
                "examples": self.sample_failures.iter().take(5).cloned().collect::<Vec<_>>(),
                "hint": format!(
                    "{} 个声明样本读不到（见 examples）：命中这些样本的音符没有文件样本发声，                     输出对应区间是静音。把样本放到 SFZ sample= 相对路径解析得到的位置后重新装载再渲。",
                    self.sample_failures.len(),
                ),
            }));
        }
        if self.notes_using_empty_span > 0 {
            warnings.push(serde_json::json!({
                "code": "sfzEmptySampleSpan",
                "severity": "warning",
                "blocking": false,
                "count": self.notes_using_empty_span,
                "hint": format!(
                    "{} 个排程音符命中的区域播放区间为空（offset 越过样本末尾，或 end 在 \
                     offset 之前），播放零帧、未计入 notesUsingFileSample。\
                     按装载报告的 sfzEmptySampleSpan 警告修正 offset/end 后重新装载。",
                    self.notes_using_empty_span,
                ),
            }));
        }
        if !self.preview_unapplied_opcodes.is_empty() {
            warnings.push(serde_json::json!({
                "code": "sfzPreviewUnappliedOpcodes",
                "opcodes": self.preview_unapplied_opcodes,
                "message": format!(
                    "Standalone SFZ preview did not apply these opcodes on matched regions (full project render applies them): {}",
                    self.preview_unapplied_opcodes.join(", ")
                ),
            }));
        }
        if !warnings.is_empty()
            && let Some(obj) = data.as_object_mut()
        {
            obj.insert("warnings".to_string(), serde_json::Value::Array(warnings));
        }
        data
    }
}

/// 一条已经排程的音符（帧区间 + 音高 + 力度 + 该音符的左右增益）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SfzNote {
    /// 起始帧（含）。
    pub start_frame: u64,
    /// 时值（帧；至少 1）。
    pub frames: u64,
    /// 音高 0..=127。
    pub pitch: u8,
    /// 力度 0..=127。
    pub velocity: u8,
    /// 左声道增益（音轨音量 × 等功率声相；mute/solo 已折进 0）。
    pub gain_l: f32,
    /// 右声道增益。
    pub gain_r: f32,
    /// 1-based MIDI 通道（`1..=16`；`ISS-MXUVTCJ6-3F06B0`）。
    pub channel: u8,
}

/// ⭐ 活跃工程 MIDI 片段里的**原始音符数**（⛔ 不过 `note` 音高过滤、⛔ 不掷概率门）。
#[must_use]
pub fn count_project_midi_notes(project: &YebanProjectV1) -> u64 {
    let mut total = 0u64;
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if let Some(clip) = project.clip_pool.get(&placement.clip_id)
                && let ClipContent::Midi { notes } = &clip.content
            {
                total = total.saturating_add(notes.len() as u64);
            }
        }
    }
    total
}

/// Track pan law gains matching `yeban_engine::mixer::pan_gains` bit-for-bit.
#[must_use]
fn pan_gains_for_law(pan: f32, law: yeban_model::PanLaw) -> (f32, f32) {
    let clamped = if pan.is_finite() {
        pan.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    if clamped == 0.0 {
        return match law {
            yeban_model::PanLaw::ConstantPowerMinus3dB => (
                core::f32::consts::FRAC_1_SQRT_2,
                core::f32::consts::FRAC_1_SQRT_2,
            ),
            yeban_model::PanLaw::Linear | yeban_model::PanLaw::ConstantPowerMinus6dB => (0.5, 0.5),
            yeban_model::PanLaw::ConstantPowerMinus4_5dB => (0.595_662_1, 0.595_662_1),
        };
    }
    let angle = (clamped + 1.0) * core::f32::consts::FRAC_PI_4;
    match law {
        yeban_model::PanLaw::ConstantPowerMinus3dB => {
            let (s, c) = libm::sincosf(angle);
            (c, s)
        }
        yeban_model::PanLaw::Linear => {
            let p = (clamped + 1.0) * 0.5;
            (1.0 - p, p)
        }
        yeban_model::PanLaw::ConstantPowerMinus4_5dB => {
            let (s, c) = libm::sincosf(angle);
            (
                libm::powf(c.max(0.0), 1.494_867_7),
                libm::powf(s.max(0.0), 1.494_867_7),
            )
        }
        yeban_model::PanLaw::ConstantPowerMinus6dB => {
            let (s, c) = libm::sincosf(angle);
            (c * c, s * s)
        }
    }
}

/// 从活跃工程收集 MIDI 音符（**与 `render_master` 同一份格点公式**）。
#[must_use]
pub fn collect_notes(
    project: &YebanProjectV1,
    sample_rate: u32,
    only_note: Option<u8>,
    velocity: Option<u8>,
) -> (Vec<SfzNote>, u64) {
    let mut notes: Vec<SfzNote> = Vec::new();
    let mut silenced = 0u64;
    let any_solo = project.any_solo_excluding_master();
    let tempo = project.tempo();
    let pan_law = project.audio_config.pan_law;
    for track in project.tracks.values() {
        let audible = !track.mute && (!any_solo || track.solo || track.solo_safe);
        let track_gain = if audible {
            db_to_linear(track.volume_db)
        } else {
            0.0
        };
        let (gain_l, gain_r) = if track.pan.is_finite() && track.pan != 0.0 {
            let (left, right) = pan_gains_for_law(track.pan, pan_law);
            (track_gain * left, track_gain * right)
        } else {
            (track_gain, track_gain)
        };
        for placement in track.clips.values() {
            if !project.placement_is_audible(placement) {
                continue;
            }
            let Some(clip) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let ClipContent::Midi { notes: content } = &clip.content else {
                continue;
            };
            for note in content.values() {
                if !note.triggers(project.rng_seed) {
                    silenced = silenced.saturating_add(1);
                    continue;
                }
                if let Some(only) = only_note
                    && note.pitch != only
                {
                    continue;
                }
                if placement.duration_ticks > 0 && note.start_tick >= placement.duration_ticks {
                    continue;
                }
                let clipped_dur = if placement.duration_ticks > 0 {
                    note.duration_ticks
                        .min(placement.duration_ticks - note.start_tick)
                } else {
                    note.duration_ticks
                };
                if clipped_dur == 0 {
                    continue;
                }
                let micro = i64::from(note.micro_timing_ticks.unwrap_or(0));
                let ratchet = u64::from(note.ratchet.unwrap_or(1).clamp(1, 16));
                let step = (clipped_dur / ratchet).max(1);
                let base_tick = placement.start_tick.saturating_add(note.start_tick);
                for pulse in 0..ratchet {
                    let (start, end) = math::note_frame_span_with_tempo(
                        base_tick.saturating_add(pulse.saturating_mul(step)),
                        step,
                        micro,
                        PPQ,
                        &tempo,
                        sample_rate,
                    );
                    let start_frame = u64::try_from(start.max(0)).unwrap_or(0);
                    let end_frame = u64::try_from(end.max(0)).unwrap_or(start_frame);
                    notes.push(SfzNote {
                        start_frame,
                        frames: end_frame.saturating_sub(start_frame).max(1),
                        pitch: note.pitch,
                        velocity: velocity.unwrap_or(note.velocity),
                        gain_l,
                        gain_r,
                        channel: note.channel.map_or(1, |c| c.saturating_add(1).clamp(1, 16)),
                    });
                }
            }
        }
    }
    notes.sort_by(|a, b| {
        a.start_frame
            .cmp(&b.start_frame)
            .then(a.frames.cmp(&b.frames))
            .then(a.pitch.cmp(&b.pitch))
            .then(a.velocity.cmp(&b.velocity))
            .then(a.gain_l.to_bits().cmp(&b.gain_l.to_bits()))
            .then(a.gain_r.to_bits().cmp(&b.gain_r.to_bits()))
    });
    (notes, silenced)
}

/// 内存样本源（`sample=` 指向的文件本仓不读 ⇒ 数据由调用方给）。
#[derive(Clone, Debug)]
pub struct InMemorySfzSample {
    /// 单声道 PCM（归一化到 `[-1, 1]`）。
    pub pcm: Vec<f32>,
    /// 原始采样率（Hz）。
    pub sample_hz: f32,
}

impl InMemorySfzSample {
    /// 极短正弦：`frames` 个采样点 @ `sample_hz`。
    #[must_use]
    pub fn sine(freq_hz: f32, sample_hz: f32, frames: usize) -> Self {
        let pcm = (0..frames)
            .map(|index| {
                let phase = core::f32::consts::TAU * freq_hz * (index as f32) / sample_hz;
                libm::sinf(phase) * 0.5
            })
            .collect();
        Self { pcm, sample_hz }
    }
}

/// 一次 SFZ 渲染的读数汇总。
#[derive(Clone, Debug, PartialEq)]
pub struct SfzRenderOutcome {
    /// 交织的立体声浮点母带（`frames * 2` 个样本）。
    pub samples: Vec<f32>,
    /// 帧数。
    pub frames: u64,
    /// 峰值（抖动之前）。
    pub peak: f32,
    /// 排程的音符数。
    pub notes_scheduled: u64,
    /// 区域选择没命中的音符数。
    pub notes_unmatched: u64,
    /// 命中的区域下标（升序）。
    pub regions_used: Vec<usize>,
    /// 落在**要求循环**的区域上的音符数（本实现不展开循环 ⇒ 只响一遍）。
    pub notes_looping: u64,
    /// ⭐ 落在**内建静音**区域（`sample=*silence`）上的音符数（任务单 `#218`）。
    pub notes_using_builtin_silence: u64,
    /// 用**文件样本**发声的音符数。
    pub notes_using_file_sample: u64,
    /// 命中区域播放区间为空（零帧）的音符数（ISS-MYA2C0WK-658F61）。
    pub notes_using_empty_span: u64,
    /// 回退到**内存正弦**的音符数（何时非 0 见
    pub notes_using_sine_fallback: u64,
    /// 音高有覆盖但力度在 `[lovel, hivel]` 外的音符数（ISS-MYA406GQ-0CB692）。
    pub notes_velocity_out_of_range: u64,
    /// 力度为 0 的排程音符数（ISS-MYA406GQ-0CB692）。
    pub notes_zero_velocity: u64,
    /// 命中区域有效振幅为 0 而无声的音符数（ISS-MYA406GQ-0CB692）。
    pub notes_amplitude_silenced: u64,
    /// 本次渲染**真的读到**的样本文件来源（升序去重）。
    pub sample_sources: Vec<String>,
    /// 读失败的样本文件（升序去重）。
    pub sample_failures: Vec<String>,
    /// 是否命中过读盘上界。
    pub sample_reads_truncated: bool,
    /// ⭐ 因上限被跳过的结构化记账（本渲染器恒用缺省预算，见 [`render`]）。
    pub sample_truncation: SampleTruncation,
    /// 累计解码帧数。
    pub sample_frames_loaded: u64,
    /// ⭐ `#223`：命中区域声明了 `amplitude` 一族的音符数（本渲染器不应用）。
    pub notes_with_amplitude: u64,
    /// ⭐ `#223`：命中区域声明了 `tune` 的 CC 调制的音符数（本层没有 CC 状态）。
    pub notes_with_tune_cc: u64,
    /// ⭐ `#223`：命中区域声明了 `volume` 的 CC 调制的音符数（本层没有 CC 状态）。
    pub notes_with_volume_cc: u64,
    /// ⭐ `#223`：命中区域声明了 `offset` / `end` 播放区间的音符数（不按 span 切片）。
    pub notes_with_sample_span: u64,
    /// ⭐ `#273`：**多于一条区域命中**同一音符的音符数（本渲染器只取第一条，引擎叠加全部）。
    pub notes_with_multiple_regions: u64,
    /// ⭐ 本轮：带**非中性 `pan`** 的音符数。
    pub notes_with_pan: u64,
    /// Notes whose matched region uses `pitcheg` / `amplfo` / `pitchlfo` (not applied in standalone preview).
    pub notes_with_eg_or_lfo: u64,
    /// Unapplied opcode families detected across matched regions during standalone preview rendering.
    pub preview_unapplied_opcodes: Vec<&'static str>,
}

/// 是否必须拒绝一次“全静音且没有任何真实/正弦声源”的 SFZ 试听渲染。
const fn all_silent_render_without_sources(
    notes_scheduled: u64,
    notes_using_builtin_silence: u64,
    notes_using_file_sample: u64,
    notes_using_sine_fallback: u64,
    sample_failure_count: usize,
    loaded_sample_failure_count: usize,
) -> bool {
    notes_scheduled > 0
        && notes_using_builtin_silence > 0
        && notes_using_file_sample == 0
        && notes_using_sine_fallback == 0
        && (sample_failure_count > 0 || loaded_sample_failure_count > 0)
}

/// 全静音假成功的**响亮拒绝**（试听导出与 `plan_render_sfz_wav` 共用同一条判据）。
pub(crate) fn no_source_render_fault(
    outcome: &SfzRenderOutcome,
    loaded_sample_failure_count: usize,
) -> Option<Fault> {
    if !all_silent_render_without_sources(
        outcome.notes_scheduled,
        outcome.notes_using_builtin_silence,
        outcome.notes_using_file_sample,
        outcome.notes_using_sine_fallback,
        outcome.sample_failures.len(),
        loaded_sample_failure_count,
    ) {
        return None;
    }
    Some(
        fault_json!(domain_with_data, CODE_RENDER, "SFZ 渲染没有可用声源：排程音符全部落到内建静音，且声明的 sample 文件一条也没读到；\
         拒绝写出全零 WAV（这不是可听的试听结果）", "notesScheduled": outcome.notes_scheduled,
            "notesUsingBuiltinSilence": outcome.notes_using_builtin_silence,
            "notesUsingFileSample": outcome.notes_using_file_sample,
            "notesUsingSineFallback": outcome.notes_using_sine_fallback,
            "sampleFilesFailedCount": outcome.sample_failures.len(),
            "loadedSampleFilesFailedCount": loaded_sample_failure_count,
            "sampleFailures": outcome.sample_failures.iter().take(5).collect::<Vec<_>>(),
            "notesZeroVelocity": outcome.notes_zero_velocity,
            "hint": if outcome.notes_zero_velocity > 0 {
                "先修 sample= 相对路径并确认样本字节已按 assets/samples/manifest.json 外取；\
                 用 yeban_load_sfz 的 regionDetails.sampleFileState / sampleFailures 核对。\
                 另注意：本次排程含 velocity=0 音符 —— 力度为 0 时增益恒 0、\
                 即使样本修好这些音符仍无声，须给非零 velocity（或去掉 velocity:0 覆盖）。"
            } else {
                "先修 sample= 相对路径并确认样本字节已按 assets/samples/manifest.json 外取；\
                 用 yeban_load_sfz 的 regionDetails.sampleFileState / sampleFailures 核对"
            },),
    )
}

/// 把工程里的音符经一份**已解析**的 SFZ 渲染成交织立体声浮点母带。
#[allow(clippy::too_many_arguments)]
pub fn render(
    instrument: &Instrument<'_>,
    notes: &[SfzNote],
    tone_hz: f32,
    frames: u64,
    sample_rate: u32,
    sfz_path: Option<&Path>,
    initial_cc: &BTreeMap<u8, u8>,
    limits: SampleLimits,
) -> Result<SfzRenderOutcome, Fault> {
    if sample_rate == 0 {
        return Err(Fault::domain(CODE_RENDER, "输出采样率不得为 0"));
    }
    let channels = render::MASTER_CHANNELS;
    let total = usize::try_from(frames)
        .unwrap_or(usize::MAX)
        .saturating_mul(channels);
    let mut samples = vec![0.0_f32; total];
    let engine_hz = sample_rate as f32;
    let mut regions_used: BTreeSet<usize> = BTreeSet::new();
    let mut notes_unmatched = 0u64;
    let mut notes_looping = 0u64;
    let mut notes_using_builtin_silence = 0u64;
    let mut notes_using_file_sample = 0u64;
    let mut notes_using_empty_span = 0u64;
    let mut notes_using_sine_fallback = 0u64;
    let mut notes_velocity_out_of_range = 0u64;
    let mut notes_zero_velocity = 0u64;
    let mut notes_amplitude_silenced = 0u64;
    let mut notes_with_amplitude = 0u64;
    let mut notes_with_tune_cc = 0u64;
    let mut notes_with_volume_cc = 0u64;
    let mut notes_with_sample_span = 0u64;
    let mut notes_with_multiple_regions = 0u64;
    let mut notes_with_pan = 0u64;
    let mut notes_with_eg_or_lfo = 0u64;
    let mut preview_unapplied_opcodes = std::collections::BTreeSet::<&'static str>::new();
    let release_regions = instrument.regions().iter().any(|region| {
        region
            .trigger
            .responds_to(TriggerEvent::NoteOff { pedal_down: false })
    });
    let mut cache = SampleCache::with_limits(limits);
    let context = note_trigger_context_for_instrument(notes, instrument);
    let cuts = voice_end_frames(instrument, notes, &context, initial_cc, engine_hz);
    for (index, note) in notes.iter().enumerate() {
        let (occurrence, held) = context[index];
        let mut note = *note;
        let is_one_shot = cuts[index].layers.is_empty()
            && select_regions(
                instrument,
                &note,
                initial_cc,
                occurrence,
                Some(held),
                TriggerEvent::NoteOn,
            )
            .into_iter()
            .filter_map(|ri| instrument.regions().get(ri))
            .any(|region| region.effective_loop_mode() == yeban_sfz::instrument::LoopMode::OneShot);
        if is_one_shot {
            note.frames = frames
                .saturating_sub(note.start_frame)
                .max(note.frames)
                .max(1);
        } else {
            note.frames = note
                .frames
                .min(cuts[index].end.saturating_sub(note.start_frame))
                .max(1);
        }
        let cut_fade = cuts[index].fade;
        if note.velocity == 0 {
            notes_zero_velocity = notes_zero_velocity.saturating_add(1);
        }
        let Some(wave) = note_wave_at_with_cuts(
            instrument,
            &note,
            tone_hz,
            engine_hz,
            sfz_path,
            &mut cache,
            initial_cc,
            occurrence,
            Some(held),
            TriggerEvent::NoteOn,
            0.0,
            &cuts[index].layers,
        ) else {
            notes_unmatched = notes_unmatched.saturating_add(1);
            // ISS-MYA406GQ-0CB692：音高有覆盖但力度在 lovel..hivel 外时，
            // 静音归因是 velocity，不得报成音高不覆盖。
            let pitch_covered = instrument
                .regions()
                .iter()
                .any(|region| region.matches_key(note.pitch));
            let velocity_covered = instrument.regions().iter().any(|region| {
                region.matches_key(note.pitch) && region.matches_velocity(note.velocity)
            });
            if pitch_covered && !velocity_covered {
                notes_velocity_out_of_range = notes_velocity_out_of_range.saturating_add(1);
            }
            continue;
        };
        if wave.kind == NoteSampleKind::BuiltinSilence && note.velocity > 0 {
            let cc_probe = |cc: u8| initial_cc.get(&cc).copied().unwrap_or(0);
            let amplitude_zero = !wave.region_indices.is_empty()
                && wave.region_indices.iter().all(|&ri| {
                    instrument.regions().get(ri).is_some_and(|region| {
                        !region.is_builtin_silence()
                            && instrument.amplitude_value_with_cc(region, &cc_probe).0 == 0.0
                    })
                });
            if amplitude_zero {
                notes_amplitude_silenced = notes_amplitude_silenced.saturating_add(1);
            }
        }
        for &ri in &wave.region_indices {
            regions_used.insert(ri);
        }
        if wave.layered {
            notes_with_multiple_regions = notes_with_multiple_regions.saturating_add(1);
        }
        if wave.panned_layers > 0 {
            notes_with_pan = notes_with_pan.saturating_add(1);
        }
        if wave.amplitude_unresolved > 0 {
            notes_with_amplitude = notes_with_amplitude.saturating_add(1);
        }
        let mut hit_tune_cc = false;
        let mut hit_volume_cc = false;
        let mut hit_sample_span = false;
        let mut hit_eg_or_lfo = false;
        for &ri in &wave.region_indices {
            if let Some(region) = instrument.regions().get(ri) {
                hit_tune_cc |= region_declares_cc_target(region, ModTarget::Tune);
                hit_volume_cc |= region_declares_cc_target(region, ModTarget::Volume);
                hit_sample_span |= region_declares_sample_span(region);
                hit_eg_or_lfo |= region.pitcheg != yeban_sfz::eg::EgDef::EMPTY
                    || region.amplfo.depth != 0.0
                    || !region.amplfo.depth_cc.is_empty()
                    || region.pitchlfo.depth != 0.0
                    || !region.pitchlfo.depth_cc.is_empty()
                    || !region.lfos.is_empty()
                    || region.fillfo.depth != 0.0
                    || !region.fillfo.depth_cc.is_empty()
                    || region.fileg != yeban_sfz::eg::EgDef::EMPTY;
                collect_preview_unapplied_opcodes(region, &mut preview_unapplied_opcodes);
            }
        }
        if hit_tune_cc {
            notes_with_tune_cc = notes_with_tune_cc.saturating_add(1);
        }
        if hit_volume_cc {
            notes_with_volume_cc = notes_with_volume_cc.saturating_add(1);
        }
        if hit_sample_span {
            notes_with_sample_span = notes_with_sample_span.saturating_add(1);
        }
        if hit_eg_or_lfo {
            notes_with_eg_or_lfo = notes_with_eg_or_lfo.saturating_add(1);
        }
        if wave.looping {
            notes_looping = notes_looping.saturating_add(1);
        }
        match wave.kind {
            NoteSampleKind::BuiltinSilence => {
                notes_using_builtin_silence = notes_using_builtin_silence.saturating_add(1);
            }
            NoteSampleKind::FileSample => {
                notes_using_file_sample = notes_using_file_sample.saturating_add(1);
            }
            NoteSampleKind::EmptySpan => {
                notes_using_empty_span = notes_using_empty_span.saturating_add(1);
            }
            NoteSampleKind::SineFallback => {
                notes_using_sine_fallback = notes_using_sine_fallback.saturating_add(1);
            }
        }
        let span = usize::try_from(note.frames.max(1)).unwrap_or(0);
        let mono = &wave.mono;
        let written = wave.written;
        let start = usize::try_from(note.start_frame).unwrap_or(usize::MAX);
        if start >= samples.len() / channels {
            continue;
        }
        let limit = span.min(written);
        let fade_frames = cut_fade.max(NOTE_FADE_FRAMES);
        let right_channel: &[f32] = wave.mono_r.as_deref().unwrap_or(mono);
        for (offset, sample) in mono.iter().enumerate().take(limit) {
            let frame = start + offset;
            if frame >= frames as usize {
                break;
            }
            let remaining = limit.saturating_sub(offset) as u64;
            let envelope = if remaining <= fade_frames {
                remaining as f32 / fade_frames as f32
            } else {
                1.0
            };
            let value = sample * envelope;
            let right_value = right_channel.get(offset).copied().unwrap_or(*sample) * envelope;
            let base = frame * channels;
            samples[base] += value * note.gain_l;
            samples[base + 1] += right_value * note.gain_r;
        }
        if release_regions {
            let tail = (RELEASE_TAIL_SECONDS * engine_hz) as u64;
            let note_off = note.start_frame.saturating_add(note.frames);
            let release_note = SfzNote {
                start_frame: note_off,
                frames: tail.max(1),
                ..note
            };
            let held_seconds = note.frames as f32 / engine_hz;
            if let Some(release_wave) = note_wave_at(
                instrument,
                &release_note,
                tone_hz,
                engine_hz,
                sfz_path,
                &mut cache,
                initial_cc,
                occurrence,
                Some(0),
                TriggerEvent::NoteOff { pedal_down: false },
                held_seconds,
            ) {
                let release_start = usize::try_from(note_off).unwrap_or(usize::MAX);
                if release_start < frames as usize {
                    let room = frames as usize - release_start;
                    let release_limit = release_wave.written.min(release_wave.mono.len()).min(room);
                    let release_right: &[f32] =
                        release_wave.mono_r.as_deref().unwrap_or(&release_wave.mono);
                    for (offset, sample) in release_wave.mono.iter().enumerate().take(release_limit)
                    {
                        let remaining = release_limit.saturating_sub(offset) as u64;
                        let envelope = if remaining <= NOTE_FADE_FRAMES {
                            remaining as f32 / NOTE_FADE_FRAMES as f32
                        } else {
                            1.0
                        };
                        let right_value =
                            release_right.get(offset).copied().unwrap_or(*sample) * envelope;
                        let base = (release_start + offset) * channels;
                        samples[base] += sample * envelope * note.gain_l;
                        samples[base + 1] += right_value * note.gain_r;
                    }
                }
            }
        }
    }
    let peak = math::peak_of(&samples);
    let outcome = SfzRenderOutcome {
        samples,
        frames,
        peak,
        notes_scheduled: u64::try_from(notes.len()).unwrap_or(u64::MAX),
        notes_unmatched,
        regions_used: regions_used.into_iter().collect(),
        notes_looping,
        notes_using_builtin_silence,
        notes_using_file_sample,
        notes_using_empty_span,
        notes_using_sine_fallback,
        notes_velocity_out_of_range,
        notes_zero_velocity,
        notes_amplitude_silenced,
        sample_sources: {
            let mut sources: Vec<String> = cache
                .entries_iter()
                .filter_map(|(_, entry)| {
                    entry.as_ref().ok().map(|reading| reading.describe.clone())
                })
                .collect();
            sources.sort_unstable();
            sources.dedup();
            sources
        },
        sample_failures: {
            let mut failures: Vec<String> = cache
                .entries_iter()
                .filter_map(|(path, entry)| {
                    entry
                        .as_ref()
                        .err()
                        .map(|reason| format!("unreadable({}): {reason}", path.display()))
                })
                .collect();
            failures.sort_unstable();
            failures.dedup();
            failures
        },
        sample_reads_truncated: cache.truncated(),
        sample_truncation: cache.truncation(),
        sample_frames_loaded: cache.frames_loaded(),
        notes_with_amplitude,
        notes_with_tune_cc,
        notes_with_volume_cc,
        notes_with_sample_span,
        notes_with_multiple_regions,
        notes_with_pan,
        notes_with_eg_or_lfo,
        preview_unapplied_opcodes: preview_unapplied_opcodes.into_iter().collect(),
    };
    if let Some(fault) = no_source_render_fault(&outcome, 0) {
        return Err(fault);
    }
    Ok(outcome)
}

/// 一个音符的**样本来源裁决**（三种互斥出口；读数按它们分类计数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoteSampleKind {
    /// `sample=*silence`：按设计不产生采样输出（写零帧）。
    BuiltinSilence,
    /// 真的读到了文件样本并用它发声。
    FileSample,
    /// 读到了文件样本，但播放区间为空 ⇒ 零帧（ISS-MYA2C0WK-658F61）。
    EmptySpan,
    /// 读不到文件 ⇒ 回退到内存正弦（如实记账）。
    SineFallback,
}

/// 一个音符经采样器算出的**最终单声道波形**（已含区域增益）。
#[must_use]
fn region_pan_gains(pan_percent: f32) -> (f32, f32) {
    if !pan_percent.is_finite() || pan_percent == 0.0 {
        return (1.0, 1.0);
    }
    // 与主总线绑定渲染的 SFZ 声部同一套"连续中心恒等"等功率声相律
    // （`centered_pan_gains(pan, ConstantPowerMinus3dB)`）：pan=0 恒为 (1,1)，
    // 离开中心时对侧声道按等功率衰减并相对中心归一化。旧实现直接用
    // cos/sin 等功率，中心有 -3 dB 跳变且与主渲染路径电平不一致。
    let p = (pan_percent / 100.0).clamp(-1.0, 1.0);
    let raw = |position: f32| {
        let angle = (position + 1.0) * std::f32::consts::FRAC_PI_4;
        (libm::cosf(angle).max(0.0), libm::sinf(angle).max(0.0))
    };
    let (l, r) = raw(p);
    let (center_l, center_r) = raw(0.0);
    if p > 0.0 {
        (
            if center_l > 0.0 {
                (l / center_l).min(1.0)
            } else {
                l
            },
            1.0,
        )
    } else {
        (
            1.0,
            if center_r > 0.0 {
                (r / center_r).min(1.0)
            } else {
                r
            },
        )
    }
}

pub(super) struct NoteWave {
    /// 左声道波形（长度 = 该音符的时值帧；`written` 之后是 0）。
    pub mono: Vec<f32>,
    /// ⭐ 右声道（只有**至少一层**带非中性 `pan` 时才存在）。
    pub mono_r: Option<Vec<f32>>,
    /// ⭐ 带非中性 `pan` 的层数（0 ⇒ 两声道逐位相同）。
    pub panned_layers: usize,
    /// 实际写入的帧数（读到样本末尾就停）。
    pub written: usize,
    /// 命中的区域下标（首个匹配层）。
    #[allow(dead_code)]
    pub region_index: usize,
    /// All matched region indices (layers 1..N) for accurate overlapping-region auditing.
    pub region_indices: Vec<usize>,
    /// 该区域是否要求循环（本实现**不**展开循环，只响一遍）。
    pub looping: bool,
    /// ⭐ `#273`：**多于一条**区域命中这个音符（引擎叠加全部，本渲染器只取第一条）。
    pub layered: bool,
    /// 样本来源裁决。
    pub kind: NoteSampleKind,
    /// ⭐ `amplitude` 族里**曲线解不出**的调制项个数（0 = 已完整应用）。
    pub amplitude_unresolved: usize,
}

/// ⭐ 离线侧的 `ampeg_*` 包络：**与引擎 [`yeban_engine`] 的 `AmpegRun` 同一形状**
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AmpegCurve {
    delay_end: u32,
    attack_end: u32,
    hold_end: u32,
    decay_end: u32,
    start: f32,
    sustain: f32,
    release_frames: u32,
}

impl AmpegCurve {
    /// 自音符起点第 `t` 帧、音符总长 `len` 帧处的线性电平（含末段释放）。
    fn level(&self, t: u32, len: u32) -> f32 {
        let base = if t < self.delay_end {
            self.start
        } else if t < self.attack_end {
            self.start
                + (1.0 - self.start)
                    * ((t - self.delay_end) as f32 / (self.attack_end - self.delay_end) as f32)
        } else if t < self.hold_end {
            1.0
        } else if t < self.decay_end {
            1.0 - (1.0 - self.sustain)
                * ((t - self.hold_end) as f32 / (self.decay_end - self.hold_end) as f32)
        } else {
            self.sustain
        };
        if self.release_frames == 0 {
            return base;
        }
        let release_start = len.saturating_sub(self.release_frames);
        if t < release_start {
            return base;
        }
        let walked = t - release_start;
        if walked >= self.release_frames {
            return 0.0;
        }
        base * ((self.release_frames - walked) as f32 / self.release_frames as f32)
    }
}

/// 秒 → 帧（与引擎 `seconds_to_frames` 同一条口径：**四舍五入**、非有限/非正记 0、饱和不 panic）。
fn seconds_to_frames(seconds: f32, engine_hz: f32) -> u32 {
    let raw = f64::from(seconds) * f64::from(engine_hz);
    if !raw.is_finite() || raw <= 0.0 {
        0
    } else if raw >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        raw.round() as u32
    }
}

/// ⭐ 把一个区域的 `ampeg_*`（**逐参数**过 CC 探针求值，含 `ampeg_*onccN`）归约成
fn offline_ampeg(
    instrument: &Instrument<'_>,
    region: &Region<'_>,
    probe: &dyn Fn(u8) -> u8,
    engine_hz: f32,
) -> Option<AmpegCurve> {
    let probe_some: Option<&dyn Fn(u8) -> u8> = Some(probe);
    let (attack, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Attack, probe_some);
    let (hold, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Hold, probe_some);
    let (decay, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Decay, probe_some);
    let (sustain, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Sustain, probe_some);
    let (release, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Release, probe_some);
    let (delay, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Delay, probe_some);
    let (start, _) = instrument.ampeg_value_with_cc(region, AmpegParam::Start, probe_some);
    if attack == 0.0
        && hold == 0.0
        && decay == 0.0
        && sustain == 100.0
        && release == 0.0
        && delay == 0.0
        && start == 0.0
    {
        return None;
    }
    let delay_frames = seconds_to_frames(delay, engine_hz);
    let attack_frames = seconds_to_frames(attack, engine_hz);
    let hold_frames = seconds_to_frames(hold, engine_hz);
    let decay_frames = seconds_to_frames(decay, engine_hz);
    let release_frames = seconds_to_frames(release, engine_hz);
    let attack_end = delay_frames.saturating_add(attack_frames);
    let hold_end = attack_end.saturating_add(hold_frames);
    let decay_end = hold_end.saturating_add(decay_frames);
    Some(AmpegCurve {
        delay_end: delay_frames,
        attack_end,
        hold_end,
        decay_end,
        start: (start / 100.0).clamp(0.0, 1.0),
        sustain: (sustain / 100.0).clamp(0.0, 1.0),
        release_frames,
    })
}

/// 源采样区间 `[offset, end)` 的**归约**（与引擎 `reduce_span` 同一口径：
fn sample_span_bounds(region: &Region<'_>, pcm_len: usize, rand: f32) -> (usize, usize) {
    let Some(span) = region.playback_span_with_rand(rand) else {
        return (0, 0);
    };
    let total = pcm_len as u64;
    let from = span.start.min(total);
    let to = span.end.unwrap_or(total).min(total).max(from);
    (from as usize, to as usize)
}

/// [`note_wave`] 的**带触发序号**版本：`occurrence` 是该音高的第几次 note-on（从 0 起），
#[allow(clippy::too_many_arguments)]
pub(super) fn note_wave_at(
    instrument: &Instrument<'_>,
    note: &SfzNote,
    tone_hz: f32,
    engine_hz: f32,
    sfz_path: Option<&Path>,
    cache: &mut SampleCache,
    initial_cc: &BTreeMap<u8, u8>,
    occurrence: u64,
    held_notes: Option<u32>,
    event: TriggerEvent,
    held_seconds: f32,
) -> Option<NoteWave> {
    note_wave_at_with_cuts(
        instrument,
        note,
        tone_hz,
        engine_hz,
        sfz_path,
        cache,
        initial_cc,
        occurrence,
        held_notes,
        event,
        held_seconds,
        &[],
    )
}

/// [`note_wave_at`] ＋**逐层关断表**（`(区域下标, 结束帧, 淡出帧数)`）：
#[allow(clippy::too_many_arguments)]
pub(super) fn note_wave_at_with_cuts(
    instrument: &Instrument<'_>,
    note: &SfzNote,
    tone_hz: f32,
    engine_hz: f32,
    sfz_path: Option<&Path>,
    cache: &mut SampleCache,
    initial_cc: &BTreeMap<u8, u8>,
    occurrence: u64,
    held_notes: Option<u32>,
    event: TriggerEvent,
    held_seconds: f32,
    layer_cuts: &[(usize, u64, u64)],
) -> Option<NoteWave> {
    let rates = RenderRates::new(engine_hz, engine_hz);
    let cc_probe = |cc: u8| -> u8 { initial_cc.get(&cc).copied().unwrap_or(0) };
    let rand = trigger_rand(note.start_frame, note.pitch, 1);
    let span = usize::try_from(note.frames.max(1)).unwrap_or(0);
    let mut mono = vec![0.0_f32; span];
    let mut mono_r: Option<Vec<f32>> = None;
    let mut panned_layers = 0usize;
    let mut written = 0usize;
    let mut region_index = 0usize;
    let mut region_indices: Vec<usize> = Vec::new();
    let mut regions_hit = 0usize;
    let mut looping = false;
    let mut amplitude_unresolved = 0usize;
    let mut saw_file_sample = false;
    let mut saw_empty_span = false;
    let mut saw_sine_fallback = false;

    let candidates: Vec<(usize, &Region<'_>)> =
        select_regions(instrument, note, initial_cc, occurrence, held_notes, event)
            .into_iter()
            .filter_map(|index| {
                instrument
                    .regions()
                    .get(index)
                    .map(|region| (index, region))
            })
            .collect();

    for (index, region) in candidates {
        if regions_hit == 0 {
            region_index = index;
        }
        region_indices.push(index);
        regions_hit += 1;
        let spec = region.playback_spec(note.pitch, note.velocity, rates);
        let (amplitude_value, unresolved) = instrument.amplitude_value_with_cc(region, &cc_probe);
        amplitude_unresolved += unresolved;
        let baked = bake_cc_mods(region.cc_modulations(), |curve_index| {
            instrument
                .curve(curve_index)
                .cloned()
                .or_else(|| yeban_sfz::curve::Curve::built_in(curve_index))
        });
        let volume_ratio = volume_ratio_with_baked(&baked, Some(&cc_probe));
        let tune_ratio = tune_ratio_with_baked(&baked, Some(&cc_probe));
        let ampeg = offline_ampeg(instrument, region, &cc_probe, engine_hz);
        let random_gain = amp_random_gain(region.amp_random, rand);
        let rt_decay = if matches!(event, TriggerEvent::NoteOff { .. }) {
            rt_decay_gain(region.rt_decay, held_seconds)
        } else {
            1.0
        };
        let gain = spec.total_gain()
            * (amplitude_value / AMPLITUDE_DEFAULT_PERCENT)
            * volume_ratio
            * random_gain
            * rt_decay;
        let rate = region.playback_rate(note.pitch, rates) * tune_ratio;
        if !(rate.is_finite() && rate > 0.0) || gain == 0.0 {
            continue;
        }
        looping |= spec.loops();
        let builtin_silence = region.is_builtin_silence();
        let file_sample = if builtin_silence {
            None
        } else {
            sfz_path.and_then(|sfz| {
                let raw = region.sample_path();
                if raw.trim().is_empty() {
                    return None;
                }
                let resolved = resolve_sample_path(sfz, &raw).ok()?;
                cache.get(&resolved).ok()
            })
        };
        let mut layer = vec![0.0_f32; span];
        let mut layer_r: Option<Vec<f32>> = None;
        let (mut layer_written, _layer_kind) = if builtin_silence {
            (span, NoteSampleKind::BuiltinSilence)
        } else if let Some(reading) = &file_sample {
            // 空区间（offset 越界 / end<offset）播放零帧：不得记作文件样本发声；
            // end=-1 是有意静音，归内建静音口径。
            let (span_from, span_to) = sample_span_bounds(
                region,
                usize::try_from(reading.frames).unwrap_or(usize::MAX),
                rand,
            );
            if matches!(region.end, SampleEnd::Silent) {
                // end=-1 intentional silence: falls through to builtin kind.
            } else if span_from >= span_to {
                saw_empty_span = true;
            } else {
                saw_file_sample = true;
            }
            let file_rate = region
                .playback_rate(note.pitch, RenderRates::new(reading.sample_hz, engine_hz))
                * tune_ratio;
            let prepare_channel = |pcm: &[f32]| -> Vec<f32> {
                let (from, to) = sample_span_bounds(region, pcm.len(), rand);
                let source: Vec<f32> = if spec.loops() {
                    let cf_frames = if region.loop_crossfade > 0.0 {
                        (f64::from(region.loop_crossfade) * f64::from(reading.sample_hz))
                            .round()
                            .max(0.0) as usize
                    } else {
                        0
                    };
                    loop_expanded_pcm(
                        &pcm[from..to],
                        spec.loop_window,
                        from as u64,
                        span,
                        file_rate,
                        cf_frames,
                    )
                } else {
                    pcm[from..to].to_vec()
                };
                if spec.direction == PlayDirection::Reverse {
                    let mut reversed = source;
                    reversed.reverse();
                    reversed
                } else {
                    source
                }
            };
            let written_l = if reading.channels > 1 {
                let stride = usize::from(reading.channels);
                let left_raw: Vec<f32> = reading.pcm.iter().step_by(stride).copied().collect();
                let right_raw: Vec<f32> = reading
                    .pcm
                    .iter()
                    .skip(1)
                    .step_by(stride)
                    .copied()
                    .collect();
                let pcm_l = prepare_channel(&left_raw);
                let pcm_r = prepare_channel(&right_raw);
                let wl = render_pcm_into(&pcm_l, file_rate, gain, &mut layer);
                let mut right_buf = vec![0.0_f32; span];
                let wr = render_pcm_into(&pcm_r, file_rate, gain, &mut right_buf);
                layer_r = Some(right_buf);
                wl.max(wr)
            } else {
                let pcm = prepare_channel(&reading.pcm);
                render_pcm_into(&pcm, file_rate, gain, &mut layer)
            };
            (written_l, NoteSampleKind::FileSample)
        } else {
            saw_sine_fallback = true;
            let want = note.frames.saturating_add(NOTE_FADE_FRAMES).max(1);
            let sample_frames = usize::try_from(want.min(8_000_000)).unwrap_or(0).max(2);
            let sample = InMemorySfzSample::sine(tone_hz, engine_hz, sample_frames);
            (
                render_pcm_into(&sample.pcm, rate, gain, &mut layer),
                NoteSampleKind::SineFallback,
            )
        };
        if let Some(curve) = ampeg {
            let len = layer_written as u32;
            for (sample_index, value) in layer.iter_mut().enumerate().take(layer_written) {
                *value *= curve.level(sample_index as u32, len);
            }
            if let Some(right_buf) = layer_r.as_mut() {
                for (sample_index, value) in right_buf.iter_mut().enumerate().take(layer_written) {
                    *value *= curve.level(sample_index as u32, len);
                }
            }
        }
        // Apply static SFZ stage-1 and stage-2 voice filters including initialCc modulation offsets.
        if let Some(base_hz) = yeban_sfz::playback::filter_cutoff_hz(
            region.cutoff,
            region.fil_keytrack,
            region.fil_keycenter,
            region.fil_veltrack,
            note.pitch,
            note.velocity,
        ) {
            let hz = yeban_sfz::modulation::cutoff_hz_with_baked(base_hz, &baked, Some(&cc_probe));
            let (res, _) = yeban_sfz::modulation::cc_value_with_baked(
                region.resonance,
                ModTarget::Resonance,
                &baked,
                &cc_probe,
            );
            apply_preview_filter(
                region.fil_type,
                hz,
                res,
                region.fil_gain,
                engine_hz,
                &mut layer[..layer_written],
            );
            if let Some(right_buf) = layer_r.as_mut() {
                apply_preview_filter(
                    region.fil_type,
                    hz,
                    res,
                    region.fil_gain,
                    engine_hz,
                    &mut right_buf[..layer_written],
                );
            }
        }
        if let Some(base_hz) = yeban_sfz::playback::filter_cutoff2_hz(
            region.cutoff2,
            region.fil2_keytrack,
            region.fil2_keycenter,
            region.fil2_veltrack,
            note.pitch,
            note.velocity,
        ) {
            let hz = yeban_sfz::modulation::cutoff2_hz_with_baked(base_hz, &baked, Some(&cc_probe));
            let (res, _) = yeban_sfz::modulation::cc_value_with_baked(
                region.resonance2,
                ModTarget::Resonance2,
                &baked,
                &cc_probe,
            );
            apply_preview_filter(
                region.fil2_type,
                hz,
                res,
                region.fil2_gain,
                engine_hz,
                &mut layer[..layer_written],
            );
            if let Some(right_buf) = layer_r.as_mut() {
                apply_preview_filter(
                    region.fil2_type,
                    hz,
                    res,
                    region.fil2_gain,
                    engine_hz,
                    &mut right_buf[..layer_written],
                );
            }
        }
        if let Some(&(_, end, fade)) = layer_cuts.iter().find(|(region, _, _)| *region == index) {
            let relative =
                usize::try_from(end.saturating_sub(note.start_frame)).unwrap_or(usize::MAX);
            let limit = layer_written.min(relative);
            if limit < layer_written {
                let fade_frames = fade.max(NOTE_FADE_FRAMES).max(1) as usize;
                for (sample_index, value) in layer.iter_mut().enumerate().take(limit) {
                    let remaining = limit - sample_index;
                    if remaining < fade_frames {
                        *value *= remaining as f32 / fade_frames as f32;
                    }
                }
                if let Some(right_buf) = layer_r.as_mut() {
                    for (sample_index, value) in right_buf.iter_mut().enumerate().take(limit) {
                        let remaining = limit - sample_index;
                        if remaining < fade_frames {
                            *value *= remaining as f32 / fade_frames as f32;
                        }
                    }
                }
                layer_written = limit;
            }
        }
        let (pan_l, pan_r) = region_pan_gains(spec.pan);
        let right_layer_opt = layer_r.as_deref();
        if (pan_l, pan_r) == (1.0, 1.0) && right_layer_opt.is_none() {
            for (sample_index, value) in layer.iter().enumerate().take(layer_written) {
                mono[sample_index] += value;
            }
            if let Some(right) = mono_r.as_mut() {
                for (sample_index, value) in layer.iter().enumerate().take(layer_written) {
                    right[sample_index] += value;
                }
            }
        } else {
            if (pan_l, pan_r) != (1.0, 1.0) {
                panned_layers += 1;
            }
            let right_src = right_layer_opt.unwrap_or(&layer);
            let right = mono_r.get_or_insert_with(|| mono.clone());
            for sample_index in 0..layer_written {
                mono[sample_index] += layer[sample_index] * pan_l;
                right[sample_index] += right_src[sample_index] * pan_r;
            }
        }
        written = written.max(layer_written);
    }
    if regions_hit == 0 {
        return None;
    }
    let kind = if saw_file_sample {
        NoteSampleKind::FileSample
    } else if saw_sine_fallback {
        NoteSampleKind::SineFallback
    } else if saw_empty_span {
        NoteSampleKind::EmptySpan
    } else {
        // gain=0 layers (velocity=0 / amplitude=0) also land here;
        // render() attributes those separately (ISS-MYA406GQ-0CB692).
        NoteSampleKind::BuiltinSilence
    };
    Some(NoteWave {
        mono,
        mono_r,
        panned_layers,
        written,
        region_index,
        region_indices,
        looping,
        layered: regions_hit > 1,
        kind,
        amplitude_unresolved,
    })
}

/// ⭐ **循环窗口展开**：把 `[loop_start, loop_end)` 反复接到音头之后，够这个音符用完。
#[must_use]
fn loop_expanded_pcm(
    slice: &[f32],
    window: Option<LoopWindow>,
    from: u64,
    span: usize,
    rate: f32,
    crossfade_frames: usize,
) -> Vec<f32> {
    // Match yeban-engine's reduce_loop_window(): when loop_end == 0 (window == None),
    // loop across the whole sample slice rather than silently skipping loop expansion [P1-12].
    let (body_start, body_end) = match window {
        Some(window) => {
            let ls = usize::try_from(u64::from(window.start).saturating_sub(from)).unwrap_or(0);
            let le = usize::try_from(u64::from(window.end).saturating_sub(from)).unwrap_or(0);
            (ls.min(slice.len()), le.min(slice.len()))
        }
        None => (0, slice.len()),
    };
    if body_end <= body_start {
        return slice.to_vec();
    }
    let wanted = (span as f32 * rate.max(0.0)).ceil() as usize + 2;
    let need = wanted.min(8_000_000).max(body_end);
    let mut out = Vec::with_capacity(need);
    out.extend_from_slice(&slice[..body_start]);
    let body = &slice[body_start..body_end];
    let cf = crossfade_frames.min(body.len());
    while out.len() < need {
        let base = out.len();
        out.extend_from_slice(body);
        if cf > 0 {
            let inv_cf = 1.0 / (cf as f32);
            let tail_start = base + body.len() - cf;
            for i in 0..cf {
                let t = (i as f32) * inv_cf;
                let head = if body_start >= cf {
                    slice[body_start - cf + i]
                } else {
                    body[i]
                };
                out[tail_start + i] = out[tail_start + i] * (1.0 - t) + head * t;
            }
        }
    }
    out
}

/// 一条采样器轨的**只读读数**（⭐ `#274`：发声改由引擎的 SFZ 支路负责，
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SamplerSurvey {
    /// 排程音符数（含没匹配到区域的）。
    pub notes_total: u64,
    /// 没匹配到任何区域的音符数。
    pub notes_unmatched: u64,
    /// 至少有一条命中区域要求循环的音符数（引擎**真的**展开循环）。
    pub notes_looping: u64,
    /// 至少有一条命中区域的样本**真的解码成功**的音符数。
    pub notes_using_file_sample: u64,
    /// 命中区域**只有**内建静音（`*silence`）的音符数。
    pub notes_using_builtin_silence: u64,
    /// 有命中区域、但**没有任何已解码样本**的音符数
    pub notes_without_sample: u64,
    /// 命中区域里**声明了 `ampeg_*`**（非缺省）的个数（引擎**应用**它，读数仍如实给出）。
    pub regions_with_envelope: u64,
    /// 命中区域里声明了 **`amplitude_oncc*`**（CC 调制）的个数。
    pub notes_with_amplitude_cc: u64,
    /// 命中区域里声明了 **`tune` 的 CC 调制**的个数（读数保留；渲染已由
    pub notes_with_tune_cc: u64,
    /// 命中区域里声明了 **`volume` 的 CC 调制**的个数（读数保留；渲染已由
    pub notes_with_volume_cc: u64,
    /// **多于一条**区域命中同一音符的音符数（引擎叠加全部 —— ⭐ `#274` 起不再是
    pub notes_with_multiple_regions: u64,
}

/// 在**已解析**的区域表上投影出 [`SamplerSurvey`]（`#274`；⛔ 不渲染、⛔ 不读盘）。
pub(super) fn survey_sampler(
    instrument: &Instrument<'_>,
    notes: &[(u64, u64, u8, u8)],
    decoded: &BTreeSet<String>,
) -> SamplerSurvey {
    let mut survey = SamplerSurvey {
        notes_total: u64::try_from(notes.len()).unwrap_or(u64::MAX),
        ..SamplerSurvey::default()
    };
    for &(_start, _frames, pitch, velocity) in notes {
        let mut matching = instrument.regions().iter().filter(|region| {
            region.matches_key(pitch)
                && region.matches_velocity(velocity)
                && region.trigger.responds_to(TriggerEvent::NoteOn)
        });
        let Some(first) = matching.next() else {
            survey.notes_unmatched = survey.notes_unmatched.saturating_add(1);
            continue;
        };
        let mut layered = matching.next().is_some();
        let mut looping = first
            .playback_spec(pitch, velocity, RenderRates::default())
            .loops();
        let mut has_file_sample = {
            let raw = first.sample_path();
            !first.is_builtin_silence() && decoded.contains(raw.as_ref())
        };
        let mut has_builtin_silence = first.is_builtin_silence();
        let envelope = region_declares_envelope(first);
        let amplitude_cc = region_declares_cc_target(first, ModTarget::Amplitude);
        let tune_cc = region_declares_cc_target(first, ModTarget::Tune);
        let volume_cc = region_declares_cc_target(first, ModTarget::Volume);
        for region in matching {
            layered = true;
            looping |= region
                .playback_spec(pitch, velocity, RenderRates::default())
                .loops();
            let raw = region.sample_path();
            has_file_sample |= !region.is_builtin_silence() && decoded.contains(raw.as_ref());
            has_builtin_silence |= region.is_builtin_silence();
        }
        if layered {
            survey.notes_with_multiple_regions =
                survey.notes_with_multiple_regions.saturating_add(1);
        }
        if looping {
            survey.notes_looping = survey.notes_looping.saturating_add(1);
        }
        if has_file_sample {
            survey.notes_using_file_sample = survey.notes_using_file_sample.saturating_add(1);
        } else if has_builtin_silence {
            survey.notes_using_builtin_silence =
                survey.notes_using_builtin_silence.saturating_add(1);
        } else {
            survey.notes_without_sample = survey.notes_without_sample.saturating_add(1);
        }
        if envelope {
            survey.regions_with_envelope = survey.regions_with_envelope.saturating_add(1);
        }
        if amplitude_cc {
            survey.notes_with_amplitude_cc = survey.notes_with_amplitude_cc.saturating_add(1);
        }
        if tune_cc {
            survey.notes_with_tune_cc = survey.notes_with_tune_cc.saturating_add(1);
        }
        if volume_cc {
            survey.notes_with_volume_cc = survey.notes_with_volume_cc.saturating_add(1);
        }
    }
    survey
}

/// 该区域是否**声明了** SFZ 的幅度包络（`ampeg_*` 非缺省值）。
#[must_use]
fn region_declares_envelope(region: &Region<'_>) -> bool {
    region.ampeg_attack > 0.0
        || region.ampeg_hold > 0.0
        || region.ampeg_decay > 0.0
        || region.ampeg_release > 0.0
        || region.ampeg_sustain < 100.0
}

/// 该区域是否声明了**某个目标**的 CC 调制项（`ccN` / `_ccN` / `_onccN` / `_curveccN`）。
#[must_use]
fn region_declares_cc_target(region: &Region<'_>, target: ModTarget) -> bool {
    region.cc_mods.iter().any(|item| item.target == target)
}

/// 该区域是否声明了 **`offset` / `end`**（播放区间会被归约，而本渲染器不切片）。
#[must_use]
fn region_declares_sample_span(region: &Region<'_>) -> bool {
    region.offset != 0 || !matches!(region.end, SampleEnd::Unspecified)
}

/// 把**一个**区域渲染进 `out`（`+=` 叠加），返回实际写入的帧数。
fn render_pcm_into(pcm: &[f32], rate: f32, gain: f32, out: &mut [f32]) -> usize {
    if pcm.is_empty() {
        return 0;
    }
    let mut position = 0.0f32;
    let mut written = 0usize;
    for slot in out.iter_mut() {
        let index = position as usize;
        if index + 1 >= pcm.len() {
            break;
        }
        let frac = position - index as f32;
        let value = pcm[index] * (1.0 - frac) + pcm[index + 1] * frac;
        *slot += value * gain;
        position += rate;
        written += 1;
    }
    written
}

/// dB → 线性增益（与 `render.rs` 同一个公式与同一个 `libm` 口径）。
fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 0.0;
    }
    if db <= -120.0 {
        return 0.0;
    }
    libm::powf(10.0, db / 20.0)
}

/// 一条音符在本次触发下**真正命中**的区域下标（含 `seq_*` 兜底）。
pub(super) fn select_regions(
    instrument: &Instrument<'_>,
    note: &SfzNote,
    initial_cc: &BTreeMap<u8, u8>,
    occurrence: u64,
    held_notes: Option<u32>,
    event: TriggerEvent,
) -> Vec<usize> {
    let cc_probe = |cc: u8| -> u8 { initial_cc.get(&cc).copied().unwrap_or(0) };
    let rand = trigger_rand(note.start_frame, note.pitch, 1);
    let matches = |region: &Region<'_>| {
        region.trigger.held_notes_ok(held_notes)
            && region.keyswitch_ok(None, |_| false)
            && region.matches_channel(note.channel)
            && region.matches_key(note.pitch)
            && region.matches_velocity(note.velocity)
            && region.accepts_rand(rand)
            && region.cc_gates_ok(cc_probe)
            && region.cc_triggers_ok(cc_probe)
            && region.trigger.responds_to(event)
    };
    let seq_selects = |region: &Region<'_>| {
        let length = u64::from(region.seq_length);
        length <= 1 || u64::from(region.seq_position) == occurrence % length + 1
    };
    let mut indices: Vec<usize> = instrument
        .regions()
        .iter()
        .enumerate()
        .filter(|(_, region)| matches(region) && seq_selects(region))
        .map(|(index, _)| index)
        .collect();
    if indices.is_empty()
        && let Some((index, _)) = instrument
            .regions()
            .iter()
            .enumerate()
            .find(|(_, region)| matches(region))
    {
        indices.push(index);
    }
    indices
}

/// 每个音符的触发上下文：`(occurrence, held_notes)`。
/// 按命中的 round-robin 力度层 `(lovel, hivel)` 独立递增 `occurrence`，避免多力度组
/// 交错触发时锁相只播固定 rr 槽位（ISS-MY54UBPL-5306AA）。
pub(super) fn note_trigger_context_for_instrument(
    notes: &[SfzNote],
    instrument: &Instrument<'_>,
) -> Vec<(u64, u32)> {
    let mut counters: BTreeMap<(u8, u8, u8), u64> = BTreeMap::new();
    notes
        .iter()
        .enumerate()
        .map(|(index, note)| {
            let layer_key = instrument
                .regions()
                .iter()
                .find(|r| {
                    r.seq_length > 1
                        && i32::from(note.pitch) >= r.lokey
                        && i32::from(note.pitch) <= r.hikey
                        && note.velocity >= r.lovel
                        && note.velocity <= r.hivel
                })
                .map_or((0, 127), |r| (r.lovel, r.hivel));
            let slot = counters
                .entry((note.pitch, layer_key.0, layer_key.1))
                .or_insert(0);
            let occurrence = *slot;
            *slot = slot.saturating_add(1);
            let held = u32::try_from(
                notes
                    .iter()
                    .enumerate()
                    .filter(|(other, candidate)| {
                        *other != index
                            && candidate.start_frame < note.start_frame
                            && candidate.start_frame.saturating_add(candidate.frames)
                                > note.start_frame
                    })
                    .count(),
            )
            .unwrap_or(u32::MAX);
            (occurrence, held)
        })
        .collect()
}

/// 一个音符的**关断裁决**：真实结束帧 ＋ 关断淡出的帧数 ＋ 逐层关断表。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct VoiceCut {
    /// 实际结束帧（含）。
    pub end: u64,
    /// 末尾淡出帧数（`off_mode=time` ⇒ `off_time` 秒 × 采样率；其余沿用 64 帧去咔哒）。
    pub fade: u64,
    /// ⭐ **逐声部**的关断：`(区域下标, 结束帧, 淡出帧数)`。
    pub layers: Vec<(usize, u64, u64)>,
}

#[derive(Clone, Copy)]
struct ActiveVoice {
    note: usize,
    /// 这条声部对应的区域下标（＝一层）。
    region: usize,
    group: u32,
    /// 这个声部被关断时的淡出帧数（`off_mode=time` ⇒ `off_time`，否则 0）。
    off_fade: u64,
    off_by: u32,
    key: u8,
    velocity: u8,
    end: u64,
    order: u64,
}

/// 独占组（`group` / `off_by`）与同键复音限制（`note_polyphony` / `note_selfmask`）
pub(super) fn voice_end_frames(
    instrument: &Instrument<'_>,
    notes: &[SfzNote],
    context: &[(u64, u32)],
    initial_cc: &BTreeMap<u8, u8>,
    engine_hz: f32,
) -> Vec<VoiceCut> {
    let mut cuts: Vec<VoiceCut> = notes
        .iter()
        .map(|note| VoiceCut {
            end: note.start_frame.saturating_add(note.frames.max(1)),
            fade: 0,
            layers: Vec::new(),
        })
        .collect();
    let selected: Vec<Vec<usize>> = notes
        .iter()
        .zip(context)
        .map(|(note, &(occurrence, held))| {
            select_regions(
                instrument,
                note,
                initial_cc,
                occurrence,
                Some(held),
                TriggerEvent::NoteOn,
            )
        })
        .collect();
    let mut order = 0u64;
    let mut active: Vec<ActiveVoice> = Vec::new();
    let mut indices: Vec<usize> = (0..notes.len()).collect();
    indices.sort_by_key(|&index| (notes[index].start_frame, index));
    for index in indices {
        let note = &notes[index];
        let start = note.start_frame;
        active.retain(|voice| voice.end > start);
        for &region_index in &selected[index] {
            let region = some_or_continue!(instrument.regions().get(region_index));
            if region.group != 0 {
                let group = region.group;
                for voice in active.iter_mut() {
                    if voice.note != index && voice.off_by == group {
                        voice.end = start;
                        record_layer_cut(
                            &mut cuts[voice.note],
                            voice.region,
                            start,
                            voice.off_fade,
                        );
                    }
                }
            }
            let policy = region.note_polyphony;
            if !policy.is_unlimited() {
                let polyphony_group = region.group;
                loop {
                    let mut candidates: Vec<usize> = active
                        .iter()
                        .enumerate()
                        .filter(|(_, voice)| {
                            voice.note != index
                                && voice.key == note.pitch
                                && voice.group == polyphony_group
                                && (!policy.self_mask || voice.velocity <= note.velocity)
                        })
                        .map(|(slot, _)| slot)
                        .collect();
                    if candidates.len() < policy.limit as usize {
                        break;
                    }
                    candidates.sort_by_key(|&voice| (active[voice].order, active[voice].note));
                    let Some(&victim) = candidates.first() else {
                        break;
                    };
                    let victim_note = active[victim].note;
                    record_layer_cut(
                        &mut cuts[victim_note],
                        active[victim].region,
                        start,
                        active[victim].off_fade,
                    );
                    active[victim].end = start;
                    active.retain(|voice| voice.end > start);
                }
            }
            let off_fade = match region.off_mode {
                OffMode::Time => {
                    let frames = (region.effective_off_time() * engine_hz).round();
                    if frames.is_finite() && frames > 0.0 {
                        frames as u64
                    } else {
                        0
                    }
                }
                _ => 0,
            };
            active.push(ActiveVoice {
                note: index,
                region: region_index,
                off_fade,
                group: region.group,
                off_by: region.off_by,
                key: note.pitch,
                velocity: note.velocity,
                end: cuts[index].end,
                order,
            });
            order = order.saturating_add(1);
        }
    }
    for (index, cut) in cuts.iter_mut().enumerate() {
        if cut.layers.is_empty() || cut.layers.len() < selected[index].len() {
            continue;
        }
        let latest = cut.layers.iter().max_by_key(|(_, end, _)| *end);
        if let Some(&(_, end, fade)) = latest {
            cut.end = cut.end.min(end);
            cut.fade = fade;
        }
    }
    cuts
}

/// 记一条逐层关断（同一层被重复掐 ⇒ 取更早/更短的那次，⛔ 不重复登记）。
fn record_layer_cut(cut: &mut VoiceCut, region: usize, end: u64, fade: u64) {
    if let Some(existing) = cut.layers.iter_mut().find(|(r, _, _)| *r == region) {
        if end < existing.1 {
            existing.1 = end;
            existing.2 = fade;
        }
        return;
    }
    cut.layers.push((region, end, fade));
}

/// ISS-MXJE2719-F7B8F5：`#include` 缺失必须报错、齐全必须照常计数。
#[cfg(test)]
mod include_missing_tests {
    use super::declared_sample_paths;
    use crate::domain::error::Fault;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn probe_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|delta| delta.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yeban-sfz-include-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn fault_parts(fault: &Fault) -> (String, serde_json::Value) {
        match fault {
            Fault::Domain { message, data, .. } => (
                message.clone(),
                data.clone().unwrap_or(serde_json::Value::Null),
            ),
            other => panic!("期望领域错误，实际 {other:?}"),
        }
    }

    /// 缺 `#include`：⛔ 不得静默 0 声明，必须带缺失片段名/行号报错。
    #[test]
    fn missing_include_is_reported_not_silently_empty() {
        let dir = probe_dir("missing");
        let root = dir.join("root.sfz");
        std::fs::write(
            &root,
            "<global>\n<group>\n#include \"legato/mapping.sfz\"\n#include \"legato/extra.sfz\"\n",
        )
        .expect("写根 SFZ");

        let fault =
            declared_sample_paths(&root).expect_err("缺 include 必须报错，⛔ 不得返回空声明");
        let (message, data) = fault_parts(&fault);
        assert_eq!(data["reason"], "sfzIncludeNotFound", "{message}");
        assert_eq!(data["missingIncludeCount"], 2, "{message}");
        let listed = data["includeNotFound"]
            .as_array()
            .expect("缺失清单必须是数组");
        let joined = listed
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(joined.contains("legato/mapping.sfz"), "{joined}");
        assert!(joined.contains("legato/extra.sfz"), "{joined}");
        assert!(joined.contains("line 3"), "{joined}");
        assert!(message.contains("IncludeNotFound"), "{message}");
        assert!(message.contains("root.sfz"), "{message}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// include 目标齐全：被包含文件里的 region 照常计入声明（2 个 ⇒ 2 条）。
    #[test]
    fn complete_includes_keep_declared_counts() {
        let dir = probe_dir("complete");
        std::fs::create_dir_all(dir.join("legato")).expect("建 include 子目录");
        std::fs::write(
            dir.join("legato/mapping.sfz"),
            "<region> sample=bear_a.wav lokey=60 hikey=60\n<region> sample=bear_b.wav lokey=62 hikey=62\n",
        )
        .expect("写被包含文件");
        let root = dir.join("root.sfz");
        std::fs::write(&root, "<global>\n#include \"legato/mapping.sfz\"\n").expect("写根 SFZ");

        let declared = declared_sample_paths(&root).expect("include 齐全必须成功");
        assert_eq!(
            declared,
            vec!["bear_a.wav".to_owned(), "bear_b.wav".to_owned()],
            "被包含文件里的 region 必须计入声明"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 纯净文本（无 `#include`）仍走原路：⛔ 不因新判据把正常 SFZ 打成解析失败。
    #[test]
    fn sfz_without_includes_still_parses() {
        let dir = probe_dir("plain");
        let root = dir.join("plain.sfz");
        std::fs::write(
            &root,
            "<region> sample=only.wav lokey=60 hikey=60\n<region> sample=second.wav lokey=64 hikey=64\n",
        )
        .expect("写纯文本 SFZ");

        let declared = declared_sample_paths(&root).expect("无 include 的 SFZ 必须照常解析");
        assert_eq!(
            declared,
            vec!["only.wav".to_owned(), "second.wav".to_owned()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ISS-MXJE2719-F7B8F5 的**工具面**收口：`yeban_list_presets` 的
    /// `sampleStatus` 必须带 `parseError`（`sfzIncludeNotFound`），
    /// ⛔ 不再静默成 `declared 0 / present 0` 的「空库」。
    #[test]
    fn list_presets_sample_status_reports_missing_include() {
        let dir = probe_dir("list-status");
        std::fs::create_dir_all(dir.join("Programs")).expect("建库外 Programs");
        // 只拷 Programs 根文件、不拷 legato/ 片段 —— 正是上报人的「库外库根」现场。
        let root = dir.join("Programs").join("ext-solo.sfz");
        std::fs::write(
            &root,
            "<global>\n<group>\n#include \"legato/mapping.sfz\"\n",
        )
        .expect("写库外 SFZ");
        let sfz = root.to_string_lossy().into_owned();

        let status = crate::domain::preset::sample_status(&sfz);

        assert_eq!(
            status["sfzPresent"],
            serde_json::Value::Bool(true),
            "{status}"
        );
        assert_eq!(
            status["declaredSampleCount"],
            serde_json::Value::Null,
            "缺 include 时不得给出 0 声明计数: {status}"
        );
        let parse_error = status["parseError"].as_str().unwrap_or_default();
        assert!(
            parse_error.contains("sfzIncludeNotFound"),
            "parseError 必须点明 IncludeNotFound: {status}"
        );
        assert!(
            parse_error.contains("legato/mapping.sfz"),
            "parseError 必须点明缺失片段: {status}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_sample_header_accepts_aiff() {
        // 立体声 48 kHz、2 帧、16-bit 的最小 AIFF 夹具：同一文件 SFZ
        // 装载腿可解码，样本探针不得再报 Unsupported。
        let mut comm = Vec::new();
        comm.extend_from_slice(&2u16.to_be_bytes());
        comm.extend_from_slice(&2u32.to_be_bytes());
        comm.extend_from_slice(&16u16.to_be_bytes());
        comm.extend_from_slice(&[0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]);
        let mut ssnd = vec![0u8; 8];
        for sample in [16384i16, -16384, 0, 8192] {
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

        let dir = std::env::temp_dir().join(format!("yeban-sfz-probe-aiff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("sample.aiff");
        std::fs::write(&path, &form).expect("write fixture");
        let outcome = probe_sample_header(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(outcome.is_ok(), "AIFF probe must pass: {outcome:?}");
    }
}

#[cfg(test)]
mod sfz_load_guard_tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_sfz(tag: &str, text: &str) -> (PathBuf, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|delta| delta.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yeban-sfz-load-guard-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let root = dir.join("test.sfz");
        std::fs::write(&root, text).expect("写 SFZ");
        (dir, root)
    }

    #[test]
    fn uppercase_sample_loads_region_and_never_silently_zero_regions() {
        let (dir, root) = temp_sfz(
            "upper",
            "<region> Sample=tone.wav Key=60 LoKey=60 HiKey=60\n",
        );
        let load = load_lazy(
            &root,
            48_000.0,
            1,
            false,
            SampleLimits::default(),
            &BTreeMap::new(),
        )
        .expect("uppercase Sample must parse and load");
        let data = load.response_data();
        assert_eq!(data["regions"], 1, "{data}");
        let warnings = data["warnings"].to_string();
        assert!(!warnings.contains("unknown opcode"), "{warnings}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2020876：sample 指向 FIFO（或 symlink 到 FIFO）时，eager 读、
    /// bind 探针与 lazy 装载都不得挂死或假成功——regular-file 守卫响亮拒绝，
    /// lazy 必须带 `sfzSamplesUnreadable` 警告披露。
    #[cfg(unix)]
    #[test]
    fn fifo_sample_is_rejected_loudly_and_lazy_load_warns() {
        let (dir, root) = temp_sfz("fifo", "<region> sample=fifo.wav key=60\n");
        let fifo = dir.join("fifo.wav");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo available on unix test hosts");
        assert!(status.success(), "mkfifo failed: {status}");
        let link = dir.join("link.wav");
        std::os::unix::fs::symlink(&fifo, &link).expect("symlink to fifo");

        let lazy = load_lazy(
            &root,
            48_000.0,
            2,
            false,
            SampleLimits::default(),
            &BTreeMap::new(),
        )
        .expect("lazy load returns, never hangs");
        let lazy_warnings = serde_json::Value::Array(lazy.all_warnings()).to_string();
        assert!(
            lazy_warnings.contains("sfzSamplesUnreadable")
                && lazy_warnings.contains("not a regular file"),
            "lazy must not false-succeed with empty warnings: {lazy_warnings}"
        );

        for path in [&fifo, &link] {
            let error = read_sample_file(path).expect_err("FIFO sample must be rejected");
            assert!(error.contains("not a regular file"), "{error}");
            let (reason, detail) =
                probe_sample_header(path).expect_err("FIFO probe must be rejected");
            assert_eq!(reason, ProbeIssueReason::Unreadable);
            assert!(detail.contains("not a regular file"), "{detail}");
        }

        let eager = load(
            &root,
            48_000.0,
            1,
            false,
            SampleLimits::default(),
            &BTreeMap::new(),
        )
        .expect("eager load returns with disclosed failure, never hangs");
        let eager_warnings = serde_json::Value::Array(eager.all_warnings()).to_string();
        assert!(
            eager_warnings.contains("sfzSamplesUnreadable")
                && eager_warnings.contains("not a regular file"),
            "{eager_warnings}"
        );

        let probe = probe_samples(&root).expect("bind probe returns, never hangs");
        assert_eq!(probe.issues.len(), 1, "{probe:?}");
        assert!(probe.issues[0].detail.contains("not a regular file"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zero_region_sfz_fails_loudly() {
        let (dir, root) = temp_sfz("empty", "<global> master_volume=7.5\n");
        let fault = load_lazy(
            &root,
            48_000.0,
            1,
            false,
            SampleLimits::default(),
            &BTreeMap::new(),
        )
        .expect_err("0-region SFZ must not succeed silently");
        match fault {
            Fault::Domain {
                code,
                data,
                message,
                ..
            } => {
                assert_eq!(code, ErrorCode::InvalidParameterRange);
                let data = data.expect("structured data");
                assert_eq!(data["reason"], "sfzNoRegions", "{message}");
                assert_eq!(data["regionCount"], 0, "{message}");
            }
            other => panic!("expected domain fault, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ISS-MYAOAV2S-74832E 纯形：只有缺失 #include ⇒ 响亮失败且
    /// warnings 点名缺失文件（不得 success + 空 warnings）。
    #[test]
    fn missing_include_only_fails_loudly_naming_the_file() {
        let (dir, root) = temp_sfz("incpure", "#include \"nope.sfz\"\n");
        let fault = load_lazy(
            &root,
            48_000.0,
            1,
            false,
            SampleLimits::default(),
            &BTreeMap::new(),
        )
        .expect_err("missing include only must not load silently");
        match fault {
            Fault::Domain { data, message, .. } => {
                let data = data.expect("structured data");
                let warnings = data["warnings"].to_string();
                assert!(warnings.contains("nope.sfz"), "{warnings} / {message}");
            }
            other => panic!("expected domain fault, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ISS-MYAOAV2S-74832E 混合形：自有 region + 缺失 #include ⇒
    /// 装载成功但 warnings 必须点名缺失文件。
    #[test]
    fn missing_include_beside_own_region_warns_naming_the_file() {
        let (dir, root) = temp_sfz(
            "incmixed",
            "<region> sample=tone.wav key=60\n#include \"nope.sfz\"\n",
        );
        let load = load_lazy(
            &root,
            48_000.0,
            1,
            false,
            SampleLimits::default(),
            &BTreeMap::new(),
        )
        .expect("own region still loads");
        let data = load.response_data();
        assert_eq!(data["regions"], 1, "{data}");
        let warnings = data["warnings"].to_string();
        assert!(warnings.contains("nope.sfz"), "{warnings}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn master_volume_out_of_range_clamps_with_warning_instead_of_rejecting_bank() {
        let (dir, root) = temp_sfz(
            "mastervol",
            "<master> master_volume=7.5\n<region> sample=tone.wav\n",
        );
        let load = load_lazy(
            &root,
            48_000.0,
            1,
            false,
            SampleLimits::default(),
            &BTreeMap::new(),
        )
        .expect("out-of-range master_volume must clamp, not reject the instrument");
        let data = load.response_data();
        assert_eq!(data["regions"], 1, "{data}");
        let warnings = data["warnings"].to_string();
        assert!(
            warnings.contains("master_volume") && warnings.contains("clamped to 6"),
            "{warnings}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod keyswitch_reachability_tests {
    use super::*;

    const SFZ: &str = "\
<global> sw_lokey=24 sw_hikey=25
<region> sample=a.wav key=60 sw_last=24 sw_default=24
<region> sample=b.wav key=60 sw_last=25
<region> sample=c.wav key=62 sw_down=26
<region> sample=d.wav key=64 sw_up=26
";

    fn filter(notes: &[(u8, u8)]) -> DemandLoadFilter {
        DemandLoadFilter {
            notes: notes.to_vec(),
            channels: BTreeSet::from([1]),
            total_notes: notes.len(),
            cc_reachable: BTreeMap::new(),
        }
    }

    fn wants(notes: &[(u8, u8)]) -> Vec<bool> {
        let instrument = parse_text(SFZ, &ParseLimits::default()).expect("SFZ 解析应成功");
        let filter = filter(notes);
        instrument
            .regions()
            .iter()
            .map(|region| filter.wants(region))
            .collect()
    }

    #[test]
    fn keyswitch_regions_reachable_when_press_notes_present() {
        // 本轨含 keyswitch 按键 25 与按住键 26：四区全可达，样本须装载。
        assert_eq!(
            wants(&[(25, 100), (26, 100), (60, 100), (62, 100), (64, 100)]),
            vec![true, true, true, true]
        );
    }

    #[test]
    fn t20270101_keyswitch_mapping_and_current_layer_readable() {
        // T-FIX-2020921：load 回执须回读 keyswitch 映射与开机当前层。
        let text = "<global> sw_lokey=24 sw_hikey=25\n\
            <region> sample=a.wav key=60 sw_last=24 sw_default=24 sw_label=legato\n\
            <region> sample=b.wav key=60 sw_last=25 sw_label=staccato\n\
            <region> sample=c.wav key=62 sw_down=26\n\
            <region> sample=d.wav key=64\n";
        let instrument = parse_text(text, &ParseLimits::default()).expect("SFZ 解析应成功");
        let summaries: Vec<RegionSummary> = instrument
            .regions()
            .iter()
            .enumerate()
            .map(|(index, region)| summarize(index, region))
            .collect();
        let details: Vec<serde_json::Value> =
            summaries.iter().map(RegionSummary::to_value).collect();
        assert_eq!(details[0]["keyswitch"]["swLast"], 24);
        assert_eq!(details[0]["keyswitch"]["swDefault"], 24);
        assert_eq!(
            details[0]["keyswitch"]["swRange"],
            serde_json::json!([24, 25])
        );
        assert_eq!(details[0]["keyswitch"]["label"], "legato");
        assert_eq!(details[1]["keyswitch"]["swLast"], 25);
        assert_eq!(details[2]["keyswitch"]["swDown"], 26);
        assert!(
            details[3]["keyswitch"].is_null(),
            "无门控区域 keyswitch=null"
        );
        // 顶层映射 + 当前层经 SfzLoad::keyswitch_value（借 summaries 构造最小载荷不可行，
        // 直接验证聚合逻辑的输入面：mapping 由 sw_last 分组、default=24、当前层 legato）。
        let value = keyswitch_value_of(&summaries).expect("有门控应有 keyswitch 顶层");
        assert_eq!(value["range"], serde_json::json!([24, 25]));
        assert_eq!(value["mapping"][0]["key"], 24);
        assert_eq!(value["mapping"][0]["label"], "legato");
        assert_eq!(value["mapping"][1]["key"], 25);
        assert_eq!(value["mapping"][1]["label"], "staccato");
        assert_eq!(value["downKeys"], serde_json::json!([26]));
        assert_eq!(value["defaultKey"], 24);
        assert_eq!(value["currentLayer"]["key"], 24);
        assert_eq!(value["currentLayer"]["label"], "legato");
        assert_eq!(
            value["currentLayer"]["activeRegions"],
            serde_json::json!([0])
        );
        assert!(keyswitch_value_of(&summaries[3..]).is_none());
    }

    #[test]
    fn keyswitch_regions_unreachable_without_press_notes() {
        // 无按键音符：缺省奏法与 sw_up 可达，非缺省 sw_last / sw_down 不可达。
        assert_eq!(
            wants(&[(60, 100), (62, 100), (64, 100)]),
            vec![true, false, false, true]
        );
    }
}

#[cfg(test)]
mod empty_sample_span_tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    const SAMPLE_FRAMES: u32 = 100;

    fn fixture(tag: &str, region_opcodes: &str) -> (PathBuf, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|delta| delta.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yeban-sfz-empty-span-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        // Mono 16-bit PCM WAV, SAMPLE_FRAMES frames at half scale.
        let data_len = SAMPLE_FRAMES * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&88_200u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for _ in 0..SAMPLE_FRAMES {
            wav.extend_from_slice(&16_384i16.to_le_bytes());
        }
        std::fs::write(dir.join("tone.wav"), wav).expect("写样本");
        let root = dir.join("test.sfz");
        std::fs::write(
            &root,
            format!(
                "<region> sample=tone.wav lokey=0 hikey=127 pitch_keycenter=60 {region_opcodes}\n"
            ),
        )
        .expect("写 SFZ");
        (dir, root)
    }

    fn load_data(tag: &str, opcodes: &str) -> serde_json::Value {
        let (dir, root) = fixture(tag, opcodes);
        let loaded = load(
            &root,
            44_100.0,
            1,
            false,
            SampleLimits::default(),
            &BTreeMap::new(),
        )
        .expect("装载应成功（带警告，而非拒绝）");
        let data = loaded.response_data();
        let _ = std::fs::remove_dir_all(&dir);
        data
    }

    fn assert_empty_span_disclosed(data: &serde_json::Value) {
        assert_eq!(data["silentRegionCount"], 1, "{data}");
        assert_eq!(data["emptySpanRegionCount"], 1, "{data}");
        let warnings = data["warnings"].to_string();
        assert!(warnings.contains("sfzEmptySampleSpan"), "{warnings}");
    }

    #[test]
    fn offset_beyond_sample_length_load_warns_and_counts_silent() {
        assert_empty_span_disclosed(&load_data("beyond", "offset=999999999"));
    }

    #[test]
    fn offset_at_sample_length_load_warns_and_counts_silent() {
        assert_empty_span_disclosed(&load_data("at-eof", &format!("offset={SAMPLE_FRAMES}")));
    }

    #[test]
    fn end_before_offset_load_warns_and_counts_silent() {
        assert_empty_span_disclosed(&load_data("end-before", "offset=80 end=50"));
    }

    #[test]
    fn valid_offset_and_end_stay_audible_without_empty_span_warning() {
        let data = load_data("valid", "offset=10 end=90");
        assert_eq!(data["silentRegionCount"], 0, "{data}");
        assert!(
            !data["warnings"].to_string().contains("sfzEmptySampleSpan"),
            "{data}"
        );
    }

    #[test]
    fn no_offset_stays_audible_without_empty_span_warning() {
        let data = load_data("plain", "");
        assert_eq!(data["silentRegionCount"], 0, "{data}");
        assert!(
            !data["warnings"].to_string().contains("sfzEmptySampleSpan"),
            "{data}"
        );
    }

    #[test]
    fn render_of_empty_span_does_not_claim_file_sample_usage() {
        let (dir, root) = fixture("render", "offset=999999999");
        let text = std::fs::read_to_string(&root).expect("读 SFZ");
        let instrument = parse(&text).expect("解析 SFZ");
        let notes = [SfzNote {
            start_frame: 0,
            frames: 4_410,
            pitch: 60,
            velocity: 100,
            gain_l: 1.0,
            gain_r: 1.0,
            channel: 1,
        }];
        let outcome = render(
            &instrument,
            &notes,
            440.0,
            4_410,
            44_100,
            Some(&root),
            &BTreeMap::new(),
            SampleLimits::default(),
        )
        .expect("渲染应成功但如实记账");
        assert_eq!(outcome.peak, 0.0, "空区间只能产出静音");
        assert_eq!(
            outcome.notes_using_file_sample, 0,
            "空区间不得声称用了文件样本发声"
        );
        assert_eq!(outcome.notes_using_empty_span, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ISS-MY4XEULX-321CBD: loop_expanded_pcm must crossfade the loop seam when
    /// crossfade_frames > 0, and collect_preview_unapplied_opcodes must no longer
    /// list `loop_crossfade`.
    #[test]
    fn loop_expanded_pcm_applies_crossfade_and_opcode_is_not_unapplied() {
        let slice = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        let win = Some(super::LoopWindow { start: 4, end: 8 });
        let hard = super::loop_expanded_pcm(&slice, win, 0, 16, 1.0, 0);
        let xf = super::loop_expanded_pcm(&slice, win, 0, 16, 1.0, 4);
        assert_eq!(hard[7], 1.0);
        assert!(
            xf[7] < hard[7],
            "expected crossfade ramp down toward pre-loop 0.0 at seam, got {}",
            xf[7]
        );
        let inst = parse("<region> sample=*sine loop_mode=loop_continuous loop_start=4 loop_end=8 loop_crossfade=0.01").expect("parse");
        let mut unapplied = std::collections::BTreeSet::new();
        super::collect_preview_unapplied_opcodes(&inst.regions()[0], &mut unapplied);
        assert!(
            !unapplied.contains("loop_crossfade"),
            "loop_crossfade is now applied in preview: {unapplied:?}"
        );
    }

    #[cfg(test)]
    mod sfz_silent_hint_tests {
        use super::*;
        use std::path::PathBuf;
        use std::time::{SystemTime, UNIX_EPOCH};

        fn temp_sfz(tag: &str, text: &str) -> (PathBuf, PathBuf) {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|delta| delta.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "yeban-sfz-silent-hint-{tag}-{}-{nanos}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            let root = dir.join("test.sfz");
            std::fs::write(&root, text).expect("write sfz");
            (dir, root)
        }

        fn note(pitch: u8, velocity: u8) -> SfzNote {
            SfzNote {
                start_frame: 0,
                frames: 4_410,
                pitch,
                velocity,
                gain_l: 1.0,
                gain_r: 1.0,
                channel: 1,
            }
        }

        /// ISS-MYA406GQ-0CB692 #2：静态 amplitude=0 的装载警告不得报成
        /// CC 门控、不得指去加 MidiCc 泳道。
        #[test]
        fn amplitude_zero_load_warning_names_amplitude_not_cc_gate() {
            let (dir, root) = temp_sfz("amp0", "<region> sample=tone.wav key=60 amplitude=0\n");
            let load = load_lazy(
                &root,
                48_000.0,
                1,
                false,
                SampleLimits::default(),
                &BTreeMap::new(),
            )
            .expect("amplitude=0 SFZ loads");
            let warning = load.cc_gate_warning().expect("silent census warns");
            assert_eq!(warning["code"], "sfzAmplitudeZeroSilence", "{warning}");
            assert_eq!(warning["byStaticAmplitude"], 1, "{warning}");
            let hint = warning["hint"].as_str().unwrap_or_default();
            assert!(hint.contains("amplitude"), "{hint}");
            assert!(!hint.contains("MidiCc"), "{hint}");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// ISS-MYA406GQ-0CB692 #1：lovel=100 + velocity 50 静音归因是
        /// velocity（音高有覆盖），不是音高不覆盖。
        #[test]
        fn velocity_below_lovel_counts_as_velocity_out_of_range() {
            let instrument =
                parse("<region> sample=tone.wav key=60 lovel=100 hivel=127\n").expect("parse");
            let outcome = render(
                &instrument,
                &[note(60, 50)],
                440.0,
                4_410,
                44_100,
                None,
                &BTreeMap::new(),
                SampleLimits::default(),
            )
            .expect("silent render succeeds");
            assert_eq!(outcome.peak, 0.0);
            assert_eq!(outcome.notes_unmatched, 1);
            assert_eq!(outcome.notes_velocity_out_of_range, 1);
            assert_eq!(outcome.notes_zero_velocity, 0);
        }

        /// ISS-MYA406GQ-0CB692 #2/#3：amplitude=0 记 amplitude 静音；
        /// 缺样本 + velocity=0 的拒绝 hint 必须点 velocity=0。
        #[test]
        fn amplitude_zero_and_missing_sample_velocity_zero_attribution() {
            let instrument =
                parse("<region> sample=tone.wav key=60 amplitude=0\n").expect("parse amp0");
            let outcome = render(
                &instrument,
                &[note(60, 100)],
                440.0,
                4_410,
                44_100,
                None,
                &BTreeMap::new(),
                SampleLimits::default(),
            )
            .expect("amp0 silent render succeeds");
            assert_eq!(outcome.peak, 0.0);
            assert_eq!(outcome.notes_amplitude_silenced, 1);

            let (dir, root) = temp_sfz("missing-vel0", "<region> sample=missing.wav key=60\n");
            let text = std::fs::read_to_string(&root).expect("read sfz");
            let instrument = parse(&text).expect("parse missing");
            let outcome = render(
                &instrument,
                &[note(60, 0)],
                440.0,
                4_410,
                44_100,
                Some(&root),
                &BTreeMap::new(),
                SampleLimits::default(),
            )
            .expect("render outcome computed");
            assert_eq!(outcome.notes_zero_velocity, 1);
            // plan path passes the load-time failure count (1 missing sample).
            let fault =
                no_source_render_fault(&outcome, 1).expect("missing sample + vel0 refuses loudly");
            let rendered = format!("{fault:?}");
            assert!(rendered.contains("velocity=0"), "{rendered}");
            assert!(rendered.contains("notesZeroVelocity"), "{rendered}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
