//! `--export-wav`：把工程**离线渲染**成一段可播放的 WAV（`[ROAD-M4-*]` 的导出族，与

use std::path::{Path, PathBuf};

use yeban_engine::level::dbfs;
use yeban_model::project::SampleRate;
use yeban_model::{EntityId, PPQ, YebanProjectV1};
use yeban_render::dither::{BitDepth, PcmBuffer, quantize_i16, quantize_i24};
use yeban_render::lossy::LossySettings;
use yeban_render::mastering::{
    ClipperParams, ExportPreset, GainBound, LOUDNESS_TARGET_TOLERANCE_LU, NormalizeOutcome,
};
use yeban_render::render::{AudioSource, BlockContext, RenderError, RenderOutput};
use yeban_render::rf64::{AdmMetadata, ContainerKind, ContainerPlan, PcmFormat, write_container};
use yeban_render::rng::DeterministicDitherRng;
use yeban_render::wav::{
    WavDurability, WavError, WavPublishError, WavWriteTarget, format_of, preflight_wav_target,
};

/// WAV 位深的**唯一**可接受文本（CLI 与 GUI 共用）。
pub(crate) const WAV_BIT_DEPTH_CHOICES: &str = "16 | 24 | 32f";

/// 导出临时文件命名中缀（与 `yeban-render::wav::WAV_TEMP_INFIX`、有损/BW64 写入器同源）。
const WAV_TEMP_INFIX: &str = ".yeban.tmp-";
const LOSSY_TEMP_INFIX: &str = ".yeban-lossy-tmp-";
const BW64_TEMP_INFIX: &str = ".yeban-bw64-tmp-";

/// 自家命名模式且删除失败的残留导出临时文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleExportTempFailure {
    /// 残留文件的绝对/相对路径（按发现时的原样）。
    pub path: PathBuf,
    /// 文件字节数（读不到元数据时为 0，原因里说明）。
    pub bytes: u64,
    /// 删除失败原因（底层 IO 错误文本）。
    pub reason: String,
}

/// 导出临时文件残留清扫结果（启动清扫与同路径导出前清扫共用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaleExportTempSweep {
    /// 已成功删除的残留临时文件。
    pub removed: Vec<PathBuf>,
    /// 识别为自家残留但删除失败的条目（调用方必须响亮披露路径与大小）。
    pub failed: Vec<StaleExportTempFailure>,
}

impl StaleExportTempSweep {
    /// 是否没有任何残留被识别到。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.failed.is_empty()
    }
}

/// 后缀是否恰好为 `groups` 段非空十进制数字（`<pid>-<nanos>-<seq>` 形态）。
fn numeric_groups(rest: &str, groups: usize) -> bool {
    let mut count = 0usize;
    for part in rest.split('-') {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count == groups
}

/// `name` 是否为 `target_name` 的自家导出临时文件名（严防误删：目录 + 目标前缀 + 自家后缀三段）。
fn is_export_temp_for(target_name: &str, name: &str) -> bool {
    if let Some(rest) = name.strip_prefix(&format!("{target_name}{WAV_TEMP_INFIX}")) {
        return numeric_groups(rest, 3);
    }
    if let Some(rest) = name.strip_prefix(&format!(".{target_name}{LOSSY_TEMP_INFIX}")) {
        return numeric_groups(rest, 2);
    }
    if let Some(rest) = name.strip_prefix(&format!(".{target_name}{BW64_TEMP_INFIX}")) {
        return numeric_groups(rest, 2);
    }
    false
}

/// `name` 是否匹配任一种自家导出临时文件命名模式（目录级启动清扫用，不依赖已知目标名）。
fn is_any_export_temp_name(name: &str) -> bool {
    for (infix, groups) in [
        (WAV_TEMP_INFIX, 3usize),
        (LOSSY_TEMP_INFIX, 2),
        (BW64_TEMP_INFIX, 2),
    ] {
        if let Some(position) = name.rfind(infix) {
            let prefix = &name[..position];
            let prefix_ok = if infix == WAV_TEMP_INFIX {
                !prefix.is_empty()
            } else {
                prefix.len() > 1 && prefix.starts_with('.')
            };
            if prefix_ok && numeric_groups(&name[position + infix.len()..], groups) {
                return true;
            }
        }
    }
    false
}

fn sweep_export_temps_matching(dir: &Path, matches: impl Fn(&str) -> bool) -> StaleExportTempSweep {
    let mut sweep = StaleExportTempSweep::default();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return sweep,
    };
    for entry in entries.flatten() {
        // 只碰普通文件：目录、符号链接、设备等一律不删（防误删用户数据）。
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !matches(&name) {
            continue;
        }
        let path = entry.path();
        let bytes = entry.metadata().map_or(0, |meta| meta.len());
        match std::fs::remove_file(&path) {
            Ok(()) => sweep.removed.push(path),
            Err(error) => sweep.failed.push(StaleExportTempFailure {
                path,
                bytes,
                reason: error.to_string(),
            }),
        }
    }
    sweep
}

/// 清扫与 `target` 同目录、同目标名前缀的自家残留导出临时文件（下次同路径导出前调用）。
#[must_use]
pub fn sweep_stale_export_temps(target: &Path) -> StaleExportTempSweep {
    let Some(file_name) = target.file_name().and_then(|name| name.to_str()) else {
        return StaleExportTempSweep::default();
    };
    let dir = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sweep_export_temps_matching(dir, |name| is_export_temp_for(file_name, name))
}

/// 清扫 `dir` 下全部自家命名的残留导出临时文件（启动时清理上次强杀留下的 `.yeban.tmp-*` 等）。
#[must_use]
pub fn sweep_stale_export_temps_in_dir(dir: &Path) -> StaleExportTempSweep {
    sweep_export_temps_matching(dir, is_any_export_temp_name)
}

/// 残留清扫结果写入回执的稳定字段（`stale_temp_removed=N` / `stale_temp_failed="..."`）。
#[must_use]
pub fn stale_export_temp_receipt_fields(sweep: &StaleExportTempSweep) -> Vec<String> {
    let mut fields = vec![format!("stale_temp_removed={}", sweep.removed.len())];
    for failure in &sweep.failed {
        fields.push(format!(
            "stale_temp_failed=\"{} ({} bytes: {})\"",
            failure.path.display(),
            failure.bytes,
            failure.reason.replace('"', "\\\"")
        ));
    }
    fields
}

/// 残留清扫结果给用户看的本地化披露行（清理数 / 删除失败的路径、字节数与原因）。
#[must_use]
pub fn stale_export_temp_warning_lines(
    sweep: &StaleExportTempSweep,
    lang: crate::cli::Language,
) -> Vec<String> {
    let mut lines = Vec::new();
    if !sweep.removed.is_empty() {
        lines.push(crate::i18n::trf_in(
            lang,
            "已清理上次导出残留的临时文件 {} 个",
            &[sweep.removed.len().to_string()],
        ));
    }
    for failure in &sweep.failed {
        lines.push(format!(
            "⚠ {}",
            crate::i18n::trf_in(
                lang,
                "残留导出临时文件未能清理：{}（{} 字节，{}）",
                &[
                    failure.path.display().to_string(),
                    failure.bytes.to_string(),
                    failure.reason.clone(),
                ],
            )
        ));
    }
    lines
}

/// 把用户输入的位深文本解析成 [`BitDepth`]：**闭合集合**，⛔ 不猜别名。
pub(crate) fn parse_wav_bit_depth_token(input: &str) -> Option<BitDepth> {
    match input {
        "16" => Some(BitDepth::Int16),
        "24" => Some(BitDepth::Int24),
        "32f" => Some(BitDepth::Float32),
        _ => None,
    }
}

/// 导出容器。`Wav` 是缺省（与改动前逐字节相同）；`Bw64` 才允许 ADM；
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportContainer {
    /// 普通 WAV（缺省；未超限 RIFF 头，超 4 GiB 自动升级 RF64 头）。
    #[default]
    Wav,
    /// BW64（ETSI BS.2088），可携带 ADM 四个 XML/binary 块。
    Bw64,
    /// MPEG-1 Layer III（CBR 192 kbps，采样率须是 MPEG 的九种之一）。
    Mp3,
    /// Ogg Vorbis（quality 4.0）。
    Ogg,
    /// 无损 FLAC（16/24-bit PCM，RFC 9639；32f 组合被响亮拒绝，见 [`ensure_bit_depth_supported`]）。
    Flac,
}

impl ExportContainer {
    /// 回执里的规范名字（`WavExportReport.container` 的唯一来源）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Wav => "WAV",
            Self::Bw64 => "BW64",
            Self::Mp3 => "MP3",
            Self::Ogg => "OGG",
            Self::Flac => "FLAC",
        }
    }

    /// 是否有损编码（没有位深/抖动语义，`WavExportReport.bits` 因此报编码器输入精度）。
    #[must_use]
    pub const fn is_lossy(self) -> bool {
        matches!(self, Self::Mp3 | Self::Ogg)
    }

    /// 该容器是否接受该位深（位深 × 容器组合的**唯一**事实源：
    /// 写入门、对话框选项与工程位深种子共用）。FLAC 仅 16 / 24，
    /// 32f 响亮拒绝、绝不静默降位深；有损容器无位深语义，全接受。
    #[must_use]
    pub const fn supports_bit_depth(self, bit_depth: BitDepth) -> bool {
        !matches!(self, Self::Flac) || !matches!(bit_depth, BitDepth::Float32)
    }

    /// 该容器写出的文件后缀（不带点）。
    #[must_use]
    pub const fn canonical_suffix(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Bw64 => "bw64",
            Self::Mp3 => "mp3",
            Self::Ogg => "ogg",
            Self::Flac => "flac",
        }
    }
}

/// 由输出文件名的后缀推导容器：`.flac` / `.mp3` / `.ogg` / `.bw64`（大小写不敏感）。
///
/// `T-FIX-2016544`（裁决 3621 O-02）：`.bw64` 曾被漏掉 ⇒ 落回调用方给的缺省容器
/// （通常是 `Wav`），`--export-wav out.bw64` 会写出一个**普通的 RIFF/WAVE**。
/// 这里补齐映射；`.rf64` / `.wav` / `.wave` 仍返回 `None` ——
/// `.wav` / `.wave` 由 `Wav` 容器承载（未超限普通 RIFF 头，超过 4 GiB
/// 自动升级 RF64 头，与 MCP 同一口径）；`.rf64` 界面与 CLI 没有可选的
/// RF64 容器，由 [`planned_export_container`] 在渲染前响亮拒绝，绝不落回 `Wav`。
#[must_use]
pub fn container_for_export_path(path: &std::path::Path) -> Option<ExportContainer> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "mp3" => Some(ExportContainer::Mp3),
        "ogg" => Some(ExportContainer::Ogg),
        "flac" => Some(ExportContainer::Flac),
        "bw64" => Some(ExportContainer::Bw64),
        _ => None,
    }
}

/// CLI 容器预设：CLI 没有容器选择参数，容器由输出后缀预设（与 `--help`
/// 「输出后缀决定容器」的承诺一致，T-FIX-2019224 / 审计 046 N1）。
///
/// `.flac` / `.mp3` / `.ogg` / `.bw64` 预设对应容器；`.wav` / `.wave` /
/// 无后缀预设 `Wav`；`.rf64` 与未知后缀也落回 `Wav`，随后由
/// [`planned_export_container`] / [`ensure_export_suffix_supported`]
/// 响亮拒绝（不静默改名、不写错名文件）。GUI 不走此预设：对话框有显式
/// 格式按钮，选与后缀不一致时必须拒绝（T-FIX-2016691）。
#[must_use]
pub fn container_preset_for_export_path(path: &std::path::Path) -> ExportContainer {
    container_for_export_path(path).unwrap_or_default()
}

/// 后缀 ⇒ 该后缀**唯一**允许写出的容器（大小写不敏感）。
///
/// `None` = GUI/CLI 没有容器会写该后缀：`.rf64`（无可选 RF64 容器；强制 RF64 只经 MCP 格式，普通 WAV 超限自动升级）与未知后缀。
#[must_use]
pub fn container_for_export_suffix(extension: &str) -> Option<ExportContainer> {
    match extension.to_ascii_lowercase().as_str() {
        "wav" | "wave" => Some(ExportContainer::Wav),
        "bw64" => Some(ExportContainer::Bw64),
        "flac" => Some(ExportContainer::Flac),
        "mp3" => Some(ExportContainer::Mp3),
        "ogg" => Some(ExportContainer::Ogg),
        _ => None,
    }
}

/// 容器与输出文件名后缀一致性：**唯一**判定（两个落盘入口与导出对话框共用）。
///
/// 一致 ⇒ 返回真正写出的容器；不一致 ⇒ `WavExportError::Write` 响亮拒绝，且在任何字节落地前返回。
/// 拒绝而不是自动改后缀：改用户给的文件名是破坏性行为（T-FIX-2016691）。
pub fn planned_export_container(
    path: &std::path::Path,
    selected: ExportContainer,
) -> Result<ExportContainer, WavExportError> {
    ensure_export_suffix_supported(path)?;
    let extension = some_or_return!(
        path.extension().and_then(|value| value.to_str()),
        Ok(selected)
    );
    let lowered = extension.to_ascii_lowercase();
    let from_suffix = match container_for_export_suffix(&lowered) {
        Some(from_suffix) => from_suffix,
        None if lowered == "rf64" => {
            return Err(WavExportError::Write(format!(
                "导出被拒绝：所选容器 {selected} 与输出文件后缀 `.{extension}` 不一致 —— 界面与 CLI 没有可选的 RF64 容器（`Wav` 未超限写 RIFF 头、超 4 GiB 自动升级 RF64 头，`Bw64` 写 BS.2088），`.rf64` 必然名实不符。要写 {selected}，请把后缀改成 `.{canonical}`；要保住 `.{extension}`，本程序没有对应容器可写，请改用 `.wav` 或 `.bw64`。",
                selected = selected.name(),
                canonical = selected.canonical_suffix(),
            )));
        }
        // 未知后缀已由 `ensure_export_suffix_supported` 响亮拒绝，这里不再二次报错。
        None => return Ok(selected),
    };
    if from_suffix == selected {
        return Ok(from_suffix);
    }
    Err(WavExportError::Write(format!(
        "导出被拒绝：所选容器 {selected} 与输出文件后缀 `.{extension}` 不一致 —— `.{extension}` 只能写 {actual}。要写 {selected}，请把文件名后缀改成 `.{canonical}`；要保住 `.{extension}`，请在导出对话框把格式改成 {actual}。本程序不会替你改名，也不会把 {selected} 的字节写进 `.{extension}`。",
        selected = selected.name(),
        actual = from_suffix.name(),
        canonical = selected.canonical_suffix(),
    )))
}

/// 受支持的导出输出后缀（文件名后缀就是导出格式）。
pub const SUPPORTED_EXPORT_SUFFIXES: [&str; 7] =
    ["wav", "wave", "rf64", "bw64", "flac", "mp3", "ogg"];

/// 渲染前的后缀门：未知后缀 ⇒ 响亮拒绝，且**一个字节都不落**（T-FIX-2005746）。
pub fn ensure_export_suffix_supported(path: &std::path::Path) -> Result<(), WavExportError> {
    let extension = some_or_return!(path.extension().and_then(|value| value.to_str()), Ok(()));
    let lowered = extension.to_ascii_lowercase();
    if SUPPORTED_EXPORT_SUFFIXES
        .iter()
        .any(|known| *known == lowered)
    {
        return Ok(());
    }
    let supported = SUPPORTED_EXPORT_SUFFIXES
        .iter()
        .map(|known| format!(".{known}"))
        .collect::<Vec<_>>()
        .join(" / ");
    Err(WavExportError::Write(format!(
        "导出被拒绝：输出文件后缀 `.{extension}` 不受支持；文件名后缀就是导出格式，\
         支持的后缀：{supported}。请改文件名或改用受支持的后缀 —— 本程序不会把它悄悄按 WAV 写出。"
    )))
}

/// 目标文件名平台校验门（T-FIX-2021407）：Windows 上非法文件名（非法字符/
/// 保留名/尾随点空格/超长）在渲染与落盘前响亮拒绝且零残留。临时文件名由
/// 目标文件名拼成，冒号会被 NTFS 解释为备用数据流分隔符，先建临时文件再
/// 失败会留下 0 B 主文件与 ADS 临时 WAV；故校验必须先于一切临时文件创建，
/// 且覆盖全部容器（WAV/BW64/MP3/OGG/FLAC 共用此门）。非 Windows 平台上
/// 冒号等字符合法，不拒绝。
pub fn ensure_export_file_name_valid(path: &Path) -> Result<(), WavExportError> {
    ensure_export_file_name_valid_for(path, cfg!(windows))
}

fn ensure_export_file_name_valid_for(path: &Path, windows: bool) -> Result<(), WavExportError> {
    if !windows {
        return Ok(());
    }
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(());
    };
    match yeban_model::path_limits::windows_file_name_violation(file_name) {
        Some(reason) => Err(WavExportError::InvalidFileName {
            path: path.to_path_buf(),
            reason,
        }),
        None => Ok(()),
    }
}

/// GUI 导出目标预处理（T-FIX-2021409）：先按**用户原样输入**校验文件名，
/// 再在无后缀时补容器后缀。顺序不可换——补后缀的 `set_extension` 会把
/// `bad_dot.wav.` 静默改成 `bad_dot.wav.wav`，先修剪输入又会把
/// `bad_space.wav ` 静默改成 `bad_space.wav`，两者都绕过文件名校验门。
/// 尾随点/空格在任何平台都拒绝：改名来自本程序的预处理而非平台，且
/// Windows 会再剥一层；其余非法名仍只在 Windows 上拒绝。
pub fn prepare_export_target(
    path: PathBuf,
    container: ExportContainer,
) -> Result<PathBuf, WavExportError> {
    prepare_export_target_for(path, container, cfg!(windows))
}

fn prepare_export_target_for(
    mut path: PathBuf,
    container: ExportContainer,
    windows: bool,
) -> Result<PathBuf, WavExportError> {
    let trailing_rename_risk = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with('.') || name.ends_with(' '));
    ensure_export_file_name_valid_for(&path, windows || trailing_rename_risk)?;
    if path
        .extension()
        .is_none_or(|extension| extension.is_empty())
    {
        path.set_extension(container.canonical_suffix());
    }
    Ok(path)
}

/// 导出参数（秒数／采样率／声道／位深／种子）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WavExportOptions {
    /// 容器：普通 WAV（缺省，逐字节不变）或 BW64（可带 ADM）。
    pub container: ExportContainer,
    /// 总帧数。
    pub frames: u64,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 声道数。
    pub channels: usize,
    /// 确定性种子（[`ARCH-DET-001]`：渲染不引入真熵源）。
    pub seed: u64,
    /// `true`（默认）= 用**引擎乐器**（`SynthEngine::arm_from_snapshot`）；
    pub use_engine_source: bool,
    /// 导出的位深（WAV/BW64 的 `16` / `24` 整数走 TPDF 抖动，FLAC 确定性
    /// 舍入不抖动，`32f` 浮点透传且配 FLAC 响亮拒绝）。
    pub bit_depth: BitDepth,
    /// ⭐ **母线限制器**（任务单 `#302`；默认 `false` = 关）。
    pub limiter: bool,
    /// ⭐ 审评 2026-10-31（P1-1）：显式渲染线程数（`None` = 缺省多线程路径）。
    pub threads: Option<usize>,
    /// ⭐ 响度归一化预设（`None` = 不做，默认行为逐字节不变）。
    pub loudness: Option<ExportPreset>,
    /// T-FIX-2020660：显式区间（循环/选中片段/自定义/章节）样本精确导出。
    /// `true` 时不施加 REQ-03 截断尾帧 5 ms 淡出，区间末端样本与全程
    /// 渲染同区间切片逐样本一致（循环素材/精确切片不被静默改写）；
    /// 全曲显式截短时长仍保留防咔嗒淡出。默认 `false`。
    pub exact_range: bool,
}

/// `WavExportOptions::resolve` 的底层缺省时长（秒）。
pub const DEFAULT_WAV_SECONDS: f32 = 8.0;

/// CLI 回执 `secondsSource=` 的口径（T-FIX-360）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WavDurationSource {
    /// 用户没给时长开关 ⇒ 按工程可闻末端推导（GUI / MCP 同款默认）。
    ProjectEnd,
    /// 用户显式给了 `--wav-seconds` / `--wav-frames` / `--record-seconds`。
    Explicit,
    /// 空工程 / 末端为 0 ⇒ 各入口明确的最小默认（`projectEndSeconds=0`）。
    Fallback,
}

impl WavDurationSource {
    /// 回执 secondsSource= 的稳定字面（projectEnd / explicit / fallback）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProjectEnd => "projectEnd",
            Self::Explicit => "explicit",
            Self::Fallback => "fallback",
        }
    }
}

/// 工程末端推导的一小时上限（与 GUI 播种 / MCP `MAX_RENDER_FRAMES` 同档）。
pub const MAX_PROJECT_END_SECONDS: f64 = 3600.0;

/// 单次导出帧数上限（T-FIX-2020537）：与 MCP `MAX_RENDER_FRAMES`
/// 同值同口径——上限按**输出总帧数**计（1 小时 @ 48 kHz），
/// 显式时长、区间帧数与工程末端推导共用这一处闸门，超限响亮拒绝，
/// 不得静默导出无界大文件。
pub const MAX_EXPORT_FRAMES: u64 = yeban_model::MAX_RENDER_FRAMES;

/// 导出帧数上限校验：`frames > MAX_EXPORT_FRAMES` 时返回带
/// 实际帧数与上限的人话拒绝原因（GUI 输入预检 / 导出执行 / 直接渲染共用）。
pub fn validate_export_frames(frames: u64) -> Result<(), String> {
    if frames > MAX_EXPORT_FRAMES {
        return Err(crate::trf!(
            "导出帧数 {} 超出单次上限 {} 帧（1 小时 @ 48 kHz，即 3600 秒 @ 48 kHz）；请缩短导出时长后重试",
            frames,
            MAX_EXPORT_FRAMES
        ));
    }
    Ok(())
}

/// 与 [`validate_export_frames`] 同一闸门的错误形态：供导出/渲染入口在
/// 任何缓冲或临时文件创建前返回 [`WavExportError`]。
pub(crate) fn ensure_export_frames(frames: u64) -> Result<(), WavExportError> {
    validate_export_frames(frames).map_err(WavExportError::Render)
}

/// 工程**可闻末端**的秒数（`None` = 空工程 / 换算失败；零分配 O(片段数)）。
/// 无隐式尾音：与 MCP `yeban_render_master` 全程自动口径一致，尾音只由显式时长/`tailSeconds` 控制。
#[must_use]
pub fn project_audible_end_seconds(project: &YebanProjectV1) -> Option<f64> {
    let end_tick = crate::bridge::project_audible_end_tick(project);
    if end_tick == 0 {
        return None;
    }
    let hz = project.sample_rate().hz();
    let frames = project.tempo().frames_at_tick(end_tick, PPQ, hz)?;
    #[allow(clippy::cast_precision_loss)]
    let seconds = frames as f64 / f64::from(hz);
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    Some((seconds.min(MAX_PROJECT_END_SECONDS) * 1000.0).ceil() / 1000.0)
}

impl Default for WavExportOptions {
    fn default() -> Self {
        Self {
            container: ExportContainer::Wav,
            frames: 48_000 * 8,
            sample_rate: 48_000,
            channels: 2,
            seed: 1,
            use_engine_source: true,
            bit_depth: BitDepth::Int24,
            limiter: false,
            threads: None,
            loudness: None,
            exact_range: false,
        }
    }
}

impl WavExportOptions {
    /// 从**可选参数**解析出一次导出真正用的选项（CLI 的 `--wav-*` 与 UI 的缺省
    #[must_use]
    pub fn resolve(
        project: &YebanProjectV1,
        sample_rate: Option<SampleRate>,
        bit_depth: Option<BitDepth>,
        seconds: Option<f32>,
        frames: Option<u64>,
    ) -> Self {
        let sample_rate = sample_rate.unwrap_or_else(|| project.sample_rate()).hz();
        let frames = frames.unwrap_or_else(|| {
            let seconds = seconds.unwrap_or(DEFAULT_WAV_SECONDS);
            (f64::from(seconds) * f64::from(sample_rate)).round() as u64
        });
        Self {
            frames,
            sample_rate,
            bit_depth: bit_depth.unwrap_or(BitDepth::Int24),
            ..Self::default()
        }
    }
}

/// ⭐ 任务单 `#226`：**最响的源**（照 MCP `warnings[].loudestSource` 的口径）。
#[derive(Clone, Debug, PartialEq)]
pub struct WavLoudestSource {
    /// 源节点（= 轨道身份）。
    pub node: EntityId,
    /// 轨道名（`TrackV3.name`；读数里的人话名字）。
    pub track: String,
    /// 该源输出的样本峰值（线性幅度，`max |sample|`）。
    pub peak: f32,
    /// `peak` 的 dBFS；`None` = 测不出（本源没有非零样本）。
    pub peak_dbfs: Option<f32>,
    /// 只把**这一条源**压到 0 dBFS 以下需要的量（dB，负值 = 减）。
    pub suggested_source_trim_db: Option<f32>,
}

/// 导出报告（形态照 `MidiExportReport`：路径／帧数／采样率／声道／位深／字节数）。
#[derive(Clone, Debug, PartialEq)]
pub struct WavExportReport {
    /// 落盘路径。
    pub path: PathBuf,
    /// 实际容器（`"WAV"` / `"BW64"` / `"MP3"` / `"OGG"`）。
    pub container: &'static str,
    /// 实际写入的 ADM 块名（空 = 没有写，回执由 [`Self::adm_note`] 明说）。
    pub adm_chunks: Vec<&'static str>,
    /// ADM 回执：写了哪些块，或为什么没写。
    pub adm_note: String,
    /// 总帧数。
    pub frames: u64,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 声道数。
    pub channels: usize,
    /// 位深（bit）。有损编码（MP3 / OGG）没有固定位深，这里报**编码器输入**的精度
    pub bits: u16,
    /// 文件字节数。
    pub bytes: u64,
    /// 导出文件**字节**的 SHA256（小写十六进制）；读不到文件时如实退回渲染摘要。
    pub digest: String,
    /// 摘要口径：`"file-sha256"` = 导出文件字节；`"render-output"` = 渲染摘要（文件读取失败）。
    pub digest_kind: &'static str,
    /// 本次导出用的音源名（如实登记；文件样本会写出路径／帧数／采样率）。
    pub source: String,
    /// 真的进了母带的**音频摆放个数**（`ClipContent::Audio`；0 = 没有音频片段发声）。
    pub audio_clips_rendered: u64,
    /// ⭐ `#249`：循环展开后的 **span 数**（与上面的摆放数分开报；非循环时两者相等）。
    pub audio_clip_spans: u64,
    /// ⭐ T-FIX-1144：同轨 sampler 与乐器器件并存时，实际发声源与被忽略方
    pub source_coexistence_notes: Vec<String>,
    /// 被**如实跳过**的音频片段原因（例如声道无法映射、坏 WAV、重采样失败）。
    pub audio_clips_skipped: Vec<String>,
    /// ⭐ 控制侧 SFZ 解码读数（任务单 `#79`；键 = 轨）。空 = 本次导出没走模型 SFZ 链条
    pub sfz_decoded: Vec<(EntityId, crate::sfz_load::SfzDecodeReport)>,
    /// ⭐ T-FIX-2003195：`--sfz` 旁路里**回退成 440 Hz 正弦**的条目
    pub sfz_fallback_sine: Vec<(String, String)>,
    /// ⭐ 会被 24-bit 量化器钳住的**样本数**（`|sample| > 1.0`；严格大于 —— `±1.0`
    pub clipped_samples: u64,
    /// ⭐ 真峰值（dBTP；16× 多相过采样，与 MCP 走**同一个** `measure_master`）。
    pub true_peak_dbtp: Option<f32>,
    /// ⭐ 积分响度（LUFS；与 MCP 同一个 `measure_master`；测不出 ⇒ `None`）。
    pub integrated_lufs: Option<f32>,
    /// ⭐ 响度范围（LU；短时响度的 10–95 分位差；测不出 ⇒ `None`）。
    pub loudness_range_lu: Option<f32>,
    /// ⭐ 余量（dB）= `-true_peak_dbtp`（负值 = 已过载）；测不出 ⇒ `None`。
    pub headroom_db: Option<f32>,
    /// ⭐ 建议的**母带** trim（dB；负值 = 减，`0.0` = 不用减）。
    pub suggested_trim_db: f32,
    /// ⭐ 公式的输入值（随来源为 dBTP 或 dBFS）与它的来源口径（`"truePeakDbtp"` / `"samplePeakDbfs"`，
    pub trim_basis_db: f32,
    /// ⭐ [`Self::trim_basis_db`] 的来源口径。
    pub trim_basis: &'static str,
    /// ⭐ 最响的源（逐源峰值最大者；并列取 `node` 字典序**最小**的 ⇒ 每次点同一个名字）。
    pub loudest_source: Option<WavLoudestSource>,
    /// ⭐ `D-EX-1`：母线限制器本次**压过的样本数**（`Limiter::reduction_count` 的口径：
    pub limiter_reductions: u64,
    /// ⭐ T-FIX-1880：WAV 落盘"已替换但目录项未确认持久化"的警告
    pub durability_warning: Option<String>,
    /// ⭐ 响度归一化报告（`--loudness-target` / `--true-peak-ceiling` 给了才有）。
    pub loudness: Option<WavLoudnessReport>,
    /// ⭐ T-FIX-338：本次导出里**真的执行了**的插件（`"轨名: 设备名 [乐器|效果器]"`）。
    pub plugins_executed: Vec<String>,
    /// ⭐ T-FIX-338：本次导出里**没有执行**的外置设备（同形 ＋ `(未执行: 原因)`）。
    pub plugins_not_executed: Vec<String>,
    /// ⭐ T-FIX-721：本次导出**没有任何可渲染内容** ⇒ 落盘文件是全静音。
    pub render_empty: bool,
    /// Whether a replace-mode export found an existing target before writing.
    pub overwritten: bool,
    /// Post-encode decoded metrics for lossy exports (MP3 / OGG) compared against pre-encode PCM.
    pub lossy_decoded: Option<LossyDecodedMetrics>,
}

/// True-peak and loudness measured after decoding an encoded lossy output (MP3 / OGG).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LossyDecodedMetrics {
    /// Decoded true peak in dBTP (`None` if decode/measure failed).
    pub true_peak_dbtp: Option<f32>,
    /// Decoded integrated loudness in LUFS (`None` if decode/measure failed).
    pub integrated_lufs: Option<f32>,
    /// Decoded loudness range in LU (`None` if decode/measure failed).
    pub loudness_range_lu: Option<f32>,
    /// Difference `decoded_true_peak_dbtp - pre_encode_true_peak_dbtp` (dB).
    pub peak_delta_db: Option<f32>,
    /// Difference `decoded_integrated_lufs - pre_encode_integrated_lufs` (LU).
    pub lufs_delta_lu: Option<f32>,
}

/// ⭐ 响度归一化报告：用户给的目标／上限 ＋ 落盘文件的实测值 ＋ 谁定下了增益。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WavLoudnessReport {
    /// 用户给的目标响度（LUFS）；`None` = 只给了上限、没给目标。
    pub target_lufs: Option<f32>,
    /// 用户给的真峰值上限（dBTP）；`None` = 只给了目标、没给上限。
    pub true_peak_ceiling_dbtp: Option<f32>,
    /// 实际施加的增益（dB）。`0.0` = 样本逐位未改动。
    pub gain_db: f32,
    /// 落盘文件的门限积分响度（LUFS）；测不出 ⇒ `None`。
    pub achieved_lufs: Option<f32>,
    /// 落盘文件的真峰值（dBTP；16× 口径）；测不出 ⇒ `None`。
    pub achieved_true_peak_dbtp: Option<f32>,
    /// 定下这个增益的约束。
    pub bound: GainBound,
    /// 本次挂上的母带削波段参数（`--mastering-clipper` / MCP `masteringClipper`）；
    pub mastering_clipper: Option<ClipperParams>,
    /// 削波段实测压低的波峰因数（dB；削波前 − 削波后）；没挂削波段 ⇒ `0.0`。
    pub crest_reduction_db: f32,
}

impl WavLoudnessReport {
    /// 由预设与一次归一化的结果拼出报告（`None` 的实测值 = 测不出，⛔ 不写假 0）。
    #[must_use]
    pub fn from_preset_and_outcome(preset: &ExportPreset, outcome: &NormalizeOutcome) -> Self {
        Self {
            target_lufs: preset.target_lufs(),
            true_peak_ceiling_dbtp: preset.true_peak_ceiling_dbtp(),
            gain_db: outcome.gain_db,
            achieved_lufs: outcome
                .after
                .integrated_is_measurable()
                .then_some(outcome.after.integrated_lufs),
            achieved_true_peak_dbtp: outcome
                .after
                .true_peak_dbtp
                .is_finite()
                .then_some(outcome.after.true_peak_dbtp),
            bound: outcome.bound,
            mastering_clipper: preset.clipper(),
            crest_reduction_db: outcome.crest_reduction_db,
        }
    }
}

impl WavExportReport {
    /// 一行可读摘要（CLI 打印它）。
    #[must_use]
    pub fn summary(&self) -> String {
        let legacy = crate::trf!(
            "{} 已写出: {}（{} 帧 / {} Hz / {} 声道 / {} bit / {} 字节 / 音源 {} / digest {}）",
            self.container,
            self.path.display(),
            self.frames,
            self.sample_rate,
            self.channels,
            self.bits,
            self.bytes,
            self.source,
            self.digest
        );
        let mut text = legacy;
        if let Some(note) = self.lossy_note() {
            text = format!("{text}\n{note}");
        }
        if let Some(note) = self.loudness_note() {
            text = format!("{text}\n{note}");
        }
        if let Some(note) = self.plugin_note() {
            text = format!("{text}\n{note}");
        }
        if let Some(note) = self.silence_note() {
            text = format!("{text}\n{note}");
        }
        match self.clipping_note() {
            Some(note) => format!("{text}\n{note}"),
            None => text,
        }
    }

    /// ⭐ `T-FIX-2005108`：**有损编码提示行**（恰好一行；无损容器 ⇒ `None`）。
    #[must_use]
    pub fn lossy_note(&self) -> Option<String> {
        if self.container != "MP3" && self.container != "OGG" {
            return None;
        }
        let settings = if self.container == "MP3" {
            "MPEG-1 Layer III, CBR 192 kbps"
        } else {
            "Ogg Vorbis, quality 4.0"
        };
        if let Some(decoded) = self.lossy_decoded {
            let tp = decoded
                .true_peak_dbtp
                .map_or_else(|| "未测出".to_owned(), |v| format!("{v:+.2} dBTP"));
            let tp_delta = decoded
                .peak_delta_db
                .map_or_else(String::new, |d| format!(" (Δ{d:+.2} dB)"));
            let lufs = decoded
                .integrated_lufs
                .map_or_else(|| "未测出".to_owned(), |v| format!("{v:+.2} LUFS"));
            let lufs_delta = decoded
                .lufs_delta_lu
                .map_or_else(String::new, |d| format!(" (Δ{d:+.2} LU)"));
            return Some(format!(
                "⚠ 有损编码（{settings}）：解码实测真峰值 {tp}{tp_delta} · 积分响度 {lufs}{lufs_delta}（编码前按 -1.0 dBTP 留余量）；抖动/位深/BWF/ADM 不适用，母带请导出 wav/rf64/bw64"
            ));
        }
        Some(format!(
            "⚠ 有损编码（{settings}）：实测真峰值/响度为编码前 PCM 读数（编码前按 -1.0 dBTP 留余量），有损解码后峰值可能略有变化；抖动/位深/BWF/ADM 不适用，母带请导出 wav/rf64/bw64"
        ))
    }

    /// ⭐ T-FIX-338：**插件执行行**（恰好一行；两张表都空 ⇒ `None`）。
    #[must_use]
    pub fn plugin_note(&self) -> Option<String> {
        if self.plugins_executed.is_empty() && self.plugins_not_executed.is_empty() {
            return None;
        }
        let executed = if self.plugins_executed.is_empty() {
            "无".to_owned()
        } else {
            self.plugins_executed.join("；")
        };
        let not_executed = if self.plugins_not_executed.is_empty() {
            "无".to_owned()
        } else {
            self.plugins_not_executed.join("；")
        };
        Some(format!(
            "插件执行: 已执行 {executed}；未执行 {not_executed}"
        ))
    }

    /// ⭐ T-FIX-721：**空导出提示行**（恰好一行；有可渲染内容 ⇒ `None`）。
    #[must_use]
    pub fn silence_note(&self) -> Option<String> {
        if !self.render_empty {
            return None;
        }
        Some(
            "⚠ 无可渲染内容，导出为静音：可渲染轨上没有任何 clip 或采样器绑定；\
             主总线轨上的 clip 按设计不参与渲染。请检查素材是否挂在了可渲染轨上。"
                .to_owned(),
        )
    }

    /// ⭐ `#226`：**削波 / 真峰值过载提示行**（采样点未削波但 `true_peak_dbtp > 0.0` 时也报样本间峰值风险）。
    #[must_use]
    pub fn clipping_note(&self) -> Option<String> {
        if self.clipped_samples == 0 {
            if let Some(tp) = self.true_peak_dbtp
                && tp > 0.0
            {
                let headroom = self
                    .headroom_db
                    .map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"));
                let suggested = if self.suggested_trim_db.abs() > 0.0 {
                    self.suggested_trim_db.abs()
                } else {
                    (tp * 2.0).ceil() / 2.0
                };
                return Some(crate::trf!(
                    "⚠ 采样点未钳位但真峰值过载（inter-sample peak）：truePeakDbtp = {} dBTP / headroomDb = {} dB；建议把母带增益减 {} dB",
                    format!("{tp:.2}"),
                    headroom,
                    format!("{suggested:.1}")
                ));
            }
            return None;
        }
        let true_peak = self
            .true_peak_dbtp
            .map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"));
        let headroom = self
            .headroom_db
            .map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"));
        let loudest = self.loudest_source.as_ref().map_or_else(
            || "最响的源 = null（本次没有任何源产生非零样本；过载来自别处？）".to_owned(),
            |source| {
                let dbfs_text = source
                    .peak_dbfs
                    .map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"));
                let summing = source.suggested_source_trim_db.unwrap_or(0.0) == 0.0;
                let note = if summing {
                    "；⚠ 它**自己**没有过满量程 ⇒ 削波来自**多源求和**，⛔ 单独减这一条不会解决，\
                     请按 suggestedTrimDb 减母带（或逐条配平）"
                } else {
                    "；⚠ 它自己也过了满量程 ⇒ 可以先考虑减它；母带级建议仍以 suggestedTrimDb 为准"
                };
                format!(
                    "最响的源 = `{}`（node `{}`, peakDbfs = {dbfs_text}{note}）",
                    source.track,
                    source.node.to_canonical_string()
                )
            },
        );
        Some(format!(
            "⚠ WAV 母带削波: clippedSamples = {}（这些样本会被 24-bit 量化器钳在 ±1.0）；\
             truePeakDbtp = {true_peak} dBTP / headroomDb = {headroom} dB；\
             建议把母带增益减 {:.1} dB（suggestedTrimDb = -(ceil({} * 2) / 2) = {:.6} dB）；\
             {loudest}；⛔ 本工具**不自动改增益** —— 这里只是读数 + 建议，音频一个字节都没动",
            self.clipped_samples,
            self.suggested_trim_db.abs(),
            self.trim_basis,
            self.suggested_trim_db
        ))
    }

    /// ⭐ T-FIX-1883：被跳过音频片段的**一行汇总**（条数 ＋ 原因），
    #[must_use]
    pub fn audio_clip_skip_summary(&self) -> Option<String> {
        if self.audio_clips_skipped.is_empty() {
            return None;
        }
        Some(crate::trf!(
            "跳过 {} 条音频片段；原因: {}",
            self.audio_clips_skipped.len(),
            self.audio_clips_skipped.join("；")
        ))
    }

    /// ⭐ 响度归一化提示行（恰好一行；没给开关 ⇒ `None`）。
    #[must_use]
    pub fn loudness_note(&self) -> Option<String> {
        let loudness = self.loudness.as_ref()?;
        let target = loudness
            .target_lufs
            .map_or_else(|| "none".to_owned(), |value| format!("{value:.1}"));
        let achieved = loudness
            .achieved_lufs
            .map_or_else(|| "unmeasurable".to_owned(), |value| format!("{value:.1}"));
        let true_peak = loudness
            .achieved_true_peak_dbtp
            .map_or_else(|| "unmeasurable".to_owned(), |value| format!("{value:.1}"));
        let bound = match loudness.bound {
            GainBound::LoudnessTarget => "LoudnessTarget",
            GainBound::TruePeakCeiling => "TruePeakCeiling",
            GainBound::NothingToDo => "NothingToDo",
        };
        let mut note = format!(
            "loudness: target={target} LUFS achieved={achieved} LUFS gain={:+.2} dB bound={bound} truePeak={true_peak} dBTP",
            loudness.gain_db
        );
        if let Some(clipper) = loudness.mastering_clipper {
            note = format!(
                "{note} clipper: drive={:.1} dB ceiling={:.1} dB knee={:.1} dB mix={:.2} oversample={:.0}x crestReduction={:.2} dB",
                clipper.drive_db,
                clipper.ceiling_db,
                clipper.knee_db,
                clipper.mix,
                clipper.oversample,
                loudness.crest_reduction_db
            );
        }
        Some(note)
    }
}

/// 对已渲染的交错母带施加响度归一化预设，并重算位级摘要。
type MasterMetricsTuple = (Option<f32>, Option<f32>, Option<f32>);

fn apply_loudness_preset(
    samples: &mut [f32],
    digest: &mut String,
    channels: usize,
    sample_rate: u32,
    preset: &ExportPreset,
) -> Result<(WavLoudnessReport, MasterMetricsTuple), WavExportError> {
    if channels != 2 {
        return Err(WavExportError::Loudness(format!(
            "响度归一化只支持立体声母带，本次导出是 {channels} 声道"
        )));
    }
    let frames = samples.len() / 2;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for frame in samples.as_chunks::<2>().0 {
        left.push(frame[0]);
        right.push(frame[1]);
    }
    let outcome = some_or_return!(
        preset.apply(sample_rate, &mut left, &mut right),
        Err(WavExportError::Loudness(format!(
            "采样率 {sample_rate} Hz 没有 K 计权系数，响度测不出来"
        )))
    );
    if left
        .iter()
        .chain(right.iter())
        .any(|sample| !sample.is_finite())
    {
        return Err(WavExportError::Loudness(
            "归一化后的样本含非有限值（增益溢出），拒绝写出".to_owned(),
        ));
    }
    if let Some(target) = preset.target_lufs() {
        if !outcome.before.integrated_is_measurable() {
            return Err(WavExportError::Loudness(
                "母带是静音（响度测不出），任何增益都够不到目标".to_owned(),
            ));
        }
        if outcome.bound == GainBound::LoudnessTarget {
            if !outcome.after.integrated_is_measurable() {
                return Err(WavExportError::Loudness(
                    "归一化后响度仍测不出来，拒绝写出".to_owned(),
                ));
            }
            if (outcome.after.integrated_lufs - target).abs() > LOUDNESS_TARGET_TOLERANCE_LU {
                return Err(WavExportError::Loudness(format!(
                    "归一化后响度 {:.1} LUFS，仍偏离目标 {target:.1} LUFS 超过容差 {LOUDNESS_TARGET_TOLERANCE_LU} LU",
                    outcome.after.integrated_lufs
                )));
            }
        }
    }
    for (pair, (&l, &r)) in samples
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(left.iter().zip(right.iter()))
    {
        pair[0] = l;
        pair[1] = r;
    }
    *digest = hex_digest(&RenderOutput::digest_of(samples));
    let after_metrics = (
        outcome
            .after
            .true_peak_dbtp
            .is_finite()
            .then_some(outcome.after.true_peak_dbtp),
        outcome
            .after
            .integrated_lufs
            .is_finite()
            .then_some(outcome.after.integrated_lufs),
        outcome
            .after
            .loudness_range_lu
            .filter(|value| value.is_finite()),
    );
    Ok((
        WavLoudnessReport::from_preset_and_outcome(preset, &outcome),
        after_metrics,
    ))
}

/// 导出文件**字节**的 SHA256（小写十六进制，64 KiB 流式读取）。读不到文件 ⇒ `None`（⛔ 不编摘要）。
fn file_sha256_hex(path: &std::path::Path) -> Option<String> {
    use sha2::Digest;
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return None,
        }
    }
    let digest = hasher.finalize();
    let mut text = String::with_capacity(64);
    for byte in digest.iter() {
        use core::fmt::Write;
        let _ = write!(text, "{byte:02x}");
    }
    Some(text)
}

/// `RenderOutput::digest`（`[u8; 32]`）→ 小写十六进制（与 `render_core` 同款编码）。
#[must_use]
fn hex_digest(digest: &[u8; 32]) -> String {
    let mut text = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use core::fmt::Write;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// ⭐ `#226`：削波时建议的 **trim 量**（dB；负值 = 减，`0.0` = 不需要减）。
#[must_use]
fn suggested_trim_db(basis_db: f32) -> f32 {
    if !basis_db.is_finite() || basis_db <= 0.0 {
        return 0.0;
    }
    let trimmed = (basis_db * 2.0).ceil() / 2.0;
    if trimmed <= 0.0 { 0.0 } else { -trimmed }
}

/// 会被 24-bit 量化器钳住的样本数（`|sample| > 1.0`；口径逐字同 MCP）。
#[must_use]
fn clipped_sample_count(samples: &[f32]) -> u64 {
    samples
        .iter()
        .filter(|sample| sample.is_finite() && sample.abs() > 1.0)
        .count() as u64
}

/// 样本峰值（`max |sample|`；非有限样本忽略）。
#[must_use]
fn sample_peak(samples: &[f32]) -> f32 {
    let mut peak = 0.0_f32;
    for sample in samples {
        if sample.is_finite() {
            peak = peak.max(sample.abs());
        }
    }
    peak
}

/// 一次只读母带测量的三个可显示读数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WavMeasurement {
    /// 真峰值（dBTP；16× 多相过采样）。
    pub true_peak_dbtp: Option<f32>,
    /// 门限积分响度（LUFS；BS.1770，400 ms 门限块）。
    pub integrated_lufs: Option<f32>,
    /// 响度范围（LU；3 s 短时窗口，−20 LU 相对门限）。
    pub loudness_range_lu: Option<f32>,
}

/// 对交错 `f32` 样本做**只读**母带测量（可取消，避免导出后期 80–93% 无法响应取消）。
#[must_use]
pub fn measure_master_samples_cancellable(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Option<WavMeasurement> {
    let channels = channels.max(1);
    let frames = samples.len() / channels;
    if frames == 0 {
        return None;
    }
    let master = if channels == 2 {
        yeban_render::mastering::measure_master_interleaved_cancellable_at(
            sample_rate,
            &samples[..frames * 2],
            yeban_render::mastering::MASTERING_TRUE_PEAK_OVERSAMPLING,
            cancel,
        )?
    } else {
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for frame in 0..frames {
            let base = frame * channels;
            left.push(samples[base]);
            right.push(if channels >= 2 {
                samples[base + 1]
            } else {
                samples[base]
            });
        }
        yeban_render::mastering::measure_master_cancellable(sample_rate, &left, &right, cancel)?
    };
    Some(WavMeasurement {
        true_peak_dbtp: master
            .true_peak_dbtp
            .is_finite()
            .then_some(master.true_peak_dbtp),
        integrated_lufs: master
            .integrated_lufs
            .is_finite()
            .then_some(master.integrated_lufs),
        loudness_range_lu: master.loudness_range_lu.filter(|value| value.is_finite()),
    })
}

/// 对交错 `f32` 样本做**只读**母带测量。
#[must_use]
pub fn measure_master_samples(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
) -> Option<WavMeasurement> {
    measure_master_samples_cancellable(samples, channels, sample_rate, None)
}

/// 真峰值（dBTP）：与 MCP **同一个**测量实现（`yeban-render::mastering::measure_master`，
#[must_use]
fn measure_master_metrics_cancellable(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Option<f32>, Option<f32>, Option<f32>) {
    measure_master_samples_cancellable(samples, channels, sample_rate, cancel).map_or(
        (None, None, None),
        |measurement| {
            (
                measurement.true_peak_dbtp,
                measurement.integrated_lufs,
                measurement.loudness_range_lu,
            )
        },
    )
}

#[allow(dead_code)]
#[must_use]
fn measure_master_metrics(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
) -> (Option<f32>, Option<f32>, Option<f32>) {
    measure_master_metrics_cancellable(samples, channels, sample_rate, None)
}

/// 导出失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WavExportError {
    /// 渲染计划编译或执行失败（图不自洽 / 端点缺失 / 选项非法 ……）。
    Render(String),
    /// WAV 写出失败（含"拒绝时不落字节"的那类拒绝）。
    Write(String),
    /// 报告阶段读取文件元数据失败。
    Io(String),
    /// 请求了 0 帧（没有可导出的内容）。
    Empty(String),
    /// 引擎装载失败（快照投影 / `arm_from_snapshot`；例如工程没有主总线 ⇒ `NoMasterBus`）。
    Engine(String),
    /// ⭐ **模型 SFZ 链条解码失败**（任务单 `#79`）：`TrackV3.sampler` 指到的 SFZ 文件
    Sfz(String),
    /// ⭐ **响度归一化失败**（`--loudness-target` / `--true-peak-ceiling`）：
    Loudness(String),
    /// 调用方在渲染／量化／落盘前取消了导出；目标文件**一位不动**。
    Cancelled,
    /// The export target already exists under the create-only policy.
    TargetExists {
        /// The target that would have been replaced.
        path: PathBuf,
    },
    /// 目标路径加上同目录临时文件名后超出 Windows 传统 `MAX_PATH`。
    PathTooLong {
        /// 调用方给的目标路径（用户可见的落点）。
        target: PathBuf,
        /// 实际要打开的临时路径（比目标多出临时名后缀）。
        temporary: PathBuf,
        /// 临时路径按 Windows 口径计的 UTF-16 单元数。
        utf16_units: usize,
        /// 生效上限（259，不含结尾 NUL）。
        max_utf16_units: usize,
    },
    /// ⭐ **插件装载／激活失败**（T-FIX-338）：路径门、宿主加载、状态恢复、
    Plugin(String),
    /// ⭐ `T-FIX-2016544`（裁决 3621 F-03）：位深 × 容器组合不受支持
    /// （当前只有 `32f` + `FLAC`）。请求被**响亮拒绝**，目标文件一位不动。
    BitDepthNotSupported {
        /// 请求的容器。
        container: ExportContainer,
        /// 请求的位深。
        bit_depth: BitDepth,
    },
    /// 导出率和工程率不同，无法按请求速率正确解释引擎生成的帧。
    SampleRateMismatch {
        /// 请求的 WAV 采样率（Hz）。
        requested: u32,
        /// 当前工程的采样率（Hz）。
        project: u32,
    },
    /// T-FIX-2021407：目标文件名在目标平台上非法（Windows 非法字符/保留名/
    /// 尾随点空格等）。渲染与落盘前响亮拒绝，零残留；绝不先建临时文件再失败
    /// （冒号会被 NTFS 解释为备用数据流，留下 0 B 主文件与 ADS 临时 WAV）。
    InvalidFileName {
        /// 调用方给的目标路径（用户可见的落点）。
        path: PathBuf,
        /// 具体违反哪条文件名规则（人读）。
        reason: String,
    },
}

impl WavExportError {
    /// T-FIX-1147：与 MCP 冻结错误码同词汇的稳定码（⛔ 不是 Rust 变体名）。
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Render(_) | Self::Engine(_) => "RENDER_FAILED",
            Self::Write(_) | Self::Io(_) => "IO_ERROR",
            Self::TargetExists { .. } => "CONFLICT",
            Self::Empty(_)
            | Self::Sfz(_)
            | Self::Loudness(_)
            | Self::Plugin(_)
            | Self::PathTooLong { .. }
            | Self::BitDepthNotSupported { .. }
            | Self::InvalidFileName { .. }
            | Self::SampleRateMismatch { .. } => "INVALID_PARAMETER_RANGE",
            Self::Cancelled => "CANCELLED",
        }
    }
}

impl WavExportError {
    /// T-FIX-2020684：GUI 导出错误按当前 locale 输出（CLI/MCP 仍走 `Display`）。
    /// 非中文界面不得残留中文：动态细节里的 WavError 落盘文本按词表重排，
    /// 未登记的未知中文细节响亮回退到本地化占位，不冒充已本地化。
    #[must_use]
    pub fn message_in(&self, lang: crate::cli::Language) -> String {
        use crate::i18n::{localize_export_detail_in, tr_in, trf_in};
        let detail = |text: &str| localize_export_detail_in(lang, text);
        match self {
            Self::Render(reason) => trf_in(lang, "渲染失败: {}", &[detail(reason)]),
            Self::Write(reason) => trf_in(lang, "写出 WAV 失败: {}", &[detail(reason)]),
            Self::Io(reason) => trf_in(lang, "读取导出结果失败: {}", &[detail(reason)]),
            Self::Empty(reason) => trf_in(lang, "没有可导出的内容: {}", &[detail(reason)]),
            Self::Engine(reason) => trf_in(lang, "引擎装载失败: {}", &[detail(reason)]),
            Self::Sfz(reason) => trf_in(lang, "SFZ 解码失败: {}", &[detail(reason)]),
            Self::Loudness(reason) => trf_in(lang, "响度归一化失败: {}", &[detail(reason)]),
            Self::Plugin(reason) => detail(reason),
            Self::BitDepthNotSupported {
                container,
                bit_depth,
            } => {
                let bits = match bit_depth {
                    BitDepth::Int16 => tr_in(lang, "16 位"),
                    BitDepth::Int24 => tr_in(lang, "24 位"),
                    BitDepth::Float32 => "32f".to_owned(),
                };
                trf_in(
                    lang,
                    "导出被拒绝：{} 只接受 16 / 24 位整数 PCM，不写 {}；请改选 16 / 24 位，或把容器换成 WAV / BW64 —— 本程序不会把它悄悄降成 16 位写进 {}。",
                    &[
                        container.name().to_owned(),
                        bits,
                        container.name().to_owned(),
                    ],
                )
            }
            Self::SampleRateMismatch { requested, project } => trf_in(
                lang,
                "导出采样率 {} Hz 与工程采样率 {} Hz 不一致。请按工程率 {} Hz 导出；如需其他采样率，新建工程时在启动选择器里选定，当前工程的采样率不可改。",
                &[
                    requested.to_string(),
                    project.to_string(),
                    project.to_string(),
                ],
            ),
            Self::InvalidFileName { path, reason } => trf_in(
                lang,
                "导出被拒绝：目标文件名 `{}` 不合法（{}）。请更换文件名后重试 —— 未写出任何字节，也没有留下临时文件。",
                &[path.display().to_string(), detail(reason)],
            ),
            Self::Cancelled => tr_in(lang, "导出已取消（目标文件未改动）"),
            Self::TargetExists { path } => trf_in(
                lang,
                "导出目标已存在：{}。请更换文件名或路径。",
                &[path.display().to_string()],
            ),
            Self::PathTooLong {
                target,
                temporary,
                utf16_units,
                max_utf16_units,
            } => trf_in(
                lang,
                "路径过长：导出目标 `{}` 加上临时文件名后为 `{}`，共 {} 个 UTF-16 单元，超过 Windows MAX_PATH 上限 {}（不含结尾 NUL）。已在渲染前拒绝，未写出任何字节；请缩短目录或文件名后重试。",
                &[
                    target.display().to_string(),
                    temporary.display().to_string(),
                    utf16_units.to_string(),
                    max_utf16_units.to_string(),
                ],
            ),
        }
    }
}

impl core::fmt::Display for WavExportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Render(reason) => write!(formatter, "渲染失败: {reason}"),
            Self::Write(reason) => write!(formatter, "写出 WAV 失败: {reason}"),
            Self::Io(reason) => write!(formatter, "读取导出结果失败: {reason}"),
            Self::Empty(reason) => write!(formatter, "没有可导出的内容: {reason}"),
            Self::Engine(reason) => write!(formatter, "引擎装载失败: {reason}"),
            Self::Sfz(reason) => write!(formatter, "SFZ 解码失败: {reason}"),
            Self::Loudness(reason) => write!(formatter, "响度归一化失败: {reason}"),
            Self::Plugin(reason) => write!(formatter, "{reason}"),
            Self::BitDepthNotSupported {
                container,
                bit_depth,
            } => write!(
                formatter,
                "导出被拒绝：{} 只接受 16 / 24 位整数 PCM，不写 {}；\
                 请改选 16 / 24 位，或把容器换成 WAV / BW64 —— \
                 本程序不会把它悄悄降成 16 位写进 {}。",
                container.name(),
                match bit_depth {
                    BitDepth::Int16 => "16 位",
                    BitDepth::Int24 => "24 位",
                    BitDepth::Float32 => "32f",
                },
                container.name()
            ),
            Self::SampleRateMismatch { requested, project } => write!(
                formatter,
                "导出采样率 {requested} Hz 与工程采样率 {project} Hz 不一致。请按工程率 {project} Hz 导出；如需其他采样率，新建工程时在启动选择器里选定，当前工程的采样率不可改。"
            ),
            Self::InvalidFileName { path, reason } => write!(
                formatter,
                "导出被拒绝：目标文件名 `{}` 不合法（{reason}）。请更换文件名后重试 —— \
                 未写出任何字节，也没有留下临时文件。",
                path.display()
            ),
            Self::Cancelled => formatter.write_str("导出已取消（目标文件未改动）"),
            Self::TargetExists { path } => {
                write!(
                    formatter,
                    "{}",
                    crate::trf!("导出目标已存在：{}。请更换文件名或路径。", path.display())
                )
            }
            Self::PathTooLong {
                target,
                temporary,
                utf16_units,
                max_utf16_units,
            } => write!(
                formatter,
                "{}",
                crate::trf!(
                    "路径过长：导出目标 `{}` 加上临时文件名后为 `{}`，共 {} 个 UTF-16 单元，超过 Windows MAX_PATH 上限 {}（不含结尾 NUL）。已在渲染前拒绝，未写出任何字节；请缩短目录或文件名后重试。",
                    target.display(),
                    temporary.display(),
                    utf16_units,
                    max_utf16_units
                )
            ),
        }
    }
}

impl core::error::Error for WavExportError {}

/// 把渲染层的发布错误翻成导出层的稳定错误（PathTooLong 保留结构化字段）。
fn map_wav_publish_error(error: WavPublishError) -> WavExportError {
    match error {
        WavPublishError::TargetExists { path } => WavExportError::TargetExists { path },
        WavPublishError::Write(WavError::Cancelled) => WavExportError::Cancelled,
        WavPublishError::Write(WavError::PathTooLong {
            target,
            temporary,
            utf16_units,
            max_utf16_units,
        }) => WavExportError::PathTooLong {
            target,
            temporary,
            utf16_units,
            max_utf16_units,
        },
        WavPublishError::Write(other) => WavExportError::Write(other.to_string()),
    }
}

impl From<yeban_render::engine_source::EngineSourceError> for WavExportError {
    fn from(error: yeban_render::engine_source::EngineSourceError) -> Self {
        Self::Engine(error.message().to_owned())
    }
}

/// **最小音源**：按音符起止发出廉价方波（首尾各 64 帧线性包络），相位由**整数帧号**派生。
pub(crate) struct NoteToneSource {
    /// `(绝对起始帧, 结束帧, 2 * freq / sample_rate, 幅度)`，按起始帧升序。
    notes: Vec<(u64, u64, f64, f32)>,
    /// 扫描线游标：指向 `notes` 中尚未进入 `active` 的下一条音符。
    next_note: usize,
    /// 当前块内正在发声的音符子集（保持 `notes` 原始升序，100% 逐位一致）。
    active: Vec<(u64, u64, f64, f32)>,
    /// 上次渲染的起始帧，用于识别乱序调用并自动重置扫描线。
    last_block_start: u64,
    /// ⭐ **引擎层的轨增益门**（可闻门 ＝ 静音/独奏 × 推子；默认 **`1.0`＝单位增益**）。
    track_gain: f32,
    /// ⭐ **轨声相**（`(左, 右)`；默认 **`(1.0, 1.0)`＝居中**，`#251`）。
    pan: (f32, f32),
}

/// 首尾包络长度（帧）：避免方波起止的爆音。
const TONE_FADE_FRAMES: u64 = 64;

impl NoteToneSource {
    /// 从一条轨道的全部片段收集音符（绝对帧 = 片段起点 ＋ 音符起点，960 PPQ 换算）。
    pub(crate) fn from_track(
        project: &YebanProjectV1,
        track_id: EntityId,
        sample_rate: u32,
    ) -> Self {
        let mut notes = Vec::new();
        let tempo = project.tempo();
        if let Some(track) = project.tracks.get(&track_id) {
            for placement in track.clips.values() {
                let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
                let map = some_or_continue!(entry.content.notes());
                for note in map.values() {
                    let start_tick = placement.start_tick.saturating_add(note.start_tick);
                    let end_tick = start_tick.saturating_add(note.duration_ticks.max(1));
                    let start = tempo
                        .frames_at_tick(start_tick, yeban_model::PPQ, sample_rate)
                        .unwrap_or(0);
                    let end = tempo
                        .frames_at_tick(end_tick, yeban_model::PPQ, sample_rate)
                        .unwrap_or(0)
                        .max(start.saturating_add(1));
                    let (start, end) =
                        shift_note_span(start, end, placement.offset_samples.unwrap_or(0));
                    let frequency =
                        440.0_f64 * libm::pow(2.0, (f64::from(note.pitch) - 69.0) / 12.0);
                    let phase_step = frequency / (sample_rate as f64) * 2.0;
                    let amp = (f32::from(note.velocity) / 127.0) * 0.2;
                    notes.push((start, end, phase_step, amp));
                }
            }
        }
        notes.sort_unstable_by_key(|n| n.0);
        Self {
            notes,
            next_note: 0,
            active: Vec::new(),
            last_block_start: 0,
            track_gain: 1.0,
            pan: (1.0, 1.0),
        }
    }

    /// ⭐ 写入**引擎层的轨增益门**（推子 × 静音/独奏；构造期一次）。
    #[must_use]
    pub(crate) const fn with_track_gain(mut self, track_gain: f32) -> Self {
        self.track_gain = track_gain;
        self
    }

    /// ⭐ 本源的**轨增益门**（与力度无关：可闻门 × 推子）。
    #[must_use]
    pub(crate) const fn track_gain(&self) -> f32 {
        self.track_gain
    }

    /// ⭐ 写入**轨声相**（`(左, 右)`；构造期一次，`#251`）。
    #[must_use]
    pub(crate) const fn with_pan(mut self, pan: (f32, f32)) -> Self {
        self.pan = pan;
        self
    }

    /// 按块更新扫描线活跃音符集合（O(活跃声部 + 新进音符)，100% 保持原升序叠加顺序）。
    fn prepare_active_for_block(&mut self, block_start: u64, block_end: u64) {
        if block_start < self.last_block_start {
            self.active.clear();
            self.next_note = 0;
        }
        self.last_block_start = block_start;
        self.active.retain(|n| n.1 > block_start);
        while self.next_note < self.notes.len() && self.notes[self.next_note].0 < block_end {
            let note = self.notes[self.next_note];
            if note.1 > block_start {
                self.active.push(note);
            }
            self.next_note += 1;
        }
    }

    /// 该帧上所有活跃音符之和（`[-1, 1]` 之外的削波交给渲染层的母线）。
    #[inline]
    fn sample_active_at(&self, frame: u64) -> f32 {
        let mut value = 0.0_f32;
        for &(start, end, phase_step, amp) in &self.active {
            if frame < start || frame >= end {
                continue;
            }
            let offset = frame - start;
            let half_cycles = (offset as f64 * phase_step) as u64;
            let square = if half_cycles.is_multiple_of(2) {
                1.0_f32
            } else {
                -1.0_f32
            };
            let fade_in = offset.min(TONE_FADE_FRAMES) as f32 / TONE_FADE_FRAMES as f32;
            let fade_out = (end - frame).min(TONE_FADE_FRAMES) as f32 / TONE_FADE_FRAMES as f32;
            value += square * fade_in.min(fade_out) * amp;
        }
        value
    }
}

impl AudioSource for NoteToneSource {
    /// ⭐ 第五份报告 B-1（app 侧补齐）：冷启动定位 —— 起点在 `frame`
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.notes.retain(|(start, ..)| *start >= frame);
        self.active.clear();
        self.next_note = 0;
        self.last_block_start = frame;
        Ok(())
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        out.fill(0.0);
        let channels = context.channels.max(1);
        let frames = context.frames.min(out.len() / channels);
        let block_start = context.first_frame;
        let block_end = block_start.saturating_add(frames as u64);
        self.prepare_active_for_block(block_start, block_end);
        if self.active.is_empty() {
            return Ok(());
        }
        let track_gain = self.track_gain();
        let (gain_l, gain_r) = self.pan;
        for index in 0..frames {
            let frame = block_start + index as u64;
            let mut value = self.sample_active_at(frame);
            if track_gain != 1.0 {
                value *= track_gain;
            }
            let base = index * channels;
            if gain_l == 1.0 && gain_r == 1.0 {
                for channel in 0..channels {
                    out[base + channel] += value;
                }
            } else {
                out[base] += value * gain_l;
                if channels > 1 {
                    out[base + 1] += value * gain_r;
                }
            }
        }
        Ok(())
    }
}

/// 片段采样偏移（`ClipPlacement.offset_samples`）：**帧换算之后**加，起点夹到 0，
fn shift_note_span(start: u64, end: u64, offset_samples: i32) -> (u64, u64) {
    let duration = end.saturating_sub(start);
    let shifted = (i128::from(start) + i128::from(offset_samples)).max(0);
    let start = u64::try_from(shifted).unwrap_or(u64::MAX);
    (start, start.saturating_add(duration))
}

/// 一条轨道的音符，按 **960 PPQ ＋ `tempo_map` 分段速度**换算成
#[allow(dead_code)] // 集成测试仍走这个无 `Result` 的薄壳；生产走带容量上限的 `_checked`。
pub(crate) fn track_notes_in_frames(
    project: &YebanProjectV1,
    track_id: EntityId,
    sample_rate: u32,
) -> Vec<(u64, u64, u8, u8)> {
    track_notes_in_frames_checked(project, track_id, sample_rate)
        .unwrap_or_else(|error| panic!("测试夹具不得触发有界展开失败: {error}"))
}

/// 与 [`track_notes_in_frames`] 同一份排程，但循环展开受
pub(crate) fn track_notes_in_frames_checked(
    project: &YebanProjectV1,
    track_id: EntityId,
    sample_rate: u32,
) -> Result<Vec<(u64, u64, u8, u8)>, WavExportError> {
    let mut notes = Vec::new();
    let tempo = project.tempo();
    if let Some(track) = project.tracks.get(&track_id) {
        if !project.track_is_audible(track_id) {
            return Ok(notes);
        }
        for placement in track.clips.values() {
            if !project.placement_is_audible(placement) {
                continue;
            }
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
            let map = some_or_continue!(entry.content.notes());
            for note in map.values() {
                if !note.triggers(project.rng_seed) {
                    continue;
                }
                let micro = i64::from(note.micro_timing_ticks.unwrap_or(0));
                let ratchet = u64::from(note.ratchet.unwrap_or(1).clamp(1, 16));
                let remaining = yeban_model::loop_plan::MAX_MATERIALIZED_NOTE_COPIES
                    .saturating_sub(notes.len())
                    / usize::try_from(ratchet).unwrap_or(1);
                let offset_samples = placement.offset_samples.unwrap_or(0);
                let (emitted, omitted) = placement.for_each_note_copy_limited(
                    note.start_tick,
                    note.duration_ticks,
                    remaining,
                    |copy_start, copy_duration| {
                        let step = (copy_duration / ratchet).max(1);
                        let base_tick = placement.start_tick.saturating_add(copy_start);
                        for pulse in 0..ratchet {
                            let start_tick = base_tick.saturating_add(pulse.saturating_mul(step));
                            let shifted = i128::from(start_tick) + i128::from(micro);
                            let clamped = if shifted <= 0 {
                                0
                            } else {
                                u64::try_from(shifted).unwrap_or(u64::MAX)
                            };
                            let start = tempo
                                .frames_at_tick(clamped, yeban_model::PPQ, sample_rate)
                                .unwrap_or(0);
                            let end = tempo
                                .frames_at_tick(
                                    clamped.saturating_add(step),
                                    yeban_model::PPQ,
                                    sample_rate,
                                )
                                .unwrap_or(0)
                                .max(start.saturating_add(1));
                            let (start, end) = shift_note_span(start, end, offset_samples);
                            notes.push((
                                start,
                                end.saturating_sub(start),
                                note.pitch,
                                note.velocity,
                            ));
                        }
                    },
                );
                if omitted > 0 {
                    return Err(WavExportError::Render(format!(
                        "{}",
                        yeban_model::ModelError::LoopExpansionTooLarge {
                            copies: emitted + omitted,
                            limit: yeban_model::loop_plan::MAX_MATERIALIZED_NOTE_COPIES,
                        },
                    )));
                }
            }
        }
    }
    notes.sort_unstable();
    Ok(notes)
}

/// WAV 导出百分比（纯函数；T-FIX-2006354）。
#[must_use]
pub fn wav_export_percent(processed: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    let percent = (u128::from(processed) * 100 / u128::from(total)).min(100);
    Some(u8::try_from(percent).unwrap_or(100))
}

/// WAV 导出渲染进度共享状态（T-FIX-2006354）。
#[derive(Debug, Default)]
pub struct WavRenderProgress {
    processed: std::sync::atomic::AtomicU64,
    total: std::sync::atomic::AtomicU64,
}

impl WavRenderProgress {
    /// 新建一个零进度（总量未知）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次上报（高水位：只升不降）。
    pub fn report(&self, processed: u64, total: u64) {
        self.processed
            .fetch_max(processed, std::sync::atomic::Ordering::SeqCst);
        self.total
            .fetch_max(total, std::sync::atomic::Ordering::SeqCst);
    }

    /// 当前百分比；总量未知/为零时为 `None`。
    #[must_use]
    pub fn percent(&self) -> Option<u8> {
        let total = self.total.load(std::sync::atomic::Ordering::SeqCst);
        wav_export_percent(
            self.processed.load(std::sync::atomic::Ordering::SeqCst),
            if total == 0 { None } else { Some(total) },
        )
    }

    /// 已处理帧数的高水位。
    #[must_use]
    pub fn processed(&self) -> u64 {
        self.processed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 总帧数的高水位；0 表示尚未上报。
    #[must_use]
    pub fn total(&self) -> u64 {
        self.total.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn wav_export_cancelled(cancel: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>) -> bool {
    cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
}

/// 把工程离线渲染成 WAV（**先全量渲染与量化，最后一步才落盘**）。
pub fn export_wav(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
) -> Result<WavExportReport, WavExportError> {
    export_wav_with_sfz(project, path, options, None)
}

/// 与 [`export_wav`] 相同，但可以指定一份**已装载的 SFZ 乐器**（`--sfz <path>` 的接线）。
pub fn export_wav_with_sfz(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
    sfz: Option<std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>>,
) -> Result<WavExportReport, WavExportError> {
    export_wav_with_sfz_file(project, path, options, sfz.map(|i| (i, None)))
}

/// 与 [`export_wav_with_sfz`] 相同，但可同时给出 **SFZ 文件路径** ⇒ `sample=` 会被**真读**。
pub fn export_wav_with_sfz_file(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
) -> Result<WavExportReport, WavExportError> {
    export_wav_with_sfz_file_and_assets(project, path, options, sfz, &[])
}

/// 与 [`export_wav_with_sfz_file`] 相同，但**带上归档资产池** ⇒ `ClipContent::Audio`
pub fn export_wav_with_sfz_file_and_assets(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
) -> Result<WavExportReport, WavExportError> {
    export_wav_with_sfz_file_and_assets_under(project, path, options, sfz, assets, None)
}

/// 与 [`export_wav_with_sfz_file_and_assets`] 相同，但**知道工程文件所在目录**
pub fn export_wav_with_sfz_file_and_assets_under(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
) -> Result<WavExportReport, WavExportError> {
    export_wav_with_sfz_file_and_assets_under_cancellable(
        project,
        path,
        options,
        sfz,
        assets,
        project_dir,
        None,
    )
}

/// 与 [`export_wav_with_sfz_file_and_assets_under`] 相同，但带取消令牌：
pub fn export_wav_with_sfz_file_and_assets_under_cancellable(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<WavExportReport, WavExportError> {
    export_wav_with_sfz_file_and_assets_to_target(
        project,
        WavWriteTarget::Replace(path),
        options,
        sfz,
        assets,
        project_dir,
        cancel,
    )
}

/// T-FIX-2005429：导出**旁通**主输出静音。主总线 `mute` 只用于监听
#[must_use]
pub fn unmute_master_for_export(project: &YebanProjectV1) -> Option<YebanProjectV1> {
    let muted = project
        .tracks
        .get(&project.master_bus_track_id)
        .is_some_and(|master| master.mute);
    if !muted {
        return None;
    }
    let mut export_project = project.clone();
    if let Some(master) = export_project
        .tracks
        .get_mut(&export_project.master_bus_track_id)
    {
        master.mute = false;
    }
    Some(export_project)
}

/// Render a WAV with archive assets, cancellation and an explicit output policy.
pub fn export_wav_with_sfz_file_and_assets_to_target(
    project: &YebanProjectV1,
    target: WavWriteTarget<'_>,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<WavExportReport, WavExportError> {
    if options.frames == 0 {
        return Err(WavExportError::Empty("请求的帧数为 0".to_owned()));
    }
    ensure_export_frames(options.frames)?;
    // T-FIX-2019491：后缀/容器一致性只判定一次，返回值即落盘容器。
    ensure_export_file_name_valid(target.path())?;
    let planned_container = planned_export_container(target.path(), options.container)?;
    let unmuted = unmute_master_for_export(project);
    let project: &YebanProjectV1 = unmuted.as_ref().unwrap_or(project);
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let project_rate = project.sample_rate().hz();
    if options.sample_rate != project_rate {
        return Err(WavExportError::SampleRateMismatch {
            requested: options.sample_rate,
            project: project_rate,
        });
    }
    let path = target.path();
    if let WavWriteTarget::CreateNew(_) = target {
        match path.symlink_metadata() {
            Ok(_) => {
                return Err(WavExportError::TargetExists {
                    path: path.to_path_buf(),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(WavExportError::Write(format!(
                    "无法检查导出目标 `{}`：{error}",
                    path.display()
                )));
            }
        }
    }
    if planned_container == ExportContainer::Wav {
        preflight_wav_target(target).map_err(map_wav_publish_error)?;
    }
    let rendered = crate::render_core::render_project_f32_with_assets_under_cancellable(
        project,
        options,
        sfz,
        assets,
        project_dir,
        cancel.clone(),
    )?;
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let (mut samples, frames, source_label, mut digest) = (
        rendered.samples,
        rendered.frames,
        rendered.source_label,
        rendered.digest,
    );
    let (loudness_report, precomputed_metrics) = match options.loudness {
        None => (None, None),
        Some(preset) => {
            let (report, metrics) = apply_loudness_preset(
                &mut samples,
                &mut digest,
                options.channels,
                options.sample_rate,
                &preset,
            )?;
            (Some(report), Some(metrics))
        }
    };
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let clipped_samples = clipped_sample_count(&samples);
    let (true_peak_dbtp, integrated_lufs, loudness_range_lu) =
        precomputed_metrics.unwrap_or_else(|| {
            measure_master_metrics_cancellable(
                &samples,
                options.channels,
                options.sample_rate,
                cancel.as_deref(),
            )
        });
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let headroom_db = true_peak_dbtp.map(|peak| -peak);
    let trim_basis = if true_peak_dbtp.is_some() {
        "truePeakDbtp"
    } else {
        "samplePeakDbfs"
    };
    let trim_basis_db = true_peak_dbtp.unwrap_or_else(|| dbfs(sample_peak(&samples)));
    let suggested_trim = suggested_trim_db(trim_basis_db);
    let loudest_source = rendered
        .source_peaks
        .iter()
        .filter(|(_, peak)| *peak > 0.0)
        .max_by(|(left_node, left_peak), (right_node, right_peak)| {
            left_peak.total_cmp(right_peak).then_with(|| {
                right_node
                    .to_canonical_string()
                    .cmp(&left_node.to_canonical_string())
            })
        })
        .and_then(|(track_id, peak)| {
            let track = project.tracks.get(track_id)?;
            let peak_dbfs = Some(dbfs(*peak));
            Some(WavLoudestSource {
                node: *track_id,
                track: track.name.clone(),
                peak: *peak,
                peak_dbfs,
                suggested_source_trim_db: peak_dbfs.map(suggested_trim_db),
            })
        });
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let overwritten =
        matches!(target, WavWriteTarget::Replace(_)) && path.symlink_metadata().is_ok();
    let adm: Option<AdmMetadata> = None;
    let written = write_interleaved_wav_to_target_with_adm(
        target,
        &samples,
        u16::try_from(options.channels).unwrap_or(u16::MAX),
        options.sample_rate,
        options.seed,
        options.bit_depth,
        planned_container,
        adm.as_ref(),
    )?;
    let bytes = written.bytes;
    let bits = written.bits;
    let durability_warning = written.durability_warning;
    let streamed_sha256 = written.sha256;
    let lossy_decoded = with_lossy_deltas(written.lossy_decoded, true_peak_dbtp, integrated_lufs);
    let (digest, digest_kind) = match streamed_sha256 {
        Some(raw) => (hex_digest(&raw), "file-sha256"),
        None => match file_sha256_hex(path) {
            Some(hex) => (hex, "file-sha256"),
            None => (digest, "render-output"),
        },
    };
    Ok(WavExportReport {
        path: path.to_path_buf(),
        container: planned_container.name(),
        adm_chunks: adm
            .as_ref()
            .map(AdmMetadata::chunk_names)
            .unwrap_or_default(),
        adm_note: if adm.as_ref().is_some_and(|metadata| !metadata.is_empty()) {
            "written: ADM metadata present in the BW64 header (see adm_chunks)".to_owned()
        } else {
            "not-written: no ADM metadata supplied".to_owned()
        },
        frames,
        sample_rate: options.sample_rate,
        channels: options.channels,
        bits,
        bytes,
        digest,
        digest_kind,
        source: source_label,
        audio_clips_rendered: rendered.audio_clips_rendered,
        audio_clip_spans: rendered.audio_clip_spans,
        audio_clips_skipped: rendered.audio_clips_skipped,
        source_coexistence_notes: rendered.source_coexistence_notes,
        sfz_decoded: rendered.sfz_decoded,
        sfz_fallback_sine: rendered.sfz_fallback_sine,
        clipped_samples,
        true_peak_dbtp,
        integrated_lufs,
        loudness_range_lu,
        headroom_db,
        suggested_trim_db: suggested_trim,
        trim_basis_db,
        trim_basis,
        loudest_source,
        limiter_reductions: rendered.limiter_reductions,
        durability_warning,
        loudness: loudness_report,
        plugins_executed: rendered.plugins_executed,
        plugins_not_executed: rendered.plugins_not_executed,
        render_empty: rendered.render_empty,
        overwritten,
        lossy_decoded,
    })
}

/// Computes post-encode minus pre-encode deltas on decoded lossy metrics.
fn with_lossy_deltas(
    metrics: Option<LossyDecodedMetrics>,
    pre_true_peak_dbtp: Option<f32>,
    pre_integrated_lufs: Option<f32>,
) -> Option<LossyDecodedMetrics> {
    let mut m = metrics?;
    m.peak_delta_db = match (m.true_peak_dbtp, pre_true_peak_dbtp) {
        (Some(post), Some(pre)) if post.is_finite() && pre.is_finite() => Some(post - pre),
        _ => None,
    };
    m.lufs_delta_lu = match (m.integrated_lufs, pre_integrated_lufs) {
        (Some(post), Some(pre)) if post.is_finite() && pre.is_finite() => Some(post - pre),
        _ => None,
    };
    Some(m)
}

/// GUI 导出前预检的削波阈值（真峰值，dBTP）。
pub const GUI_LOOP_CLIP_GUARD_DBTP: f32 = -0.1;

/// 一次 WAV 导出的完整执行读数。
#[derive(Clone, Debug, PartialEq)]
pub struct WavExportExecution {
    /// 落盘报告（旧接口的返回值）。
    pub report: WavExportReport,
    /// 本次真正生效的母线限制器状态（可能因预检自动从关变开）。
    pub effective_limiter: bool,
    /// `true` = 预检发现真峰值超过 [`GUI_LOOP_CLIP_GUARD_DBTP`]，本次自动打开了限制器。
    pub auto_limiter_engaged: bool,
    /// 预检（限制器改动前）测到的真峰值；`None` = 静音/测不出。
    pub preflight_true_peak_dbtp: Option<f32>,
    /// 本次导出前对同目录孤儿临时文件的清理结果（正常无遗留时为空）。
    pub orphan_temp_sweep: crate::export_temp_cleanup::ExportTempSweep,
}

/// 一次渲染尝试（样本 + 响度读数），供预检与最终落盘共用。
struct WavRenderAttempt {
    rendered: crate::render_core::RenderProjectOutput,
    loudness_report: Option<WavLoudnessReport>,
    clipped_samples: u64,
    true_peak_dbtp: Option<f32>,
    integrated_lufs: Option<f32>,
    loudness_range_lu: Option<f32>,
}

/// 渲染一段区间并量出预检读数；⛔ 不写盘。
#[allow(clippy::too_many_arguments)]
fn render_wav_attempt<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, B)],
    project_dir: Option<&Path>,
    start_frame: u64,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    progress: Option<&WavRenderProgress>,
) -> Result<WavRenderAttempt, WavExportError> {
    if options.frames == 0 {
        return Err(WavExportError::Empty("请求的帧数为 0".to_owned()));
    }
    let progress_callback;
    let progress_callback_ref: Option<&(dyn Fn(u64, u64) + Send + Sync)> = match progress {
        Some(sink) => {
            progress_callback = move |processed: u64, total: u64| sink.report(processed, total);
            Some(&progress_callback)
        }
        None => None,
    };
    let mut rendered = crate::render_core::render_project_f32_with_plans_under_cancellable(
        project,
        options,
        sfz,
        assets,
        std::collections::BTreeMap::new(),
        project_dir,
        start_frame,
        cancel.clone(),
        progress_callback_ref,
    )?;
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let (loudness_report, precomputed_metrics) = match options.loudness {
        None => (None, None),
        Some(preset) => {
            let (report, metrics) = apply_loudness_preset(
                &mut rendered.samples,
                &mut rendered.digest,
                options.channels,
                options.sample_rate,
                &preset,
            )?;
            (Some(report), Some(metrics))
        }
    };
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let clipped_samples = clipped_sample_count(&rendered.samples);
    let (true_peak_dbtp, integrated_lufs, loudness_range_lu) =
        precomputed_metrics.unwrap_or_else(|| {
            measure_master_metrics_cancellable(
                &rendered.samples,
                options.channels,
                options.sample_rate,
                cancel.as_deref(),
            )
        });
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    Ok(WavRenderAttempt {
        rendered,
        loudness_report,
        clipped_samples,
        true_peak_dbtp,
        integrated_lufs,
        loudness_range_lu,
    })
}

/// 与 [`export_wav_with_sfz_file_and_assets_under`] 相同，但支持**区间起点**与
#[allow(clippy::too_many_arguments)]
pub fn export_wav_with_sfz_file_and_assets_under_range(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
    start_frame: u64,
    auto_limiter_if_hot: bool,
) -> Result<WavExportExecution, WavExportError> {
    export_wav_with_sfz_file_and_assets_under_range_cancellable(
        project,
        path,
        options,
        sfz,
        assets,
        project_dir,
        start_frame,
        auto_limiter_if_hot,
        None,
    )
}

/// 与 [`export_wav_with_sfz_file_and_assets_under_range`] 相同，但额外接受取消令牌；
#[allow(clippy::too_many_arguments)]
pub fn export_wav_with_sfz_file_and_assets_under_range_cancellable(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
    start_frame: u64,
    auto_limiter_if_hot: bool,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<WavExportExecution, WavExportError> {
    export_wav_with_sfz_file_and_assets_to_target_range_cancellable(
        project,
        WavWriteTarget::Replace(path),
        options,
        sfz,
        assets,
        project_dir,
        start_frame,
        auto_limiter_if_hot,
        cancel,
    )
}

/// 与 [`export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm`] 相同，
#[allow(clippy::too_many_arguments)]
pub fn export_wav_with_sfz_file_and_assets_to_target_range_cancellable(
    project: &YebanProjectV1,
    target: WavWriteTarget<'_>,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
    start_frame: u64,
    auto_limiter_if_hot: bool,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<WavExportExecution, WavExportError> {
    export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
        project,
        target,
        options,
        sfz,
        assets,
        project_dir,
        start_frame,
        auto_limiter_if_hot,
        cancel,
        None,
        None,
    )
}

/// Bounded 1-entry cache for pre-fade, pre-limiter rendered PCM shared between
/// the export dialog's live preflight measurement and consecutive multi-format
/// exports (WAV / FLAC / MP3 / OGG) and CLI exports. Max entry size: 256 MiB.
const GUI_PCM_CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;

static GUI_PCM_CACHE: std::sync::Mutex<Option<(String, crate::render_core::RenderProjectOutput)>> =
    std::sync::Mutex::new(None);

/// Clear the cached pre-fade GUI export PCM entry.
pub fn clear_gui_pcm_cache() {
    if let Ok(mut slot) = GUI_PCM_CACHE.lock() {
        *slot = None;
    }
}

/// Read-only pre-export measurement computed from the exact render path.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportPreflightMetrics {
    /// True peak (dBTP; 16x oversampled) after optional limiter and tail fade.
    pub true_peak_dbtp: Option<f32>,
    /// Pre-limiter true peak (dBTP; 16x oversampled) before limiter engagement.
    pub pre_limiter_true_peak_dbtp: Option<f32>,
    /// Integrated loudness (LUFS; BS.1770).
    pub integrated_lufs: Option<f32>,
    /// Loudness range (LU).
    pub loudness_range_lu: Option<f32>,
    /// Whether `auto_limiter_if_hot` would engage the master bus limiter.
    pub auto_limiter_would_engage: bool,
    /// Whether the returned metrics reflect a limiter-processed preview.
    pub limiter_engaged: bool,
    /// Whether the underlying PCM was served from [`GUI_PCM_CACHE`].
    pub cache_hit: bool,
    /// 与导出成品同源的模型 SFZ 解码报告（T-FIX-2021036）：预检复用
    /// `RenderProjectOutput.sfz_decoded`，与 `WavExportReport.sfz_decoded`
    /// 及 MCP `render_master` 的缺样本披露同一份数据，不在 GUI 另扫一套。
    pub sfz_decoded: Vec<(EntityId, crate::sfz_load::SfzDecodeReport)>,
}

fn sfz_dependency_fingerprint(
    project: &YebanProjectV1,
    project_dir: Option<&Path>,
) -> Option<String> {
    use std::collections::BTreeSet;
    let mut visited = BTreeSet::new();
    let mut pending = Vec::new();
    for track in project.tracks.values() {
        let Some(sampler) = track.sampler.as_ref() else {
            continue;
        };
        let raw = Path::new(&sampler.path);
        let resolved = if raw.is_absolute() {
            raw.to_path_buf()
        } else if let Some(dir) = project_dir {
            dir.join(raw)
        } else {
            raw.to_path_buf()
        };
        if visited.insert(resolved.clone()) {
            pending.push(resolved);
        }
    }
    if pending.is_empty() {
        return Some(String::new());
    }
    const MAX_SFZ_DEP_FILES: usize = 256;
    let mut entries = Vec::new();
    while let Some(path) = pending.pop() {
        if entries.len() >= MAX_SFZ_DEP_FILES {
            return None;
        }
        let meta = std::fs::metadata(&path).ok()?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0u128, |d| d.as_nanos());
        entries.push(format!("{}:{}:{mtime}", path.display(), meta.len()));
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("sfz"))
            && meta.len() <= 2 * 1024 * 1024
        {
            let text = std::fs::read_to_string(&path).ok()?;
            let sfz_dir = path.parent().unwrap_or_else(|| Path::new(""));
            let mut default_path = String::new();
            for raw_line in text.lines() {
                let line = raw_line.split("//").next().unwrap_or("").trim();
                if let Some(rest) = line.strip_prefix("#include") {
                    let inc = rest.trim().trim_matches('"').trim_matches('\'');
                    if !inc.is_empty() {
                        let inc_path = sfz_dir.join(inc.replace('\\', "/"));
                        if visited.insert(inc_path.clone()) {
                            pending.push(inc_path);
                        }
                    }
                    continue;
                }
                if let Some(idx) = line.find("default_path=") {
                    let tail = &line[idx + "default_path=".len()..];
                    let val = tail.split_whitespace().next().unwrap_or("");
                    default_path = val.replace('\\', "/");
                }
                if let Some(idx) = line.find("sample=") {
                    let tail = &line[idx + "sample=".len()..];
                    let val = tail.split_whitespace().next().unwrap_or("");
                    if !val.is_empty() && !val.starts_with('*') {
                        let normalized = val.replace('\\', "/");
                        let sample_path = if Path::new(&normalized).is_absolute() {
                            PathBuf::from(normalized)
                        } else if default_path.is_empty() {
                            sfz_dir.join(normalized)
                        } else {
                            sfz_dir.join(&default_path).join(normalized)
                        };
                        if visited.insert(sample_path.clone()) {
                            pending.push(sample_path);
                        }
                    }
                }
            }
        }
    }
    entries.sort();
    Some(entries.join(";"))
}

fn gui_pcm_cache_key<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<&(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, B)],
    project_dir: Option<&Path>,
    start_frame: u64,
) -> Option<String> {
    let sfz_fp = sfz_dependency_fingerprint(project, project_dir)?;
    let project_json = serde_json::to_vec(project).ok()?;
    let project_hash = yeban_model::AssetHash::of_bytes(&project_json);
    let mut meta = String::with_capacity(256);
    use std::fmt::Write as _;
    let _ = write!(
        meta,
        "p={}|sfzfp={sfz_fp}|sf={}|f={}|sr={}|ch={}|sd={}|eng={}|th={:?}|dir={}|sfz={:?}:{:x}|na={}",
        project_hash.as_str(),
        start_frame,
        options.frames,
        options.sample_rate,
        options.channels,
        options.seed,
        options.use_engine_source,
        options.threads,
        project_dir.map_or("", |p| p.to_str().unwrap_or("")),
        sfz.and_then(|(_, p)| p.as_ref().and_then(|pb| pb.to_str())),
        sfz.map_or(0usize, |(arc, _)| std::sync::Arc::as_ptr(arc) as usize),
        assets.len(),
    );
    for (hash, bytes) in assets {
        let _ = write!(meta, "|{}:{}", hash.as_str(), bytes.as_ref().len());
    }
    Some(
        yeban_model::AssetHash::of_bytes(meta.as_bytes())
            .as_str()
            .to_owned(),
    )
}

#[allow(clippy::too_many_arguments)]
fn load_or_render_pre_limiter_pcm<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, B)],
    project_dir: Option<&Path>,
    start_frame: u64,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    progress_cb_ref: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<(crate::render_core::RenderProjectOutput, bool), WavExportError> {
    // T-FIX-2021309: this PCM is *pre*-limiter by contract (frames +
    // LOOKAHEAD_SAMPLES, limiter applied by the caller). Rendering with
    // options.limiter=true would apply the limiter inside render_core and
    // truncate to exactly the requested frames, so the caller's limiter then fails
    // with "compensation needs frames + 33, plan gave frames" (GUI export
    // limiter On + custom range). Normalize before cache key + render so
    // toggling the limiter reuses the same un-limited PCM.
    let options = WavExportOptions {
        limiter: false,
        ..options
    };
    let key = gui_pcm_cache_key(
        project,
        options,
        sfz.as_ref(),
        assets,
        project_dir,
        start_frame,
    );
    if let Some(ref k) = key
        && let Ok(slot) = GUI_PCM_CACHE.lock()
        && let Some((cached_key, cached_out)) = slot.as_ref()
        && cached_key == k
    {
        return Ok((cached_out.clone(), true));
    }
    let rendered = crate::render_core::render_project_f32_for_auto_limiter_check(
        project,
        options,
        sfz,
        assets,
        project_dir,
        start_frame,
        cancel,
        progress_cb_ref,
    )?;
    let byte_len = rendered
        .samples
        .len()
        .saturating_mul(std::mem::size_of::<f32>());
    if let Some(k) = key
        && byte_len <= GUI_PCM_CACHE_MAX_BYTES
        && let Ok(mut slot) = GUI_PCM_CACHE.lock()
    {
        *slot = Some((k, rendered.clone()));
    }
    Ok((rendered, false))
}

/// Measure True Peak, LUFS, and LRA for the pending export range using the same
/// pre-limiter render path as [`export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm`],
/// populating [`GUI_PCM_CACHE`] so the subsequent export reuses the rendered PCM.
#[allow(clippy::too_many_arguments)]
pub fn preflight_export_metrics<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, B)],
    project_dir: Option<&Path>,
    start_frame: u64,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<ExportPreflightMetrics, WavExportError> {
    preflight_export_metrics_with_limiter(
        project,
        options,
        sfz,
        assets,
        project_dir,
        start_frame,
        false,
        cancel,
    )
}

/// Like [`preflight_export_metrics`], but when `options.limiter` is enabled or
/// `auto_limiter_if_hot` triggers above [`GUI_LOOP_CLIP_GUARD_DBTP`], runs the
/// master bus limiter on a local copy (keeping [`GUI_PCM_CACHE`] clean pre-limiter)
/// so the reported true peak / LUFS / LRA match the actual exported file.
#[allow(clippy::too_many_arguments)]
pub fn preflight_export_metrics_with_limiter<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, B)],
    project_dir: Option<&Path>,
    start_frame: u64,
    auto_limiter_if_hot: bool,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<ExportPreflightMetrics, WavExportError> {
    if options.frames == 0 {
        return Err(WavExportError::Empty(
            "cannot preflight a zero-frame export range".to_owned(),
        ));
    }
    ensure_export_frames(options.frames)?;
    let project_rate = project.sample_rate().hz();
    if options.sample_rate != project_rate {
        return Err(WavExportError::SampleRateMismatch {
            requested: options.sample_rate,
            project: project_rate,
        });
    }
    let (rendered, cache_hit) = load_or_render_pre_limiter_pcm(
        project,
        options,
        sfz,
        assets,
        project_dir,
        start_frame,
        cancel.clone(),
        None,
    )?;
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let channels = options.channels.max(1);
    let requested_samples = usize::try_from(options.frames)
        .unwrap_or(0)
        .saturating_mul(channels);
    let needs_tail_fade = !options.exact_range
        && crate::render_core::should_apply_tail_fade(
            project,
            start_frame,
            options.frames,
            options.sample_rate,
        );
    let mut pre_samples =
        rendered.samples[..requested_samples.min(rendered.samples.len())].to_vec();
    if needs_tail_fade && pre_samples.len() == requested_samples {
        yeban_render::render::apply_tail_fade(&mut pre_samples, channels, options.sample_rate);
    }
    let (pre_tp, pre_lufs, pre_lra) = measure_master_metrics_cancellable(
        &pre_samples,
        channels,
        options.sample_rate,
        cancel.as_deref(),
    );
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let auto_limiter_would_engage = pre_tp.is_some_and(|peak| peak > GUI_LOOP_CLIP_GUARD_DBTP);
    let should_limit = options.limiter || (auto_limiter_if_hot && auto_limiter_would_engage);
    let (true_peak_dbtp, integrated_lufs, loudness_range_lu, limiter_engaged) = if should_limit {
        let mut limited = rendered.samples.clone();
        crate::render_core::apply_bus_limiter_in_place(&mut limited, channels, options.frames)?;
        if needs_tail_fade {
            yeban_render::render::apply_tail_fade(&mut limited, channels, options.sample_rate);
        }
        let (post_tp, post_lufs, post_lra) = measure_master_metrics_cancellable(
            &limited,
            channels,
            options.sample_rate,
            cancel.as_deref(),
        );
        if wav_export_cancelled(cancel.as_ref()) {
            return Err(WavExportError::Cancelled);
        }
        (post_tp, post_lufs, post_lra, true)
    } else {
        (pre_tp, pre_lufs, pre_lra, false)
    };
    Ok(ExportPreflightMetrics {
        true_peak_dbtp,
        pre_limiter_true_peak_dbtp: pre_tp,
        integrated_lufs,
        loudness_range_lu,
        auto_limiter_would_engage,
        limiter_engaged,
        cache_hit,
        sfz_decoded: rendered.sfz_decoded,
    })
}

/// 与 [`export_wav_with_sfz_file_and_assets_under_range_cancellable`] 相同，但落盘
#[allow(clippy::too_many_arguments)]
pub fn export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    target: WavWriteTarget<'_>,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, B)],
    project_dir: Option<&Path>,
    start_frame: u64,
    auto_limiter_if_hot: bool,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    adm_dir: Option<&Path>,
    progress: Option<&WavRenderProgress>,
) -> Result<WavExportExecution, WavExportError> {
    let path = target.path();
    ensure_export_frames(options.frames)?;
    // T-FIX-2019491：后缀/容器一致性只判定一次，返回值即落盘容器。
    ensure_export_file_name_valid(path)?;
    let planned_container = planned_export_container(path, options.container)?;
    if let WavWriteTarget::CreateNew(_) = target {
        match path.symlink_metadata() {
            Ok(_) => {
                return Err(WavExportError::TargetExists {
                    path: path.to_path_buf(),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(WavExportError::Write(format!(
                    "无法检查导出目标 `{}`：{error}",
                    path.display()
                )));
            }
        }
    }
    let mut options = options;
    if planned_container == ExportContainer::Wav {
        preflight_wav_target(target).map_err(map_wav_publish_error)?;
    }
    let project_rate = project.sample_rate().hz();
    if options.sample_rate != project_rate {
        return Err(WavExportError::SampleRateMismatch {
            requested: options.sample_rate,
            project: project_rate,
        });
    }
    // 写盘前先清理上次异常中断遗留的同目标临时文件；活动进程持有者保留并披露。
    let orphan_temp_sweep = crate::export_temp_cleanup::sweep_orphan_export_temps(path);
    crate::export_temp_cleanup::log_sweep(path, &orphan_temp_sweep);
    // Route all stereo/mono non-loudness exports (GUI auto-limiter, manual limiter,
    // auto-limiter-off, and CLI `--export-wav`) through `GUI_PCM_CACHE` so toggling
    // limiter or exporting multiple formats reuses pre-limiter PCM without re-rendering.
    let (attempt, preflight_true_peak_dbtp, auto_limiter_engaged) = if options.loudness.is_none()
        && options.channels <= 2
        && options.frames > 0
    {
        let progress_cb;
        let progress_cb_ref: Option<&(dyn Fn(u64, u64) + Send + Sync)> = match progress {
            Some(sink) => {
                progress_cb = move |processed: u64, total: u64| {
                    let denom = total.max(1);
                    let permille = u128::from(processed.min(denom)) * 750 / u128::from(denom);
                    sink.report(permille as u64, 1000);
                };
                Some(&progress_cb)
            }
            None => None,
        };
        let (mut rendered, cache_hit) = load_or_render_pre_limiter_pcm(
            project,
            options,
            sfz,
            assets,
            project_dir,
            start_frame,
            cancel.clone(),
            progress_cb_ref,
        )?;
        if cache_hit && let Some(sink) = progress {
            sink.report(750, 1000);
        }
        if wav_export_cancelled(cancel.as_ref()) {
            return Err(WavExportError::Cancelled);
        }
        let channels = options.channels.max(1);
        let requested_samples = usize::try_from(options.frames)
            .unwrap_or(0)
            .saturating_mul(channels);
        let needs_tail_fade = !options.exact_range
            && crate::render_core::should_apply_tail_fade(
                project,
                start_frame,
                options.frames,
                options.sample_rate,
            );
        let (preflight_tp, hot, final_tp, final_lufs, final_lra) = if options.limiter {
            rendered.limiter_reductions =
                crate::render_core::apply_bus_limiter_in_place_cancellable(
                    &mut rendered.samples,
                    channels,
                    options.frames,
                    cancel.as_deref(),
                )?;
            rendered.frames = options.frames;
            if needs_tail_fade {
                yeban_render::render::apply_tail_fade(
                    &mut rendered.samples,
                    channels,
                    options.sample_rate,
                );
            }
            let (tp, lufs, lra) = measure_master_metrics_cancellable(
                &rendered.samples,
                channels,
                options.sample_rate,
                cancel.as_deref(),
            );
            (tp, false, tp, lufs, lra)
        } else if auto_limiter_if_hot {
            // 仅备份末尾 5 ms（~240 帧 = ~1.9 KB）以便预检热混音时原样恢复再进限制器。
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let fade_samples = (((f64::from(options.sample_rate) * 0.005).round() as usize).max(1))
                .min(usize::try_from(options.frames).unwrap_or(0))
                .saturating_mul(channels);
            let tail_start = requested_samples.saturating_sub(fade_samples);
            let tail_backup = if needs_tail_fade && requested_samples <= rendered.samples.len() {
                let backup = rendered.samples[tail_start..requested_samples].to_vec();
                yeban_render::render::apply_tail_fade(
                    &mut rendered.samples[..requested_samples],
                    channels,
                    options.sample_rate,
                );
                Some(backup)
            } else {
                None
            };
            if let Some(sink) = progress {
                sink.report(800, 1000);
            }
            let (preflight_tp, preflight_lufs, preflight_lra) = measure_master_metrics_cancellable(
                &rendered.samples[..requested_samples.min(rendered.samples.len())],
                channels,
                options.sample_rate,
                cancel.as_deref(),
            );
            if wav_export_cancelled(cancel.as_ref()) {
                return Err(WavExportError::Cancelled);
            }
            let hot = preflight_tp.is_some_and(|peak| peak > GUI_LOOP_CLIP_GUARD_DBTP);
            let (final_tp, final_lufs, final_lra) = if hot {
                if let Some(backup) = tail_backup {
                    rendered.samples[tail_start..requested_samples].copy_from_slice(&backup);
                }
                rendered.limiter_reductions =
                    crate::render_core::apply_bus_limiter_in_place_cancellable(
                        &mut rendered.samples,
                        channels,
                        options.frames,
                        cancel.as_deref(),
                    )?;
                rendered.frames = options.frames;
                if needs_tail_fade {
                    yeban_render::render::apply_tail_fade(
                        &mut rendered.samples,
                        channels,
                        options.sample_rate,
                    );
                }
                options.limiter = true;
                measure_master_metrics_cancellable(
                    &rendered.samples,
                    channels,
                    options.sample_rate,
                    cancel.as_deref(),
                )
            } else {
                rendered
                    .samples
                    .truncate(requested_samples.min(rendered.samples.len()));
                rendered.frames = options.frames;
                (preflight_tp, preflight_lufs, preflight_lra)
            };
            (preflight_tp, hot, final_tp, final_lufs, final_lra)
        } else {
            rendered
                .samples
                .truncate(requested_samples.min(rendered.samples.len()));
            rendered.frames = options.frames;
            if needs_tail_fade {
                yeban_render::render::apply_tail_fade(
                    &mut rendered.samples,
                    channels,
                    options.sample_rate,
                );
            }
            let (tp, lufs, lra) = measure_master_metrics_cancellable(
                &rendered.samples,
                channels,
                options.sample_rate,
                cancel.as_deref(),
            );
            (tp, false, tp, lufs, lra)
        };
        if wav_export_cancelled(cancel.as_ref()) {
            return Err(WavExportError::Cancelled);
        }
        if let Some(sink) = progress {
            sink.report(850, 1000);
        }
        let clipped_samples = clipped_sample_count(&rendered.samples);
        (
            WavRenderAttempt {
                rendered,
                loudness_report: None,
                clipped_samples,
                true_peak_dbtp: final_tp,
                integrated_lufs: final_lufs,
                loudness_range_lu: final_lra,
            },
            preflight_tp,
            hot,
        )
    } else {
        let mut attempt = render_wav_attempt(
            project,
            options,
            sfz.clone(),
            assets,
            project_dir,
            start_frame,
            cancel.clone(),
            progress,
        )?;
        let preflight_true_peak_dbtp = attempt.true_peak_dbtp;
        let mut auto_limiter_engaged = false;
        if auto_limiter_if_hot
            && !options.limiter
            && let Some(peak) = preflight_true_peak_dbtp
            && peak > GUI_LOOP_CLIP_GUARD_DBTP
        {
            options.limiter = true;
            attempt = render_wav_attempt(
                project,
                options,
                sfz,
                assets,
                project_dir,
                start_frame,
                cancel.clone(),
                progress,
            )?;
            auto_limiter_engaged = true;
        }
        (attempt, preflight_true_peak_dbtp, auto_limiter_engaged)
    };
    let effective_limiter = options.limiter;
    let WavRenderAttempt {
        rendered,
        loudness_report,
        clipped_samples,
        true_peak_dbtp,
        integrated_lufs,
        loudness_range_lu,
    } = attempt;
    let crate::render_core::RenderProjectOutput {
        samples,
        frames,
        source_label,
        digest,
        audio_clips_rendered,
        audio_clip_spans,
        audio_clips_skipped,
        source_coexistence_notes,
        sfz_decoded,
        sfz_fallback_sine,
        limiter_reductions,
        source_peaks,
        plugins_executed,
        plugins_not_executed,
        render_empty,
        unrouted_tracks: _,
    } = rendered;
    let headroom_db = true_peak_dbtp.map(|peak| -peak);
    let trim_basis = if true_peak_dbtp.is_some() {
        "truePeakDbtp"
    } else {
        "samplePeakDbfs"
    };
    let trim_basis_dbfs = true_peak_dbtp.unwrap_or_else(|| dbfs(sample_peak(&samples)));
    let suggested_trim = suggested_trim_db(trim_basis_dbfs);
    let loudest_source = source_peaks
        .iter()
        .filter(|(_, peak)| *peak > 0.0)
        .max_by(|(left_node, left_peak), (right_node, right_peak)| {
            left_peak.total_cmp(right_peak).then_with(|| {
                right_node
                    .to_canonical_string()
                    .cmp(&left_node.to_canonical_string())
            })
        })
        .and_then(|(track_id, peak)| {
            let track = project.tracks.get(track_id)?;
            let peak_dbfs = Some(dbfs(*peak));
            Some(WavLoudestSource {
                node: *track_id,
                track: track.name.clone(),
                peak: *peak,
                peak_dbfs,
                suggested_source_trim_db: peak_dbfs.map(suggested_trim_db),
            })
        });
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let overwritten =
        matches!(target, WavWriteTarget::Replace(_)) && path.symlink_metadata().is_ok();
    let adm = load_adm_metadata(adm_dir)?;
    let written = write_interleaved_wav_to_target_with_adm_cancellable(
        target,
        &samples,
        u16::try_from(options.channels).unwrap_or(u16::MAX),
        options.sample_rate,
        options.seed,
        options.bit_depth,
        planned_container,
        adm.as_ref(),
        cancel.as_deref(),
        progress,
        true_peak_dbtp.or(preflight_true_peak_dbtp),
    )?;
    let bytes = written.bytes;
    let bits = written.bits;
    let durability_warning = written.durability_warning;
    let streamed_sha256 = written.sha256;
    let lossy_decoded = with_lossy_deltas(written.lossy_decoded, true_peak_dbtp, integrated_lufs);
    if let Some(sink) = progress {
        sink.report(1000, 1000);
    }
    let (digest, digest_kind) = match streamed_sha256 {
        Some(raw) => (hex_digest(&raw), "file-sha256"),
        None => match file_sha256_hex(path) {
            Some(hex) => (hex, "file-sha256"),
            None => (digest, "render-output"),
        },
    };
    let report = WavExportReport {
        path: path.to_path_buf(),
        container: planned_container.name(),
        adm_chunks: adm
            .as_ref()
            .map(AdmMetadata::chunk_names)
            .unwrap_or_default(),
        adm_note: if adm.as_ref().is_some_and(|metadata| !metadata.is_empty()) {
            "written: ADM metadata present in the BW64 header (see adm_chunks)".to_owned()
        } else {
            "not-written: no ADM metadata supplied".to_owned()
        },
        frames,
        sample_rate: options.sample_rate,
        channels: options.channels,
        bits,
        bytes,
        digest,
        digest_kind,
        source: source_label,
        audio_clips_rendered,
        audio_clip_spans,
        audio_clips_skipped,
        source_coexistence_notes,
        sfz_decoded,
        sfz_fallback_sine,
        clipped_samples,
        true_peak_dbtp,
        integrated_lufs,
        loudness_range_lu,
        headroom_db,
        suggested_trim_db: suggested_trim,
        trim_basis_db: trim_basis_dbfs,
        trim_basis,
        loudest_source,
        limiter_reductions,
        durability_warning,
        loudness: loudness_report,
        plugins_executed,
        plugins_not_executed,
        render_empty,
        overwritten,
        lossy_decoded,
    };
    Ok(WavExportExecution {
        report,
        effective_limiter,
        auto_limiter_engaged,
        preflight_true_peak_dbtp,
        orphan_temp_sweep,
    })
}

/// ⭐ **把交错 `f32` 量化并落成一个 WAV**（`[ARCH-SEC-004]` 的"拒绝 ⇒ 不留半成品"
pub fn write_interleaved_wav(
    path: &Path,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
    seed: u64,
    bit_depth: BitDepth,
) -> Result<(u64, u16, Option<String>), WavExportError> {
    let (bytes, bits, durability_warning) = write_interleaved_wav_with_durability(
        path,
        samples,
        channels,
        sample_rate,
        seed,
        bit_depth,
    )?;
    Ok((bytes, bits, durability_warning))
}

/// 从 GUI/CLI 给的 ADM 目录读出四个块（文件名就是块名，负载为原始字节）。
fn load_adm_metadata(dir: Option<&Path>) -> Result<Option<AdmMetadata>, WavExportError> {
    let dir = some_or_return!(dir, Ok(None));
    if !dir.is_dir() {
        return Err(WavExportError::Write(format!(
            "ADM 目录 `{}` 不存在或不是目录",
            dir.display()
        )));
    }
    let mut adm = AdmMetadata::empty();
    let mut found = 0usize;
    for name in ["axml", "bxml", "sxml", "chna"] {
        let path = dir.join(name);
        if !path.exists() {
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|error| {
            WavExportError::Io(format!("读 ADM 块 `{}` 失败: {error}", path.display()))
        })?;
        if bytes.is_empty() {
            return Err(WavExportError::Write(format!(
                "ADM 块 `{}` 是空文件；空块不允许写入",
                path.display()
            )));
        }
        match name {
            "axml" => adm.axml = Some(bytes),
            "bxml" => adm.bxml = Some(bytes),
            "sxml" => adm.sxml = Some(bytes),
            "chna" => adm.chna = Some(bytes),
            _ => unreachable!("块名来自闭集"),
        }
        found += 1;
    }
    if found == 0 {
        return Err(WavExportError::Write(format!(
            "ADM 目录 `{}` 里没有 axml/bxml/sxml/chna 任一文件：要么给出数据，要么留空目录路径（不写 ADM）",
            dir.display()
        )));
    }
    Ok(Some(adm))
}

/// T-FIX-1880：与 [`write_interleaved_wav`] 同一份量化/落盘实现，但把
pub fn write_interleaved_wav_with_durability(
    path: &Path,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
    seed: u64,
    bit_depth: BitDepth,
) -> Result<(u64, u16, Option<String>), WavExportError> {
    write_interleaved_wav_to_target(
        WavWriteTarget::Replace(path),
        samples,
        channels,
        sample_rate,
        seed,
        bit_depth,
    )
}

fn write_interleaved_wav_to_target(
    target: WavWriteTarget<'_>,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
    seed: u64,
    bit_depth: BitDepth,
) -> Result<(u64, u16, Option<String>), WavExportError> {
    let written = write_interleaved_wav_to_target_with_adm(
        target,
        samples,
        channels,
        sample_rate,
        seed,
        bit_depth,
        ExportContainer::Wav,
        None,
    )?;
    Ok((written.bytes, written.bits, written.durability_warning))
}

/// `T-FIX-2016544`（裁决 3621 F-03）：位深 × 容器组合的**响亮拒绝门**。
///
/// FLAC 编码器只有 16 / 24 位两条路，没有 32-bit float。此前 `Float32` 与
/// `Int16` 共用 `encode_flac_pcm16`，32f 被静默 `.round()` 成 16 位 —— 同时
/// 违反手册的「32f 原样透传」与「绝不静默换一个位深」。此门在任何字节落地前
/// 拦下该组合（错误码 `INVALID_PARAMETER_RANGE`），目标文件一位不动。
pub fn ensure_bit_depth_supported(
    container: ExportContainer,
    bit_depth: BitDepth,
) -> Result<(), WavExportError> {
    if !container.supports_bit_depth(bit_depth) {
        return Err(WavExportError::BitDepthNotSupported {
            container,
            bit_depth,
        });
    }
    Ok(())
}

/// Write outcome metadata returned by [`write_interleaved_wav_to_target_with_adm_cancellable`].
#[derive(Debug)]
struct WavWriteOutcome {
    bytes: u64,
    bits: u16,
    durability_warning: Option<String>,
    sha256: Option<[u8; 32]>,
    lossy_decoded: Option<LossyDecodedMetrics>,
}

/// 与 [`write_interleaved_wav_to_target`] 同一份量化器/抖动；`Bw64` 走
#[allow(clippy::too_many_arguments)]
fn write_interleaved_wav_to_target_with_adm(
    target: WavWriteTarget<'_>,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
    seed: u64,
    bit_depth: BitDepth,
    container: ExportContainer,
    adm: Option<&AdmMetadata>,
) -> Result<WavWriteOutcome, WavExportError> {
    write_interleaved_wav_to_target_with_adm_cancellable(
        target,
        samples,
        channels,
        sample_rate,
        seed,
        bit_depth,
        container,
        adm,
        None,
        None,
        None,
    )
}

/// 与 [`yeban_render::dither::quantize`] 相同的平直 TPDF 抖动量化，但按块检查
/// `cancel` 令牌：导出大缓冲量化期间点击「取消导出」立即返回 `Cancelled`，
/// 不会先整份量化完再处理取消。`None` 时与旧实现逐样本一致。
fn quantize_cancellable(
    input: &[f32],
    depth: BitDepth,
    rng: &mut impl yeban_render::dither::DitherRng,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<PcmBuffer, WavExportError> {
    const CHUNK_SAMPLES: usize = 65_536;
    let cancelled = || cancel.is_some_and(|token| token.load(std::sync::atomic::Ordering::Acquire));
    if cancelled() {
        return Err(WavExportError::Cancelled);
    }
    match depth {
        BitDepth::Int16 => {
            let mut out = Vec::with_capacity(input.len());
            for chunk in input.chunks(CHUNK_SAMPLES) {
                if cancelled() {
                    return Err(WavExportError::Cancelled);
                }
                out.extend(chunk.iter().map(|&sample| quantize_i16(sample, rng)));
            }
            Ok(PcmBuffer::Int16(out))
        }
        BitDepth::Int24 => {
            let mut out = Vec::with_capacity(input.len());
            for chunk in input.chunks(CHUNK_SAMPLES) {
                if cancelled() {
                    return Err(WavExportError::Cancelled);
                }
                out.extend(chunk.iter().map(|&sample| quantize_i24(sample, rng)));
            }
            Ok(PcmBuffer::Int24(out))
        }
        BitDepth::Float32 => {
            let mut out = Vec::with_capacity(input.len());
            for chunk in input.chunks(CHUNK_SAMPLES) {
                if cancelled() {
                    return Err(WavExportError::Cancelled);
                }
                out.extend(
                    chunk
                        .iter()
                        .map(|&sample| if sample.is_finite() { sample } else { 0.0 }),
                );
            }
            Ok(PcmBuffer::Float32(out))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_interleaved_wav_to_target_with_adm_cancellable(
    target: WavWriteTarget<'_>,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
    seed: u64,
    bit_depth: BitDepth,
    container: ExportContainer,
    adm: Option<&AdmMetadata>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    progress: Option<&WavRenderProgress>,
    known_true_peak_dbtp: Option<f32>,
) -> Result<WavWriteOutcome, WavExportError> {
    let is_cancelled = || cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire));
    ensure_export_file_name_valid(target.path())?;
    ensure_bit_depth_supported(container, bit_depth)?;
    if is_cancelled() {
        return Err(WavExportError::Cancelled);
    }
    if container.is_lossy() {
        if let Some(_metadata) = adm {
            return Err(WavExportError::Write(
                "ADM 元数据只允许写进 BW64 容器；当前目标后缀是有损编码（.mp3 / .ogg），\
                 拒绝在任何字节落地前执行"
                    .to_owned(),
            ));
        }
        let enc_cb = |done: u64, total: u64| {
            if let Some(sink) = progress {
                let permille =
                    850 + (u128::from(done.min(total)) * 130 / u128::from(total.max(1))) as u64;
                sink.report(permille.min(980), 1000);
            }
        };
        let encoded = match container {
            ExportContainer::Mp3 => yeban_render::lossy::encode_mp3_cancellable(
                samples,
                sample_rate,
                channels.max(1),
                LossySettings::default(),
                known_true_peak_dbtp,
                cancel,
                Some(&enc_cb),
            ),
            _ => yeban_render::lossy::encode_ogg_vorbis_cancellable(
                samples,
                sample_rate,
                channels.max(1),
                LossySettings::default(),
                known_true_peak_dbtp,
                cancel,
                Some(&enc_cb),
            ),
        }
        .map_err(|error| match error {
            yeban_render::lossy::LossyError::Cancelled => WavExportError::Cancelled,
            other => WavExportError::Write(format!("lossy encode failed: {other}")),
        })?;
        // Re-check cancel before publishing to disk so a cancelled export never lands a file.
        if is_cancelled() {
            return Err(WavExportError::Cancelled);
        }
        let (durability, raw_sha) = write_lossy_to_target(target, &encoded, cancel)?;
        let lossy_decoded = if !is_cancelled() {
            yeban_decode::decode_bytes(&encoded, &yeban_decode::DecodeOptions::default())
                .ok()
                .map(|decoded| {
                    let ch = usize::from(decoded.channels()).max(1);
                    let (tp, lufs, lra) = measure_master_metrics_cancellable(
                        decoded.samples(),
                        ch,
                        decoded.sample_rate(),
                        cancel,
                    );
                    LossyDecodedMetrics {
                        true_peak_dbtp: tp,
                        integrated_lufs: lufs,
                        loudness_range_lu: lra,
                        peak_delta_db: None,
                        lufs_delta_lu: None,
                    }
                })
        } else {
            None
        };
        let bytes = encoded.len() as u64;
        return Ok(WavWriteOutcome {
            bytes,
            bits: 32,
            durability_warning: durability.warning().map(str::to_owned),
            sha256: Some(raw_sha),
            lossy_decoded,
        });
    }
    if adm.is_some() && container != ExportContainer::Bw64 {
        return Err(WavExportError::Write(
            "ADM 元数据只允许写进 BW64 容器；当前容器是 WAV，拒绝在任何字节落地前执行".to_owned(),
        ));
    }
    // T-FIX-2016544（裁决 3621 F-03）：回执位深必须是**实际写出**的位深，
    // FLAC 走自己的量化器，同时跳过无用的整曲 `quantize()` PCM 缓冲分配。
    let (written_bits, durability, streamed_sha256, known_bytes) = match container {
        ExportContainer::Flac => {
            let bits_u8 = match bit_depth {
                BitDepth::Int24 => 24u8,
                BitDepth::Int16 => 16u8,
                BitDepth::Float32 => unreachable!("32f + FLAC 已在入口被响亮拒绝"),
            };
            let enc_cb = |done: u64, total: u64| {
                if let Some(sink) = progress {
                    let permille =
                        850 + (u128::from(done.min(total)) * 130 / u128::from(total.max(1))) as u64;
                    sink.report(permille.min(980), 1000);
                }
            };
            let flac_bytes = yeban_render::flac::encode_flac_f32_cancellable(
                samples,
                sample_rate,
                channels,
                bits_u8,
                cancel,
                Some(&enc_cb),
            )
            .map_err(|error| match error {
                yeban_render::flac::FlacError::Cancelled => WavExportError::Cancelled,
                other => WavExportError::Write(other.to_string()),
            })?;
            if is_cancelled() {
                return Err(WavExportError::Cancelled);
            }
            let (durability, raw_sha) = write_lossy_to_target(target, &flac_bytes, cancel)?;
            let len = flac_bytes.len() as u64;
            (u16::from(bits_u8), durability, Some(raw_sha), Some(len))
        }
        ExportContainer::Wav | ExportContainer::Bw64 => {
            let mut rng =
                DeterministicDitherRng::new(u32::try_from(seed & u64::from(u32::MAX)).unwrap_or(1));
            let buffer = quantize_cancellable(samples, bit_depth, &mut rng, cancel)?;
            if is_cancelled() {
                return Err(WavExportError::Cancelled);
            }
            let format = format_of(&buffer, channels.max(1), sample_rate);
            let (durability, sha256) = match container {
                ExportContainer::Wav => {
                    yeban_render::wav::write_plain_wav_to_target_with_sha256_cancellable(
                        target, &format, &buffer, cancel,
                    )
                    .map_err(map_wav_publish_error)?
                }
                ExportContainer::Bw64 => (
                    write_bw64_to_target(
                        target,
                        &format,
                        &buffer,
                        samples.len(),
                        channels,
                        adm,
                        cancel,
                    )?,
                    None,
                ),
                _ => {
                    unreachable!("外层 match 已把容器收敛为 Wav/Bw64，Flac/Mp3/Ogg 不会进入此分支")
                }
            };
            (format.bits_per_sample, durability, sha256, None)
        }
        ExportContainer::Mp3 | ExportContainer::Ogg => {
            unreachable!("有损编码分支已在量化之前返回")
        }
    };
    let bytes = match known_bytes {
        Some(len) => len,
        None => std::fs::metadata(target.path())
            .map_err(|error| WavExportError::Io(error.to_string()))?
            .len(),
    };
    Ok(WavWriteOutcome {
        bytes,
        bits: written_bits,
        durability_warning: durability.warning().map(str::to_owned),
        sha256: streamed_sha256,
        lossy_decoded: None,
    })
}

/// 写有损编码（MP3 / OGG / FLAC）：256 KiB 分块边算 SHA-256 边写临时同目录文件 → `sync_all` → 发布。
fn write_lossy_to_target(
    target: WavWriteTarget<'_>,
    encoded: &[u8],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(WavDurability, [u8; 32]), WavExportError> {
    use sha2::Digest;
    use std::io::Write as _;
    let is_cancelled = || cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire));
    if is_cancelled() {
        return Err(WavExportError::Cancelled);
    }
    ensure_export_file_name_valid(target.path())?;
    let path = target.path().to_path_buf();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temp = crate::export_temp_cleanup::lossy_temp_sibling(&path, std::process::id(), nanos);
    let mut hasher = sha2::Sha256::new();
    let outcome = (|| -> Result<(), WavExportError> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| WavExportError::Write(format!("创建临时编码文件失败: {error}")))?;
        let mut writer = std::io::BufWriter::new(file);
        for chunk in encoded.chunks(256 * 1024) {
            if is_cancelled() {
                return Err(WavExportError::Cancelled);
            }
            hasher.update(chunk);
            writer
                .write_all(chunk)
                .map_err(|error| WavExportError::Write(crate::trf!("写编码文件失败: {}", error)))?;
        }
        if is_cancelled() {
            return Err(WavExportError::Cancelled);
        }
        writer
            .flush()
            .map_err(|error| WavExportError::Write(format!("刷编码文件失败: {error}")))?;
        if is_cancelled() {
            return Err(WavExportError::Cancelled);
        }
        writer
            .into_inner()
            .map_err(|error| WavExportError::Write(format!("收尾编码文件失败: {error}")))?
            .sync_all()
            .map_err(|error| WavExportError::Write(format!("同步编码文件失败: {error}")))?;
        if is_cancelled() {
            return Err(WavExportError::Cancelled);
        }
        match target {
            WavWriteTarget::Replace(_) => {
                std::fs::rename(&temp, &path)
                    .map_err(|error| WavExportError::Write(format!("发布编码文件失败: {error}")))?;
            }
            WavWriteTarget::CreateNew(_) => {
                let staged = tempfile::TempPath::try_from_path(temp.clone()).map_err(|error| {
                    WavExportError::Write(format!("准备发布编码文件失败: {error}"))
                })?;
                staged.persist_noclobber(&path).map_err(|error| {
                    if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                        WavExportError::TargetExists { path: path.clone() }
                    } else {
                        WavExportError::Write(format!("原子发布编码文件失败: {}", error.error))
                    }
                })?;
                let _ = std::fs::remove_file(&temp);
            }
        }
        Ok(())
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    outcome?;
    Ok((WavDurability::Durable, hasher.finalize().into()))
}

/// 写 BW64：临时同目录文件 → `sync_all` → rename（与普通 WAV 的发布顺序一致）。
fn write_bw64_to_target(
    target: WavWriteTarget<'_>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
    samples_len: usize,
    channels: u16,
    adm: Option<&AdmMetadata>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<WavDurability, WavExportError> {
    use std::io::Write as _;
    let is_cancelled = || cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire));
    if is_cancelled() {
        return Err(WavExportError::Cancelled);
    }
    let path = target.path().to_path_buf();
    let payload = buffer.to_le_bytes();
    if is_cancelled() {
        return Err(WavExportError::Cancelled);
    }
    let frames = u64::try_from(samples_len / usize::from(channels.max(1))).unwrap_or(0);
    let plan = ContainerPlan::for_payload_with_adm(
        ContainerKind::Bw64,
        *format,
        payload.len() as u64,
        frames,
        None,
        adm.cloned().unwrap_or_default(),
    );
    ensure_export_file_name_valid(&path)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temp = crate::export_temp_cleanup::bw64_temp_sibling(&path, std::process::id(), nanos);
    let outcome = (|| -> Result<(), WavExportError> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| WavExportError::Write(format!("创建临时 BW64 失败: {error}")))?;
        let mut writer = std::io::BufWriter::new(file);
        write_container(&mut writer, &plan, &payload)
            .map_err(|error| WavExportError::Write(format!("写 BW64 失败: {error}")))?;
        if is_cancelled() {
            return Err(WavExportError::Cancelled);
        }
        writer
            .flush()
            .map_err(|error| WavExportError::Write(format!("刷 BW64 失败: {error}")))?;
        writer
            .into_inner()
            .map_err(|error| WavExportError::Write(format!("收尾 BW64 失败: {error}")))?
            .sync_all()
            .map_err(|error| WavExportError::Write(format!("同步 BW64 失败: {error}")))?;
        if is_cancelled() {
            return Err(WavExportError::Cancelled);
        }
        std::fs::rename(&temp, &path)
            .map_err(|error| WavExportError::Write(format!("发布 BW64 失败: {error}")))?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    outcome?;
    Ok(WavDurability::Durable)
}

#[cfg(test)]
mod t2016544_tests {
    use super::*;

    #[test]
    fn float32_flac_is_rejected_without_writing_bytes() {
        let dir = std::env::temp_dir().join(format!("yeban-t2016544-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("master.flac");
        let samples = [0.25_f32, -0.5, 0.75, -1.0].repeat(8);
        let error = write_interleaved_wav_to_target_with_adm(
            WavWriteTarget::CreateNew(&path),
            &samples,
            2,
            48_000,
            1,
            BitDepth::Float32,
            ExportContainer::Flac,
            None,
        )
        .expect_err("32f + FLAC 必须被拒绝");
        assert!(matches!(
            error,
            WavExportError::BitDepthNotSupported {
                container: ExportContainer::Flac,
                bit_depth: BitDepth::Float32,
            }
        ));
        assert_eq!(error.code(), "INVALID_PARAMETER_RANGE");
        let text = error.to_string();
        assert!(text.contains("FLAC"), "{text}");
        assert!(text.contains("32f"), "{text}");
        assert!(!path.exists(), "拒绝时不得留下任何字节");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flac_still_accepts_16_and_24_and_reports_written_depth() {
        let dir = std::env::temp_dir().join(format!("yeban-t2016544-ok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let samples = [0.25_f32, -0.5, 0.75, -1.0].repeat(8);
        for (depth, expected) in [(BitDepth::Int16, 16_u16), (BitDepth::Int24, 24)] {
            let path = dir.join(format!("master-{expected}.flac"));
            let written = write_interleaved_wav_to_target_with_adm(
                WavWriteTarget::CreateNew(&path),
                &samples,
                2,
                48_000,
                1,
                depth,
                ExportContainer::Flac,
                None,
            )
            .expect("16/24 位 FLAC 必须成功");
            assert!(written.bytes > 0);
            assert_eq!(written.bits, expected, "回执位深必须是实际写出的位深");
        }
        assert!(ensure_bit_depth_supported(ExportContainer::Wav, BitDepth::Float32).is_ok());
        assert!(ensure_bit_depth_supported(ExportContainer::Bw64, BitDepth::Float32).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2018406（裁决 4706）：位深 × 容器矩阵单一事实源——
    /// 只有 FLAC × 32f 不支持，其余全支持；写入门与矩阵逐格一致。
    #[test]
    fn supports_bit_depth_matrix_is_the_single_source() {
        for container in [
            ExportContainer::Wav,
            ExportContainer::Bw64,
            ExportContainer::Mp3,
            ExportContainer::Ogg,
            ExportContainer::Flac,
        ] {
            for depth in [BitDepth::Int16, BitDepth::Int24, BitDepth::Float32] {
                let expected = !(container == ExportContainer::Flac && depth == BitDepth::Float32);
                assert_eq!(container.supports_bit_depth(depth), expected);
                assert_eq!(
                    ensure_bit_depth_supported(container, depth).is_ok(),
                    expected
                );
            }
        }
    }

    #[test]
    fn bw64_suffix_maps_to_bw64_container() {
        use std::path::Path;
        assert_eq!(
            container_for_export_path(Path::new("/tmp/out.BW64")),
            Some(ExportContainer::Bw64)
        );
        assert_eq!(
            container_for_export_path(Path::new("/tmp/out.flac")),
            Some(ExportContainer::Flac)
        );
        // .rf64 无容器可写（planned_export_container 渲染前拒绝）；.wav 走缺省容器。

        // .wav 由 Wav 容器承载（未超限 RIFF，超 4 GiB 自动升级 RF64）；.rf64 无可选容器。
        assert_eq!(container_for_export_path(Path::new("/tmp/out.rf64")), None);
        assert_eq!(container_for_export_path(Path::new("/tmp/out.wav")), None);
    }

    #[test]
    fn cli_container_preset_follows_suffix() {
        use std::path::Path;
        // T-FIX-2019224（审计 046 N1）：CLI 无容器参数，四后缀必须预设到
        // 对应容器且通过 planned 门；旧行为恒 Wav，四后缀全被拒绝。
        for (name, expected) in [
            ("out.flac", ExportContainer::Flac),
            ("out.mp3", ExportContainer::Mp3),
            ("out.ogg", ExportContainer::Ogg),
            ("out.bw64", ExportContainer::Bw64),
            ("out.wav", ExportContainer::Wav),
            ("out.wave", ExportContainer::Wav),
            ("out", ExportContainer::Wav),
        ] {
            let path = Path::new(name);
            assert_eq!(container_preset_for_export_path(path), expected, "{name}");
            assert_eq!(
                planned_export_container(path, container_preset_for_export_path(path))
                    .expect("预设容器必须通过后缀门"),
                expected,
                "{name}"
            );
            if expected != ExportContainer::Wav {
                assert!(
                    planned_export_container(path, ExportContainer::Wav).is_err(),
                    "红对照：旧恒 Wav 必须拒绝 {name}"
                );
            }
        }
        // .rf64 / 未知后缀预设 Wav 后仍被响亮拒绝，不静默写 RIFF。
        for name in ["out.rf64", "out.aiff"] {
            let path = Path::new(name);
            assert_eq!(
                container_preset_for_export_path(path),
                ExportContainer::Wav,
                "{name}"
            );
            assert!(
                planned_export_container(path, container_preset_for_export_path(path)).is_err(),
                "{name} 必须拒绝"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::WavExportError;
    use std::path::PathBuf;

    /// T-FIX-2016723（裁决 3879）：Cancelled 得独立码 CANCELLED，
    /// 其余变体码值逐字不变（单处钉映射）。
    #[test]
    fn wav_export_error_codes_are_pinned() {
        let cases: [(WavExportError, &str); 12] = [
            (WavExportError::Render(String::new()), "RENDER_FAILED"),
            (WavExportError::Engine(String::new()), "RENDER_FAILED"),
            (WavExportError::Write(String::new()), "IO_ERROR"),
            (WavExportError::Io(String::new()), "IO_ERROR"),
            (
                WavExportError::TargetExists {
                    path: PathBuf::new(),
                },
                "CONFLICT",
            ),
            (
                WavExportError::Empty(String::new()),
                "INVALID_PARAMETER_RANGE",
            ),
            (
                WavExportError::Sfz(String::new()),
                "INVALID_PARAMETER_RANGE",
            ),
            (
                WavExportError::Loudness(String::new()),
                "INVALID_PARAMETER_RANGE",
            ),
            (
                WavExportError::Plugin(String::new()),
                "INVALID_PARAMETER_RANGE",
            ),
            (
                WavExportError::PathTooLong {
                    target: PathBuf::new(),
                    temporary: PathBuf::new(),
                    utf16_units: 0,
                    max_utf16_units: 0,
                },
                "INVALID_PARAMETER_RANGE",
            ),
            (
                WavExportError::SampleRateMismatch {
                    requested: 0,
                    project: 0,
                },
                "INVALID_PARAMETER_RANGE",
            ),
            (WavExportError::Cancelled, "CANCELLED"),
        ];
        for (error, expected) in &cases {
            assert_eq!(error.code(), *expected, "{error:?}");
        }
        assert_ne!(
            WavExportError::Cancelled.code(),
            crate::export_failure_code::UNMAPPED_EXPORT_CODE
        );
    }

    #[test]
    fn preflight_export_metrics_populates_and_reuses_gui_pcm_cache() {
        use super::{WavExportOptions, clear_gui_pcm_cache, preflight_export_metrics};
        clear_gui_pcm_cache();
        let project = yeban_model::samples::default_project();
        let options = WavExportOptions::resolve(&project, None, None, Some(0.25), None);
        let empty_assets: &[(yeban_model::AssetHash, &[u8])] = &[];

        let first = preflight_export_metrics(&project, options, None, empty_assets, None, 0, None)
            .expect("first preflight should succeed");
        assert!(!first.cache_hit, "cold preflight must render");

        let second = preflight_export_metrics(&project, options, None, empty_assets, None, 0, None)
            .expect("second preflight should hit cache");
        assert!(second.cache_hit, "repeat preflight must hit GUI PCM cache");
        assert_eq!(first.true_peak_dbtp, second.true_peak_dbtp);
        assert_eq!(first.integrated_lufs, second.integrated_lufs);
        assert_eq!(
            first.auto_limiter_would_engage,
            second.auto_limiter_would_engage
        );
        clear_gui_pcm_cache();
    }

    /// T-FIX-2020537：导出帧数上限与 MCP `MAX_RENDER_FRAMES` 同值；
    /// 边界帧数放行、超 1 帧响亮拒绝且原因带实际帧数与上限
    /// （3601 秒 @ 48 kHz = 172848000 帧为 issue 复现值）。
    #[test]
    fn export_frames_cap_matches_mcp_and_rejects_over() {
        use super::{MAX_EXPORT_FRAMES, validate_export_frames};
        assert_eq!(MAX_EXPORT_FRAMES, 172_800_000);
        assert!(validate_export_frames(MAX_EXPORT_FRAMES).is_ok());
        let err = validate_export_frames(172_848_000).expect_err("3601s @48k must reject");
        assert!(err.contains("172848000"), "{err}");
        assert!(err.contains("172800000"), "{err}");
        assert!(validate_export_frames(MAX_EXPORT_FRAMES + 1).is_err());
    }
}

#[cfg(test)]
mod t2021407_tests {
    use super::*;

    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// T-FIX-2021407：Windows 非法文件名在落盘前响亮拒绝且零残留
    /// （不得留下 0 B 主文件、ADS 或临时 WAV）。判据以 windows=true 注入，
    /// 在任何平台上都可测；生产入口传 `cfg!(windows)`。
    #[test]
    fn windows_illegal_export_names_rejected_with_zero_residue() {
        let dir = std::env::temp_dir().join(format!("yeban-t2021407-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "bad:name.wav",
            "a|b.mp3",
            "CON.wav",
            "name.flac ",
            "name.ogg.",
        ] {
            let path = dir.join(name);
            let error = ensure_export_file_name_valid_for(&path, true)
                .expect_err("Windows 非法文件名必须被拒绝");
            assert!(
                matches!(error, WavExportError::InvalidFileName { .. }),
                "{name}: {error}"
            );
            assert_eq!(error.code(), "INVALID_PARAMETER_RANGE");
        }
        assert_eq!(dir_entries(&dir), Vec::<String>::new(), "拒绝必须零残留");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 合法名（含中文、空格、下划线）精确导出：落盘名逐字一致、无临时残留。
    #[test]
    fn legal_export_name_with_chinese_space_underscore_exports_exactly() {
        let dir = std::env::temp_dir().join(format!("yeban-t2021407-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("中文 混音_最终版.wav");
        ensure_export_file_name_valid_for(&path, true).expect("合法名不得被拒绝");
        let samples = [0.25_f32, -0.5, 0.75, -1.0].repeat(8);
        let written = write_interleaved_wav_to_target_with_adm(
            WavWriteTarget::CreateNew(&path),
            &samples,
            2,
            48_000,
            1,
            BitDepth::Int16,
            ExportContainer::Wav,
            None,
        )
        .expect("合法名导出必须成功");
        assert!(written.bytes > 44, "bytes={}", written.bytes);
        assert_eq!(dir_entries(&dir), vec!["中文 混音_最终版.wav".to_owned()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod t2021409_tests {
    use super::*;

    /// T-FIX-2021409：尾随空格/点不得被 GUI 预处理静默改名——
    /// `bad_space.wav ` 不得修剪成 `bad_space.wav`，`bad_dot.wav.`
    /// 不得补后缀成 `bad_dot.wav.wav`；两者落盘前响亮拒绝且零残留。
    /// 判据以 windows=true 注入，任何平台可测；尾随点/空格在
    /// windows=false 时同样拒绝（改名来自本程序预处理）。
    #[test]
    fn trailing_space_and_dot_rejected_before_any_rename() {
        let dir = std::env::temp_dir().join(format!("yeban-t2021409-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["bad_space.wav ", "bad_dot.wav.", "bad ", "bad."] {
            for windows in [true, false] {
                let error =
                    prepare_export_target_for(dir.join(name), ExportContainer::Wav, windows)
                        .expect_err("尾随点/空格必须被拒绝，不得静默改名");
                assert!(
                    matches!(error, WavExportError::InvalidFileName { .. }),
                    "{name:?} windows={windows}: {error}"
                );
                assert_eq!(error.code(), "INVALID_PARAMETER_RANGE");
            }
        }
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "拒绝必须零残留"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 正常名精确落盘：已给后缀逐字保留；无后缀才补容器后缀。
    #[test]
    fn normal_export_name_prepared_exactly() {
        let dir = Path::new("/tmp/yeban-t2021409-exact");
        for (name, expected) in [
            ("bad_space.wav", "bad_space.wav"),
            ("中文 混音_最终版.wav", "中文 混音_最终版.wav"),
            ("song", "song.wav"),
        ] {
            let prepared =
                prepare_export_target_for(dir.join(name), ExportContainer::Wav, true).unwrap();
            assert_eq!(prepared, dir.join(expected), "{name:?}");
        }
    }
}

#[cfg(test)]
mod t20270102_render_solo_mute_tests {
    use super::{WavExportOptions, project_audible_end_seconds};
    use std::collections::BTreeMap;
    use yeban_model::music::MidiNote;
    use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackKind, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    fn midi_track_project() -> (YebanProjectV1, EntityId, EntityId) {
        let mut project = yeban_model::samples::default_project();
        let folder_outer = EntityId::new();
        let folder_inner = EntityId::new();
        project.tracks.insert(
            folder_outer,
            TrackV3 {
                id: folder_outer,
                name: "Folder2".to_owned(),
                ..TrackV3::default()
            },
        );
        project.tracks.insert(
            folder_inner,
            TrackV3 {
                id: folder_inner,
                name: "Folder1".to_owned(),
                folder_id: Some(folder_outer),
                ..TrackV3::default()
            },
        );
        let add_track = |project: &mut YebanProjectV1,
                         name: &str,
                         folder_id: Option<EntityId>,
                         clip_start: u64,
                         note_start: u64,
                         duration: u64,
                         pitch: u8|
         -> EntityId {
            let track_id = EntityId::new();
            let clip_id = EntityId::new();
            let note_id = EntityId::new();
            let note = MidiNote {
                id: note_id,
                start_tick: note_start,
                duration_ticks: duration,
                pitch,
                velocity: 100,
                channel: None,
                probability: None,
                ratchet: None,
                micro_timing_ticks: None,
                slide: None,
                pitch_bend_curve: Vec::new(),
                detune_cents: None,
                syllable: None,
                phonemes: Vec::new(),
            };
            project.clip_pool.insert(
                clip_id,
                ClipPoolEntry {
                    id: clip_id,
                    name: name.to_owned(),
                    content: ClipContent::Midi {
                        notes: BTreeMap::from([(note_id, note)]),
                    },
                },
            );
            let mut track = TrackV3 {
                id: track_id,
                name: name.to_owned(),
                kind: TrackKind::Midi,
                folder_id,
                ..TrackV3::default()
            };
            track.clips.insert(
                EntityId::new(),
                ClipPlacement {
                    id: EntityId::new(),
                    clip_id,
                    start_tick: clip_start,
                    duration_ticks: note_start.saturating_add(duration),
                    ..ClipPlacement::default()
                },
            );
            project.tracks.insert(track_id, track);
            project.track_order.push(track_id);
            let master = project.master_bus_track_id;
            project.routing_graph.nodes.push(track_id);
            project.routing_graph.nodes.push(master);
            project.routing_graph.sort_nodes();
            project.routing_graph.nodes.dedup();
            let edge_id = EntityId::new();
            project.routing_graph.edges.insert(
                edge_id,
                yeban_model::RoutingEdge {
                    id: edge_id,
                    source_node: track_id,
                    destination_node: master,
                    kind: yeban_model::RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            );
            track_id
        };
        // 120 BPM 下 1920 tick = 1 秒：根轨音符 960–1920 tick 在 0.5–1.0 秒，
        // 子轨 48 tick 短音在 0–0.025 秒（placement 末端仍为 1920 / 960 tick）。
        let root_id = add_track(&mut project, "OriginalOnly", None, 0, 960, 960, 60);
        let child_id = add_track(&mut project, "Narration", Some(folder_inner), 0, 0, 48, 67);
        if let Some(clip) = project
            .tracks
            .get_mut(&child_id)
            .and_then(|track| track.clips.values_mut().next())
        {
            clip.duration_ticks = 960;
        }
        (project, root_id, child_id)
    }

    fn rms(samples: &[f32], start_sec: f64, end_sec: f64, sample_rate: f64) -> f32 {
        let start = ((start_sec * sample_rate) as usize * 2).min(samples.len());
        let end = ((end_sec * sample_rate) as usize * 2).min(samples.len());
        if end <= start {
            return 0.0;
        }
        let sum: f64 = samples[start..end]
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum();
        (sum / (end - start) as f64).sqrt() as f32
    }

    /// T-FIX-2020937：离线渲染必须与可闻范围共用同一静音/独奏集合；
    /// 仅独奏子轨不得再混入被独奏排除的根轨，M+S 必须全静音（静音优先）。
    #[test]
    fn offline_render_respects_solo_and_mute_solo_matrix() {
        let (mut project, root_id, child_id) = midi_track_project();
        let sr = f64::from(project.sample_rate().hz());

        // 常态：0–1 秒有子轨，1–1.45 秒有根轨。
        let options = WavExportOptions::resolve(&project, None, None, Some(1.5), None);
        let (normal, _, _, _) =
            crate::render_core::render_project_f32(&project, options, None).expect("normal render");
        assert!(rms(&normal, 0.0, 0.02, sr) > 1e-4);
        assert!(rms(&normal, 0.55, 0.9, sr) > 1e-4);
        assert_eq!(project_audible_end_seconds(&project), Some(1.0));

        // 仅子轨静音：根轨保留。
        project.tracks.get_mut(&child_id).unwrap().mute = true;
        let options = WavExportOptions::resolve(&project, None, None, Some(1.5), None);
        let (mute_only, _, _, _) = crate::render_core::render_project_f32(&project, options, None)
            .expect("mute-only render");
        assert!(rms(&mute_only, 0.0, 0.02, sr) < 1e-4);
        assert!(rms(&mute_only, 0.55, 0.9, sr) > 1e-4);

        // 仅子轨独奏：根轨必须被排除，1–1.45 秒不再有根轨声音。
        project.tracks.get_mut(&child_id).unwrap().mute = false;
        project.tracks.get_mut(&child_id).unwrap().solo = true;
        let options = WavExportOptions::resolve(&project, None, None, Some(1.5), None);
        let (solo_only, _, _, _) = crate::render_core::render_project_f32(&project, options, None)
            .expect("solo-only render");
        assert!(rms(&solo_only, 0.0, 0.02, sr) > 1e-4);
        assert!(
            rms(&solo_only, 0.55, 0.9, sr) < 1e-4,
            "solo child must exclude root track"
        );
        assert_eq!(project_audible_end_seconds(&project), Some(0.5));

        // 子轨 M+S：静音优先且独奏排除根轨 -> 全静音、可闻范围为空。
        project.tracks.get_mut(&child_id).unwrap().mute = true;
        let options = WavExportOptions::resolve(&project, None, None, Some(1.5), None);
        let (mute_solo, _, _, _) = crate::render_core::render_project_f32(&project, options, None)
            .expect("mute+solo render");
        assert!(rms(&mute_solo, 0.0, 0.02, sr) < 1e-4);
        assert!(rms(&mute_solo, 0.55, 0.9, sr) < 1e-4);
        assert_eq!(project_audible_end_seconds(&project), None);
        let _ = root_id;
    }
}
