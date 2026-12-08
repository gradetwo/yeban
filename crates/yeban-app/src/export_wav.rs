//! `--export-wav`：把工程**离线渲染**成一段可播放的 WAV（`[ROAD-M4-*]` 的导出族，与
//! `export_midi`／`export_als`／`export_logic` 并列）。
//!
//! ## 数据流（每一步都复用既有设施，⛔ 无旁路）
//!
//! ```text
//! YebanProjectV1 ──▶ RenderPlan::compile(&project.routing_graph, project.master_bus_track_id, opts)
//!                 ──▶ RenderPlan::execute(sources: BTreeMap<EntityId, Box<dyn AudioSource>>)
//!                 ──▶ RenderOutput { samples: 交错 f32, frames, channels, digest }
//!                 ──▶ dither::quantize(_, options.bit_depth, &mut DeterministicDitherRng)
//!                     （16/24-bit ⇒ TPDF 抖动；32f ⇒ 原样透传）
//!                 ──▶ PcmBuffer::{Int16,Int24,Float32} ──▶ yeban_render::wav::write_plain_wav
//! ```
//!
//! ⛔ 本文件**不写 RIFF 头**（`write_plain_wav` 是唯一落盘点），⛔ 也**不另造渲染路径**
//! （一律 `RenderPlan`，与 `yeban-render` 的基准/门禁同源）。
//!
//! ## 音源：**引擎乐器**（默认），最小音源只作回退与对照
//!
//! 默认路径是**引擎乐器**，与实时路径**同一条装配序列**：
//!
//! ```text
//! EngineSnapshot::from_project(&project, 1)        // 工程 ⇒ 快照（既有）
//!       ⇒ arm_pending_sfz(&snapshot, hz, …)        // ⭐ #79：TrackV3.sampler ⇒ 控制侧解码 ⇒ with_sfz
//!       ⇒ SynthEngine::new(snapshot.sample_rate())
//!       ⇒ engine.arm_from_snapshot(&snapshot)      // ⭐ `mod-engine` 新增的公开入口
//!       ⇒ 每轨一个源：engine.render_track(track, snapshot.schedules().get(&track),
//!                                        snapshot.sfz().get(&track).map(SfzPlan::prepared), &mut mono)
//! ```
//!
//! ⚠ 第 3 个参数是 SFZ 音源（`Option<&PreparedSfz>`）。⭐ **任务单 `#79` 起它从快照里读**
//! （`EngineTrackSource` 持 `Arc<EngineSnapshot>`，⛔ 不 clone PCM）：
//! `TrackV3.sampler` 指到的 SFZ ⇒ 控制侧解码 ⇒ 摊平表 ⇒ 该轨走引擎 SFZ 分支。
//! `sampler = None` 的轨不在表里 ⇒ 那一参是 `None` ⇒ 退回复音合成器，输出与接线前**逐位相同**。
//!
//! ⚠ **`--sfz` 旁路仍在**（本文件下面那段）：它把**整工程**的音源替换成
//! [`crate::sfz_load::SfzTrackSource`]，与按轨的模型链条是两条入口；同时给 ⇒ 旁路优先。
//!
//! ⚠ **红线 7**：`arm_from_snapshot` **会分配**（`begin_snapshot` 增长区间表）⇒ 它的允许调用点是
//! **离线导出／控制线程装载工程／测试**，⛔ **绝不可**在音频回调里调用。本文件是离线路径 ✓。
//! ⚠ 没有主总线时 `arm_from_snapshot` 返回 `SnapshotError::NoMasterBus` ⇒ 本文件在**落盘之前**
//! 如实失败（⛔ 不 `unwrap`、⛔ 不留半成品）。
//!
//! ⭐ **SFZ 音源**（`export_wav_with_sfz` 的 `Some(sfz)`）：带 `--sfz` 时每条可渲染轨用
//! [`crate::sfz_load::SfzTrackSource`] ⇒ 导出的声音来自该 SFZ 的区域；同时给出 SFZ 文件路径时，
//! `sample=` 指向的 PCM WAV 会被**真读**（读不到则如实回退内存正弦）⇒ 报告行 `source=` 明说。
//!
//! `WavExportOptions::use_engine_source = false` 时才用**最小音源**（确定性方波 ＋ 首尾包络，
//! 相位由整数帧号派生）：它是**判据的对照**与极端回退，报告行里的 `source=` 字段**明说用了哪一个**
//! （⛔ 不让人误以为听到了乐器）。
//! ⭐ 它**也吃引擎层的轨增益**（推子／静音／独奏）：[`crate::render_core`] 在构造期用引擎的
//! **同一个**算子 [`yeban_engine::synth::track_gain_scale`] 逐轨算好，再经
//! [`NoteToneSource::with_track_gain`] 注入 —— 与 SFZ 旁路**同形**（见该类型文档）。
//!
//! ⭐ **音频片段**（`ClipContent::Audio`）：引擎快照把音频摆放当静音（`snapshot.rs` 的登记），
//! 因此它们由 [`crate::render_core`] 在 MIDI 基座之上**叠加**（[`crate::audio_clip`]，
//! 语义逐条对齐 MCP 的 `AudioClipSource`）。资产字节来自调用方给的**归档资产池**
//! （[`export_wav_with_sfz_file_and_assets`] 的第五个参数 = `ProjectArchive.assets`）⇒
//! `--export-wav` 真的渲染音频摆放。⛔ 没有资产池的入口（本文件的旧签名 / `record_wav`）
//! 会**如实跳过**并计数，⛔ 不是静默。
//!
//! ⭐ **声相**（`#251`，`#255` 起**四条**路径全覆盖）：MIDI **振荡器**路径（引擎乐器／最小音源）、
//! 音频片段路径、以及**两条采样器入口**（`--sfz` 旁路的 [`crate::sfz_load::SfzTrackSource`]、
//! `TrackV3.sampler` 的引擎轨）**都**应用轨声相，且共用
//! [`crate::audio_clip::track_pan_gains`]（`pan = 0` ⇒ `(1.0, 1.0)`，乘上去**逐位恒等**；
//! 否则走与 MCP **同一条**等功率曲线 `θ = (pan + 1)·π/4`）。
//! ⚠ 修前采样器轨**不**应用声相（与当时 MCP 的采样器源同一条登记差异）；
//! `#255` 把**两侧一起**接上同一条曲线 ⇒ 同一 `pan` 下 CLI 与 MCP 的左右比相同。
//!
//! ## "拒绝时不留半成品"
//!
//! `write_plain_wav` 自带该纪律：先 `check_match` 校验，再写同目录临时文件，
//! `finalize` ＋ 刷盘成功后才 `rename` 到目标 ⇒ **写中 I/O 失败也不会截断目标**、
//! 不会毁掉目标路径上原有的好文件。本文件在**调用顺序**上不破坏它：**全部渲染与
//! 量化都在内存里完成**，只在最后一步调用一次 `write_plain_wav`。

use std::path::{Path, PathBuf};

use yeban_engine::level::dbfs;
#[cfg(test)]
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::project::SampleRate;
use yeban_model::{EntityId, PPQ, YebanProjectV1};
use yeban_render::dither::{BitDepth, PcmBuffer, quantize};
use yeban_render::mastering::{
    ClipperParams, ExportPreset, GainBound, LOUDNESS_TARGET_TOLERANCE_LU, NormalizeOutcome,
};
// ⭐ `ADR-0011`：引擎音色源已搬到 `yeban-render`（CLI 与 MCP 共用同一份，⛔ 不写第二份）。
#[cfg(test)]
use yeban_render::engine_source::EngineTrackSource;
use yeban_render::lossy::{self as lossy_encoder, LossySettings};
use yeban_render::render::{AudioSource, BlockContext, RenderError, RenderOutput};
use yeban_render::rf64::{AdmMetadata, ContainerKind, ContainerPlan, PcmFormat, write_container};
use yeban_render::rng::DeterministicDitherRng;
use yeban_render::wav::{
    WavDurability, WavPublishError, WavWriteTarget, format_of, write_plain_wav_to_target,
};

/// WAV 位深的**唯一**可接受文本（CLI 与 GUI 共用）。
///
/// `32` ⛔ 不在这里：本仓 32 位只有浮点一种容器，`32` 会被读成"32 位整数还是
/// 浮点"，所以入口契约只认无歧义的 `32f`。三处（CLI 帮助、CLI 错误、GUI 错误/
/// 标签）都从这一份常量取词，避免再次漂移。
pub(crate) const WAV_BIT_DEPTH_CHOICES: &str = "16 | 24 | 32f";

/// 把用户输入的位深文本解析成 [`BitDepth`]：**闭合集合**，⛔ 不猜别名。
///
/// 只接受 [`WAV_BIT_DEPTH_CHOICES`] 里的三个字面值。大小写/空格由调用方决定是否
/// 归一化；CLI 与 GUI 都按用户原文比较，保证同一个 `32` 在两边得到同一个拒绝。
pub(crate) fn parse_wav_bit_depth_token(input: &str) -> Option<BitDepth> {
    match input {
        "16" => Some(BitDepth::Int16),
        "24" => Some(BitDepth::Int24),
        "32f" => Some(BitDepth::Float32),
        _ => None,
    }
}

/// 导出容器。`Wav` 是缺省（与改动前逐字节相同）；`Bw64` 才允许 ADM；
/// `Mp3` / `Ogg` 是**有损编码**（`T-FIX-2005108`），⛔ 不是容器 —— 它们没有
/// chunk 头、没有 `bext`、也不接受 ADM。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportContainer {
    /// 普通 RIFF/RF64 WAV（缺省）。
    #[default]
    Wav,
    /// BW64（ETSI BS.2088），可携带 ADM 四个 XML/binary 块。
    Bw64,
    /// MPEG-1 Layer III（CBR 192 kbps，采样率须是 MPEG 的九种之一）。
    Mp3,
    /// Ogg Vorbis（quality 4.0）。
    Ogg,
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
        }
    }

    /// 是否有损编码（没有位深/抖动语义，`WavExportReport.bits` 因此报编码器输入精度）。
    #[must_use]
    pub const fn is_lossy(self) -> bool {
        matches!(self, Self::Mp3 | Self::Ogg)
    }
}

/// 由输出文件名的后缀推导有损容器：`.mp3` / `.ogg`（大小写不敏感）。
///
/// ⭐ 这是 GUI / CLI 的**唯一**容器选择入口（两者都经
/// [`write_interleaved_wav_to_target_with_adm`] 落盘）：文件名后缀就是格式，
/// 因此不需要给导出对话框加下拉框（也就不会牵动 `export_wav_dialog.slint` 的
/// 焦点索引判据）。未知后缀 ⇒ `None` ⇒ 沿用调用方给的 [`ExportContainer`]。
#[must_use]
pub fn lossy_container_for_path(path: &std::path::Path) -> Option<ExportContainer> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "mp3" => Some(ExportContainer::Mp3),
        "ogg" => Some(ExportContainer::Ogg),
        _ => None,
    }
}

/// 受支持的导出输出后缀（文件名后缀就是导出格式）。
///
/// ⛔ 不在这张表里的后缀**不再**被当作 WAV 悄悄写出（T-FIX-2005746）。
pub const SUPPORTED_EXPORT_SUFFIXES: [&str; 6] = ["wav", "wave", "rf64", "bw64", "mp3", "ogg"];

/// 渲染前的后缀门：未知后缀 ⇒ 响亮拒绝，且**一个字节都不落**（T-FIX-2005746）。
///
/// - 无后缀：沿用调用方给的 [`ExportContainer`]（CLI `--export-wav out` 的历史口径，行为不变）；
/// - `wav` / `wave` / `rf64` / `bw64` / `mp3` / `ogg`（大小写不敏感）：放行，容器仍按
///   [`lossy_container_for_path`] 加调用方容器决定（已知后缀行为不变）；
/// - 其余（`.flac` / `.aiff` / `.m4a` …）：`WavExportError::Write`，报文列出支持后缀。
///
/// # Errors
///
/// 输出文件名带后缀且该后缀不在 [`SUPPORTED_EXPORT_SUFFIXES`] 里时返回
/// [`WavExportError::Write`]（拒绝发生在渲染之前）。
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

/// 导出参数（秒数／采样率／声道／位深／种子）。
///
/// ⚠ `Eq` 被去掉：新增的 [`Self::loudness`] 字段含 `f32` 读数（与
/// [`WavExportReport`] 同款理由），既有判据只用 `PartialEq`。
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
    /// `false` = 用**最小音源**回退（方波；判据用它做对照）。
    pub use_engine_source: bool,
    /// 导出的位深（`16` / `24` 整数走 TPDF 抖动，`32f` 浮点透传）。
    ///
    /// 唯一落盘点 [`write_interleaved_wav`] 用它选量化器与容器格式，
    /// ⛔ 位深**不再**硬编码在里面（[`WavExportOptions::resolve`] 是唯一解析处）。
    pub bit_depth: BitDepth,
    /// ⭐ **母线限制器**（任务单 `#302`；默认 `false` = 关）。
    ///
    /// - `false`（默认）：导出与今天**逐字节相同**（限制器不在母带链上）；
    /// - `true`：在**主总线推子/自动化之后**、量化/抖动之前，对整条立体声母带
    ///   跑一次 `yeban_engine::mixer::BusLimiter`。它带 33 帧前瞻延迟 ⇒ 本路径
    ///   **补偿**这 33 帧（多渲 33 帧、丢掉前 33 帧），所以输出长度与时间轴不变。
    ///
    /// ⚠ 这是**每次调用**的开关：⛔ 不写进 `project.schema.json`（任务单 `#302`
    /// 的硬边界），由 CLI `--limiter` / MCP `yeban_render` 的 `limiter` 参数传入。
    pub limiter: bool,
    /// ⭐ 审评 2026-10-31（P1-1）：显式渲染线程数（`None` = 缺省多线程路径）。
    ///
    /// 由 CLI `--render-threads` 传入（GUI 导出不设 ⇒ `None` ⇒ 多线程，与今天逐字节
    /// 相同）。透传给 `render_core` 的 `RenderOptions::threads`；输出与线程数无关。
    pub threads: Option<usize>,
    /// ⭐ 响度归一化预设（`None` = 不做，默认行为逐字节不变）。
    ///
    /// 由 CLI `--loudness-target` / `--true-peak-ceiling` 传入：渲染之后、量化/抖动
    /// 之前，对整条立体声母带跑一次 [`ExportPreset::apply`]（16× 真峰值口径），
    /// 增益写进样本再落盘。`None` 时本路径一位不改（`suggestedTrimDb` 照旧只报建议）。
    /// ⛔ 只在导出写盘路径生效：渲染侧（[`crate::render_core`]）只读本结构体的
    /// 渲染字段，`loudness` 在那里被忽略。
    pub loudness: Option<ExportPreset>,
}

/// `WavExportOptions::resolve` 的底层缺省时长（秒）。
///
/// ⭐ T-FIX-360 起 CLI 的 `--export-wav` / `--record-wav` 在用户没给时长时已在
/// **调用方**按工程末端推导；本常量只作为空工程的明确最小默认与直接调用
/// `resolve` 的既有判据口径（⛔ 不由产品默认保字节）。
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

/// 工程**可闻末端**的秒数（`None` = 空工程 / 换算失败）。
///
/// 口径与 `host::audible_end_seconds` 逐字同源：`ViewState::audible_end_tick`
/// （未静音剪辑摆放的最大末端；段落**不**算可闻内容）→
/// `project.tempo().frames_at_tick` → 帧 ÷ 采样率，向上取整到毫秒、封顶一小时。
/// 与 MCP `render_master` 的默认 `end_tick` 同一口径，两者在同一工程上给出
/// 相同的帧数（`T-FIX-1443`）。
/// CLI 的 `--export-wav` / `--record-wav` 在用户没给时长时共用这一处推导
/// （T-FIX-360）；本函数⛔ 不改 `WavExportOptions::resolve` 的共用缺省，
/// 于是 GUI / MCP 及直接调用 `resolve` 的判据字节不变。
#[must_use]
pub fn project_audible_end_seconds(project: &YebanProjectV1) -> Option<f64> {
    let end_tick = crate::bridge::ViewState::from_project(project)
        .ok()?
        .audible_end_tick();
    if end_tick == 0 {
        return None;
    }
    let hz = project.sample_rate().hz();
    let frames = project.tempo().frames_at_tick(end_tick, PPQ, hz)?;
    // `frames` 是 u64；48 kHz 下 2^53 帧 ≈ 5900 年，此处 cast 只是 lint 的形状。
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
            // 8 秒 48 kHz 立体声 24-bit：足以听见演示工程的内容，且导出足够快。
            frames: 48_000 * 8,
            sample_rate: 48_000,
            channels: 2,
            seed: 1,
            use_engine_source: true,
            bit_depth: BitDepth::Int24,
            limiter: false,
            threads: None,
            loudness: None,
        }
    }
}

impl WavExportOptions {
    /// 从**可选参数**解析出一次导出真正用的选项（CLI 的 `--wav-*` 与 UI 的缺省
    /// 共用这一处 ⇒ ⛔ 不会出现"同一份渲染、两种字节"）。
    ///
    /// 四个参数全 `None` 时的口径（＝旧行为的**语义**）：
    ///
    /// - **采样率跟随工程** `project.audio_config.sample_rate`
    ///   （[`MODEL-AST-002`] 的唯一来源）。引擎按工程采样率推进，WAV 头按导出采样率
    ///   写入。两者不一致时，导出入口在渲染前返回 [`WavExportError::SampleRateMismatch`]。
    /// - **时长 8 秒**（[`DEFAULT_WAV_SECONDS`]）⇒ 帧数 = `round(秒 × 采样率)`。
    ///   ⛔ 本函数这一档**不**改成"工程可闻末端"：它是 GUI / CLI / MCP 与既有判据
    ///   共用的底层缺省，改它会让三侧已钉住的字节同变。
    ///   ⚠ 本条原句的**理由**（"导出路径今天没有'工程有多长'的唯一权威读数"）今天已经
    ///   **不成立** —— [`crate::bridge::ViewState::audible_end_tick`] 加
    ///   [`project_audible_end_seconds`] 就是那个读数（标尺与 `Shift+Z` 的
    ///   显示末端另走 [`crate::bridge::ViewState::content_end_tick`]；导出只用可闻末端）。
    ///   因此 `D-UI-28` 把"按末端导出"落在**调用方**：GUI 打开弹窗时把末端播进时长格
    ///   （`host::audible_end_seconds`）；`T-FIX-360` 把 CLI 的两个导出入口也接到
    ///   [`project_audible_end_seconds`]，没给时长开关时**显式传入**推导值。
    ///   本函数的缺省一位不改 ⇒ 两侧已钉住的字节仍然对得上。
    /// - **精确帧数**（`--wav-frames`）：与 MCP `render_master` 的 `frames` 同一量纲，
    ///   用来逐字节对齐两侧的产物长度。给了它就**不再**做秒×采样率的换算；
    ///   与 `seconds` 互斥由 CLI 的解析层守卫（⛔ 不在这里靠"谁优先"发明语义）。
    /// - **位深 24-bit 整数**（旧行为）。
    #[must_use]
    pub fn resolve(
        project: &YebanProjectV1,
        sample_rate: Option<SampleRate>,
        bit_depth: Option<BitDepth>,
        seconds: Option<f32>,
        frames: Option<u64>,
    ) -> Self {
        let sample_rate = sample_rate.unwrap_or_else(|| project.sample_rate()).hz();
        // f64 而不是 f32：192 kHz × 长时长时 f32 的尾数不够（32 bit 只到 ~7 位十进制）。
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
///
/// ## 测点口径（与 MCP 逐条同义）
///
/// - `node` = 源节点 = 轨道身份；`track` = `TrackV3.name`（给读数的**人**看的名字）；
/// - `peak` = 该源输出的 `max |sample|`（线性幅度）；`peak_dbfs` = `20·log10(peak)`
///   （测不出 ⇒ `None`，⛔ 不写 `0 dBFS`，那是满量程、语义正好相反）；
/// - `suggested_source_trim_db` = **同一条公式**作用在 `peak_dbfs` 上（只减这一条源需要的量）；
///   `peak_dbfs <= 0` ⇒ `Some(0.0)`（⛔ 不是减一个正数 —— 那会变成**提升**增益）。
///
/// ⚠ **最响的源 ≠ 过载的原因**：多源求和的工程里，最响的**单条源**自己可能根本没到满量程，
/// 削波来自求和。因此 `suggested_source_trim_db == 0.0` 是合法读数，`hint`（见
/// [`WavExportReport::clipping_note`]）会**逐字**说清"单独减它不会解决"。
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
    ///
    /// ⚠ 这是**逐源**建议，⛔ 不是母带保证：见 [`WavLoudestSource`] 类型文档。
    pub suggested_source_trim_db: Option<f32>,
}

/// 导出报告（形态照 `MidiExportReport`：路径／帧数／采样率／声道／位深／字节数）。
///
/// ## ⭐ 削波读数与建议 trim（任务单 `#226`；与 MCP 的 `data.*`／`warnings[]` 同名同义）
///
/// | 本结构字段 | MCP 字段 | 单位／语义 |
/// | :--- | :--- | :--- |
/// | [`Self::clipped_samples`] | `clippedSamples` | 会被 24-bit 量化器钳住的**样本数**（`\|s\| > 1.0`） |
/// | [`Self::true_peak_dbtp`] | `truePeakDbtp` | 16× 多相过采样的真峰值（dBTP；`0` = 满量程，正 = 过载） |
/// | [`Self::headroom_db`] | `headroomDb` | `-true_peak_dbtp`（负 = 已过载） |
/// | [`Self::suggested_trim_db`] | `suggestedTrimDb` | 建议的母带 trim（dB，负 = 减；`0.0` = 不用减） |
/// | [`Self::loudest_source`] | `warnings[].loudestSource` | 最响的源（见 [`WavLoudestSource`]） |
///
/// ⚠ **只读**：这些字段在渲染与落盘**之后**从同一份样本上量出来，⛔ 不参与增益、⛔ 不参与
/// 量化 ⇒ 加了读数之后整文件 `sha256` 逐字节不变（判据
/// `reporting_readings_does_not_change_a_single_byte` 用**加读数之前**的常量钉住）。
///
/// ⚠ 为什么 `suggested_trim_db` 是 `f32` 而不是 `Option<f32>`：MCP 的 `suggestedTrimDb`
/// 在"没削波"时是 `0.0`（**数字**），不是 `null`；只有"测不出"才是 `null` 的那两个字段
/// （`truePeakDbtp` / `headroomDb`）才用 `Option`。两侧形状因此一一对应。
///
/// ⚠ `Eq` 被去掉：报告里现在有 `f32` 读数（真峰值／建议 trim），`Eq` 对浮点不成立。
/// 既有判据只用 `PartialEq`（`assert_eq!`）⇒ 语义不变。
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
    /// 32（f32 母带），⛔ 不是"32-bit 整数输出"。
    pub bits: u16,
    /// 文件字节数。
    pub bytes: u64,
    /// 导出文件**字节**的 SHA256（小写十六进制）；读不到文件时如实退回渲染摘要。
    /// 口径见 [`Self::digest_kind`]。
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
    /// 的逐轨说明。空 = 没有并存（回执逐字不变）。
    pub source_coexistence_notes: Vec<String>,
    /// 被**如实跳过**的音频片段原因（例如声道无法映射、坏 WAV、重采样失败）。
    /// ⚠ 素材采样率 ≠ 导出采样率**不再**进这里：`#141` 起离线导出会重采样到导出率。
    pub audio_clips_skipped: Vec<String>,
    /// ⭐ 控制侧 SFZ 解码读数（任务单 `#79`；键 = 轨）。空 = 本次导出没走模型 SFZ 链条
    /// （没有 `TrackV3.sampler`，或走了 `--sfz` 旁路 / 最小音源）。
    ///
    /// ⚠ **缺样本在这里可见**（`missing_sample_paths` / `silent_region_count`）⇒ 报告⛔ 不静默。
    pub sfz_decoded: Vec<(EntityId, crate::sfz_load::SfzDecodeReport)>,
    /// ⭐ T-FIX-2003195：`--sfz` 旁路里**回退成 440 Hz 正弦**的条目
    /// （`(.sfz 里的 sample= 原文, 原因)`）。
    ///
    /// 与 [`Self::sfz_decoded`] 是**同一次缺文件的两条腿**：那里（模型采样器链）是引擎
    /// `NO_SAMPLE` ⇒ 静音 ＋ `silent_region_count`；这里（`--sfz` 旁路）是控制侧回退
    /// ⇒ 出声但音色不对。修前这条腿在回执层面**一个字都没有**（只有 stderr 的
    /// `sample-missing:` 行）⇒ 管道/GUI 读回执的人看不见。空 = 没有回退（回执逐字不变）。
    pub sfz_fallback_sine: Vec<(String, String)>,
    /// ⭐ 会被 24-bit 量化器钳住的**样本数**（`|sample| > 1.0`；严格大于 —— `±1.0`
    /// 恰好落在满量程端点，不需要钳位）。对象是抖动／量化**之前**的浮点母带。
    pub clipped_samples: u64,
    /// ⭐ 真峰值（dBTP；16× 多相过采样，与 MCP 走**同一个** `measure_master`）。
    ///
    /// `0` = 满量程，正值 = 过载；`None` = 测不出（静音或采样率没有核验系数），
    /// ⛔ **不是** `0 dBTP`。
    pub true_peak_dbtp: Option<f32>,
    /// ⭐ 积分响度（LUFS；与 MCP 同一个 `measure_master`；测不出 ⇒ `None`）。
    pub integrated_lufs: Option<f32>,
    /// ⭐ 响度范围（LU；短时响度的 10–95 分位差；测不出 ⇒ `None`）。
    pub loudness_range_lu: Option<f32>,
    /// ⭐ 余量（dB）= `-true_peak_dbtp`（负值 = 已过载）；测不出 ⇒ `None`。
    pub headroom_db: Option<f32>,
    /// ⭐ 建议的**母带** trim（dB；负值 = 减，`0.0` = 不用减）。
    ///
    /// 公式逐字：`suggestedTrimDb = -(ceil(truePeakDbtp * 2) / 2)`
    /// （向上取整到 0.5 dB ⇒ 按它减完必然不再过载，最多多减 0.5 dB）。⛔ 本导出**不自动改**
    /// 增益 —— 那会静默改用户意图。
    pub suggested_trim_db: f32,
    /// ⭐ 公式的输入值（随来源为 dBTP 或 dBFS）与它的来源口径（`"truePeakDbtp"` / `"samplePeakDbfs"`，
    /// 与 MCP 的 `basis` 同义：真峰值测不出时如实退到样本峰值，⛔ 不混成一句）。
    pub trim_basis_db: f32,
    /// ⭐ [`Self::trim_basis_db`] 的来源口径。
    pub trim_basis: &'static str,
    /// ⭐ 最响的源（逐源峰值最大者；并列取 `node` 字典序**最小**的 ⇒ 每次点同一个名字）。
    ///
    /// `None` = 本次没有任何源产生非零样本。
    pub loudest_source: Option<WavLoudestSource>,
    /// ⭐ `D-EX-1`：母线限制器本次**压过的样本数**（`Limiter::reduction_count` 的口径：
    /// 增益 < 1.0 时写出的样本数，⛔ 不是帧数）；`limiter: false` ⇒ 恒 `0`。
    ///
    /// 从 `render_core` 的同名读数**如实转发**（⛔ 不在这里另算一份 —— 两份实现迟早漂移）。
    /// 加它的原因很具体：「GUI 的勾选项接上了」与「限制器真的在母带上工作过」是两件事，
    /// 没有这个数时一个接错线的勾选框照样能报"导出成功"。断言它 `> 0` 而不是断言
    /// "峰值 ≤ 阈值"：后者在**从未越阈值**的夹具上永真（假绿，`yeban-dsp/src/limiter.rs`
    /// 的 `reduction_count` 文档自己就警告过这一点）。
    pub limiter_reductions: u64,
    /// ⭐ T-FIX-1880：WAV 落盘"已替换但目录项未确认持久化"的警告
    /// （与 T-FIX-990 的 MIDI / 分轨回执同款字段）。`Durable` ⇒ `None`，
    /// ⛔ 不把持久化警告伪装成写入失败。
    pub durability_warning: Option<String>,
    /// ⭐ 响度归一化报告（`--loudness-target` / `--true-peak-ceiling` 给了才有）。
    ///
    /// `None` = 没给开关 ⇒ 本次导出与今天逐字节相同，[`Self::summary`] 也不多一行。
    pub loudness: Option<WavLoudnessReport>,
    /// ⭐ T-FIX-338：本次导出里**真的执行了**的插件（`"轨名: 设备名 [乐器|效果器]"`）。
    /// 空 = 本次没有插件参与渲染（此时 [`Self::summary`] 逐字不变）。
    pub plugins_executed: Vec<String>,
    /// ⭐ T-FIX-338：本次导出里**没有执行**的外置设备（同形 ＋ `(未执行: 原因)`）。
    /// 空 = 没有外置设备被跳过。旁通的设备不在此列（旁通是显式选择）。
    pub plugins_not_executed: Vec<String>,
    /// ⭐ T-FIX-721：本次导出**没有任何可渲染内容** ⇒ 落盘文件是全静音。
    ///
    /// 从 `render_core` 的同名读数**如实转发**（⛔ 不在这里另算）。判据与
    /// `render-empty` 完全一致：可渲染轨上既无 clip 也无采样器绑定；主总线轨上的
    /// clip 不参与渲染（所以只有主总线素材也算空）。有一条 clip 或一个采样器 ⇒ `false`。
    ///
    /// `true` 时 [`Self::silence_note`] 给出用户可读原因，GUI 回执另加
    /// `silent_export=true`，CLI 行另加 `silent=true`；⛔ 不再只打在 stderr。
    pub render_empty: bool,
    /// Whether a replace-mode export found an existing target before writing.
    /// Create-only exports always report false.
    pub overwritten: bool,
}

/// ⭐ 响度归一化报告：用户给的目标／上限 ＋ 落盘文件的实测值 ＋ 谁定下了增益。
///
/// 读数来自 [`ExportPreset::apply`] 返回的 [`NormalizeOutcome`]（施加之后**重测**，不是推算）。
/// `target_lufs` / `true_peak_ceiling_dbtp` 是用户给的值（`None` = 没给那一项）；
/// `achieved_lufs` / `achieved_true_peak_dbtp` 是落盘文件的实测值（测不出 ⇒ `None`，
/// ⛔ 不写假 0）。`bound` 说清增益是谁定下的：`TruePeakCeiling` ⇒ 目标没达到，是上限挡的。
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
    /// `None` = 没挂削波段。与 MCP 响应 `data.mastering.clipper` 同一份参数。
    pub mastering_clipper: Option<ClipperParams>,
    /// 削波段实测压低的波峰因数（dB；削波前 − 削波后）；没挂削波段 ⇒ `0.0`。
    /// 与 MCP 响应 `data.mastering.crestReductionDb` 同一份读数。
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
    ///
    /// ⭐ `#226`：**削波时多打一行**（[`Self::clipping_note`]）；⛔ **不削波时逐字不变**
    /// —— 既有的文本判据不会被这一单改动（判据见 `a_clean_project_keeps_the_legacy_summary`）。
    #[must_use]
    pub fn summary(&self) -> String {
        let legacy = format!(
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
    ///
    /// 有损交付**不是母带**：抖动、位深、BWF/ADM 元数据都在编码器里没有位置。
    /// 用户拿到 `.mp3` / `.ogg` 时该知道这件事，而不是以为拿到的是换了个壳的 WAV。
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
        Some(format!(
            "⚠ 有损编码（{settings}）：交付物不是母带 —— 抖动 / 位深 / BWF 与 ADM 元数据都不适用；\
             要母带请导出 wav / rf64 / bw64"
        ))
    }

    /// ⭐ T-FIX-338：**插件执行行**（恰好一行；两张表都空 ⇒ `None`）。
    ///
    /// `T-FIX-504`：这条行有三个真实落点 —— [`Self::summary`]（调试摘要）、
    /// CLI `--export-wav` 与 GUI 导出回执。已执行与未执行分开报，未执行的带原因。
    /// ⛔ 两张表都空时不打印 ⇒ 既有 stdout / 回执逐字不变
    /// （判据 `a_clean_project_keeps_the_legacy_summary`）。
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
    ///
    /// 这是 [`Self::summary`]、CLI `--export-wav` 与 GUI 导出回执共用的**唯一**文案。
    /// 【T-FIX-721】修前 `render_core` 只在 stderr 打 `render-empty:` —— 窗口里的用户
    /// 只看到「导出 WAV 完成」，拿到一条全静音的带子却不知道原因（dou-win-133 实机）。
    /// ⇒ 现在把"无可渲染内容、导出为静音"写进用户可见的回执；⛔ 音频一个字节都没动。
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

    /// ⭐ `#226`：**削波提示行**（恰好一行；`clipped_samples == 0` ⇒ `None`）。
    ///
    /// 这是 CLI 与控制台唯一的"用户真的看得到"的落点：
    /// - [`Self::summary`] 把它接在既有摘要**之后**（多一行）；
    /// - `--export-wav` 的批处理输出把它作为**额外一行**打印（⛔ 不削波时不打印 ⇒
    ///   既有 stdout 逐字不变）。
    ///
    /// ## 它必须说清的三件事（少一件就是误导）
    ///
    /// 1. **多少样本会被钳**（`clippedSamples`）＋ 真峰值／余量；
    /// 2. **该减多少**（`suggestedTrimDb`，公式逐字进文案）—— 以及这是**母带级**建议；
    /// 3. **最响的源 ≠ 过载的原因**：多源求和时单条源可能自己没过满量程，
    ///    `suggestedSourceTrimDb == 0` ⇒ 单独减它没用（逐字进文案）。
    ///
    /// ⛔ 文案**不**承诺"改完就好听"：它只说"按这个量减完不会钳位"。
    #[must_use]
    pub fn clipping_note(&self) -> Option<String> {
        if self.clipped_samples == 0 {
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
                // 与 MCP 的 `hint` 同一条判定：按逐源建议是否为 0 区分"自己过载"与"求和过载"。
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
    /// CLI 与 GUI 回执共用同一份文案；无跳过 ⇒ `None`（既有输出逐字不变）。
    #[must_use]
    pub fn audio_clip_skip_summary(&self) -> Option<String> {
        if self.audio_clips_skipped.is_empty() {
            return None;
        }
        Some(format!(
            "跳过 {} 条音频片段；原因: {}",
            self.audio_clips_skipped.len(),
            self.audio_clips_skipped.join("；")
        ))
    }

    /// ⭐ 响度归一化提示行（恰好一行；没给开关 ⇒ `None`）。
    ///
    /// 格式：`loudness: target=<目标> LUFS achieved=<实测> LUFS gain=<增益> dB
    /// bound=<约束> truePeak=<实测真峰值> dBTP`。`bound=TruePeakCeiling` ⇒ 目标没达到，
    /// 是上限挡的（实测值与目标值并列，用户一眼看得出差多少）；`unmeasurable` = 测不出。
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
        // ⭐ 削波段回执（与 MCP `data.mastering` 同口径）：只在挂了削波段时**追加**
        // 一段；没挂 ⇒ 提示行逐字不变（既有文本判据钉的就是没挂的形态）。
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
///
/// 顺序（⛔ 增益只发生在这里，量化/抖动/落盘都在之后）：
/// 立体声守卫 → 拆声道 → [`ExportPreset::apply`]（16× 真峰值口径）→ 有限性检查 →
/// 伺服守卫 → 合并声道 → 重算 `digest`。
///
/// 伺服守卫只看**目标赢**的那一侧：目标有限、施加前可测、且 `bound == LoudnessTarget`
/// 时，施加后必须落在 [`LOUDNESS_TARGET_TOLERANCE_LU`] 内；否则是实现漂移（门限测量
/// 对增益不是严格线性的），响亮失败。`bound == TruePeakCeiling` ⇒ 目标没达到是**预期**
/// （上限赢），如实报告、不失败。静音（施加前测不出）＋ 有目标 ⇒ 任何增益都够不到目标，
/// 响亮失败；静音 ＋ 只有上限 ⇒ `apply` 本就不动样本，是成功的空操作。
///
/// 失败时 `samples` 与 `digest` **保持原样**（⛔ 不留半成品：调用方在失败时直接返回，
/// 落盘根本不会发生）。
fn apply_loudness_preset(
    samples: &mut [f32],
    digest: &mut String,
    channels: usize,
    sample_rate: u32,
    preset: &ExportPreset,
) -> Result<WavLoudnessReport, WavExportError> {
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
        // 上限赢时目标没达到是预期，不进伺服守卫；目标赢时施加后必须落在容差内。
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
    // 合并声道（逐位：`apply` 只改了两个声道向量，交错顺序与渲染输出一致）。
    for (index, sample) in samples.iter_mut().enumerate() {
        *sample = if index % 2 == 0 {
            left[index / 2]
        } else {
            right[index / 2]
        };
    }
    // 摘要描述的是**最终**样本（与 `render_core` 的"主推子后重算"同款纪律）。
    *digest = hex_digest(&RenderOutput::digest_of(samples));
    Ok(WavLoudnessReport::from_preset_and_outcome(preset, &outcome))
}

/// 导出文件**字节**的 SHA256（小写十六进制）。读不到文件 ⇒ `None`（⛔ 不编摘要）。
fn file_sha256_hex(path: &std::path::Path) -> Option<String> {
    use sha2::Digest;
    let bytes = std::fs::read(path).ok()?;
    let digest = sha2::Sha256::digest(&bytes);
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
///
/// ## 公式（逐字）
///
/// ```text
/// suggestedTrimDb = -(ceil(truePeakDbtp * 2) / 2)
/// ```
///
/// 语义与 MCP 的 `render_math::suggested_trim_db` **逐字相同**：把真峰值向上取整到
/// 0.5 dB 的整数倍再取负 ⇒ 按它减完 `truePeakDbtp <= 0`（不会差 0.1 dB 又削一次），
/// 且**最多多减 0.5 dB**。非有限值或 `<= 0` ⇒ `0.0`（⛔ 不返回正数 —— 那会变成提增益）。
///
/// ## 为什么是**复制**而不是引用
///
/// `yeban-app` 的默认档**不依赖** `yeban-mcp`（依赖方向见 `crates/yeban-app/Cargo.toml`
/// 的 `in-process-mcp` 段；MUST-GATE-009 的第一道开关是"默认构建里没有 yeban-mcp"）。
/// 为了复用这 3 行而引一条默认依赖边，会把整个 MCP 依赖图拖进 release 二进制 ——
/// 代价远大于 3 行。⇒ ⭐ **两处同式、各一份 copy**，由判据对账：
/// - 本文件的 `suggested_trim_matches_the_mcp_formula`（公式字面量 ＋ 半 dB 边界）；
/// - 集成判据 `the_readings_match_the_mcp_side_on_the_same_audio`（同一份音频上 CLI 的
///   `suggestedTrimDb` 必须等于 MCP 侧在**同一段样本**上的读数）。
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
///
/// 所有 `Option` 的 `None` 都表示**测不出**，⛔ 不是 `0`：
/// - 全静音 ⇒ 真峰值与积分响度都测不出；
/// - 短于 400 ms ⇒ 积分响度测不出；
/// - 短于 3 s ⇒ LRA 测不出。
///
/// 口径由 [`measure_master_samples`] 写明（16× 真峰值、BS.1770 积分响度）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WavMeasurement {
    /// 真峰值（dBTP；16× 多相过采样）。
    pub true_peak_dbtp: Option<f32>,
    /// 门限积分响度（LUFS；BS.1770，400 ms 门限块）。
    pub integrated_lufs: Option<f32>,
    /// 响度范围（LU；3 s 短时窗口，−20 LU 相对门限）。
    pub loudness_range_lu: Option<f32>,
}

/// 对交错 `f32` 样本做**只读**母带测量。
///
/// 这是 GUI / CLI / TUI 显示真峰值与 LUFS 的同一个入口：内部直接调用
/// [`yeban_render::mastering::measure_master`]（母带口径 **16×** 真峰值），
/// ⛔ 不复制测量公式、⛔ 不修改 `samples`、⛔ 不施加任何增益或限幅。
///
/// # 口径
///
/// - **采样率**：`measure_master` 只接受 44.1 / 48 / 88.2 / 96 / 192 kHz
///   （BS.1770 K 加权系数集）；其它采样率返回 `None`，⛔ 不静默按 48 kHz 算。
/// - **声道**：`channels == 1` ⇒ 同一路喂左右两个检测器；`channels >= 2` ⇒
///   左 = 声道 0、右 = 声道 1（与 MCP 的 `MASTER_CHANNELS` 口径一致）。
/// - **积分窗口**：BS.1770 门限积分（400 ms 块；短于 400 ms 或全静音 ⇒ `None`）。
/// - **LRA**：3 s 短时窗口、1 s 步进、−20 LU 相对门限（短于 3 s 或没有过门限值 ⇒ `None`）。
/// - **真峰值**：16× 多相过采样；全零信号 ⇒ `None`，⛔ 不编造 `0 dBTP`。
///
/// 返回 `None` 仅表示**整条测量链不可用**（采样率不受支持或没有完整帧）；
/// 单个数测不出时返回 `WavMeasurement` 里对应的 `None`，以便调用方区分“格式不支持”
/// 与“信号太短/太静”。
#[must_use]
pub fn measure_master_samples(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
) -> Option<WavMeasurement> {
    let channels = channels.max(1);
    let frames = samples.len() / channels;
    if frames == 0 {
        return None;
    }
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
    let master = yeban_render::mastering::measure_master(sample_rate, &left, &right)?;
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

/// 真峰值（dBTP）：与 MCP **同一个**测量实现（`yeban-render::mastering::measure_master`，
/// 母带口径 **16×** 多相过采样）。
///
/// 声道布局：`channels >= 2` ⇒ 左 = 声道 0、右 = 声道 1（MCP 的 `MASTER_CHANNELS` 口径）；
/// `channels == 1` ⇒ 同一路喂两个检测器（单声道的真峰值就是它自己）。
/// `measure_master` 拒绝采样率 / 全零 ⇒ `None`（⛔ 不编造 `0 dBFS`）。
#[must_use]
fn measure_master_metrics(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
) -> (Option<f32>, Option<f32>, Option<f32>) {
    measure_master_samples(samples, channels, sample_rate).map_or(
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
    /// 读不到 / 文本非法。⛔ 不静默回退到复音合成器（那会出一版**不是它**的声音）。
    Sfz(String),
    /// ⭐ **响度归一化失败**（`--loudness-target` / `--true-peak-ceiling`）：
    /// 静音够不到目标、采样率无 K 计权系数、非立体声、或归一化后仍偏离目标
    /// 超过容差。⛔ 不悄悄交付偏离目标的文件，⛔ 不留半成品。
    Loudness(String),
    /// 调用方在渲染／量化／落盘前取消了导出；目标文件**一位不动**。
    Cancelled,
    /// The export target already exists under the create-only policy.
    TargetExists {
        /// The target that would have been replaced.
        path: PathBuf,
    },
    /// ⭐ **插件装载／激活失败**（T-FIX-338）：路径门、宿主加载、状态恢复、
    /// 激活任一步失败。⛔ 不静默回退到引擎音色或干声；报文自带
    /// “插件装载失败／效果器装载失败／插件激活失败／插件状态损坏……”前缀，
    /// `Display` 原样写出，不再叠加第二层前缀。
    Plugin(String),
    /// 导出率和工程率不同，无法按请求速率正确解释引擎生成的帧。
    SampleRateMismatch {
        /// 请求的 WAV 采样率（Hz）。
        requested: u32,
        /// 当前工程的采样率（Hz）。
        project: u32,
    },
}

impl WavExportError {
    /// T-FIX-1147：与 MCP 冻结错误码同词汇的稳定码（⛔ 不是 Rust 变体名）。
    ///
    /// `Cancelled` 不是失败：GUI 在失败臂之前用 `outcome=cancelled` 专用回执
    /// 拦住它，⛔ 不落到这里；此臂只为穷尽性而存在，返回兜底码而不是伪装成
    /// 某个具体失败。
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
            | Self::SampleRateMismatch { .. } => "INVALID_PARAMETER_RANGE",
            Self::Cancelled => crate::export_failure_code::UNMAPPED_EXPORT_CODE,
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
            Self::SampleRateMismatch { requested, project } => write!(
                formatter,
                "导出采样率 {requested} Hz 与工程采样率 {project} Hz 不一致。请按工程率 {project} Hz 导出；如需其他采样率，新建工程时在启动选择器里选定，当前工程的采样率不可改。"
            ),
            Self::Cancelled => formatter.write_str("导出已取消（目标文件未改动）"),
            Self::TargetExists { path } => {
                // 保留 `{}` 占位与参数顺序：翻译只换模板，不换路径落点。
                write!(
                    formatter,
                    "{}",
                    crate::trf!("导出目标已存在：{}。请更换文件名或路径。", path.display())
                )
            }
        }
    }
}

impl core::error::Error for WavExportError {}

// ⭐ `ADR-0011`：引擎音源装配错误（`yeban-render` 的公开错误类型）映射到本文件的
// `Engine` 变体 —— 报文逐字保留（`NoMasterBus` 等拒绝原因不能在这里被吞掉）。
impl From<yeban_render::engine_source::EngineSourceError> for WavExportError {
    fn from(error: yeban_render::engine_source::EngineSourceError) -> Self {
        Self::Engine(error.message().to_owned())
    }
}

/// **最小音源**：按音符起止发出廉价方波（首尾各 64 帧线性包络），相位由**整数帧号**派生。
///
/// ⛔ 这不是引擎乐器（见模块文档的诚实登记）；它的职责是"把导出管路打通且**可听**"，
/// 并保持确定性：同一工程 ＋ 同一选项 ⇒ 逐位相同的输出。
///
/// ## ⭐ 引擎层的轨增益门（推子／静音／独奏）
///
/// 与姊妹源 [`crate::sfz_load::SfzTrackSource`] **同形**：本类型**不碰**力度那一半
/// （它自己的 `velocity/127 × 0.2` 是"最小音源"的固有幅度），只把**引擎层的轨增益**
/// 乘在**本源输出之外**（`render_block` 里逐样本）。值由调用方
/// （[`crate::render_core`]）用引擎的**同一个算子**
/// [`yeban_engine::synth::track_gain_scale`] 逐轨算出，再经 [`Self::with_track_gain`]
/// 注入 —— ⛔ 本类型**不**自己写一份 `volume_db ⇒ 线性` 的换算。
///
/// ⚠ 缺省是 **`1.0` ＝ 单位增益**（⛔ 不是 `0.0`：默认不是静音）；`1.0` 是 IEEE 恒等
/// ⇒ 跳过乘法，"调用方没给轨参数"的读数与接线前**逐位相同**。
pub(crate) struct NoteToneSource {
    /// `(绝对起始帧, 结束帧, 2 * freq / sample_rate, 幅度)`。
    notes: Vec<(u64, u64, f64, f32)>,
    /// ⭐ **引擎层的轨增益门**（可闻门 ＝ 静音/独奏 × 推子；默认 **`1.0`＝单位增益**）。
    track_gain: f32,
    /// ⭐ **轨声相**（`(左, 右)`；默认 **`(1.0, 1.0)`＝居中**，`#251`）。
    ///
    /// 值由 [`crate::render_core`] 从 [`crate::audio_clip::track_pan_gains`] 注入 ——
    /// 与音频片段**同一条**等功率曲线，⛔ 本类型不自己算 `cos`/`sin`。
    /// `(1.0, 1.0)` ⇒ 走原来的"单声道铺到所有声道"分支，读数逐位不变。
    pan: (f32, f32),
}

/// 首尾包络长度（帧）：避免方波起止的爆音。
const TONE_FADE_FRAMES: u64 = 64;

// ⭐ tick → 帧的**唯一实现**在 [`yeban_model::time_math::ticks_to_frames`]（`#248`）。
//
// `#222` 起这条换算必须看工程的 `bpm`（旧口径 `tick × sample_rate / 960` 把 BPM
// 钉死为 60 ⇒ 非 60 BPM 的工程音符时间全错）。⚠ 本文件旧副本的求值顺序是
// `tick × 60 / PPQ / bpm × sr`（与 `#247` 之前的 MCP 相同）：在 44.1 kHz 上与引擎
// 差 **118 处一帧**（`bpm=60, tick=168`：旧副本 **7717** vs 模型 **7718**）。
// 本文件因此不再持有第二份算式；病态输入仍按本调用点的既有口径映射成 `0`
// （模型返回 `None`），溢出仍饱和到 `u64::MAX`（模型层保证）。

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
                    // ⭐ `#222` + T-FIX-1441：tick ⇒ 帧走 `TempoMap::frames_at_tick`
                    // （空表与 `ticks_to_frames` 逐位相同，非空表按变速点分段积分）。
                    let start_tick = placement.start_tick.saturating_add(note.start_tick);
                    let end_tick = start_tick.saturating_add(note.duration_ticks.max(1));
                    let start = tempo
                        .frames_at_tick(start_tick, yeban_model::PPQ, sample_rate)
                        .unwrap_or(0);
                    let end = tempo
                        .frames_at_tick(end_tick, yeban_model::PPQ, sample_rate)
                        .unwrap_or(0)
                        .max(start.saturating_add(1));
                    // 手动相位对齐：片段采样偏移在 tick→帧换算**之后**加，起点夹到 0，
                    // 时值不变（与 `micro_timing_ticks` 的"夹起点、保时值"同一条口径）。
                    let (start, end) =
                        shift_note_span(start, end, placement.offset_samples.unwrap_or(0));
                    // 预先计算频率及 `2 * f / fs`（供渲染循环廉价算相位），以及幅度。
                    // ⭐ `#234`：音高换算走纯 Rust `libm::pow`（⛔ 不是宿主 `f64::powf`）
                    // —— 这是**音频字节路径**，同一工程必须在每个平台渲染出同一串字节
                    // （[ARCH-DET-001]；`#233` 的同一条口径）。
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
            // ⭐ 默认**单位增益**（⛔ 不是 `0.0`）—— 与引擎侧
            // `NoteSchedule::from_sorted`／`SfzTrackSource::new` 的默认同口径。
            track_gain: 1.0,
            // ⭐ 默认**居中**（`1.0, 1.0`）：没注入时导出字节与接线前逐位相同（`#251`）。
            pan: (1.0, 1.0),
        }
    }

    /// ⭐ 写入**引擎层的轨增益门**（推子 × 静音/独奏；构造期一次）。
    ///
    /// ⚠ 值必须来自引擎的**同一个算子** [`yeban_engine::synth::track_gain_scale`]
    /// （见字段文档）—— ⛔ 本类型不接受"这里自己换算"的第二份实现。
    /// 与引擎侧 [`yeban_engine::synth::NoteSchedule::with_track_gain`]、以及与姊妹源
    /// [`crate::sfz_load::SfzTrackSource::with_track_gain`] **同名同形**。
    #[must_use]
    pub(crate) const fn with_track_gain(mut self, track_gain: f32) -> Self {
        self.track_gain = track_gain;
        self
    }

    /// ⭐ 本源的**轨增益门**（与力度无关：可闻门 × 推子）。
    ///
    /// ⚠ 这是"注入的那一份标量"，不是"输出里量出来的比例"——判据用它逐位对账引擎投影
    /// （`NoteSchedule::track_gain`）。
    #[must_use]
    pub(crate) const fn track_gain(&self) -> f32 {
        self.track_gain
    }

    /// ⭐ 写入**轨声相**（`(左, 右)`；构造期一次，`#251`）。
    ///
    /// 值必须来自 [`crate::audio_clip::track_pan_gains`]（音频片段路径的**同一个**
    /// 函数）—— ⛔ 本类型不接受"这里自己写一条曲线"。缺省 `(1.0, 1.0)` ⇒
    /// 原来的单声道铺放分支，导出字节逐位不变。
    #[must_use]
    pub(crate) const fn with_pan(mut self, pan: (f32, f32)) -> Self {
        self.pan = pan;
        self
    }

    /// 该帧上所有正在发声的音符之和（`[-1, 1]` 之外的削波交给渲染层的母线）。
    fn sample_at(&self, frame: u64) -> f32 {
        let mut value = 0.0_f32;
        for &(start, end, phase_step, amp) in &self.notes {
            if frame < start || frame >= end {
                continue;
            }
            let offset = frame - start;
            // 通过整数取模判定方波正负半周，免去 `f64 % f64` 的浮点求余与逐帧重算
            // （音高换算的 `pow` 只在 `from_track` 里做一次，见 `#234`）。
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
    /// 之前的音符**整体丢弃**（跨起点音符不发声）。本夹具源自成一
    /// 口径；生产引擎源 `EngineTrackSource::seek_to` 已于 2026-11-18
    /// 改为预滚追补（跨起点音符发声、与全程一致），两者不再同口径。
    /// 起点 ≥ `frame` 的音符逐位不变：`sample_at` 是绝对帧的纯函数，
    /// 相位与首尾包络都按音符**自身起点**算，与从 0 渲染的切片一致。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.notes.retain(|(start, ..)| *start >= frame);
        Ok(())
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        out.fill(0.0);
        let channels = context.channels.max(1);
        let frames = context.frames.min(out.len() / channels);
        let track_gain = self.track_gain();
        let (gain_l, gain_r) = self.pan;
        for index in 0..frames {
            let frame = context.first_frame + index as u64;
            let mut value = self.sample_at(frame);
            // ⭐ **引擎层的轨增益门**乘在**本源输出之外**（与 `SfzTrackSource::ensure_rendered`
            //    同形）。`1.0` 是 IEEE 恒等 ⇒ 跳过乘法，"调用方没给轨参数"的读数逐位不变。
            if track_gain != 1.0 {
                value *= track_gain;
            }
            let base = index * channels;
            if gain_l == 1.0 && gain_r == 1.0 {
                for channel in 0..channels {
                    // ⭐ 累加进**已清零**的缓冲（与 `SfzTrackSource`／音频片段同口径）：这样
                    //    `-x * 0.0 = -0.0` 会被 `+0.0` 归一 ⇒ 静音档是**逐位** 0（`to_bits() == 0`），
                    //    而不是 `0x8000_0000`。非零样本上 `0.0 + x == x` 逐位相等。
                    out[base + channel] += value;
                }
            } else {
                // ⭐ `#251`：与引擎乐器源同一个形状（第 0 声道左、第 1 声道右、其余 0）。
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
/// 时值不变（与 `micro_timing_ticks` 的"夹起点、保时值"同一条口径）。
///
/// `None` ⇒ 0。调用方在 tick→帧换算**完成**后调，不参与 tick arithmetic。
fn shift_note_span(start: u64, end: u64, offset_samples: i32) -> (u64, u64) {
    let duration = end.saturating_sub(start);
    let shifted = (i128::from(start) + i128::from(offset_samples)).max(0);
    let start = u64::try_from(shifted).unwrap_or(u64::MAX);
    (start, start.saturating_add(duration))
}

/// 一条轨道的音符，按 **960 PPQ ＋ `tempo_map` 分段速度**换算成
/// `(起始帧, 时值帧, 音高, 力度)`（⛔ 与最小音源同一口径）。
///
/// ⭐ `#222`：旧实现按"960 tick ＝ 1 秒"换算（⛔ 不看 `bpm`），只有 `bpm == 60`
/// 才与 MCP 的 `render_math::note_frame_span` 同解 ⇒ 非 60 BPM 的 `--sfz` 导出
/// 音符时间全错。现在两边走**同一个**
/// [`yeban_model::time_math::TempoMap::frames_at_tick`] 口径：空表逐位等于
/// [`yeban_model::time_math::ticks_to_frames`]，非空表按变速点分段积分。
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
/// [`yeban_model::loop_plan::MAX_MATERIALIZED_NOTE_COPIES`] 约束。
///
/// 超限返回 [`WavExportError::Render`] —— ⛔ 不静默截断（截断会悄悄换一首歌）。
pub(crate) fn track_notes_in_frames_checked(
    project: &YebanProjectV1,
    track_id: EntityId,
    sample_rate: u32,
) -> Result<Vec<(u64, u64, u8, u8)>, WavExportError> {
    let mut notes = Vec::new();
    let tempo = project.tempo();
    if let Some(track) = project.tracks.get(&track_id) {
        for placement in track.clips.values() {
            // 与引擎（`snapshot::project_schedules`）和 MCP 排程同一条口径：
            // 静音的摆放**不发声**（此前这里会把静音摆放也排进去）。
            if placement.muted {
                continue;
            }
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
            let map = some_or_continue!(entry.content.notes());
            for note in map.values() {
                // 概率触发：判定入口只有模型的 `MidiNote::triggers`（确定性、不掷骰子）。
                if !note.triggers(project.rng_seed) {
                    continue;
                }
                let micro = i64::from(note.micro_timing_ticks.unwrap_or(0));
                let ratchet = u64::from(note.ratchet.unwrap_or(1).clamp(1, 16));
                // 循环展开只由 `yeban-model` 决定；没有循环计划时原样一遍
                // ⇒ 与展开之前逐位相同（ADR-0010 D5）。
                let remaining = yeban_model::loop_plan::MAX_MATERIALIZED_NOTE_COPIES
                    .saturating_sub(notes.len())
                    / usize::try_from(ratchet).unwrap_or(1);
                let batch =
                    placement.note_copies_limited(note.start_tick, note.duration_ticks, remaining);
                if batch.omitted > 0 {
                    return Err(WavExportError::Render(format!(
                        "loop expansion materializes {} note copies, above the {}-copy limit",
                        batch.copies.len() as u64 + batch.omitted,
                        yeban_model::loop_plan::MAX_MATERIALIZED_NOTE_COPIES,
                    )));
                }
                for (copy_start, copy_duration) in batch.copies {
                    let step = (copy_duration / ratchet).max(1);
                    let base_tick = placement.start_tick.saturating_add(copy_start);
                    for pulse in 0..ratchet {
                        let start_tick = base_tick.saturating_add(pulse.saturating_mul(step));
                        // 微时值偏移作用在**起点 tick** 上（与 MCP 的
                        // `render_math::note_frame_span` 同解）；负到越界就夹到 0。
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
                        // 手动相位对齐：片段采样偏移在 tick→帧换算**之后**加，起点夹到 0，
                        // 时值不变（与 `micro_timing_ticks` 的"夹起点、保时值"同一条口径）。
                        let (start, end) =
                            shift_note_span(start, end, placement.offset_samples.unwrap_or(0));
                        notes.push((start, end.saturating_sub(start), note.pitch, note.velocity));
                    }
                }
            }
        }
    }
    notes.sort_unstable();
    Ok(notes)
}

/// WAV 导出百分比（纯函数；T-FIX-2006354）。
///
/// `total` 为 `None` 或 0 时返回 `None` —— 总量未知/为零时**不伪造**百分比，
/// 调用方响亮回退到秒表/stage。否则 `(processed * 100 / total).min(100)`，
/// 钳制 0..100；对固定 `total`，输入单调 ⇒ 输出单调。
#[must_use]
pub fn wav_export_percent(processed: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    let percent = (u128::from(processed) * 100 / u128::from(total)).min(100);
    Some(u8::try_from(percent).unwrap_or(100))
}

/// WAV 导出渲染进度共享状态（T-FIX-2006354）。
///
/// 渲染管线每完成一块上报 `(processed, total)`；本结构以**高水位**保存两者
/// （`report` 用 `fetch_max`），因此自动限制器二次渲染时第二遍的低起点读数
/// 不会把显示拉回，百分比单调不回退。`total == 0`（尚未上报）时 `percent()` 为
/// `None`，调用方回退到秒表/stage。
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
///
/// # Errors
///
/// - [`WavExportError::Empty`]：`options.frames == 0`；
/// - [`WavExportError::Render`]：计划编译/执行失败；
/// - [`WavExportError::Write`]：`write_plain_wav` 拒绝或写中失败（**目标路径不留
///   半成品，原有文件保持原样**）。
pub fn export_wav(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
) -> Result<WavExportReport, WavExportError> {
    export_wav_with_sfz(project, path, options, None)
}

/// 与 [`export_wav`] 相同，但可以指定一份**已装载的 SFZ 乐器**（`--sfz <path>` 的接线）。
///
/// 给了 SFZ ⇒ 每条**可渲染**轨用 [`crate::sfz_load::SfzTrackSource`]（SFZ 区域发声，
/// 样本是内存正弦）；⛔ 否则与 [`export_wav`] 逐位相同。
///
/// # Errors
///
/// 与 [`export_wav`] 相同。
pub fn export_wav_with_sfz(
    project: &YebanProjectV1,
    path: &Path,
    options: WavExportOptions,
    sfz: Option<std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>>,
) -> Result<WavExportReport, WavExportError> {
    export_wav_with_sfz_file(project, path, options, sfz.map(|i| (i, None)))
}

/// 与 [`export_wav_with_sfz`] 相同，但可同时给出 **SFZ 文件路径** ⇒ `sample=` 会被**真读**。
///
/// 给了路径 ⇒ 每条音符按它的区域解析 `sample=`（**只支持 `read_plain_wav` 能读的 PCM WAV**）；
/// 读不到 ⇒ 如实回退到内存正弦并把原因写进 `source=`。⛔ 给 `None` 时与
/// [`export_wav_with_sfz`] 逐位相同（内存正弦）。
///
/// # Errors
///
/// 与 [`export_wav`] 相同。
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
/// （工程里摆放的音频片段）真的被渲染。
///
/// `assets` 的形状就是 `ProjectArchive.assets`（`&[(AssetHash, Vec<u8>)]`）。给空切片时
/// 与 [`export_wav_with_sfz_file`] 逐位相同（音频片段被**如实跳过**并计数，⛔ 不是静默）。
///
/// # Errors
///
/// 与 [`export_wav`] 相同。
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
/// （任务单 `#168`：相对 SFZ 路径的第一个候选根）。
///
/// `project_dir = None` ⇒ 与 [`export_wav_with_sfz_file_and_assets`] **逐位相同**。
/// 生产 `--export-wav` 传 `--open` 那个文件的父目录。
///
/// # Errors
///
/// 与 [`export_wav`] 相同，外加“相对路径在全部候选根下都找不到”时的
/// [`WavExportError::Sfz`]（原文逐字带“试过：⟨根1⟩／⟨根2⟩／⟨根3⟩”）。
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
/// 渲染块边界、量化前和落盘前各检查一次；取消 ⇒ [`WavExportError::Cancelled`]，
/// 目标路径**一位不动**（渲染只写内存，量化/落盘尚未开始）。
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
/// （下坞静音按钮、电平表仍显示真实信号）；离线导出必须不受它影响。
/// 返回 `None` 表示工程本来就没静音主总线（无需克隆）。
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
///
/// # Errors
///
/// Returns render, validation, cancellation or write errors. For a create-only
/// target, an existing file is rejected before rendering and at publication.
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
    // T-FIX-2005746：未知输出后缀在这里就拒绝（渲染、装配音源之前），
    // ⛔ 不再沿用 `unwrap_or(options.container)` 把 `.flac` 悄悄写成 WAV。
    ensure_export_suffix_supported(target.path())?;
    // T-FIX-2005429：主静音只管监听，导出走同一份工程但把主总线 mute 清掉。
    // 影子绑定让下文所有 `project` 用法自动落在旁通后的工程上，⛔ 不给渲染另立入口。
    let unmuted = unmute_master_for_export(project);
    let project: &YebanProjectV1 = unmuted.as_ref().unwrap_or(project);
    // ⭐ **一条真源**：导出与录音都走 `render_core::render_project_f32_*_under`
    // （慢路径校验 → 计划编译 → 音源装配 → 执行 → digest 全在那里）。
    // ⭐ `#170`：录制那一侧与这里**同一个** `project_dir` 语义（工程文件的父目录）。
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
    // ⭐ 响度归一化（`--loudness-target` / `--true-peak-ceiling`）：渲染之后、量化
    // 之前，对整条立体声母带施加一次 [`ExportPreset::apply`]（16× 真峰值口径）。
    // 削波读数与 `suggestedTrimDb` 都在**增益之后**的样本上量 ⇒ 它们描述的是落盘文件。
    // ⛔ 达不到目标时响亮失败（不悄悄交付偏离目标的文件）；⛔ 失败时不留半成品
    // （`write_interleaved_wav` 在这一步之后才调用，失败直接返回）。
    let loudness_report = match options.loudness {
        None => None,
        Some(preset) => Some(apply_loudness_preset(
            &mut samples,
            &mut digest,
            options.channels,
            options.sample_rate,
            &preset,
        )?),
    };
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    // 本函数只负责**报告**：量化 ＋ 一次落盘走 [`write_interleaved_wav`]（唯一实现）。
    // ⭐ `#226`：削波读数（**只读**：在抖动／量化**之前**的浮点母带上量，⛔ 不改一个样本）。
    //    口径与 MCP 的 `data.clippedSamples` / `truePeakDbtp` / `headroomDb` 逐条相同
    //    （真峰值走**同一个** `measure_master`；`clipped_sample_count` 是同一判据）。
    let clipped_samples = clipped_sample_count(&samples);
    let (true_peak_dbtp, integrated_lufs, loudness_range_lu) =
        measure_master_metrics(&samples, options.channels, options.sample_rate);
    let headroom_db = true_peak_dbtp.map(|peak| -peak);
    // 建议值的输入：真峰值可测就用它；测不出就如实退到样本峰值（`basis` 逐字说明）。
    let trim_basis = if true_peak_dbtp.is_some() {
        "truePeakDbtp"
    } else {
        "samplePeakDbfs"
    };
    let trim_basis_db = true_peak_dbtp.unwrap_or_else(|| dbfs(sample_peak(&samples)));
    let suggested_trim = suggested_trim_db(trim_basis_db);
    // ⭐ 最响的源：并列时取 `node` 字典序**最小**的（与 MCP 的 `max_by` 同一条 tie-break）。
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
    // ⭐ `T-FIX-2005108`：文件名后缀 `.mp3` / `.ogg` 决定有损编码（GUI / CLI 同一条规则，
    // 见 [`lossy_container_for_path`]）；其余后缀沿用调用方给的容器。
    let planned_container = lossy_container_for_path(path).unwrap_or(options.container);
    let (bytes, bits, durability_warning) = write_interleaved_wav_to_target_with_adm(
        target,
        &samples,
        u16::try_from(options.channels).unwrap_or(u16::MAX),
        options.sample_rate,
        options.seed,
        options.bit_depth,
        planned_container,
        adm.as_ref(),
    )?;
    // 审计 122：digest 口径改为导出文件字节的 SHA256（不是渲染样本的摘要）。
    // 已写出的文件读不到 ⇒ 如实退回原来的渲染摘要，并用 digest_kind 标明口径。
    let (digest, digest_kind) = match file_sha256_hex(path) {
        Some(hex) => (hex, "file-sha256"),
        None => (digest, "render-output"),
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
    })
}

/// GUI 导出前预检的削波阈值（真峰值，dBFS）。
///
/// 任务单 `T-FIX-1138`：循环/选中范围导出在**落盘之前**先测这一段的真峰值；
/// 超过本阈值且用户没有显式打开限制器时，GUI 调用方会带上
/// `auto_limiter_if_hot = true`，让本模块在写盘前自动改走限制器路径。
/// 这是 GUI 的调用策略，⛔ 不是 CLI/MCP 的默认值：那两个入口仍按显式
/// `--limiter` / `limiter` 参数决定，语义一位不改。
pub const GUI_LOOP_CLIP_GUARD_DBFS: f32 = -0.1;

/// 一次 WAV 导出的完整执行读数。
///
/// [`Self::report`] 与旧 [`WavExportReport`] 逐字段相同；另外三个字段只给
/// GUI 的预检/限制器结果区使用，⛔ 不改变 CLI/MCP 的产物或回执。
#[derive(Clone, Debug, PartialEq)]
pub struct WavExportExecution {
    /// 落盘报告（旧接口的返回值）。
    pub report: WavExportReport,
    /// 本次真正生效的母线限制器状态（可能因预检自动从关变开）。
    pub effective_limiter: bool,
    /// `true` = 预检发现真峰值超过 [`GUI_LOOP_CLIP_GUARD_DBFS`]，本次自动打开了限制器。
    pub auto_limiter_engaged: bool,
    /// 预检（限制器改动前）测到的真峰值；`None` = 静音/测不出。
    pub preflight_true_peak_dbfs: Option<f32>,
}

/// 一次渲染尝试（样本 + 响度读数），供预检与最终落盘共用。
struct WavRenderAttempt {
    rendered: crate::render_core::RenderProjectOutput,
    loudness_report: Option<WavLoudnessReport>,
    clipped_samples: u64,
    true_peak_dbfs: Option<f32>,
    integrated_lufs: Option<f32>,
    loudness_range_lu: Option<f32>,
}

/// 渲染一段区间并量出预检读数；⛔ 不写盘。
///
/// `progress` 为 `Some` 时把逐块已处理量报进共享状态（T-FIX-2006354）；
/// `None` ⇒ 不上报，旧行为。
#[allow(clippy::too_many_arguments)]
fn render_wav_attempt(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(yeban_model::AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
    start_frame: u64,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    progress: Option<&WavRenderProgress>,
) -> Result<WavRenderAttempt, WavExportError> {
    if options.frames == 0 {
        return Err(WavExportError::Empty("请求的帧数为 0".to_owned()));
    }
    // ⭐ 与现有导出**同一条**渲染路径；`start_frame` 是区间起点（绝对帧）。
    // ⭐ T-FIX-2006354：逐块进度回调（`None` ⇒ 不上报，旧行为）。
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
    // 响度归一化与旧路径同一顺序：渲染后、量化前；失败即返回，⛔ 不落盘。
    let loudness_report = match options.loudness {
        None => None,
        Some(preset) => Some(apply_loudness_preset(
            &mut rendered.samples,
            &mut rendered.digest,
            options.channels,
            options.sample_rate,
            &preset,
        )?),
    };
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    let clipped_samples = clipped_sample_count(&rendered.samples);
    let (true_peak_dbfs, integrated_lufs, loudness_range_lu) =
        measure_master_metrics(&rendered.samples, options.channels, options.sample_rate);
    if wav_export_cancelled(cancel.as_ref()) {
        return Err(WavExportError::Cancelled);
    }
    Ok(WavRenderAttempt {
        rendered,
        loudness_report,
        clipped_samples,
        true_peak_dbfs,
        integrated_lufs,
        loudness_range_lu,
    })
}

/// 与 [`export_wav_with_sfz_file_and_assets_under`] 相同，但支持**区间起点**与
/// GUI 的预检自动限制器。
///
/// - `start_frame`：区间起点（绝对帧），`options.frames` 是从该帧起的输出帧数；
///   `0` ⇒ 与旧路径逐位相同。
/// - `auto_limiter_if_hot`：仅 GUI 调用方传 `true`。先按用户当前限制器设置渲染一次，
///   若预检真峰值 > [`GUI_LOOP_CLIP_GUARD_DBFS`] 且限制器关着，则在**写盘之前**
///   用限制器再渲染一次；失败照旧不落盘。CLI/MCP 旧入口传 `false`，语义一位不改。
///
/// # Errors
///
/// 与 [`export_wav_with_sfz_file_and_assets_under`] 相同。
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
/// 取消 ⇒ [`WavExportError::Cancelled`]，目标路径一位不动。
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
/// 但不带 ADM 目录（CLI/既有调用方的缺省：不写 ADM）。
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

/// 与 [`export_wav_with_sfz_file_and_assets_under_range_cancellable`] 相同，但落盘
/// 目标带显式写入策略（GUI 的 create-only 目标走这里，⛔ 不被范围导出绕过）。
///
/// # Errors
///
/// 与 [`export_wav_with_sfz_file_and_assets_under`] 相同；create-only 目标已存在
/// 时在渲染前与落盘时各拒绝一次。
#[allow(clippy::too_many_arguments)]
pub fn export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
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
    adm_dir: Option<&Path>,
    progress: Option<&WavRenderProgress>,
) -> Result<WavExportExecution, WavExportError> {
    let path = target.path();
    // T-FIX-2005746：范围/ADM 导出同样先过后缀门（渲染前拒绝未知后缀）。
    ensure_export_suffix_supported(path)?;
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
    // Range export shares the non-range export sample-rate contract: the
    // engine advances at the project rate, so a mismatched request is
    // refused before rendering instead of writing a mislabelled file.
    let project_rate = project.sample_rate().hz();
    if options.sample_rate != project_rate {
        return Err(WavExportError::SampleRateMismatch {
            requested: options.sample_rate,
            project: project_rate,
        });
    }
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
    let preflight_true_peak_dbfs = attempt.true_peak_dbfs;
    let mut auto_limiter_engaged = false;
    if auto_limiter_if_hot
        && !options.limiter
        && let Some(peak) = preflight_true_peak_dbfs
        && peak > GUI_LOOP_CLIP_GUARD_DBFS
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
    let effective_limiter = options.limiter;
    let WavRenderAttempt {
        rendered,
        loudness_report,
        clipped_samples,
        true_peak_dbfs,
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
    let headroom_db = true_peak_dbfs.map(|peak| -peak);
    // 建议值的输入：真峰值可测就用它；测不出就如实退到样本峰值（`basis` 逐字说明）。
    let trim_basis = if true_peak_dbfs.is_some() {
        "truePeakDbtp"
    } else {
        "samplePeakDbfs"
    };
    let trim_basis_dbfs = true_peak_dbfs.unwrap_or_else(|| dbfs(sample_peak(&samples)));
    let suggested_trim = suggested_trim_db(trim_basis_dbfs);
    // ⭐ 最响的源：并列时取 `node` 字典序**最小**的（与 MCP 的 `max_by` 同一条 tie-break）。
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
    // ⭐ `T-FIX-2005108`：同 [`lossy_container_for_path`]；带了 ADM 目录却把后缀写成
    // `.mp3` / `.ogg` 会被写入器响亮拒绝（ADM 只允许 BW64）。
    let planned_container = lossy_container_for_path(path).unwrap_or(options.container);
    let (bytes, bits, durability_warning) = write_interleaved_wav_to_target_with_adm(
        target,
        &samples,
        u16::try_from(options.channels).unwrap_or(u16::MAX),
        options.sample_rate,
        options.seed,
        options.bit_depth,
        planned_container,
        adm.as_ref(),
    )?;
    // 审计 122：digest 口径改为导出文件字节的 SHA256（不是渲染样本的摘要）。
    // 已写出的文件读不到 ⇒ 如实退回原来的渲染摘要，并用 digest_kind 标明口径。
    let (digest, digest_kind) = match file_sha256_hex(path) {
        Some(hex) => (hex, "file-sha256"),
        None => (digest, "render-output"),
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
        true_peak_dbtp: true_peak_dbfs,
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
    };
    Ok(WavExportExecution {
        report,
        effective_limiter,
        auto_limiter_engaged,
        preflight_true_peak_dbfs,
    })
}

/// ⭐ **把交错 `f32` 量化并落成一个 WAV**（`[ARCH-SEC-004]` 的"拒绝 ⇒ 不留半成品"
/// 由 `write_plain_wav` 保证：它先校验，再写同目录临时文件，成功后才原子替换目标）。
///
/// ⚠ ⭐ 为什么它必须是一个**共享**函数（⛔ 不是复制一份）：`--export-wav` 与
/// `--midi-in-render` 都要把"内存里的 f32"变成"同一个格式的抖动 PCM"。
/// 两份实现迟早会漂移（位深 / 抖动种子 / 量化取整任一处不同，产物就不再可比）——
/// 那正是"同一份渲染、两种字节"这类最难查的缺陷。⇒ ⭐ **唯一实现**在这里。
///
/// 量化与容器格式**都不在本函数里选择**：位深由调用方给的 `bit_depth` 决定
/// （`quantize` 按它选抖动器，`format_of` 按缓冲反推容器字段 ⇒ 两者不可能不一致），
/// 容器字段的合法性由 `write_plain_wav` 的 `check_match` 兜底。
///
/// 返回 `(文件字节数, 位深, 持久化警告)`：字节数取自**落盘后的 `metadata`**（⛔ 不是推算值）；
/// 警告是落盘层原样透传的 `Durability::Warning` 文案（`None` = 完全落盘），
/// ⛔ 调用方不得静默丢弃（T-FIX-2008422：此前这里以下划线忽略它）。
///
/// # Errors
///
/// [`WavExportError::Write`]（WAV 头/缓冲被拒，或写中 I/O 失败）或
/// [`WavExportError::Io`]（读回尺寸失败）。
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
///
/// - 没有目录（`None`）⇒ `Ok(None)`：不写任何 ADM，回执必须明说未写；
/// - 目录存在但一个块文件都没有 ⇒ **响亮失败**，不冒充"没有数据"；
/// - 空文件 / 读失败 ⇒ 失败（⛔ 不写空块）。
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
/// `WavDurability::Warning`（rename 成功、目录刷盘失败）带出来给导出回执。
/// ⛔ 不复制第二份量化器；⚠ 警告不是写入失败，文件已替换。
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
    write_interleaved_wav_to_target_with_adm(
        target,
        samples,
        channels,
        sample_rate,
        seed,
        bit_depth,
        ExportContainer::Wav,
        None,
    )
}

/// 与 [`write_interleaved_wav_to_target`] 同一份量化器/抖动；`Bw64` 走
/// [`yeban_render::rf64`] 的容器写入器（与 MCP 同一条实现）。
///
/// `adm = None` ⇒ 不写任何 ADM 块（BW64 只是 ds64/fmt/fact/bext/data 子集）。
/// ADM 只允许 `Bw64`；`Wav + adm` 在写任何字节之前响亮拒绝。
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
) -> Result<(u64, u16, Option<String>), WavExportError> {
    // ⭐ `T-FIX-2005108`：有损编码分支 —— **在量化之前**返回（编码器吃 f32 母带，
    // 抖动与位深都没有语义）。ADM 只允许 BW64 ⇒ 这里响亮拒绝，⛔ 不写任何字节。
    if container.is_lossy() {
        if let Some(_metadata) = adm {
            return Err(WavExportError::Write(
                "ADM 元数据只允许写进 BW64 容器；当前目标后缀是有损编码（.mp3 / .ogg），\
                 拒绝在任何字节落地前执行"
                    .to_owned(),
            ));
        }
        let codec = match container {
            ExportContainer::Mp3 => "mp3",
            _ => "ogg",
        };
        let encoded = lossy_encoder::encode(
            codec,
            samples,
            sample_rate,
            channels.max(1),
            LossySettings::default(),
        )
        .map_err(|error| WavExportError::Write(format!("{codec} 编码失败: {error}")))?;
        let durability = write_lossy_to_target(target, &encoded)?;
        let bytes = std::fs::metadata(target.path())
            .map_err(|error| WavExportError::Io(error.to_string()))?
            .len();
        // 位深报编码器输入的精度（见 [`WavExportReport::bits`] 的说明）。
        return Ok((bytes, 32, durability.warning().map(str::to_owned)));
    }
    let mut rng =
        DeterministicDitherRng::new(u32::try_from(seed & u64::from(u32::MAX)).unwrap_or(1));
    let buffer = quantize(samples, bit_depth, &mut rng);
    let format = format_of(&buffer, channels.max(1), sample_rate);
    if adm.is_some() && container != ExportContainer::Bw64 {
        return Err(WavExportError::Write(
            "ADM 元数据只允许写进 BW64 容器；当前容器是 WAV，拒绝在任何字节落地前执行".to_owned(),
        ));
    }
    let durability = match container {
        // 有损两种已在上面的分支返回；这里只剩 WAV 家族。
        ExportContainer::Wav => {
            write_plain_wav_to_target(target, &format, &buffer).map_err(|error| match error {
                WavPublishError::TargetExists { path } => WavExportError::TargetExists { path },
                other => WavExportError::Write(other.to_string()),
            })?
        }
        ExportContainer::Bw64 => {
            write_bw64_to_target(target, &format, &buffer, samples.len(), channels, adm)?
        }
        ExportContainer::Mp3 | ExportContainer::Ogg => {
            unreachable!("有损编码分支已在量化之前返回")
        }
    };
    let bytes = std::fs::metadata(target.path())
        .map_err(|error| WavExportError::Io(error.to_string()))?
        .len();
    Ok((
        bytes,
        format.bits_per_sample,
        durability.warning().map(str::to_owned),
    ))
}

/// 写有损编码（MP3 / OGG）：临时同目录文件 → `sync_all` → 发布（与 BW64 同一条范式）。
///
/// `CreateNew` 的"只发布到还没被占用的名字"语义照 WAV 发布器的口径：先 `persist_noclobber`
/// 式的排他发布，占用即 [`WavExportError::TargetExists`]（推迟到发布时刻判定，而不是
/// 提前查存在性 —— 提前查与真正发布之间的窗口会让两个并发导出互相覆盖）。
fn write_lossy_to_target(
    target: WavWriteTarget<'_>,
    encoded: &[u8],
) -> Result<WavDurability, WavExportError> {
    use std::io::Write as _;
    let path = target.path().to_path_buf();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temp = path.with_file_name(format!(
        ".{}.yeban-lossy-tmp-{}-{}",
        path.file_name()
            .map_or("export", |name| name.to_str().unwrap_or("export")),
        std::process::id(),
        nanos
    ));
    let outcome = (|| -> Result<(), WavExportError> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| WavExportError::Write(format!("创建临时编码文件失败: {error}")))?;
        let mut writer = std::io::BufWriter::new(file);
        writer
            .write_all(encoded)
            .map_err(|error| WavExportError::Write(format!("写编码文件失败: {error}")))?;
        writer
            .flush()
            .map_err(|error| WavExportError::Write(format!("刷编码文件失败: {error}")))?;
        writer
            .into_inner()
            .map_err(|error| WavExportError::Write(format!("收尾编码文件失败: {error}")))?
            .sync_all()
            .map_err(|error| WavExportError::Write(format!("同步编码文件失败: {error}")))?;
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
                // 某些文件系统经硬链接发布，旧名可能还在；清一次（清不掉不影响已发布的内容）。
                let _ = std::fs::remove_file(&temp);
            }
        }
        Ok(())
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    outcome?;
    Ok(WavDurability::Durable)
}

/// 写 BW64：临时同目录文件 → `sync_all` → rename（与普通 WAV 的发布顺序一致）。
fn write_bw64_to_target(
    target: WavWriteTarget<'_>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
    samples_len: usize,
    channels: u16,
    adm: Option<&AdmMetadata>,
) -> Result<WavDurability, WavExportError> {
    use std::io::Write as _;
    let path = target.path().to_path_buf();
    let payload = buffer.to_le_bytes();
    let frames = u64::try_from(samples_len / usize::from(channels.max(1))).unwrap_or(0);
    let plan = ContainerPlan::for_payload_with_adm(
        ContainerKind::Bw64,
        *format,
        payload.len() as u64,
        frames,
        None,
        adm.cloned().unwrap_or_default(),
    );
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temp = path.with_file_name(format!(
        ".{}.yeban-bw64-tmp-{}-{}",
        path.file_name()
            .map_or("export", |name| name.to_str().unwrap_or("export")),
        std::process::id(),
        nanos
    ));
    let outcome = (|| -> Result<(), WavExportError> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| WavExportError::Write(format!("创建临时 BW64 失败: {error}")))?;
        let mut writer = std::io::BufWriter::new(file);
        write_container(&mut writer, &plan, &payload)
            .map_err(|error| WavExportError::Write(format!("写 BW64 失败: {error}")))?;
        writer
            .flush()
            .map_err(|error| WavExportError::Write(format!("刷 BW64 失败: {error}")))?;
        writer
            .into_inner()
            .map_err(|error| WavExportError::Write(format!("收尾 BW64 失败: {error}")))?
            .sync_all()
            .map_err(|error| WavExportError::Write(format!("同步 BW64 失败: {error}")))?;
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
