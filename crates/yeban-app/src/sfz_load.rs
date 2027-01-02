//! SFZ 乐器**装载**与**离线音符探测**（用户："加载一个 SFZ ⇒ 出声"）。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use yeban_decode::{DecodeError, DecodeOptions, decode_path};
use yeban_dsp::math::note_to_hz;
use yeban_engine::sfz_instrument::{
    InMemorySample, NotationShiftSource, SampleLoop, SfzInstrument, SfzPlan,
};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::{AssetHash, EntityId};
use yeban_render::wav::WavError;
use yeban_sfz::error::SfzError;
use yeban_sfz::instrument::{BuiltinWaveform, builtin_waveform_pcm, is_builtin_silence_sample};
use yeban_sfz::notation::{NotationDetection, NotationMissReason};
use yeban_sfz::parser::Warning;
use yeban_sfz::parser::{IncludeBase, IncludeHit, IncludeIssue, ParseLimits};

/// ⭐ **控制侧读盘计数器**（任务单 `#80` 的缓存判据的**可观测量**）。
pub mod read_probe {
    use std::cell::Cell;

    thread_local! {
        static SFZ_TEXT_READS: Cell<u64> = const { Cell::new(0) };
        static SAMPLE_DECODES: Cell<u64> = const { Cell::new(0) };
    }

    /// 一次读盘读数的**快照**（单位：次）。
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SfzReadCounts {
        /// SFZ 文本文件的读盘尝试次数。
        pub sfz_text_reads: u64,
        /// 样本（WAV 走 hound；其余走 `yeban_decode`，任务单 `#85`）的解码尝试次数。
        pub sample_decodes: u64,
    }

    impl SfzReadCounts {
        /// 两个分量之和（仍是一个"次数"）。
        #[must_use]
        pub const fn total(self) -> u64 {
            self.sfz_text_reads + self.sample_decodes
        }

        /// 相对 `earlier` 的**增量**（`self − earlier`，逐分量）。
        #[must_use]
        pub const fn since(self, earlier: Self) -> Self {
            Self {
                sfz_text_reads: self.sfz_text_reads.saturating_sub(earlier.sfz_text_reads),
                sample_decodes: self.sample_decodes.saturating_sub(earlier.sample_decodes),
            }
        }
    }

    /// 此刻**本线程**的读数。
    #[must_use]
    pub fn counts() -> SfzReadCounts {
        SfzReadCounts {
            sfz_text_reads: SFZ_TEXT_READS.with(Cell::get),
            sample_decodes: SAMPLE_DECODES.with(Cell::get),
        }
    }

    /// 记一次 SFZ 文本读盘尝试（[`super::load_sfz_with_instrument`] 唯一调用点）。
    pub(super) fn note_sfz_text_read() {
        SFZ_TEXT_READS.with(|counter| counter.set(counter.get().saturating_add(1)));
    }

    /// 记一次样本解码尝试（[`super::read_sample_file`] 唯一调用点）。
    pub(super) fn note_sample_decode() {
        SAMPLE_DECODES.with(|counter| counter.set(counter.get().saturating_add(1)));
    }

    /// 批量记入并行工作线程完成的样本解码尝试次数（保持与单线程口径一致）。
    pub(super) fn add_sample_decodes(count: u64) {
        SAMPLE_DECODES.with(|counter| counter.set(counter.get().saturating_add(count)));
    }
}

/// 探测用的样本源（440 Hz 内存正弦）的文案——报告行里逐字使用。
pub const SAMPLE_SOURCE: &str = yeban_sfz::IN_MEMORY_SINE_SOURCE;

/// ⭐ 任务单 `#217`：`source=` 里**内建静音伪样本**的文案。
pub const BUILTIN_SILENCE_SOURCE: &str = "builtin-silence(*silence)";

/// ⭐ T-FIX-2014335：`source=` 里**内建波形伪样本**的文案前缀
pub const BUILTIN_WAVEFORM_SOURCE_PREFIX: &str = "builtin-waveform";

/// ⭐ T-FIX-2014335：内建波形生成缓冲的帧数 —— 1 秒 @ 48 kHz。1 秒足够让
const BUILTIN_WAVEFORM_FRAMES: usize = 48_000;

/// ⭐ T-FIX-2014335：为一条 ARIA 内建波形生成共享表里的那份 [`InMemorySample`]。
fn builtin_waveform_sample_data(waveform: BuiltinWaveform, keycenter: i32) -> InMemorySample {
    let freq_hz = note_to_hz(keycenter as f32);
    InMemorySample {
        pcm: Arc::new(builtin_waveform_pcm(
            waveform,
            48_000.0,
            freq_hz,
            BUILTIN_WAVEFORM_FRAMES,
        )),
        channels: 1,
        sample_hz: 48_000.0,
        loop_points: Some(SampleLoop {
            start: 0,
            end: BUILTIN_WAVEFORM_FRAMES as u32,
        }),
        dfd: None,
    }
}

/// 探测音符的默认音高（A4）。
pub const DEFAULT_PROBE_NOTE: u8 = 60;

/// 探测用的力度。
pub const DEFAULT_PROBE_VELOCITY: u8 = 100;

/// 装载失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SfzLoadError {
    /// 读文件失败。
    Read(String),
    /// SFZ 文本非法（语法/超限）—— 引擎原样透出的裁决。
    Parse(String),
    /// 样本文件读取/解码失败（⭐ 任务单 `#85` 起格式面 = PCM／float WAV **＋ FLAC／OGG**）。
    Sample(String),
    /// 代际已前进：这份 SFZ 装载已被更新的请求取代，中止（L-03）。
    Cancelled(String),
}

impl core::fmt::Display for SfzLoadError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Read(reason) => write!(formatter, "读 SFZ 失败: {reason}"),
            Self::Parse(reason) => write!(formatter, "SFZ 非法: {reason}"),
            Self::Sample(reason) => write!(formatter, "样本读取失败: {reason}"),
            Self::Cancelled(reason) => write!(formatter, "SFZ 装载已取消: {reason}"),
        }
    }
}

impl core::error::Error for SfzLoadError {}

/// 代际取消令牌（L-03）：后台装载在解码每个样本前检查它。
#[derive(Clone, Debug)]
pub struct SfzLoadGeneration {
    current: std::sync::Arc<std::sync::atomic::AtomicU64>,
    expected: u64,
}

impl SfzLoadGeneration {
    /// 新令牌：`current` 为共享计数器，`expected` 为派发时代际。
    #[must_use]
    pub fn new(current: std::sync::Arc<std::sync::atomic::AtomicU64>, expected: u64) -> Self {
        Self { current, expected }
    }

    /// 代际是否已前进（本件工作已被更新的请求取代）。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.current.load(std::sync::atomic::Ordering::SeqCst) != self.expected
    }
}

/// T-FIX-2003884：给 SFZ 装载失败附加上**受影响轨道**身份（`轨道 轨名(ULID): ...`
#[must_use]
pub fn with_track_context(
    error: SfzLoadError,
    track: EntityId,
    track_name: Option<&str>,
) -> SfzLoadError {
    let id = track.to_canonical_string();
    let label = match track_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("轨道 {name}({id})"),
        None => format!("轨道 {id}"),
    };
    let attach = |reason: String| {
        if reason.starts_with("轨道 ") {
            reason
        } else {
            format!("{label}: {reason}")
        }
    };
    match error {
        SfzLoadError::Read(reason) => SfzLoadError::Read(attach(reason)),
        SfzLoadError::Parse(reason) => SfzLoadError::Parse(attach(reason)),
        SfzLoadError::Sample(reason) => SfzLoadError::Sample(attach(reason)),
        SfzLoadError::Cancelled(reason) => SfzLoadError::Cancelled(attach(reason)),
    }
}

/// 一次音符探测的读数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SfzProbeReading {
    /// 探测音高。
    pub note: u8,
    /// 探测力度。
    pub velocity: u8,
    /// `render_note_into` 写入的帧数（`0` = 没有匹配区域，**合法**：该音符不发声）。
    pub frames: usize,
    /// 输出能量 `Σx²`（`0.0` = 静音）。
    pub energy: f32,
}

impl SfzProbeReading {
    /// `true` 表示这次探测**真的出了声**（有帧且能量大于 0）。
    #[must_use]
    pub fn is_audible(&self) -> bool {
        self.frames > 0 && self.energy > 0.0
    }
}

/// 一条被忽略的未知 opcode：名字 + 首次出现的行号。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownOpcodeNote {
    /// opcode 名（原文，大小写敏感）。
    pub name: String,
    /// 首次扫到它的行号（1-based；与解析器 `Warning::UnknownOpcode.line` 同源）。
    pub line: usize,
}

/// 解析告警的**结构化摘要**（T-FIX-485）：未知 opcode 计数 + 前若干条名字/行号 + 截断事实。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SfzWarningsSummary {
    /// 解析器给出的告警总条数（含 `Truncated` 标记本身）。
    pub total: usize,
    /// 未知 opcode 的**去重后**条数（解析器按名去重）。
    pub unknown_opcode_count: usize,
    /// 未知 opcode 的前若干条（名字 + 行号，按解析顺序）。
    pub unknown_opcodes: Vec<UnknownOpcodeNote>,
    /// 解析器的告警表是否被 `max_warnings` 截断过。
    pub truncated: bool,
    /// 截断时实际保留的实质告警条数（未截断 ⇒ 0）。
    pub kept: usize,
    /// 截断时被丢弃的实质告警条数（未截断 ⇒ 0）。
    pub dropped: usize,
    /// 前若干条**全部类别**的告警原文（`Truncated` 标记除外，最多
    pub warning_lines: Vec<String>,
    /// 钳位类告警的条数（`ClampedStaticValue` ＋ `ClampedModulationDepth`）。
    pub clamped_count: usize,
}

/// 未知 opcode 预览最多列几条（其余靠计数交代）。
pub const MAX_UNKNOWN_OPCODE_PREVIEW: usize = 8;

impl SfzWarningsSummary {
    /// 从解析器的告警切片折叠出摘要（唯一入口：报告与回执读的是同一份）。
    #[must_use]
    pub fn from_warnings(warnings: &[Warning]) -> Self {
        let mut summary = Self {
            total: warnings.len(),
            ..Self::default()
        };
        for warning in warnings {
            if !matches!(warning, Warning::Truncated { .. }) {
                if summary.warning_lines.len() < MAX_UNKNOWN_OPCODE_PREVIEW {
                    summary.warning_lines.push(warning.to_string());
                }
                if matches!(
                    warning,
                    Warning::ClampedModulationDepth { .. } | Warning::ClampedStaticValue { .. }
                ) {
                    summary.clamped_count += 1;
                }
            }
            match warning {
                Warning::UnknownOpcode { line, name } => {
                    summary.unknown_opcode_count += 1;
                    if summary.unknown_opcodes.len() < MAX_UNKNOWN_OPCODE_PREVIEW {
                        summary.unknown_opcodes.push(UnknownOpcodeNote {
                            name: name.clone(),
                            line: *line,
                        });
                    }
                }
                Warning::Truncated { kept, dropped } => {
                    summary.truncated = true;
                    summary.kept = *kept;
                    summary.dropped = *dropped;
                }
                _ => {}
            }
        }
        summary
    }

    /// 一条告警都没有（未截断、无未知 opcode、总数为 0）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// 预览串：`name@line,name@line[,…]`；无未知 opcode ⇒ `-`。
    #[must_use]
    pub fn preview(&self) -> String {
        if self.unknown_opcodes.is_empty() {
            return "-".to_owned();
        }
        self.unknown_opcodes
            .iter()
            .map(|note| format!("{}@{}", note.name, note.line))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// 回执字段（`key=value`，与 `load-sfz` 其余字段同一形态；⛔ 不在这里拼散文）。
    #[must_use]
    pub fn receipt_fields(&self) -> Vec<String> {
        vec![
            format!("warnings={}", self.total),
            format!("unknownOpcodes={}", self.unknown_opcode_count),
            format!("clampedWarnings={}", self.clamped_count),
            format!("unknownOpcodeList={}", self.preview()),
            format!(
                "warningsTruncated={}",
                if self.truncated { "yes" } else { "no" }
            ),
            format!(
                "warningsKept={} warningsDropped={}",
                self.kept, self.dropped
            ),
        ]
    }
}

/// Max missing-sample names listed in load reports and warnings.
pub const MISSING_NAMES_SHOWN: usize = 5;

/// 装载报告（形态照 `MidiImportReport`：路径／字节／区域数／探测读数／诚实字段）。
#[derive(Clone, Debug, PartialEq)]
pub struct SfzLoadReport {
    /// SFZ 文件路径。
    pub path: PathBuf,
    /// 文件字节数。
    pub bytes: u64,
    /// 区域数（`SfzInstrument::region_count`）。
    pub regions: usize,
    /// 探测读数（`probe_note = None` 时为 `None`）。
    pub probe: Option<SfzProbeReading>,
    /// 乐器样本来源文案：有文件样本时如实写 `sfz(file sample)`，无文件样本才写探测用的
    /// [`SAMPLE_SOURCE`]（`probe_note_energy` 本身始终以内存正弦探针触发）。
    pub sample_source: String,
    /// 是否已经接到导出/录音的音源上：默认 `false`（本次装载**没有请求**导出/录音），
    pub wired_to_export: bool,
    /// ⭐ `#206`：`#include` **容错展开时被跳过的**目标（文件不存在 / glob 无匹配）。
    pub include_issues: Vec<IncludeIssue>,
    /// ⭐ T-FIX-2005425：成功命中的 `#include`（含**实际落盘路径**与所用基准）。
    pub include_hits: Vec<IncludeHit>,
    /// ⭐ T-FIX-485：解析告警的结构化摘要（未知 opcode / 截断事实）。
    pub warnings: SfzWarningsSummary,
    /// ⭐ T-FIX-2016039：轻量缺失样本探针的结果（`sample=` 原文 + 可判别原因，
    /// 与缺音源弹窗的 `RegionSampleTable::missing_reasons` **同口径分类**
    /// ——共用 [`classify_resolve_error`]——但**不解码 PCM**：只判样本文件
    /// 在不在磁盘上。文件在磁盘上、但解不出 PCM 的情形不在此列，仍由缺音源
    /// 弹窗（解码口径）覆盖；两条链在「文件缺失」这一主因上口径一致。
    pub missing_samples: Vec<MissingSample>,
    /// ⭐ 阶段 2：(b) 记法检测的**结构化报告**（命中/未命中原因 + 证据计数）。
    pub notation: Option<NotationDetection>,
    /// ⭐ 阶段 2：实际施加的**外部移位**（半音；文件自带 (a) 之外的那份）。
    pub notation_shift: i32,
    /// ⭐ 阶段 2：外部移位的来源（自动检测／手动覆盖／无）。
    pub notation_source: NotationShiftSource,
    /// ⭐ 阶段 2：文件自带移位 (a) 的**逐 region 归属**（`(region 下标, 半音)`，
    pub declared_shifts: Vec<(usize, i32)>,
    /// ⭐ 阶段 2：**移位后**实际覆盖键位范围（`min(lokey) ..= max(hikey)`，
    pub key_range: Option<(i32, i32)>,
}

impl SfzLoadReport {
    /// 一行可读摘要（CLI 打印它）。
    #[must_use]
    pub fn summary(&self) -> String {
        // ⭐ T-FIX-2016039：缺失数直接读装载时算好的探针结果，不再重扫文件
        // （与面板行同一份数据，不另起统计）。
        let missing_samples = self.missing_samples.len().to_string();
        let include_fallback = self
            .include_hits
            .iter()
            .filter(|hit| hit.base == IncludeBase::ProgramsDirectory)
            .count();
        let probe = match self.probe {
            Some(reading) => format!(
                "{}:{}:{}:{}",
                reading.note, reading.velocity, reading.frames, reading.energy
            ),
            None => "-".to_owned(),
        };
        format!(
            "loaded-sfz: path={} bytes={} regions={} include_issues={} include_fallback={} missing_samples={} sample_source={} probe(note:vel:frames:energy)={probe} wired_to_export={} warnings={} unknown_opcodes={} unknown_opcode_list={} warnings_truncated={} warnings_kept={} warnings_dropped={}",
            self.path.display(),
            self.bytes,
            self.regions,
            self.include_issues.len(),
            include_fallback,
            missing_samples,
            self.sample_source,
            if self.wired_to_export { "yes" } else { "no" },
            self.warnings.total,
            self.warnings.unknown_opcode_count,
            self.warnings.preview(),
            if self.warnings.truncated { "yes" } else { "no" },
            self.warnings.kept,
            self.warnings.dropped,
        )
    }

    /// ⭐ 阶段 2：记法适配的**响亮报告行**（⛔ 绝不静默移位是硬口径）。
    #[must_use]
    pub fn notation_lines(&self) -> Vec<String> {
        notation_report_lines(
            &self.declared_shifts,
            self.notation_source,
            self.notation_shift,
            self.notation.as_ref(),
        )
    }

    /// ⭐ T-FIX-999：GUI「SFZ 装载报告」面板的**逐轨文本**（空 ⇒ 无装载告警）。
    #[must_use]
    pub fn panel_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.warnings.total > 0 {
            lines.push(format!(
                "解析告警 {} 条（钳位 {}，未知 opcode {}）",
                self.warnings.total,
                self.warnings.clamped_count,
                self.warnings.unknown_opcode_count
            ));
            lines.extend(self.warnings.warning_lines.iter().cloned());
            if self.warnings.truncated {
                lines.push(format!(
                    "告警表被截断：保留 {} 条，丢弃 {} 条",
                    self.warnings.kept, self.warnings.dropped
                ));
            }
        }
        for issue in &self.include_issues {
            lines.push(format!("include 缺口：{issue}"));
        }
        for hit in &self.include_hits {
            if hit.base == IncludeBase::ProgramsDirectory {
                lines.push(format!(
                    "include 回退：第 {} 行 `#include \"{}\"` 命中 {}（Programs 基准）",
                    hit.line, hit.path, hit.resolved
                ));
            }
        }
        // ⭐ T-FIX-2016039：缺失样本进面板（与缺音源弹窗同形：计数 + 文件名 +
        // 逐条原因；弹窗关后这份面板文本仍在，鼓轨无声的原因不再只藏在弹窗里）。
        if !self.missing_samples.is_empty() {
            lines.push(missing_samples_panel_line(&self.missing_samples));
        }
        lines.extend(self.notation_lines());
        lines
    }
}

/// ⭐ T-FIX-2016039：缺失样本的面板行（与缺音源弹窗 `missing_reason_detail`
/// 同形：计数 + 文件名 + 逐条原因；多于 5 条时只列前 5 条并注明总数，
/// 5 这一上限与 `MISSING_NAMES_SHOWN` 一致）。
fn missing_samples_panel_line(missing: &[MissingSample]) -> String {
    let entries: Vec<String> = missing
        .iter()
        .take(MISSING_NAMES_SHOWN)
        .map(|sample| sample.short_label())
        .collect();
    let more = if missing.len() > MISSING_NAMES_SHOWN {
        format!(
            "（共 {} 个，仅列前 {MISSING_NAMES_SHOWN} 个）",
            missing.len()
        )
    } else {
        String::new()
    };
    format!(
        "缺失样本 {} 件：{}{}",
        missing.len(),
        entries.join("、"),
        more
    )
}

/// ⭐ 记法适配响亮行的**唯一**文案构造（装载报告与解码报告共用）。
fn notation_report_lines(
    declared_shifts: &[(usize, i32)],
    notation_source: NotationShiftSource,
    notation_shift: i32,
    notation: Option<&NotationDetection>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if !declared_shifts.is_empty() {
        let mut values: Vec<i32> = declared_shifts.iter().map(|&(_, shift)| shift).collect();
        values.sort_unstable();
        values.dedup();
        let rendered: Vec<String> = values.iter().map(|value| format!("{value:+}")).collect();
        lines.push(format!(
            "记法适配：文件自带移位（note_offset/octave_offset）在 {} 个 region 生效：{} 半音",
            declared_shifts.len(),
            rendered.join("/")
        ));
    }
    match notation_source {
        NotationShiftSource::AutoDetected => {
            if let Some(detection) = notation {
                lines.push(format!(
                    "记法适配：检测到八度记法冲突，已整体移位 {:+} 半音；证据 {}/{} 个音名 region 的嵌入根音一致（带采样 region 共 {} 个）",
                    notation_shift,
                    detection.matching_count(),
                    detection.evidence_count,
                    detection.sampled_region_count,
                ));
            }
        }
        NotationShiftSource::ManualOverride => {
            if notation_shift != 0 {
                lines.push(format!(
                    "记法适配：按工程手动八度覆盖移位 {:+} 半音（手动覆盖优先，自动检测未运行）",
                    notation_shift,
                ));
            }
        }
        NotationShiftSource::None => {
            if let Some(detection) = notation {
                if detection.miss_reason == Some(NotationMissReason::NoEvidence) {
                    lines.push(format!(
                        "记法适配：文件用音名写键位（{} 个 region），但采样没有嵌入根音，自动检测零证据、未移位（notation_shift=0 reason=no_evidence evidence={}/{}）；若按作者键位触发静音，多半是采样库的八度记法与夜半的 IPN（C4=60）不一致，可用八度覆盖修正（setTrackSampler 的 noteOctaveOverride 或乐器面板）",
                        detection.named_key_region_count,
                        detection.evidence_count,
                        detection.sampled_region_count,
                    ));
                } else if let Some(suspected) = detection.suspected_shift {
                    let reason = detection
                        .miss_reason
                        .map_or("证据不足", |reason| reason.describe());
                    lines.push(format!(
                        "记法适配：疑似八度记法偏移 {:+} 半音，证据不足未自动移位（{reason}）；可在乐器面板手动设八度覆盖，或用 setTrackSampler 的 noteOctaveOverride 写入工程",
                        suspected,
                    ));
                }
            }
        }
    }
    lines
}

/// 装载一份 SFZ 并（可选）探测一个音符。
pub fn load_sfz(
    path: &Path,
    probe_note: Option<u8>,
    engine_hz: f32,
) -> Result<SfzLoadReport, SfzLoadError> {
    load_sfz_with_instrument(path, probe_note, engine_hz).map(|(report, _instrument)| report)
}

/// 与 [`load_sfz`] 相同，但**同时交出乐器本体**（`--sfz` ＋ `--export-wav` 接线要用它发声）。
pub fn load_sfz_with_instrument(
    path: &Path,
    probe_note: Option<u8>,
    engine_hz: f32,
) -> Result<(SfzLoadReport, SfzInstrument), SfzLoadError> {
    load_sfz_adapted(path, probe_note, engine_hz, None)
}

/// ⭐ 阶段 2：与 [`load_sfz_with_instrument`] 相同，但调用方给出 (c) **手动
pub fn load_sfz_adapted(
    path: &Path,
    probe_note: Option<u8>,
    engine_hz: f32,
    override_shift: Option<i32>,
) -> Result<(SfzLoadReport, SfzInstrument), SfzLoadError> {
    load_sfz_adapted_cancellable(path, probe_note, engine_hz, override_shift, None, None)
}

/// Cancellable, progress-reporting variant of [`load_sfz_adapted`].
pub fn load_sfz_adapted_cancellable(
    path: &Path,
    probe_note: Option<u8>,
    engine_hz: f32,
    override_shift: Option<i32>,
    generation: Option<&SfzLoadGeneration>,
    on_progress: Option<&dyn Fn(SfzLoadProgress)>,
) -> Result<(SfzLoadReport, SfzInstrument), SfzLoadError> {
    let check_cancelled = || -> Result<(), SfzLoadError> {
        if generation.is_some_and(SfzLoadGeneration::is_cancelled) {
            Err(SfzLoadError::Cancelled(path.display().to_string()))
        } else {
            Ok(())
        }
    };
    check_cancelled()?;
    if let Some(cb) = on_progress {
        cb(SfzLoadProgress {
            decoded: 0,
            total: 1,
            current_file: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        });
    }
    read_probe::note_sfz_text_read();
    let text = std::fs::read_to_string(path)
        .map_err(|error| SfzLoadError::Read(format!("读 `{}` 失败: {error}", path.display())))?;
    check_cancelled()?;
    let bytes = u64::try_from(text.len()).unwrap_or(u64::MAX);
    let limits = ParseLimits::default();
    let base_dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let entry = path.file_name().and_then(|name| name.to_str());
    let mut instrument = match entry {
        Some(entry) if !entry.is_empty() => {
            SfzInstrument::load_with_includes(text, base_dir, entry, &limits)
        }
        _ => SfzInstrument::load(text, &limits),
    }
    .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    check_cancelled()?;
    // ⭐ T-FIX-2016037：0 region 的 SFZ 不能发声——解析器照单全收（无 region、无告警），
    // 装载报告随之显示“无装载告警”，用户直到播放才发现无声。默认不能静默：在权威加载层
    // 直接拒绝，全部调用方（GUI 装载报告、load-sfz、CLI、解码）共用这一裁决；纯
    // `<control>`/`<group>` 头文件与非 SFZ 文本同样 0 region，一并拒绝（它们都不含可发声的区域）。
    if instrument.region_count() == 0 {
        return Err(SfzLoadError::Parse(crate::tr!(
            "文件不含任何 <region>（0 regions），无法发声：请确认文件是有效的 SFZ 乐器"
        )));
    }
    let resolver = SamplePathResolver::new(path);
    let root_cache = std::cell::RefCell::new(BTreeMap::<PathBuf, Option<i32>>::new());
    let smpl_cancelled = std::cell::Cell::new(false);
    let smpl_checked = std::cell::Cell::new(0usize);
    let total_regions = instrument.region_count().max(1);
    let adaptation = instrument
        .adapt_notation(
            &|sample_path| {
                if smpl_cancelled.get() || generation.is_some_and(SfzLoadGeneration::is_cancelled) {
                    smpl_cancelled.set(true);
                    return None;
                }
                let idx = smpl_checked.get().saturating_add(1);
                smpl_checked.set(idx);
                if let Some(cb) = on_progress {
                    let name = Path::new(sample_path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    cb(SfzLoadProgress {
                        decoded: idx.min(total_regions),
                        total: total_regions,
                        current_file: name,
                    });
                }
                let resolved = ok_or_return!(resolver.resolve(Path::new(sample_path)), None);
                if !is_wav_suffix(&resolved) {
                    return None;
                }
                root_cache
                    .borrow_mut()
                    .entry(resolved.clone())
                    .or_insert_with(|| read_wav_smpl_unity_note(&resolved))
                    .as_ref()
                    .copied()
            },
            override_shift,
        )
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    if smpl_cancelled.get() {
        return Err(SfzLoadError::Cancelled(path.display().to_string()));
    }
    check_cancelled()?;
    let (declared_shifts, light_samples): (Vec<(usize, i32)>, Vec<String>) = instrument
        .with_instrument(|parsed| {
            let shifts = parsed.declared_note_shifts().collect();
            let samples = parsed
                .regions()
                .iter()
                .filter(|region| {
                    !region.is_builtin_silence() && region.builtin_waveform().is_none()
                })
                .map(|region| region.sample_path().into_owned())
                .collect();
            (shifts, samples)
        })
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let key_range = instrument
        .key_range()
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    check_cancelled()?;
    // ⭐ T-FIX-2016039：在已解析的乐器上跑轻量缺失样本探针（只判存在性、不解码
    // PCM），一次算好供摘要与面板行共用，不在两处各扫一遍。
    let missing_samples = missing_samples_light_from_samples(&light_samples, path, &resolver);
    check_cancelled()?;
    let sample_source = if light_samples.is_empty() {
        SAMPLE_SOURCE.to_owned()
    } else if missing_samples.is_empty() {
        "sfz(file sample)".to_owned()
    } else {
        format!("sfz(file sample; missing={})", missing_samples.len())
    };
    let probe = probe_note
        .map(|note| probe_note_energy(&instrument, note, engine_hz))
        .transpose()?;
    Ok((
        SfzLoadReport {
            path: path.to_path_buf(),
            bytes,
            regions: instrument.region_count(),
            probe,
            sample_source,
            wired_to_export: false,
            include_issues: instrument.include_issues().to_vec(),
            include_hits: instrument.include_hits().to_vec(),
            warnings: SfzWarningsSummary::from_warnings(instrument.warnings()),
            missing_samples,
            notation: adaptation.detection,
            notation_shift: adaptation.applied_shift,
            notation_source: adaptation.source,
            declared_shifts,
            key_range,
        },
        instrument,
    ))
}

/// 用一个内存正弦样本触发 `note`，返回帧数与能量（离线/控制侧）。
pub fn probe_note_energy(
    instrument: &SfzInstrument,
    note: u8,
    engine_hz: f32,
) -> Result<SfzProbeReading, SfzLoadError> {
    let frames = usize::try_from(engine_hz.max(1.0) as u64 / 2)
        .unwrap_or(1)
        .max(1);
    let source = InMemorySample::sine(440.0, engine_hz, frames);
    let mut out = vec![0.0_f32; frames];
    let written = match cc_seeds_of(instrument) {
        Some(seeds) => {
            let probe = |cc: u8| seeds.get(usize::from(cc)).copied().unwrap_or(0);
            instrument
                .render_note_into_with_cc(
                    &source,
                    note,
                    DEFAULT_PROBE_VELOCITY,
                    Some(&probe),
                    0.0,
                    &mut out,
                    engine_hz,
                )
                .map_err(|error| SfzLoadError::Parse(error.to_string()))?
        }
        None => instrument
            .render_note_into(&source, note, DEFAULT_PROBE_VELOCITY, &mut out, engine_hz)
            .map_err(|error| SfzLoadError::Parse(error.to_string()))?,
    };
    let energy: f32 = out.iter().map(|sample| sample * sample).sum();
    Ok(SfzProbeReading {
        note,
        velocity: DEFAULT_PROBE_VELOCITY,
        frames: written,
        energy,
    })
}

/// 把一个 SFZ 样本读成 [`InMemorySample`]（⭐ 任务单 `#85` 起支持 **FLAC／OGG**）。
pub fn read_sample_file(path: &Path) -> Result<(InMemorySample, u64, String), SfzLoadError> {
    decode_sample_classified(path).map_err(|failure| SfzLoadError::Sample(failure.detail))
}

/// [`read_sample_file`] 的实现体：**按后缀分派**两条解码腿，失败时**带上**可判别理由。
fn decode_sample_classified(
    path: &Path,
) -> Result<(InMemorySample, u64, String), UnreadableSample> {
    read_probe::note_sample_decode();
    decode_sample_classified_raw(path)
}

fn is_aiff_suffix(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("aif")
                || ext.eq_ignore_ascii_case("aiff")
                || ext.eq_ignore_ascii_case("aifc")
        })
}

fn is_flac_suffix(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("flac"))
}

fn decode_sample_classified_raw(
    path: &Path,
) -> Result<(InMemorySample, u64, String), UnreadableSample> {
    if is_wav_suffix(path) {
        decode_with_hound(path)
    } else if is_aiff_suffix(path) || is_flac_suffix(path) {
        let label = if is_flac_suffix(path) {
            "flac-dfd"
        } else {
            "aiff-dfd"
        };
        if let Ok(Some(dfd_desc)) = yeban_engine::dfd::DfdSampleDesc::probe_audio(
            path,
            yeban_engine::dfd::DEFAULT_DFD_PRELOAD_FRAMES,
        ) && dfd_desc.total_frames() > yeban_engine::dfd::DEFAULT_DFD_THRESHOLD_FRAMES
            && let Ok(head_pcm) = dfd_desc.read_preload_head()
        {
            let channels = dfd_desc.channels();
            let sample_rate = dfd_desc.sample_rate();
            let total_frames = dfd_desc.total_frames() as u64;
            let describe = format!(
                "{label}({} ch, {} Hz, {}, preload={}/{})",
                channels,
                sample_rate,
                dfd_desc.format().label(),
                dfd_desc.preload_frames(),
                dfd_desc.total_frames()
            );
            return Ok((
                InMemorySample {
                    pcm: Arc::new(head_pcm),
                    channels,
                    sample_hz: sample_rate as f32,
                    loop_points: None,
                    dfd: Some(Arc::new(dfd_desc)),
                },
                total_frames,
                describe,
            ));
        }
        decode_with_yeban_decode(path)
    } else {
        decode_with_yeban_decode(path)
    }
}

/// 后缀是不是**既有 hound 路径**的那一族（`wav` / `wave`，大小写不敏感）。
fn is_wav_suffix(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("wav") || extension.eq_ignore_ascii_case("wave")
        })
}

/// ⭐ **读 WAV 的 `smpl` 块里第一个 loop**（任务单 `#331`）。
fn read_wav_smpl_loop(path: &Path) -> Option<SampleLoop> {
    parse_wav_smpl_loop(&scan_wav_smpl_payload(path)?)
}

/// 内存字节腿的 `smpl` 块扫描（与 [`scan_wav_smpl_payload`] 同口径，零额外文件打开）。
fn scan_wav_smpl_payload_from_bytes(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let tag = &bytes[offset..offset + 4];
        let size = usize::try_from(u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]))
        .ok()?;
        let data_start = offset + 8;
        let data_end = data_start.checked_add(size)?;
        if data_end > bytes.len() {
            return None;
        }
        if tag == b"smpl" {
            let take = size.min(1024);
            return Some(&bytes[data_start..data_start + take]);
        }
        offset = data_end.checked_add(size & 1)?;
    }
    None
}

/// ⭐ **流式扫 chunk 取 `smpl` 块 payload**（loop 点与嵌入根音共用这一遍扫描）。
fn scan_wav_smpl_payload(path: &Path) -> Option<Vec<u8>> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff).ok()?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return None;
    }
    loop {
        let mut header = [0u8; 8];
        if file.read_exact(&mut header).is_err() {
            return None;
        }
        let size = u64::from(u32::from_le_bytes([
            header[4], header[5], header[6], header[7],
        ]));
        if &header[0..4] == b"smpl" {
            let take = usize::try_from(size.min(1024)).ok()?;
            let mut payload = vec![0u8; take];
            file.read_exact(&mut payload).ok()?;
            return Some(payload);
        }
        let skip = size + (size & 1);
        let skip = i64::try_from(skip).ok()?;
        if file.seek(SeekFrom::Current(skip)).is_err() {
            return None;
        }
    }
}

/// ⭐ **读 WAV 的 `smpl` 块里的嵌入根音**（阶段 2 记法检测 (b) 的锚点证据）。
fn read_wav_smpl_unity_note(path: &Path) -> Option<i32> {
    parse_wav_smpl_unity_note(&scan_wav_smpl_payload(path)?)
}

/// `smpl` 块 payload → 嵌入根音（布局见 [`parse_wav_smpl_loop`] 的表：偏移 12）。
fn parse_wav_smpl_unity_note(payload: &[u8]) -> Option<i32> {
    if payload.len() < 16 {
        return None;
    }
    let value = u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]);
    let note = i32::try_from(value).ok()?;
    (0..=127).contains(&note).then_some(note)
}

/// `smpl` 块 payload → [`SampleLoop`]（半开区间；见 [`read_wav_smpl_loop`] 的口径）。
fn parse_wav_smpl_loop(payload: &[u8]) -> Option<SampleLoop> {
    /// 读到第 0 条 loop 的 `dwEnd` 为止需要 52 字节（`48 + 4`）。
    const NEEDED: usize = 52;
    if payload.len() < NEEDED {
        return None;
    }
    let word = |offset: usize| {
        u32::from_le_bytes([
            payload[offset],
            payload[offset + 1],
            payload[offset + 2],
            payload[offset + 3],
        ])
    };
    if word(28) == 0 {
        return None;
    }
    let start = word(44);
    let end = word(48).saturating_add(1);
    if end <= start {
        return None;
    }
    Some(SampleLoop { start, end })
}

/// ⭐ **声道数越界的响亮拒绝**（立体声样本通路片；两条解码腿共用）。
fn unsupported_channel_count(path: &Path, channels: u16) -> UnreadableSample {
    UnreadableSample {
        path: path.display().to_string(),
        reason: SampleReadFailure::Unreadable,
        detail: format!(
            "`{}`: unsupported channel count {channels} (only mono and stereo sample files are supported)",
            path.display()
        ),
    }
}

/// 已解码非 DFD 小型 WAV 样本的进程级分片缓存上限（16 分片消除多线程并发冷加载写锁竞争）。
const WAV_CACHE_SHARDS: usize = 16;
const MAX_WAV_CACHE_ENTRIES_PER_SHARD: usize = 128;
const MAX_WAV_CACHE_PCM_BYTES_PER_SHARD: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WavFileStamp {
    len: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mtime: i64,
    #[cfg(unix)]
    mtime_nsec: i64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
}

impl WavFileStamp {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            Self {
                len: meta.len(),
                dev: meta.dev(),
                ino: meta.ino(),
                mtime: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                ctime: meta.ctime(),
                ctime_nsec: meta.ctime_nsec(),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                len: meta.len(),
                modified: meta.modified().ok(),
            }
        }
    }
}

#[derive(Clone)]
struct CachedDecodedWav {
    stamp: WavFileStamp,
    sample: InMemorySample,
    frames: u64,
    describe: String,
    pcm_bytes: usize,
}

#[derive(Default)]
struct DecodedWavCache {
    entries: BTreeMap<PathBuf, CachedDecodedWav>,
    total_pcm_bytes: usize,
}

fn wav_cache_shard(path: &Path) -> &'static std::sync::RwLock<DecodedWavCache> {
    static SHARDS: std::sync::OnceLock<[std::sync::RwLock<DecodedWavCache>; WAV_CACHE_SHARDS]> =
        std::sync::OnceLock::new();
    let shards = SHARDS.get_or_init(|| {
        std::array::from_fn(|_| std::sync::RwLock::new(DecodedWavCache::default()))
    });
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in path.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    &shards[(hash as usize) & (WAV_CACHE_SHARDS - 1)]
}

fn lookup_decoded_wav_cache(
    path: &Path,
    stamp: WavFileStamp,
) -> Option<(InMemorySample, u64, String)> {
    let guard = wav_cache_shard(path)
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = guard.entries.get(path)?;
    if entry.stamp != stamp {
        return None;
    }
    Some((entry.sample.clone(), entry.frames, entry.describe.clone()))
}

fn store_decoded_wav_cache(
    path: &Path,
    stamp: WavFileStamp,
    sample: &InMemorySample,
    frames: u64,
    describe: &str,
) {
    let pcm_bytes = sample.pcm.len().saturating_mul(std::mem::size_of::<f32>());
    if pcm_bytes > MAX_WAV_CACHE_PCM_BYTES_PER_SHARD {
        return;
    }
    let mut guard = wav_cache_shard(path)
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(prev) = guard.entries.remove(path) {
        guard.total_pcm_bytes = guard.total_pcm_bytes.saturating_sub(prev.pcm_bytes);
    }
    if guard.entries.len() >= MAX_WAV_CACHE_ENTRIES_PER_SHARD
        || guard.total_pcm_bytes.saturating_add(pcm_bytes) > MAX_WAV_CACHE_PCM_BYTES_PER_SHARD
    {
        guard.entries.clear();
        guard.total_pcm_bytes = 0;
    }
    guard.total_pcm_bytes = guard.total_pcm_bytes.saturating_add(pcm_bytes);
    guard.entries.insert(
        path.to_path_buf(),
        CachedDecodedWav {
            stamp,
            sample: sample.clone(),
            frames,
            describe: describe.to_owned(),
            pcm_bytes,
        },
    );
}

/// **WAV 腿**（任务单 `#79`／`#83` 的形状；⭐ 立体声样本通路片改走保声道读法）。
fn decode_with_hound(path: &Path) -> Result<(InMemorySample, u64, String), UnreadableSample> {
    // 快路径：文件体积不可能超过 DFD 帧阈值（最小 16-bit 单声道 = 2 字节/帧）时，
    // 先查进程级元数据校验解码缓存（命中则零拷贝复用 `Arc<Vec<f32>>`），
    // 未命中则跳过 DFD probe 并单次整读进内存，同时在内存切片上解码 PCM 与扫描 `smpl` 循环点（3 次打开 → 1 次）。
    let dfd_min_bytes = (yeban_engine::dfd::DEFAULT_DFD_THRESHOLD_FRAMES as u64).saturating_mul(2);
    if let Ok(meta) = std::fs::metadata(path)
        && meta.len() <= dfd_min_bytes
    {
        let stamp = WavFileStamp::from_metadata(&meta);
        if let Some(hit) = lookup_decoded_wav_cache(path, stamp) {
            return Ok(hit);
        }
        if let Ok(bytes) = std::fs::read(path) {
            let display = path.display().to_string();
            return match yeban_render::wav::read_plain_wav_f32_from_bytes(&bytes, &display) {
                Ok((pcm, channels, sample_rate, describe)) => {
                    if channels > 2 {
                        return Err(unsupported_channel_count(path, channels));
                    }
                    let frames =
                        u64::try_from(pcm.len() / usize::from(channels.max(1))).unwrap_or(u64::MAX);
                    let loop_points =
                        scan_wav_smpl_payload_from_bytes(&bytes).and_then(parse_wav_smpl_loop);
                    let sample = InMemorySample {
                        pcm: Arc::new(pcm),
                        channels,
                        sample_hz: sample_rate as f32,
                        loop_points,
                        dfd: None,
                    };
                    store_decoded_wav_cache(path, stamp, &sample, frames, &describe);
                    Ok((sample, frames, describe))
                }
                Err(error) => {
                    let reason = classify_sample_failure(path, &error);
                    Err(UnreadableSample {
                        path: display,
                        reason,
                        detail: format!("`{}`: {error}", path.display()),
                    })
                }
            };
        }
    }

    // 大于 DFD 阈值的 PCM/Float WAV 自动启用磁盘流式读取（仅预载头部帧进内存，后续由实时 DFD 后台流式供数）
    if let Ok(Some(dfd_desc)) = yeban_engine::dfd::DfdSampleDesc::probe_wav(
        path,
        yeban_engine::dfd::DEFAULT_DFD_PRELOAD_FRAMES,
    ) && dfd_desc.total_frames() > yeban_engine::dfd::DEFAULT_DFD_THRESHOLD_FRAMES
        && let Ok(head_pcm) = dfd_desc.read_preload_head()
    {
        let channels = dfd_desc.channels();
        let sample_rate = dfd_desc.sample_rate();
        let total_frames = dfd_desc.total_frames() as u64;
        let describe = format!(
            "wav-dfd({} ch, {} Hz, {}, preload={}/{})",
            channels,
            sample_rate,
            dfd_desc.format().label(),
            dfd_desc.preload_frames(),
            dfd_desc.total_frames()
        );
        return Ok((
            InMemorySample {
                pcm: Arc::new(head_pcm),
                channels,
                sample_hz: sample_rate as f32,
                loop_points: read_wav_smpl_loop(path),
                dfd: Some(Arc::new(dfd_desc)),
            },
            total_frames,
            describe,
        ));
    }

    match yeban_render::wav::read_plain_wav_f32(path) {
        Ok((pcm, channels, sample_rate, describe)) => {
            if channels > 2 {
                return Err(unsupported_channel_count(path, channels));
            }
            let frames =
                u64::try_from(pcm.len() / usize::from(channels.max(1))).unwrap_or(u64::MAX);
            Ok((
                InMemorySample {
                    pcm: Arc::new(pcm),
                    channels,
                    sample_hz: sample_rate as f32,
                    loop_points: read_wav_smpl_loop(path),
                    dfd: None,
                },
                frames,
                describe,
            ))
        }
        Err(error) => {
            let reason = classify_sample_failure(path, &error);
            Err(UnreadableSample {
                path: path.display().to_string(),
                reason,
                detail: format!("`{}`: {error}", path.display()),
            })
        }
    }
}

/// ⭐ **通用解码腿**（任务单 `#85`）：`yeban_decode::decode_path` ⇒ 交错样本原样交出。
fn decode_with_yeban_decode(
    path: &Path,
) -> Result<(InMemorySample, u64, String), UnreadableSample> {
    match decode_path(path, &DecodeOptions::default()) {
        Ok(asset) => {
            let channels = asset.channels();
            if channels > 2 {
                return Err(unsupported_channel_count(path, channels));
            }
            let sample_rate = asset.sample_rate();
            let pcm: Vec<f32> = asset.into_samples();
            let frame_count = pcm.len() / usize::from(channels.max(1));
            let describe = format!(
                "file({} frames={} channels={} rate={})",
                path.display(),
                frame_count,
                channels,
                sample_rate
            );
            let frames = u64::try_from(frame_count).unwrap_or(u64::MAX);
            Ok((
                InMemorySample {
                    pcm: Arc::new(pcm),
                    channels,
                    sample_hz: sample_rate as f32,
                    loop_points: None,
                    dfd: None,
                },
                frames,
                describe,
            ))
        }
        Err(error) => {
            let reason = classify_decode_failure(path, &error);
            Err(UnreadableSample {
                path: path.display().to_string(),
                reason,
                detail: format!("`{}`: {error}", path.display()),
            })
        }
    }
}

/// ⭐ 一份**读不到的样本**为什么读不到（任务单 `#83` 的**乙**口径：可判别，⛔ 不再只是一句
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SampleReadFailure {
    /// **文件不存在**：`sample=` 解析出来的路径在盘上没有（资源没随 SFZ 分发，或路径写错）。
    NotFound,
    /// **格式不受支持**：文件在，但**两条解码腿都不认识它**。
    UnsupportedFormat,
    /// **文件在、容器也（可能）认得，但读不动**：截断／容器字段非法（声道或采样率为 0）／
    Unreadable,
    /// **路径逃逸出采样库沙箱**：`sample=` 试图越过 instrument 根。
    Escape,
}

impl core::fmt::Display for SampleReadFailure {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotFound => write!(formatter, "文件不存在"),
            Self::UnsupportedFormat => write!(
                formatter,
                "格式不受支持（本入口读 PCM／float WAV 与 FLAC／OGG；这条读失败是解码器\
                 认不出容器，或本构建没启用那个编解码器）"
            ),
            Self::Unreadable => write!(
                formatter,
                "文件在、但读取/解析失败（截断／字段非法／样本越界／坏帧／I/O）"
            ),
            Self::Escape => write!(
                formatter,
                "路径逃逸出采样库沙箱（`sample=` 越过 instrument 根；\
                 `Programs/../Samples` 布局不在此列）"
            ),
        }
    }
}

/// ⭐ 一条**读不到的样本**的登记：路径 ＋ **可判别理由** ＋ 读取器原文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableSample {
    /// [`resolve_sample_path`] 解析后的路径（`Display` 形态）。
    pub path: String,
    /// ⭐ 可判别理由（[`SampleReadFailure`]）。
    pub reason: SampleReadFailure,
    /// 读取器原文：`SfzLoadError::Sample` 的**负载**（形如 `` `<path>`: <读取器错误> ``；
    pub detail: String,
}

impl UnreadableSample {
    /// 与接线前**逐字相同**的那一行 `"<路径>: <错误>"`（既有判据按它断言，⛔ 不改）。
    #[must_use]
    pub fn row(&self) -> String {
        format!("{}: {}", self.path, self.message())
    }

    /// [`SfzLoadError::Sample`] 的 `Display`（`row` 与错误透出共用**同一份**格式化）。
    #[must_use]
    pub fn message(&self) -> String {
        SfzLoadError::Sample(self.detail.clone()).to_string()
    }
}

/// 文件头是不是 WAV 家族（`RIFF` 或 `RF64` ＋ `WAVE`）。
fn looks_like_wav_family(path: &Path) -> bool {
    use std::io::Read;

    let mut file = ok_or_return!(std::fs::File::open(path), false);
    let mut header = [0_u8; 12];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    let riff = header[0..4] == *b"RIFF" || header[0..4] == *b"RF64";
    let wave = header[8..12] == *b"WAVE";
    riff && wave
}

/// ⭐ 给一份**读不到的 WAV 样本**分类（任务单 `#83`；⛔ 只服务 `wav` / `wave` 那条腿）。
#[must_use]
pub fn classify_sample_failure(path: &Path, error: &WavError) -> SampleReadFailure {
    if std::fs::metadata(path).is_err() {
        return SampleReadFailure::NotFound;
    }
    match error {
        WavError::UnsupportedDepth(_) => SampleReadFailure::UnsupportedFormat,
        WavError::Hound(_) if !looks_like_wav_family(path) => SampleReadFailure::UnsupportedFormat,
        WavError::Hound(_)
        | WavError::Io { .. }
        | WavError::PathTooLong { .. }
        | WavError::FormatMismatch { .. }
        | WavError::BudgetExceeded { .. }
        | WavError::AllocationRefused { .. }
        | WavError::RejectedFormat { .. }
        | WavError::Cancelled => SampleReadFailure::Unreadable,
    }
}

/// ⭐ 给一份**读不到的通用腿样本**分类（任务单 `#85`）。
#[must_use]
pub fn classify_decode_failure(path: &Path, error: &DecodeError) -> SampleReadFailure {
    if std::fs::metadata(path).is_err() {
        return SampleReadFailure::NotFound;
    }
    match error {
        DecodeError::UnsupportedFormat | DecodeError::UnsupportedCodec { .. } => {
            SampleReadFailure::UnsupportedFormat
        }
        DecodeError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
            SampleReadFailure::NotFound
        }
        _ => SampleReadFailure::Unreadable,
    }
}

/// 为一个音符**解析它的区域样本**：优先读 `sample=` 指到的文件，读不到则**如实回退**到内存正弦。
const MAX_TAIL_SECONDS: u64 = 8;

/// ⭐ **每个音符的轮替序号**（任务 `#310`）：同一音高上第几次触发（`0` 起）。
fn occurrences_of(notes: &[(u64, u64, u8, u8)]) -> Vec<u32> {
    let mut counter: BTreeMap<u8, u32> = BTreeMap::new();
    notes
        .iter()
        .map(|(_, _, pitch, _)| {
            let slot = counter.entry(*pitch).or_insert(0);
            let occurrence = *slot;
            *slot = slot.saturating_add(1);
            occurrence
        })
        .collect()
}

/// ⭐ 一条**缺样本**的完整诊断：`sample=` 原文 ＋ 解析后路径 ＋ 可判别理由 ＋ 读取器原文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingSample {
    /// SFZ 里写的 `sample=` 原文（用户照它补文件/搜文件）。
    pub sample: String,
    /// 期望路径：以 SFZ 文件所在目录为基准拼接 `sample=` 原文（解析成功时是
    /// 解析后路径；读取失败时是 [`UnreadableSample::path`]）。⛔ 永不保留
    /// 相对原文——「打开所在目录」与重新指定样本的复制目标都以它为据，
    /// 相对路径会落到进程工作目录（T-FIX-2019372）。
    pub path: String,
    /// 可判别理由；⛔ 不退回成一句"读不到"。
    pub reason: SampleReadFailure,
    /// 读取器原文（含 path）；空 ⇒ 调用方必须显示"未知原因"（⛔ 不静默）。
    pub detail: String,
}

impl MissingSample {
    /// 展示用文件名（`sample=` 原文的文件名；没有文件名时退回原文）。
    #[must_use]
    pub fn display_name(&self) -> String {
        let normalized = self.sample.replace('\\', "/");
        Path::new(&normalized)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.sample.clone())
    }

    /// 与导出路径 `unreadable_kind(...)` 同名的四类标签。
    #[must_use]
    pub fn category(&self) -> &'static str {
        match self.reason {
            SampleReadFailure::NotFound => "not_found",
            SampleReadFailure::UnsupportedFormat => "unsupported",
            SampleReadFailure::Escape => "escape",
            SampleReadFailure::Unreadable => "other",
        }
    }

    /// 行内可见的中文理由（与 [`Self::category`] 一一对应）。
    #[must_use]
    pub fn reason_label(&self) -> &'static str {
        match self.reason {
            SampleReadFailure::NotFound => "文件不存在",
            SampleReadFailure::UnsupportedFormat => "格式不受支持",
            SampleReadFailure::Escape => "路径逃逸",
            SampleReadFailure::Unreadable => "其他读取失败",
        }
    }

    /// 短标签：`display_name（reason_label）`，回执/面板逐条列名唯一口径。
    #[must_use]
    pub fn short_label(&self) -> String {
        format!("{}（{}）", self.display_name(), self.reason_label())
    }

    /// 复制/报告用的逐条原文：`path：reason [category] detail`。
    #[must_use]
    pub fn diagnostic_line(&self) -> String {
        let detail = if self.detail.trim().is_empty() {
            "未知原因（上游未提供）"
        } else {
            self.detail.as_str()
        };
        format!(
            "{}：{} [{}] {}",
            self.path,
            self.reason_label(),
            self.category(),
            detail
        )
    }
}

/// ⭐ T-FIX-2016790：缺样本「重新指定样本」的唯一修复落点——把用户选中的
/// 样本文件**复制**到 SFZ 期望的缺失路径（原文件不动、SFZ 文本不动），
/// 之后重装载即恢复。只修 `NotFound`：逃逸/格式不支持/读失败的路径不可信
/// 或文件已存在，复制会覆盖用户文件，一律响亮拒绝；目标已存在同样拒绝覆盖。
pub fn copy_replacement_sample(picked: &Path, missing: &MissingSample) -> Result<PathBuf, String> {
    if missing.reason != SampleReadFailure::NotFound {
        return Err(format!(
            "「{}」不是文件缺失（{}），不能用重新指定样本修复",
            missing.display_name(),
            missing.reason_label()
        ));
    }
    let target = PathBuf::from(&missing.path);
    if target.exists() {
        return Err(format!("目标已存在，不覆盖：{}", target.display()));
    }
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建样本目录 {} 失败：{error}", parent.display()))?;
    }
    std::fs::copy(picked, &target).map_err(|error| {
        format!(
            "复制样本 {} → {} 失败：{error}",
            picked.display(),
            target.display()
        )
    })?;
    Ok(target)
}

/// ⭐ **region 级样本表**（任务 `#310`）：把这份 SFZ 里**所有** `sample=` 指向的文件
#[derive(Debug, Clone, Default)]
pub struct RegionSampleTable {
    /// 共享表（全工程一份；`Arc` 只加引用计数）。
    pub samples: Arc<BTreeMap<String, InMemorySample>>,
    /// 第一条成功读到的样本描述（`sample_source` 的来源文案）。
    pub describe: String,
    /// ⭐ **读不到的区域**：`(sfz 里写的 sample= 原文, 失败原因)`。
    pub missing: Vec<(String, String)>,
    /// ⭐ 与 [`Self::missing`] **逐条同源**的结构化诊断（预留理由给救援面板）。
    pub missing_reasons: Vec<MissingSample>,
}

/// 一份 SFZ 的**采样文件存在性盘点**（⛔ 不解码；只统计 `sample=` 引用的文件）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SampleFileInventory {
    /// 去重后的 `sample=` 引用数（内建 `*silence` 不算）。
    pub referenced: usize,
    /// 其中解析不到或文件不存在的条数。
    pub missing: usize,
    /// 去重后的引用原文，供上层按程序做并集统计（判据用）。
    pub paths: BTreeSet<String>,
    /// 解析不到或文件不存在的引用原文。
    pub missing_paths: BTreeSet<String>,
}

/// 盘点一个 SFZ 的采样文件存在性（⛔ 不读 PCM）。
pub fn sample_file_inventory(sfz_path: &Path) -> Result<SampleFileInventory, String> {
    let (_, instrument) =
        load_sfz_with_instrument(sfz_path, None, 48_000.0).map_err(|error| error.to_string())?;
    let mut inventory = SampleFileInventory::default();
    let Ok(items) = instrument.with_instrument(|parsed| {
        parsed
            .regions()
            .iter()
            .map(|region| {
                (
                    region.sample_path().into_owned(),
                    region.is_builtin_silence(),
                    region.builtin_waveform().is_some(),
                )
            })
            .collect::<Vec<_>>()
    }) else {
        return Err(format!("SFZ 区域读取失败：{}", sfz_path.display()));
    };
    let resolver = SamplePathResolver::new(sfz_path);
    for (raw, silence, waveform) in items {
        if silence || waveform {
            continue;
        }
        if !inventory.paths.insert(raw.clone()) {
            continue;
        }
        inventory.referenced += 1;
        let present = resolver
            .resolve(Path::new(&raw))
            .map(|resolved| resolved.is_file())
            .unwrap_or(false);
        if !present {
            inventory.missing += 1;
            inventory.missing_paths.insert(raw);
        }
    }
    Ok(inventory)
}

/// ⭐ T-FIX-2016177：区域样本解码的**进度快照**（工作线程写、UI 线程读；
/// `decoded` = 已解码的去重文件样本份数，`total` = 待解码的去重文件样本
/// 总份数，内建静音／内建波形不占份；`current_file` = 正在解码的
/// `sample=` 文件名，不含目录）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SfzLoadProgress {
    /// 已解码的去重文件样本份数。
    pub decoded: usize,
    /// 待解码的去重文件样本总份数。
    pub total: usize,
    /// 正在解码的 `sample=` 文件名（不含目录；尚未开始 ⇒ `""`）。
    pub current_file: String,
}

impl SfzLoadProgress {
    /// 0..=100 的整数百分比；`total == 0` ⇒ 0（无文件样本可量化时不谎报）。
    #[must_use]
    pub fn percent(&self) -> u32 {
        if self.total == 0 {
            return 0;
        }
        let scaled = self.decoded.saturating_mul(100);
        u32::try_from(scaled / self.total).unwrap_or(100).min(100)
    }
}

/// ⭐ **把一个 `.sfz` 里所有区域的 `sample=` 解码成共享表**（任务 `#310`）。
pub fn build_region_samples(
    instrument: &SfzInstrument,
    sfz_path: &Path,
) -> Result<RegionSampleTable, SfzLoadError> {
    // 永不取消的代际 + 空进度回调：其余调用方（缺音源弹窗、渲染、总览）
    // 不需要取消／进度，与改前行为逐位一致。
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let generation = SfzLoadGeneration::new(counter, 0);
    build_region_samples_cancellable(instrument, sfz_path, &generation, &|_| {})
}

/// 缓存 48 kHz 440 Hz 回退正弦（共享 `Arc<Vec<f32>>`，避免每轨重复合成 48k 次 `sin()`）。
fn cached_fallback_sine(engine_hz: f32) -> InMemorySample {
    if engine_hz.to_bits() == 48_000.0_f32.to_bits() {
        static SINE_48K: std::sync::OnceLock<InMemorySample> = std::sync::OnceLock::new();
        return SINE_48K
            .get_or_init(|| InMemorySample::sine(440.0, 48_000.0, 48_000))
            .clone();
    }
    let sample_frames = usize::try_from(engine_hz.max(1.0) as u64)
        .unwrap_or(48_000)
        .max(1);
    InMemorySample::sine(440.0, engine_hz, sample_frames)
}

/// 与 [`build_region_samples`] 相同，但**可取消、可报进度**（T-FIX-2016177，
/// GUI `load-sfz` 用）：每解码一份文件样本前检查 `cancel`，被取消即
/// `Err(Cancelled)`（已解码的表直接丢弃，调用方不得半用）；每解码完一份
/// 文件样本调一次 `on_progress`（内建静音／内建波形不占份、不回调）。
pub fn build_region_samples_cancellable(
    instrument: &SfzInstrument,
    sfz_path: &Path,
    cancel: &SfzLoadGeneration,
    on_progress: &dyn Fn(SfzLoadProgress),
) -> Result<RegionSampleTable, SfzLoadError> {
    let mut table: BTreeMap<String, InMemorySample> = BTreeMap::new();
    let mut describe = String::new();
    let mut missing: Vec<(String, String)> = Vec::new();
    let mut missing_reasons: Vec<MissingSample> = Vec::new();
    let items = instrument
        .with_instrument(|parsed| {
            parsed
                .regions()
                .iter()
                .map(|region| {
                    (
                        region.sample_path().into_owned(),
                        region.is_builtin_silence(),
                        region.builtin_waveform(),
                        region.pitch_keycenter,
                    )
                })
                .collect::<Vec<_>>()
        })
        .map_err(|error| {
            SfzLoadError::Parse(format!(
                "重放 `{}` 的区域表失败: {error}",
                sfz_path.display()
            ))
        })?;
    // 待解码的去重文件样本总份数（内建静音／内建波形不占份；与循环内的
    // 去重口径一致：同一 `sample=` 只算一份）。
    let mut seen_files: BTreeSet<&str> = BTreeSet::new();
    let total = items
        .iter()
        .filter(|(raw, silence, waveform, _)| {
            !*silence && waveform.is_none() && seen_files.insert(raw.as_str())
        })
        .count();
    let mut decoded: usize = 0;
    // 去重文件样本列表（按首次出现保序），样本数 >= 4 时在最多 8 条 scoped worker 线程上并行解码，
    // 仍严格按确定性原序汇总 `table` / `describe` / `missing` / `missing_reasons` 并实时检查取消标志。
    let mut unique_items: Vec<(
        String,
        bool,
        Option<yeban_sfz::instrument::BuiltinWaveform>,
        i32,
    )> = Vec::new();
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
    for item in items {
        if seen_keys.insert(item.0.clone()) {
            unique_items.push(item);
        }
    }
    let file_indices: Vec<usize> = unique_items
        .iter()
        .enumerate()
        .filter_map(|(idx, (_, silence, waveform, _))| {
            (!*silence && waveform.is_none()).then_some(idx)
        })
        .collect();
    let resolver = SamplePathResolver::new(sfz_path);
    if file_indices.len() >= 4 {
        type MissingSampleEntry = ((String, String), MissingSample);
        type DecodedSampleOutcome = (InMemorySample, String, Option<MissingSampleEntry>);
        let worker_count = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(4)
            .clamp(2, 8)
            .min(file_indices.len());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let aborted = std::sync::atomic::AtomicBool::new(false);
        let (tx, rx) = std::sync::mpsc::sync_channel::<(usize, String, DecodedSampleOutcome)>(
            worker_count.saturating_mul(2).max(4),
        );
        let mut results: Vec<Option<DecodedSampleOutcome>> =
            (0..file_indices.len()).map(|_| None).collect();
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                let tx = tx.clone();
                let next_ref = &next;
                let aborted_ref = &aborted;
                let unique_ref = &unique_items;
                let file_indices_ref = &file_indices;
                let resolver_ref = &resolver;
                scope.spawn(move || {
                    loop {
                        if aborted_ref.load(std::sync::atomic::Ordering::Relaxed)
                            || cancel.is_cancelled()
                        {
                            aborted_ref.store(true, std::sync::atomic::Ordering::Relaxed);
                            break;
                        }
                        let slot = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if slot >= file_indices_ref.len() {
                            break;
                        }
                        let raw = &unique_ref[file_indices_ref[slot]].0;
                        let outcome = match resolver_ref.resolve(Path::new(raw)) {
                            Ok(resolved) => match decode_sample_classified(&resolved) {
                                Ok((in_memory, _, det)) => (in_memory, det, None),
                                Err(failure) => {
                                    let detail = failure.message();
                                    let line = format!("in-memory-sine(440Hz, 回退: {detail})");
                                    let miss = (
                                        (raw.clone(), detail),
                                        MissingSample {
                                            sample: raw.clone(),
                                            path: failure.path,
                                            reason: failure.reason,
                                            detail: failure.detail,
                                        },
                                    );
                                    (cached_fallback_sine(48_000.0), line, Some(miss))
                                }
                            },
                            Err(error) => {
                                let detail = error.to_string();
                                let reason = classify_resolve_error(sfz_path, raw, &error);
                                let line = format!("in-memory-sine(440Hz, 回退: {detail})");
                                let miss = (
                                    (raw.clone(), detail.clone()),
                                    MissingSample {
                                        sample: raw.clone(),
                                        path: missing_sample_expected_path(sfz_path, raw),
                                        reason,
                                        detail,
                                    },
                                );
                                (cached_fallback_sine(48_000.0), line, Some(miss))
                            }
                        };
                        let current_file = Path::new(raw)
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| raw.clone());
                        if tx.send((slot, current_file, outcome)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            let mut received = 0usize;
            while let Ok((slot, current_file, outcome)) = rx.recv() {
                if aborted.load(std::sync::atomic::Ordering::Relaxed) || cancel.is_cancelled() {
                    aborted.store(true, std::sync::atomic::Ordering::Relaxed);
                    break;
                }
                results[slot] = Some(outcome);
                received = received.saturating_add(1);
                on_progress(SfzLoadProgress {
                    decoded: received,
                    total,
                    current_file,
                });
            }
            // 显式释放 rx：取消提前跳出后立刻唤醒可能阻塞在 sync_channel::send 的工作线程。
            drop(rx);
        });
        if aborted.load(std::sync::atomic::Ordering::Relaxed) || cancel.is_cancelled() {
            return Err(SfzLoadError::Cancelled("用户取消了 SFZ 装载".to_owned()));
        }
        let mut file_cursor = 0usize;
        for (idx, (raw, silence, waveform, keycenter)) in unique_items.into_iter().enumerate() {
            let (in_memory, line) = if let Some(waveform) = waveform {
                (
                    builtin_waveform_sample_data(waveform, keycenter),
                    format!(
                        "{BUILTIN_WAVEFORM_SOURCE_PREFIX}({})",
                        waveform.sample_name()
                    ),
                )
            } else if silence {
                (
                    InMemorySample {
                        pcm: Arc::new(Vec::new()),
                        channels: 1,
                        sample_hz: 48_000.0,
                        loop_points: None,
                        dfd: None,
                    },
                    BUILTIN_SILENCE_SOURCE.to_owned(),
                )
            } else {
                debug_assert_eq!(file_indices[file_cursor], idx);
                let (in_memory, line, miss) = results[file_cursor]
                    .take()
                    .ok_or_else(|| SfzLoadError::Cancelled("用户取消了 SFZ 装载".to_owned()))?;
                file_cursor += 1;
                if let Some((m_pair, m_reason)) = miss {
                    missing.push(m_pair);
                    missing_reasons.push(m_reason);
                }
                (in_memory, line)
            };
            if describe.is_empty() {
                describe = line;
            }
            table.insert(raw, in_memory);
        }
        return Ok(RegionSampleTable {
            samples: Arc::new(table),
            describe,
            missing,
            missing_reasons,
        });
    }
    for (raw, silence, waveform, keycenter) in unique_items {
        if table.contains_key(&raw) {
            continue;
        }
        let line: String;
        let in_memory = if let Some(waveform) = waveform {
            line = format!(
                "{BUILTIN_WAVEFORM_SOURCE_PREFIX}({})",
                waveform.sample_name()
            );
            builtin_waveform_sample_data(waveform, keycenter)
        } else if silence {
            line = BUILTIN_SILENCE_SOURCE.to_owned();
            InMemorySample {
                pcm: Arc::new(Vec::new()),
                channels: 1,
                sample_hz: 48_000.0,
                loop_points: None,
                dfd: None,
            }
        } else {
            // ⭐ T-FIX-2016177：每解码一份文件样本前检查取消——大 SFZ
            // （数千样本）此前一旦开始就停不下来，× 只收提示、不停装载。
            if cancel.is_cancelled() {
                return Err(SfzLoadError::Cancelled("用户取消了 SFZ 装载".to_owned()));
            }
            match resolver.resolve(Path::new(&raw)) {
                Ok(resolved) => match decode_sample_classified(&resolved) {
                    Ok((in_memory, _, det)) => {
                        line = det;
                        in_memory
                    }
                    Err(failure) => {
                        let detail = failure.message();
                        line = format!("in-memory-sine(440Hz, 回退: {detail})");
                        if !missing.iter().any(|(seen, _)| seen == &raw) {
                            missing.push((raw.clone(), detail));
                            missing_reasons.push(MissingSample {
                                sample: raw.clone(),
                                path: failure.path,
                                reason: failure.reason,
                                detail: failure.detail,
                            });
                        }
                        InMemorySample::sine(440.0, 48_000.0, 48_000)
                    }
                },
                Err(error) => {
                    let detail = error.to_string();
                    let reason = classify_resolve_error(sfz_path, &raw, &error);
                    line = format!("in-memory-sine(440Hz, 回退: {detail})");
                    if !missing.iter().any(|(seen, _)| seen == &raw) {
                        missing.push((raw.clone(), detail.clone()));
                        missing_reasons.push(MissingSample {
                            sample: raw.clone(),
                            path: missing_sample_expected_path(sfz_path, &raw),
                            reason,
                            detail,
                        });
                    }
                    InMemorySample::sine(440.0, 48_000.0, 48_000)
                }
            }
        };
        if describe.is_empty() {
            describe = line;
        }
        // ⭐ T-FIX-2016177：文件样本落表后报进度（失败回退的正弦同样算
        // 一份——它占了一次解码尝试，进度不得谎报“已处理”少于实际）。
        if !silence && waveform.is_none() {
            decoded = decoded.saturating_add(1);
            on_progress(SfzLoadProgress {
                decoded,
                total,
                current_file: Path::new(&raw)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| raw.clone()),
            });
        }
        table.insert(raw, in_memory);
    }
    Ok(RegionSampleTable {
        samples: Arc::new(table),
        describe,
        missing,
        missing_reasons,
    })
}

/// ⭐ T-FIX-2003038：`--sfz` **旁路**的缺样本读数编译成与模型链条同形的 `SfzDecodeReport`。
#[must_use]
pub fn bypass_decode_report(
    sfz_path: &Path,
    table: &RegionSampleTable,
    regions: usize,
) -> SfzDecodeReport {
    let mut referenced: Vec<String> = table
        .samples
        .keys()
        .cloned()
        .chain(table.missing.iter().map(|(raw, _)| raw.clone()))
        .collect();
    referenced.sort();
    referenced.dedup();
    let missing_paths: Vec<String> = table.missing.iter().map(|(raw, _)| raw.clone()).collect();
    let reasons: Vec<UnreadableSample> = table
        .missing
        .iter()
        .map(|(raw, why)| UnreadableSample {
            path: missing_sample_expected_path(sfz_path, raw),
            reason: SampleReadFailure::NotFound,
            detail: why.clone(),
        })
        .collect();
    let unreadable: Vec<String> = reasons.iter().map(UnreadableSample::row).collect();
    SfzDecodeReport {
        path: sfz_path.to_path_buf(),
        bytes: std::fs::metadata(sfz_path)
            .map(|metadata| metadata.len())
            .unwrap_or(0),
        regions,
        referenced_sample_paths: referenced,
        decoded_samples: table.samples.len(),
        missing_sample_paths: missing_paths,
        escaped_sample_paths: Vec::new(),
        not_loaded_sample_paths: Vec::new(),
        silent_region_count: 0,
        builtin_silent_region_count: 0,
        unreadable_samples: unreadable,
        unreadable_sample_reasons: reasons,
        plan_bytes: 0,
        notation: None,
        notation_shift: 0,
        notation_source: yeban_engine::sfz_instrument::NotationShiftSource::None,
        declared_shifts: Vec::new(),
        key_range: None,
        unmatched_note_count: 0,
        unmatched_note_pitches: Vec::new(),
    }
}

/// 为一个音符挑**第一条**匹配区域的样本（旧入口的样本选择，保留给来源文案与判据对照）。
pub fn region_sample_for(
    instrument: &SfzInstrument,
    sfz_path: &Path,
    note: u8,
    velocity: u8,
) -> Result<Option<(InMemorySample, String)>, String> {
    let maybe_sample = instrument
        .with_instrument(|parsed| {
            let regions = parsed.regions();
            let hit = if note < 128 {
                parsed
                    .key_bucket_indices(note)
                    .iter()
                    .map(|&idx| &regions[idx as usize])
                    .find(|region| region.matches_key(note) && region.matches_velocity(velocity))
            } else {
                regions
                    .iter()
                    .find(|region| region.matches_key(note) && region.matches_velocity(velocity))
            };
            hit.map(|region| {
                if region.is_builtin_silence() {
                    (None, None)
                } else if let Some(waveform) = region.builtin_waveform() {
                    (None, Some((waveform, region.pitch_keycenter)))
                } else {
                    (Some(region.sample_path().into_owned()), None)
                }
            })
        })
        .map_err(|error| format!("SFZ 乐器文本解析失败: {error}"))?;
    let Some((sample_opt, waveform_opt)) = maybe_sample else {
        return Ok(None);
    };
    if let Some((waveform, keycenter)) = waveform_opt {
        return Ok(Some((
            builtin_waveform_sample_data(waveform, keycenter),
            format!(
                "{BUILTIN_WAVEFORM_SOURCE_PREFIX}({})",
                waveform.sample_name()
            ),
        )));
    }
    let Some(sample) = sample_opt else {
        return Ok(Some((
            InMemorySample {
                pcm: Arc::new(Vec::new()),
                channels: 1,
                sample_hz: 48_000.0,
                loop_points: None,
                dfd: None,
            },
            BUILTIN_SILENCE_SOURCE.to_owned(),
        )));
    };
    let raw = Path::new(&sample);
    let outcome = resolve_sample_path(sfz_path, raw)
        .map_err(|error| error.to_string())
        .and_then(|resolved| read_sample_file(&resolved).map_err(|error| error.to_string()));
    match outcome {
        Ok((in_memory, _frames, describe)) => Ok(Some((in_memory, describe))),
        Err(error) => {
            let in_memory = InMemorySample::sine(440.0, 48_000.0, 48_000);
            Ok(Some((
                in_memory,
                format!("in-memory-sine(440Hz, 回退: {error})"),
            )))
        }
    }
}

/// 批量样本路径解析器：构造时对 SFZ 父目录与库根各做一次 `canonicalize`，
/// 并按父目录缓存已校验在库根内的规范目录，对常规非符号链接样本仅做一次 `symlink_metadata`，
/// 避免 1000+ 区域 SFZ 逐样本重复做数千次目录规范化系统调用，同时完整保留符号链接逃逸校验。
struct SamplePathResolver<'a> {
    sfz_path: &'a Path,
    canonical: Option<(PathBuf, PathBuf)>,
    base_inside_root: bool,
    dir_cache: std::sync::RwLock<BTreeMap<PathBuf, Option<PathBuf>>>,
}

impl<'a> SamplePathResolver<'a> {
    fn new(sfz_path: &'a Path) -> Self {
        let base = sfz_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let root = yeban_sfz::instrument::library_root_for_sfz(sfz_path);
        let canonical = root
            .canonicalize()
            .ok()
            .zip(base.canonicalize().ok())
            .map(|(root_canon, base_canon)| (base_canon, root_canon));
        let base_inside_root = canonical
            .as_ref()
            .is_some_and(|(base_canon, root_canon)| base_canon.starts_with(root_canon));
        Self {
            sfz_path,
            canonical,
            base_inside_root,
            dir_cache: std::sync::RwLock::new(BTreeMap::new()),
        }
    }

    fn resolve_cached_normal_path(
        &self,
        base_canon: &Path,
        root_canon: &Path,
        normalized: &Path,
    ) -> Option<PathBuf> {
        let raw_str = normalized.to_str()?;
        if raw_str.is_empty()
            || raw_str.contains('\0')
            || raw_str.contains(':')
            || raw_str.starts_with('/')
            || raw_str.starts_with('\\')
        {
            return None;
        }
        // 仅当全部路径分量均为普通段（无 `..` / `.` / 前缀 / 根）时走目录缓存快路径。
        let mut comp_count = 0usize;
        for comp in normalized.components() {
            if !matches!(comp, std::path::Component::Normal(_)) {
                return None;
            }
            comp_count += 1;
        }
        if comp_count == 0 {
            return None;
        }
        let file_name = normalized.file_name()?;
        let rel_dir = normalized.parent().unwrap_or_else(|| Path::new(""));
        let candidate = if rel_dir.as_os_str().is_empty() {
            if !self.base_inside_root {
                return None;
            }
            base_canon.join(file_name)
        } else {
            let cached_dir = {
                let guard = self
                    .dir_cache
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.get(rel_dir).cloned()
            };
            let canon_dir = match cached_dir {
                Some(entry) => entry?,
                None => {
                    let resolved = base_canon
                        .join(rel_dir)
                        .canonicalize()
                        .ok()
                        .filter(|dir| dir.starts_with(root_canon));
                    let mut guard = self
                        .dir_cache
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.insert(rel_dir.to_path_buf(), resolved.clone());
                    resolved?
                }
            };
            canon_dir.join(file_name)
        };
        let meta = std::fs::symlink_metadata(&candidate).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        Some(candidate)
    }

    fn resolve(&self, sample: &Path) -> Result<PathBuf, SfzError> {
        if let Some((base_canon, root_canon)) = &self.canonical {
            let normalized = normalize_sample_path(sample);
            if let Some(fast) = self.resolve_cached_normal_path(base_canon, root_canon, &normalized)
            {
                return Ok(fast);
            }
            let normalized_str = normalized.to_string_lossy();
            yeban_sfz::instrument::resolve_sample_under_canonical_roots(
                base_canon,
                root_canon,
                normalized_str.as_ref(),
            )
        } else {
            resolve_sample_path(self.sfz_path, sample)
        }
    }
}

/// 解析一个 `sample=` 的**真路径**（⛔ 唯一实现：新解码管线与 [`region_sample_for`] 共用）。
fn resolve_sample_path(sfz_path: &Path, sample: &Path) -> Result<PathBuf, SfzError> {
    let normalized = normalize_sample_path(sample);
    let normalized_str = normalized.to_string_lossy();
    let base = sfz_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let root = yeban_sfz::instrument::library_root_for_sfz(sfz_path);
    yeban_sfz::instrument::resolve_sample_under_roots(&base, &root, normalized_str.as_ref())
}

/// ⭐ **T-FIX-577**：列出这份 SFZ 里**解析不到文件**的 `sample=` 目标（去重，保持出现序）。
/// 实现复用 [`missing_samples_light`]，与装载报告的面板行同一份探针结果。
pub fn missing_sample_refs(path: &Path) -> Result<Vec<String>, SfzLoadError> {
    let (_, instrument) = load_sfz_with_instrument(path, None, 48_000.0)?;
    Ok(missing_samples_light(&instrument, path)?
        .iter()
        .map(|missing| missing.sample.clone())
        .collect())
}

/// ⭐ T-FIX-2016039：轻量缺失样本探针——在已解析的乐器上统计缺失样本。
///
/// 与 `build_region_samples`（缺音源弹窗的数据源）**同口径分类**：路径解析
/// 失败用共用的 [`classify_resolve_error`]，文件不在磁盘上为 `NotFound`；
/// 但**不解码 PCM**（面板投影发生在 UI 线程的 `apply_view` 里，全库解码
/// 不可接受），所以文件在磁盘上、但解不出 PCM 的情形不在此列，仍由缺音源
/// 弹窗（解码口径）覆盖。内建 `*silence` 与内建波形不算样本引用。
fn missing_samples_light(
    instrument: &SfzInstrument,
    sfz_path: &Path,
) -> Result<Vec<MissingSample>, SfzLoadError> {
    let samples = instrument
        .with_instrument(|parsed| {
            parsed
                .regions()
                .iter()
                .filter(|region| {
                    !region.is_builtin_silence() && region.builtin_waveform().is_none()
                })
                .map(|region| region.sample_path().into_owned())
                .collect::<Vec<_>>()
        })
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let resolver = SamplePathResolver::new(sfz_path);
    Ok(missing_samples_light_from_samples(
        &samples, sfz_path, &resolver,
    ))
}

fn missing_samples_light_from_samples(
    samples: &[String],
    sfz_path: &Path,
    resolver: &SamplePathResolver<'_>,
) -> Vec<MissingSample> {
    let mut checked: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut missing: Vec<MissingSample> = Vec::new();
    for sample in samples {
        if !checked.insert(sample.as_str()) {
            continue;
        }
        match resolver.resolve(Path::new(sample)) {
            Ok(resolved) if resolved.is_file() => {}
            Ok(resolved) => missing.push(MissingSample {
                sample: sample.clone(),
                path: resolved.display().to_string(),
                reason: SampleReadFailure::NotFound,
                detail: format!("文件不存在：{}", resolved.display()),
            }),
            Err(error) => {
                let reason = classify_resolve_error(sfz_path, sample, &error);
                missing.push(MissingSample {
                    sample: sample.clone(),
                    path: missing_sample_expected_path(sfz_path, sample),
                    reason,
                    detail: error.to_string(),
                });
            }
        }
    }
    missing
}

/// ⭐ **T-FIX-2019372**：缺样本的期望路径——`sample=` 原文以 **SFZ 文件
/// 所在目录**为基准拼接（与 [`classify_resolve_error`] 的词法落点同口径，
/// 唯一实现）。解析失败时 [`MissingSample::path`] /
/// [`UnreadableSample::path`] 用它，⛔ 不保留相对原文：相对路径会被
/// 「打开所在目录」与重新指定样本的复制目标按进程工作目录误读。
/// 原文为绝对路径时拼接自然退回原文。
#[must_use]
pub(crate) fn missing_sample_expected_path(sfz_path: &Path, raw: &str) -> String {
    let normalized = normalize_sample_path(Path::new(raw));
    sfz_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join(normalized.as_ref())
        .display()
        .to_string()
}

/// 解析失败时的**可判别理由**（`#83` 口径；T-FIX-1137 起逃逸单独成档）：
fn classify_resolve_error(sfz_path: &Path, raw: &str, error: &SfzError) -> SampleReadFailure {
    match error {
        SfzError::SampleEscape { .. } | SfzError::SampleAbsolutePath { .. } => {
            SampleReadFailure::Escape
        }
        _ => {
            if Path::new(&missing_sample_expected_path(sfz_path, raw)).is_file() {
                SampleReadFailure::Unreadable
            } else {
                SampleReadFailure::NotFound
            }
        }
    }
}

/// ⭐ 把 SFZ 样本路径里的 Windows 分隔符 `\` 归一成 `/`（任务单 `#205`）。
#[must_use]
fn normalize_sample_path(sample: &Path) -> Cow<'_, Path> {
    match sample.to_str() {
        Some(text) if text.contains('\\') => Cow::Owned(PathBuf::from(text.replace('\\', "/"))),
        _ => Cow::Borrowed(sample),
    }
}

/// ⭐ **一次控制侧解码的读数**（任务单 `#79`；形状照 [`SfzLoadReport`]：路径／字节／区域数／
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SfzDecodeReport {
    /// SFZ 文件路径（逐字来自调用方；⛔ 不规范化）。
    pub path: PathBuf,
    /// 文件字节数。
    pub bytes: u64,
    /// 区域数（[`SfzInstrument::region_count`]）。
    pub regions: usize,
    /// ⭐ [`SfzInstrument::referenced_sample_paths`] 的读数（排序 ＋ 去重；`sample=` 原样字符串）。
    pub referenced_sample_paths: Vec<String>,
    /// 真的解码成功、进了提供表的样本**份数**。
    pub decoded_samples: usize,
    /// ⭐ **文件不存在**的样本行（排序 ＋ 去重，元素是 `sample=原样:行号`）。
    pub missing_sample_paths: Vec<String>,
    /// ⭐ **沙箱拒绝**的样本路径（排序 ＋ 去重，元素是 `sample=` 原样字符串）。
    pub escaped_sample_paths: Vec<String>,
    /// ⭐ 第五份报告 A-2：**未加载**的样本路径（排序 ＋ 去重）。
    pub not_loaded_sample_paths: Vec<String>,
    /// ⭐ **不产生采样输出**的**区域数**（引擎口径）：缺样本 ＋ 内建静音（`#217`）。
    pub silent_region_count: usize,
    /// ⭐ 任务单 `#217`：`sample=*silence` 的**区域数**（[`Self::silent_region_count`] 的子集）。
    pub builtin_silent_region_count: usize,
    /// 读盘失败的样本（`"<解析后路径>: <原因>"` 逐条登记；⛔ 不静默）。
    pub unreadable_samples: Vec<String>,
    /// ⭐ 同样那些读失败的样本，但**带可判别理由**（任务单 `#83` 的乙口径：
    pub unreadable_sample_reasons: Vec<UnreadableSample>,
    /// 摊平表占用的字节数（[`SfzPlan::memory_bytes`]）。
    pub plan_bytes: usize,
    /// ⭐ 阶段 2：(b) 记法检测的结构化报告（透传装载报告；(c) 在场时为 `None`）。
    pub notation: Option<NotationDetection>,
    /// ⭐ 阶段 2：摊平所依据的**外部移位**（半音；0 ⇒ 摊平表与未适配时逐位同）。
    pub notation_shift: i32,
    /// ⭐ 阶段 2：外部移位的来源（自动检测／手动覆盖／无）。
    pub notation_source: NotationShiftSource,
    /// ⭐ 阶段 2：文件自带移位 (a) 的**逐 region 归属**（透传装载报告；
    pub declared_shifts: Vec<(usize, i32)>,
    /// ⭐ 阶段 2：移位后实际覆盖键位范围（透传装载报告）。
    pub key_range: Option<(i32, i32)>,
    /// ⭐ **未命中音符数**（单位：个）：渲染侧（`render_core`）在摊平后按
    pub unmatched_note_count: usize,
    /// ⭐ 未命中音符的**不同音高**（升序去重；与 [`Self::unmatched_note_count`]
    pub unmatched_note_pitches: Vec<u8>,
}

impl SfzDecodeReport {
    /// 一行可读摘要（导出报告/SFZ 报告行直接用）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "path={} bytes={} regions={} samples={} silent={} builtin_silent={} missing={:?} escaped={:?} \
             unreadable={} unreadable_kind(not_found={},unsupported={},other={},escape={}) plan_bytes={}",
            self.path.display(),
            self.bytes,
            self.regions,
            self.decoded_samples,
            self.silent_region_count,
            self.builtin_silent_region_count,
            self.missing_sample_paths,
            self.escaped_sample_paths,
            self.unreadable_samples.len(),
            self.unreadable_not_found_count(),
            self.unreadable_unsupported_format_count(),
            self.unreadable_other_count(),
            self.unreadable_escape_count(),
            self.plan_bytes,
        )
    }

    /// ⭐ 读失败的样本里，理由 = [`SampleReadFailure::NotFound`] 的**条数**（单位：条）。
    #[must_use]
    pub fn unreadable_not_found_count(&self) -> usize {
        self.count_reason(SampleReadFailure::NotFound)
    }

    /// ⭐ 读失败的样本里，理由 = [`SampleReadFailure::UnsupportedFormat`] 的**条数**（单位：条）。
    #[must_use]
    pub fn unreadable_unsupported_format_count(&self) -> usize {
        self.count_reason(SampleReadFailure::UnsupportedFormat)
    }

    /// 读失败的样本里，其余理由（[`SampleReadFailure::Unreadable`]）的**条数**（单位：条）。
    #[must_use]
    pub fn unreadable_other_count(&self) -> usize {
        self.count_reason(SampleReadFailure::Unreadable)
    }

    /// ⭐ 读失败的样本里，理由 = [`SampleReadFailure::Escape`] 的**条数**（单位：条）。
    #[must_use]
    pub fn unreadable_escape_count(&self) -> usize {
        self.count_reason(SampleReadFailure::Escape)
    }

    fn count_reason(&self, reason: SampleReadFailure) -> usize {
        self.unreadable_sample_reasons
            .iter()
            .filter(|entry| entry.reason == reason)
            .count()
    }

    /// ⭐ 阶段 2：记法适配的**响亮报告行**（与 [`SfzLoadReport::notation_lines`]
    #[must_use]
    pub fn notation_lines(&self) -> Vec<String> {
        notation_report_lines(
            &self.declared_shifts,
            self.notation_source,
            self.notation_shift,
            self.notation.as_ref(),
        )
    }

    /// ⭐ **未命中告警行**：该轨有工程音符打不中任何 region 时产行，否则
    #[must_use]
    pub fn unmatched_notes_line(&self) -> Option<String> {
        if self.unmatched_note_count == 0 {
            return None;
        }
        Some(format!(
            "sfz-unmatched-notes: path={} notes={} pitches={:?}（这些音符打不中任何 region、不会发声；若整段错位，多半是采样库的八度记法与工程不一致，可用八度覆盖修正）",
            self.path.display(),
            self.unmatched_note_count,
            self.unmatched_note_pitches,
        ))
    }
}

/// ⭐ **仓库根目录**（委托 [`yeban_sfz::sample_roots::repo_root`] 唯一实现）。
#[must_use]
pub fn repo_root() -> &'static Path {
    yeban_sfz::sample_roots::repo_root()
}

/// ⭐ 解析一条 SFZ 路径时**按序试**的几个根（任务单 `#168`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SfzRoots<'a> {
    /// 工程文件所在目录（`None` = 工程不是从文件打开的 / 装配方没给）。
    pub project_dir: Option<&'a Path>,
    /// 采样库根（`None` = 解析时取 [`crate::samples::library_root`]）。
    pub library_root: Option<&'a Path>,
    /// 进程当前目录（`None` = 解析时读 `std::env::current_dir()`）。
    pub cwd: Option<&'a Path>,
}

impl<'a> SfzRoots<'a> {
    /// 仓库根 ＋ 默认采样库根 ＋ 进程 cwd（探测与离线导出用它）。
    #[must_use]
    pub const fn none() -> Self {
        Self {
            project_dir: None,
            library_root: None,
            cwd: None,
        }
    }

    /// 工程文件所在目录优先，其次采样库根、仓库根，最后进程 cwd。
    #[must_use]
    pub const fn under_project(project_dir: &'a Path) -> Self {
        Self {
            project_dir: Some(project_dir),
            library_root: None,
            cwd: None,
        }
    }

    /// 判据用：显式指定采样库根（⛔ 不读 `YEBAN_SAMPLE_LIBRARY`，⛔ 不碰用户真实目录）。
    #[must_use]
    pub const fn with_library_root(mut self, library_root: &'a Path) -> Self {
        self.library_root = Some(library_root);
        self
    }

    /// 判据用：显式指定 cwd（替代进程真实 cwd，避免并行判据互相污染）。
    #[must_use]
    pub const fn with_cwd(mut self, cwd: &'a Path) -> Self {
        self.cwd = Some(cwd);
        self
    }
}

/// ⭐ 一条相对 SFZ 路径**在所有候选根下都找不到**时的逐个候选（任务单 `#168`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SfzPathError {
    /// 模型里逐字存的那条路径（⛔ 不规范化 —— 用户看到的必须是他写下的那句）。
    path: String,
    /// 按**尝试顺序**排的候选绝对路径（去重后；通常 4 条，工程未知时 3 条）。
    tried: Vec<PathBuf>,
}

impl SfzPathError {
    /// 模型里逐字存的那条路径。
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// 按尝试顺序排的候选路径（错误信息的可机械断言形态）。
    #[must_use]
    pub fn tried(&self) -> &[PathBuf] {
        &self.tried
    }
}

impl core::fmt::Display for SfzPathError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "SFZ 路径 `{}` 找不到；试过：", self.path)?;
        for (index, candidate) in self.tried.iter().enumerate() {
            if index > 0 {
                write!(formatter, "／")?;
            }
            write!(formatter, "{}", candidate.display())?;
        }
        Ok(())
    }
}

impl core::error::Error for SfzPathError {}

/// ⭐ T-FIX-723：历史 demo 工程写死的 SFZ 路径 → 现行资源路径的**精确**重定向表。
pub const LEGACY_SFZ_REDIRECTS: &[(&str, &str)] = &[(
    "assets/samples/_suite/emily_basic.sfz",
    "assets/samples/karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz",
)];

/// 若 `path` 是已知历史路径，返回它应重定向到的现行路径；否则 `None`。
#[must_use]
pub fn legacy_sfz_redirect(path: &str) -> Option<&'static str> {
    let normalized = path.replace('\\', "/");
    LEGACY_SFZ_REDIRECTS
        .iter()
        .find(|(legacy, _)| *legacy == normalized.as_str())
        .map(|(_, current)| *current)
}

/// ⭐ ⭐ **SFZ 路径的唯一种解析**（任务单 `#168`）：探测与渲染都调它。
pub fn resolve_sampler_path(path: &str, roots: SfzRoots<'_>) -> Result<PathBuf, SfzPathError> {
    let raw = Path::new(path);
    if raw.is_absolute() {
        return Ok(raw.to_path_buf());
    }
    let effective = legacy_sfz_redirect(path).unwrap_or(path);
    let raw = Path::new(effective);
    let mut tried: Vec<PathBuf> = Vec::with_capacity(4);
    if let Some(project_dir) = roots.project_dir {
        push_unique_candidate(&mut tried, project_dir.join(raw));
    }
    let library = roots
        .library_root
        .map_or_else(crate::samples::library_root, Path::to_path_buf);
    let library_relative = raw.strip_prefix("assets/samples").unwrap_or(raw);
    push_unique_candidate(&mut tried, library.join(library_relative));
    push_unique_candidate(&mut tried, repo_root().join(raw));
    let cwd = roots
        .cwd
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok());
    if let Some(cwd) = cwd {
        push_unique_candidate(&mut tried, cwd.join(raw));
    }
    if let Some(found) = tried.iter().find(|candidate| candidate.is_file()) {
        return Ok(found.clone());
    }
    Err(SfzPathError {
        path: path.to_owned(),
        tried,
    })
}

/// 按 `PathBuf` 逐字去重地追加一个候选（顺序 = 尝试顺序）。
fn push_unique_candidate(tried: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !tried.contains(&candidate) {
        tried.push(candidate);
    }
}

/// ⭐ ⭐ **控制侧解码管线**（任务单 `#79`）：SFZ 文件路径 ⇒ 可发声的 [`SfzPlan`]。
pub fn decode_sfz_plan(
    sfz_path: &Path,
    engine_hz: f32,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    decode_sfz_plan_with_override(sfz_path, engine_hz, None)
}

/// 进程级 SFZ 装配共享缓存键（C5：GUI 会话与离线导出共享已解码的 `SfzPlan`）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SharedSfzPlanKey {
    canonical_path: PathBuf,
    file_len: u64,
    mtime_nanos: u128,
    engine_hz_bits: u32,
    override_shift: Option<i32>,
}

const MAX_SHARED_SFZ_PLANS: usize = 64;

/// 共享缓存里一份已解码计划所依赖的样本文件指纹：SFZ 文本只决定区域表，
/// PCM 来自这些文件；只核 SFZ 文件的键会在样本被原地改写后命中陈旧计划。
#[derive(Clone, Debug, PartialEq, Eq)]
enum SampleFingerprint {
    /// 文件在场：解析后路径（规范化）＋字节数＋修改时间（纳秒）。
    File {
        resolved: PathBuf,
        len: u64,
        mtime_nanos: u128,
    },
    /// 解析失败或文件不在场：原样 `sample=` 字符串；文件一旦出现即失效。
    Missing { raw: String },
}

fn fingerprint_sample(sfz_path: &Path, raw: &str) -> SampleFingerprint {
    if is_builtin_silence_sample(raw) {
        return SampleFingerprint::Missing {
            raw: raw.to_owned(),
        };
    }
    match resolve_sample_path(sfz_path, Path::new(raw)) {
        Ok(resolved) => match std::fs::metadata(&resolved) {
            Ok(meta) => SampleFingerprint::File {
                resolved: std::fs::canonicalize(&resolved).unwrap_or(resolved),
                len: meta.len(),
                mtime_nanos: file_mtime_nanos(&meta),
            },
            Err(_) => SampleFingerprint::Missing {
                raw: raw.to_owned(),
            },
        },
        Err(_) => SampleFingerprint::Missing {
            raw: raw.to_owned(),
        },
    }
}

fn file_mtime_nanos(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// 命中时重核样本指纹：任一在场文件被改写／删除、任一缺席样本出现即失效。
fn sample_fingerprints_valid(sfz_path: &Path, fingerprints: &[SampleFingerprint]) -> bool {
    fingerprints.iter().all(|fingerprint| match fingerprint {
        SampleFingerprint::File {
            resolved,
            len,
            mtime_nanos,
        } => std::fs::metadata(resolved)
            .is_ok_and(|meta| meta.len() == *len && file_mtime_nanos(&meta) == *mtime_nanos),
        SampleFingerprint::Missing { raw } => {
            is_builtin_silence_sample(raw)
                || match resolve_sample_path(sfz_path, Path::new(raw)) {
                    Ok(resolved) => std::fs::metadata(&resolved).is_err(),
                    Err(_) => true,
                }
        }
    })
}

/// 进程级 SFZ 装配共享缓存：键 ⇒（已解码计划，解码报告，样本指纹）。
type SharedSfzPlanCache = std::sync::Mutex<
    BTreeMap<SharedSfzPlanKey, (SfzPlan, SfzDecodeReport, Vec<SampleFingerprint>)>,
>;

fn shared_sfz_plan_cache() -> &'static SharedSfzPlanCache {
    static CACHE: std::sync::OnceLock<SharedSfzPlanCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()))
}

fn shared_sfz_plan_key(
    sfz_path: &Path,
    engine_hz: f32,
    override_shift: Option<i32>,
) -> Option<SharedSfzPlanKey> {
    let canonical_path = std::fs::canonicalize(sfz_path).ok()?;
    let meta = std::fs::metadata(&canonical_path).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some(SharedSfzPlanKey {
        canonical_path,
        file_len: meta.len(),
        mtime_nanos,
        engine_hz_bits: engine_hz.to_bits(),
        override_shift,
    })
}

/// ⭐ 阶段 2：与 [`decode_sfz_plan`] 相同，但带 (c) **手动八度覆盖**（命中进程级共享装配缓存）。
///
/// 命中时重核样本指纹：SFZ 键只覆盖 SFZ 文件自身，样本被原地改写时
/// （同路径、同字节数、SFZ 未动）须失效重解，否则渲染用陈旧 PCM。
pub fn decode_sfz_plan_with_override(
    sfz_path: &Path,
    engine_hz: f32,
    override_shift: Option<i32>,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    let key = shared_sfz_plan_key(sfz_path, engine_hz, override_shift);
    if let Some(ref k) = key
        && let Ok(guard) = shared_sfz_plan_cache().lock()
        && let Some((plan, report, fingerprints)) = guard.get(k)
        && sample_fingerprints_valid(sfz_path, fingerprints)
    {
        return Ok((plan.clone(), report.clone()));
    }
    let (plan, report) = decode_sfz_plan_core(sfz_path, engine_hz, override_shift, true, None)?;
    if let Some(k) = key
        && let Ok(mut guard) = shared_sfz_plan_cache().lock()
    {
        let fingerprints = report
            .referenced_sample_paths
            .iter()
            .map(|raw| fingerprint_sample(sfz_path, raw))
            .collect::<Vec<_>>();
        if guard.len() >= MAX_SHARED_SFZ_PLANS && !guard.contains_key(&k) {
            guard.clear();
        }
        guard.insert(k, (plan.clone(), report.clone(), fingerprints));
    }
    Ok((plan, report))
}

/// 与 [`decode_sfz_plan_with_override`] 相同，但带代际取消令牌（L-03）。
///
/// 命中进程级共享装配缓存时先短暂持锁克隆条目，在锁外复核样本指纹，避免磁盘 `stat()` 阻塞其它线程。
pub fn decode_sfz_plan_with_override_and_generation(
    sfz_path: &Path,
    engine_hz: f32,
    override_shift: Option<i32>,
    generation: &SfzLoadGeneration,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    if generation.is_cancelled() {
        return Err(SfzLoadError::Cancelled(
            "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
        ));
    }
    let key = shared_sfz_plan_key(sfz_path, engine_hz, override_shift);
    if let Some(ref k) = key {
        let cached = shared_sfz_plan_cache()
            .lock()
            .ok()
            .and_then(|guard| guard.get(k).cloned());
        if let Some((plan, report, fingerprints)) = cached
            && sample_fingerprints_valid(sfz_path, &fingerprints)
        {
            if generation.is_cancelled() {
                return Err(SfzLoadError::Cancelled(
                    "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
                ));
            }
            return Ok((plan, report));
        }
    }
    let (plan, report) =
        decode_sfz_plan_core(sfz_path, engine_hz, override_shift, true, Some(generation))?;
    if let Some(k) = key {
        let fingerprints = report
            .referenced_sample_paths
            .iter()
            .map(|raw| fingerprint_sample(sfz_path, raw))
            .collect::<Vec<_>>();
        if let Ok(mut guard) = shared_sfz_plan_cache().lock() {
            if guard.len() >= MAX_SHARED_SFZ_PLANS && !guard.contains_key(&k) {
                guard.clear();
            }
            guard.insert(k, (plan.clone(), report.clone(), fingerprints));
        }
    }
    Ok((plan, report))
}

/// ⭐ T-FIX-2002093：解码管线的**唯一核心**，`keep_pcm` 决定解码出的 PCM 是否常驻。
fn decode_sfz_plan_core(
    sfz_path: &Path,
    engine_hz: f32,
    override_shift: Option<i32>,
    keep_pcm: bool,
    cancel: Option<&SfzLoadGeneration>,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    let (load, instrument) = load_sfz_adapted(sfz_path, None, engine_hz, override_shift)?;
    let referenced = instrument
        .referenced_sample_paths()
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let (builtin_waveforms, builtin_silent_region_count): (
        BTreeMap<String, (BuiltinWaveform, i32)>,
        usize,
    ) = instrument
        .with_instrument(|parsed| {
            let mut map = BTreeMap::new();
            let mut silent = 0usize;
            for region in parsed.regions() {
                if region.is_builtin_silence() {
                    silent += 1;
                }
                if let Some(waveform) = region.builtin_waveform() {
                    map.entry(region.sample_path().into_owned())
                        .or_insert((waveform, region.pitch_keycenter));
                }
            }
            (map, silent)
        })
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let resolver = SamplePathResolver::new(sfz_path);
    enum SampleJob {
        Builtin {
            raw: String,
            sample: InMemorySample,
        },
        ResolveFailed {
            raw: String,
            failure: UnreadableSample,
        },
        File {
            raw: String,
            resolved: PathBuf,
        },
    }
    let mut jobs: Vec<SampleJob> = Vec::with_capacity(referenced.len());
    let mut file_indices: Vec<usize> = Vec::new();
    for raw in &referenced {
        if cancel.is_some_and(|generation| generation.is_cancelled()) {
            return Err(SfzLoadError::Cancelled(
                "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
            ));
        }
        if is_builtin_silence_sample(raw) {
            continue;
        }
        if let Some(&(waveform, keycenter)) = builtin_waveforms.get(raw) {
            let generated = builtin_waveform_sample_data(waveform, keycenter);
            let stored = if keep_pcm {
                generated
            } else {
                InMemorySample {
                    pcm: std::sync::Arc::new(Vec::new()),
                    channels: generated.channels,
                    sample_hz: generated.sample_hz,
                    loop_points: generated.loop_points,
                    dfd: None,
                }
            };
            jobs.push(SampleJob::Builtin {
                raw: raw.clone(),
                sample: stored,
            });
            continue;
        }
        match resolver.resolve(Path::new(raw)) {
            Ok(resolved) => {
                file_indices.push(jobs.len());
                jobs.push(SampleJob::File {
                    raw: raw.clone(),
                    resolved,
                });
            }
            Err(error) => {
                let failure = UnreadableSample {
                    path: missing_sample_expected_path(sfz_path, raw),
                    reason: classify_resolve_error(sfz_path, raw, &error),
                    detail: error.to_string(),
                };
                jobs.push(SampleJob::ResolveFailed {
                    raw: raw.clone(),
                    failure,
                });
            }
        }
    }

    let mut file_results: Vec<Option<Result<InMemorySample, UnreadableSample>>> =
        vec![None; file_indices.len()];
    if file_indices.len() >= 4 {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(8)
            .min(file_indices.len());
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let attempted = std::sync::atomic::AtomicU64::new(0);
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        let jobs_ref = &jobs;
        let file_indices_ref = &file_indices;
        let worker_batches: Vec<Vec<(usize, Result<InMemorySample, UnreadableSample>)>> =
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(workers);
                for _ in 0..workers {
                    let next_idx = &next_idx;
                    let attempted = &attempted;
                    let cancelled = &cancelled;
                    handles.push(scope.spawn(move || {
                        let mut local =
                            Vec::with_capacity(file_indices_ref.len() / workers.max(1) + 1);
                        loop {
                            if cancel.is_some_and(|generation| generation.is_cancelled()) {
                                cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
                                break;
                            }
                            let pos = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if pos >= file_indices_ref.len() {
                                break;
                            }
                            let SampleJob::File { resolved, .. } = &jobs_ref[file_indices_ref[pos]]
                            else {
                                continue;
                            };
                            attempted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let outcome =
                                decode_sample_classified_raw(resolved).map(|(sample, _, _)| {
                                    if keep_pcm {
                                        sample
                                    } else {
                                        InMemorySample {
                                            pcm: std::sync::Arc::new(Vec::new()),
                                            channels: sample.channels,
                                            sample_hz: sample.sample_hz,
                                            loop_points: sample.loop_points,
                                            dfd: None,
                                        }
                                    }
                                });
                            local.push((pos, outcome));
                        }
                        local
                    }));
                }
                handles
                    .into_iter()
                    .filter_map(|handle| handle.join().ok())
                    .collect()
            });
        read_probe::add_sample_decodes(attempted.load(std::sync::atomic::Ordering::Relaxed));
        if cancelled.load(std::sync::atomic::Ordering::Relaxed)
            || cancel.is_some_and(|generation| generation.is_cancelled())
        {
            return Err(SfzLoadError::Cancelled(
                "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
            ));
        }
        for batch in worker_batches {
            for (pos, outcome) in batch {
                file_results[pos] = Some(outcome);
            }
        }
    } else {
        for (pos, &job_idx) in file_indices.iter().enumerate() {
            if cancel.is_some_and(|generation| generation.is_cancelled()) {
                return Err(SfzLoadError::Cancelled(
                    "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
                ));
            }
            let SampleJob::File { resolved, .. } = &jobs[job_idx] else {
                continue;
            };
            let outcome = decode_sample_classified(resolved).map(|(sample, _, _)| {
                if keep_pcm {
                    sample
                } else {
                    InMemorySample {
                        pcm: std::sync::Arc::new(Vec::new()),
                        channels: sample.channels,
                        sample_hz: sample.sample_hz,
                        loop_points: sample.loop_points,
                        dfd: None,
                    }
                }
            });
            file_results[pos] = Some(outcome);
        }
    }

    let mut provided: Vec<(String, InMemorySample)> = Vec::new();
    let mut unreadable_sample_reasons: Vec<UnreadableSample> = Vec::new();
    let mut referenced_failures: Vec<(String, SampleReadFailure)> = Vec::new();
    let mut file_cursor = 0usize;
    for job in jobs {
        match job {
            SampleJob::Builtin { raw, sample } => provided.push((raw, sample)),
            SampleJob::ResolveFailed { raw, failure } => {
                referenced_failures.push((raw, failure.reason));
                unreadable_sample_reasons.push(failure);
            }
            SampleJob::File { raw, .. } => {
                let outcome = file_results[file_cursor]
                    .take()
                    .expect("每个文件样本任务在并行/串行解码后都必须有结果");
                file_cursor += 1;
                match outcome {
                    Ok(stored) => provided.push((raw, stored)),
                    Err(failure) => {
                        referenced_failures.push((raw, failure.reason));
                        unreadable_sample_reasons.push(failure);
                    }
                }
            }
        }
    }
    let unreadable_samples: Vec<String> = unreadable_sample_reasons
        .iter()
        .map(UnreadableSample::row)
        .collect();

    if cancel.is_some_and(|generation| generation.is_cancelled()) {
        return Err(SfzLoadError::Cancelled(
            "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
        ));
    }
    let plan = SfzPlan::prepare_with_samples(&instrument, &provided, engine_hz)
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let prepared = plan.prepared();
    let missing_raw: Vec<String> = referenced_failures
        .iter()
        .filter(|(_, reason)| *reason == SampleReadFailure::NotFound)
        .map(|(raw, _)| raw.clone())
        .collect();
    let missing_sample_paths = if missing_raw.is_empty() {
        Vec::new()
    } else {
        instrument
            .with_instrument(|parsed| {
                missing_raw
                    .iter()
                    .map(|raw| {
                        parsed
                            .regions()
                            .iter()
                            .filter(|region| region.sample.as_ref() == raw.as_str())
                            .map(|region| region.line)
                            .min()
                            .map_or_else(|| raw.clone(), |line| format!("{raw}:{line}"))
                    })
                    .collect()
            })
            .map_err(|error| SfzLoadError::Parse(error.to_string()))?
    };
    let escaped_sample_paths: Vec<String> = referenced_failures
        .iter()
        .filter(|(_, reason)| *reason == SampleReadFailure::Escape)
        .map(|(raw, _)| raw.clone())
        .collect();
    let report = SfzDecodeReport {
        path: sfz_path.to_path_buf(),
        bytes: load.bytes,
        regions: load.regions,
        referenced_sample_paths: referenced,
        decoded_samples: provided.len(),
        missing_sample_paths,
        escaped_sample_paths,
        not_loaded_sample_paths: Vec::new(),
        silent_region_count: prepared.silent_region_count(),
        builtin_silent_region_count,
        unreadable_samples,
        unreadable_sample_reasons,
        plan_bytes: plan.memory_bytes(),
        notation: load.notation.clone(),
        notation_shift: load.notation_shift,
        notation_source: load.notation_source,
        declared_shifts: load.declared_shifts.clone(),
        key_range: load.key_range,
        unmatched_note_count: 0,
        unmatched_note_pitches: Vec::new(),
    };
    Ok((plan, report))
}

/// 内嵌 SFZ/样本快照：工程 `embedded_samples`（渲染根相对路径 → SHA-256）
/// 与会话 CAS 字节的只读副本。GUI 缺音源扫描、引擎装载与导出共用这一份优先级：
/// 绑定路径登记在 `embedded_samples` 时只认内嵌副本，不回退到已改名的外部文件。
#[derive(Clone, Debug, Default)]
pub struct EmbeddedSfzSnapshot {
    map: Arc<BTreeMap<String, String>>,
    assets: Arc<BTreeMap<AssetHash, Arc<Vec<u8>>>>,
}

impl EmbeddedSfzSnapshot {
    /// 从工程的 `embedded_samples` 映射和资产读取闭包构造快照。
    #[must_use]
    pub fn from_project_and_assets<F>(map: &BTreeMap<String, String>, mut load: F) -> Self
    where
        F: FnMut(&AssetHash) -> Option<Arc<Vec<u8>>>,
    {
        let mut assets = BTreeMap::new();
        for hash_text in map.values() {
            if let Ok(hash) = AssetHash::parse(hash_text)
                && let Some(bytes) = load(&hash)
            {
                assets.insert(hash, bytes);
            }
        }
        Self {
            map: Arc::new(map.clone()),
            assets: Arc::new(assets),
        }
    }

    fn hash_for<'a>(&'a self, key: &str) -> Option<&'a str> {
        if let Some(hash) = self.map.get(key) {
            return Some(hash.as_str());
        }
        let collapsed = collapse_embedded_path(key);
        self.map.get(&collapsed).map(String::as_str)
    }

    fn asset_bytes(&self, hash_text: &str) -> Result<Arc<Vec<u8>>, String> {
        let hash = AssetHash::parse(hash_text)
            .map_err(|error| format!("invalid embedded asset hash `{hash_text}`: {error}"))?;
        self.assets
            .get(&hash)
            .cloned()
            .ok_or_else(|| format!("embedded asset `{hash}` missing from session CAS pool"))
    }

    fn read_text(&self, binding: &str) -> Result<String, String> {
        let hash_text = self
            .hash_for(binding)
            .ok_or_else(|| format!("`{binding}` is not registered in embedded_samples"))?;
        let bytes = self.asset_bytes(hash_text)?;
        String::from_utf8((*bytes).clone())
            .map_err(|error| format!("embedded SFZ `{binding}` is not valid UTF-8: {error}"))
    }

    /// 引擎缓存 token：绑定路径 + 当前内嵌 SFZ 哈希（换工程/换哈希即失效）。
    #[must_use]
    pub fn cache_token(&self, binding: &str) -> Option<String> {
        self.hash_for(binding)
            .map(|hash| format!("embedded:{binding}:{hash}"))
    }

    /// 缺音源扫描口径的内嵌完整性检查（`None` = 该绑定未内嵌，走原磁盘路径）。
    #[must_use]
    pub fn embedded_status(&self, binding: &str) -> Option<EmbeddedSfzStatus> {
        let hash_text = self.hash_for(binding)?;
        let text = match self.read_text(binding) {
            Ok(text) => text,
            Err(detail) => {
                return Some(EmbeddedSfzStatus::Missing(vec![
                    unreadable_embedded_missing(binding, detail),
                ]));
            }
        };
        let instrument = match parse_embedded_instrument(binding, &text) {
            Ok(instrument) => instrument,
            Err(error) => {
                return Some(EmbeddedSfzStatus::Missing(vec![
                    unreadable_embedded_missing(
                        binding,
                        format!("内嵌 SFZ 解析失败 ({hash_text}): {error}"),
                    ),
                ]));
            }
        };
        let regions = match embedded_regions(&instrument, binding) {
            Ok(regions) => regions,
            Err(error) => {
                return Some(EmbeddedSfzStatus::Missing(vec![
                    unreadable_embedded_missing(binding, error.to_string()),
                ]));
            }
        };
        let mut missing = Vec::new();
        let mut seen = BTreeSet::new();
        for region in regions {
            if region.silence || region.waveform.is_some() || !seen.insert(region.raw.clone()) {
                continue;
            }
            let key = embedded_sample_key(binding, &region.raw);
            let bad = match self.hash_for(&key) {
                None => Some((
                    SampleReadFailure::NotFound,
                    format!("内嵌映射表缺少样本 `{key}`"),
                )),
                Some(hash) => match self.asset_bytes(hash) {
                    Ok(_) => None,
                    Err(detail) => Some((SampleReadFailure::Unreadable, detail)),
                },
            };
            if let Some((reason, detail)) = bad {
                missing.push(MissingSample {
                    sample: region.raw,
                    path: key,
                    reason,
                    detail,
                });
            }
        }
        if missing.is_empty() {
            Some(EmbeddedSfzStatus::Complete)
        } else {
            Some(EmbeddedSfzStatus::Missing(missing))
        }
    }
}

/// 一条内嵌绑定的缺音源检查结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmbeddedSfzStatus {
    /// 内嵌 SFZ 与它声明的全部样本都在 CAS 中可用。
    Complete,
    /// 内嵌副本本身缺条目/损坏/缺样本（必须响亮披露，不得静默回退外部文件）。
    Missing(Vec<MissingSample>),
}

fn unreadable_embedded_missing(binding: &str, detail: String) -> MissingSample {
    MissingSample {
        sample: binding.to_owned(),
        path: binding.to_owned(),
        reason: SampleReadFailure::Unreadable,
        detail,
    }
}

/// `binding_path + sample= 原串` 的内嵌路径键（与保存侧/渲染侧同一词法折叠）。
#[must_use]
pub fn embedded_sample_key(binding_path: &str, raw_sample: &str) -> String {
    let raw = raw_sample.replace('\\', "/");
    let drive_absolute =
        raw.len() >= 2 && raw.as_bytes()[0].is_ascii_alphabetic() && raw.as_bytes()[1] == b':';
    if raw.starts_with('/') || drive_absolute {
        return collapse_embedded_path(&raw);
    }
    let base = binding_path.replace('\\', "/");
    match base.rfind('/') {
        Some(index) => collapse_embedded_path(&format!("{}/{raw}", &base[..index])),
        None => collapse_embedded_path(&raw),
    }
}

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

fn parse_embedded_instrument(binding: &str, text: &str) -> Result<SfzInstrument, SfzLoadError> {
    if text
        .as_bytes()
        .windows(8)
        .any(|window| window.eq_ignore_ascii_case(b"#include"))
    {
        return Err(SfzLoadError::Parse(format!(
            "内嵌采样器定义文件 `{binding}` 含 `#include`，无法只凭容器装载"
        )));
    }
    let instrument =
        SfzInstrument::load(text.to_owned(), &ParseLimits::default()).map_err(|error| {
            SfzLoadError::Parse(format!("invalid embedded SFZ `{binding}`: {error}"))
        })?;
    if instrument.region_count() == 0 {
        return Err(SfzLoadError::Parse(format!(
            "内嵌 SFZ `{binding}` 不含任何 <region>（0 regions），无法发声"
        )));
    }
    Ok(instrument)
}

struct EmbeddedRegion {
    raw: String,
    silence: bool,
    waveform: Option<BuiltinWaveform>,
    keycenter: i32,
}

fn embedded_regions(
    instrument: &SfzInstrument,
    binding: &str,
) -> Result<Vec<EmbeddedRegion>, SfzLoadError> {
    instrument
        .with_instrument(|parsed| {
            parsed
                .regions()
                .iter()
                .map(|region| EmbeddedRegion {
                    raw: region.sample_path().into_owned(),
                    silence: region.is_builtin_silence(),
                    waveform: region.builtin_waveform(),
                    keycenter: region.pitch_keycenter,
                })
                .collect()
        })
        .map_err(|error| {
            SfzLoadError::Parse(format!(
                "failed to read regions of embedded SFZ `{binding}`: {error}"
            ))
        })
}

/// 内嵌腿解码一份样本字节（WAV 走字节 hound 腿；其余走 `yeban_decode`）。
fn decode_embedded_sample_bytes(
    bytes: &[u8],
    display: &str,
) -> Result<InMemorySample, UnreadableSample> {
    read_probe::note_sample_decode();
    let path = Path::new(display);
    let failure = |error: String| UnreadableSample {
        path: display.to_owned(),
        reason: SampleReadFailure::Unreadable,
        detail: format!("`{display}`: {error}"),
    };
    if is_wav_suffix(path) {
        let (pcm, channels, sample_rate, _) =
            yeban_render::wav::read_plain_wav_f32_from_bytes(bytes, display)
                .map_err(|error| failure(error.to_string()))?;
        if channels > 2 {
            return Err(unsupported_channel_count(path, channels));
        }
        let loop_points = scan_wav_smpl_payload_from_bytes(bytes).and_then(parse_wav_smpl_loop);
        Ok(InMemorySample {
            pcm: Arc::new(pcm),
            channels,
            sample_hz: sample_rate as f32,
            loop_points,
            dfd: None,
        })
    } else {
        let asset = yeban_decode::decode_bytes(bytes, &DecodeOptions::default())
            .map_err(|error| failure(error.to_string()))?;
        let channels = asset.channels();
        if channels > 2 {
            return Err(unsupported_channel_count(path, channels));
        }
        Ok(InMemorySample {
            pcm: Arc::new(asset.samples().to_vec()),
            channels,
            sample_hz: asset.sample_rate() as f32,
            loop_points: None,
            dfd: None,
        })
    }
}

/// 内嵌 SFZ 摊平：SFZ 文本与全部样本字节只从 `EmbeddedSfzSnapshot` 读取（⛔ 不读盘）。
/// 任一内嵌样本/资产缺失或解码失败都返回 `Err`（响亮拒绝，不静默回退外部文件）。
pub fn decode_embedded_sfz_plan(
    snapshot: &EmbeddedSfzSnapshot,
    binding: &str,
    engine_hz: f32,
    override_shift: Option<i32>,
) -> Result<(SfzPlan, SfzDecodeReport), SfzLoadError> {
    let text = snapshot
        .read_text(binding)
        .map_err(|detail| SfzLoadError::Read(format!("embedded SFZ `{binding}`: {detail}")))?;
    let mut instrument = parse_embedded_instrument(binding, &text)?;
    let adaptation = instrument
        .adapt_notation(&|_| None, override_shift)
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let regions = embedded_regions(&instrument, binding)?;
    let referenced = instrument
        .referenced_sample_paths()
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let declared_shifts = instrument
        .with_instrument(|parsed| parsed.declared_note_shifts().collect())
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let key_range = instrument
        .key_range()
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let builtin_silent_region_count = regions.iter().filter(|region| region.silence).count();
    let mut provided: Vec<(String, InMemorySample)> = Vec::new();
    let mut seen = BTreeSet::new();
    for region in &regions {
        if region.silence || !seen.insert(region.raw.clone()) {
            continue;
        }
        if let Some(waveform) = region.waveform {
            provided.push((
                region.raw.clone(),
                builtin_waveform_sample_data(waveform, region.keycenter),
            ));
            continue;
        }
        let key = embedded_sample_key(binding, &region.raw);
        let hash_text = snapshot.hash_for(&key).ok_or_else(|| {
            SfzLoadError::Sample(format!(
                "内嵌 SFZ `{binding}` 引用的样本 `{}` 未登记在 embedded_samples（键 `{key}`）",
                region.raw
            ))
        })?;
        let bytes = snapshot.asset_bytes(hash_text).map_err(|detail| {
            SfzLoadError::Sample(format!(
                "内嵌 SFZ `{binding}` 引用的样本 `{}` 不可读（键 `{key}`）: {detail}",
                region.raw
            ))
        })?;
        let sample = decode_embedded_sample_bytes(&bytes, &key).map_err(|failure| {
            SfzLoadError::Sample(format!(
                "内嵌 SFZ `{binding}` 引用的样本 `{}` 解码失败: {}",
                region.raw, failure.detail
            ))
        })?;
        provided.push((region.raw.clone(), sample));
    }
    let plan = SfzPlan::prepare_with_samples(&instrument, &provided, engine_hz)
        .map_err(|error| SfzLoadError::Parse(error.to_string()))?;
    let prepared = plan.prepared();
    let report = SfzDecodeReport {
        path: PathBuf::from(binding),
        bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
        regions: instrument.region_count(),
        referenced_sample_paths: referenced,
        decoded_samples: provided.len(),
        missing_sample_paths: Vec::new(),
        escaped_sample_paths: Vec::new(),
        not_loaded_sample_paths: Vec::new(),
        silent_region_count: prepared.silent_region_count(),
        builtin_silent_region_count,
        unreadable_samples: Vec::new(),
        unreadable_sample_reasons: Vec::new(),
        plan_bytes: plan.memory_bytes(),
        notation: adaptation.detection,
        notation_shift: adaptation.applied_shift,
        notation_source: adaptation.source,
        declared_shifts,
        key_range,
        unmatched_note_count: 0,
        unmatched_note_pitches: Vec::new(),
    };
    Ok((plan, report))
}

/// ⭐ T-FIX-2002093：乐器探测 / 预览场景的**低内存**解码入口。
pub fn decode_sfz_plan_probing(
    sfz_path: &Path,
    engine_hz: f32,
) -> Result<SfzDecodeReport, SfzLoadError> {
    let (_plan, report) = decode_sfz_plan_core(sfz_path, engine_hz, None, false, None)?;
    Ok(report)
}

/// ⭐ **把快照里的待摊平项全部变成摊平表**（任务单 `#79` 的接线：`PendingSfz` ⇒ `with_sfz`）。
pub fn arm_pending_sfz(
    snapshot: EngineSnapshot,
    engine_hz: f32,
    prebuilt: BTreeMap<EntityId, SfzPlan>,
    roots: SfzRoots<'_>,
) -> Result<(EngineSnapshot, Vec<(EntityId, SfzDecodeReport)>), SfzLoadError> {
    let mut snapshot = snapshot;
    for (track, plan) in prebuilt {
        snapshot = snapshot.with_sfz(track, plan);
    }
    let pending: Vec<(EntityId, String, Option<i32>)> = snapshot
        .sfz_pending()
        .iter()
        .map(|(track, entry)| (*track, entry.path().to_owned(), entry.octave_override()))
        .collect();
    let mut reports = Vec::with_capacity(pending.len());
    for (track, path, octave_override) in pending {
        let resolved = resolve_sampler_path(&path, roots).map_err(|error| {
            with_track_context(SfzLoadError::Read(error.to_string()), track, None)
        })?;
        let (plan, report) = decode_sfz_plan_with_override(&resolved, engine_hz, octave_override)
            .map_err(|error| with_track_context(error, track, None))?;
        snapshot = snapshot.with_sfz(track, plan);
        reports.push((track, report));
    }
    Ok((snapshot, reports))
}

/// 取 SFZ 的 `set_ccN` 初值表（`<control>` 段，128 项定长）。
fn cc_seeds_of(instrument: &SfzInstrument) -> Option<Box<[u8; 128]>> {
    let (table, any) = instrument
        .with_instrument(|inst| {
            let mut table = Box::new([0_u8; 128]);
            let mut any = false;
            for (cc, value) in inst.cc_defaults() {
                if let Some(slot) = table.get_mut(usize::from(*cc)) {
                    *slot = *value;
                    any = true;
                }
            }
            (table, any)
        })
        .ok()?;
    any.then_some(table)
}

/// **SFZ 音源**：让 `--export-wav` 用 SFZ 的区域/样本发声（**离线**路径）。
pub struct SfzTrackSource {
    /// 已装载的 SFZ（多轨可共享同一份 ⇒ 用 `Arc`，⛔ 不重复解析文本）。
    instrument: std::sync::Arc<SfzInstrument>,
    /// 共享的样本数据（**未指定 SFZ 路径**时的回退：内存正弦）。
    sample: InMemorySample,
    /// 每个音符自己的样本与来源文案（`None` = 用共享的内存正弦）。
    per_note: Vec<Option<(InMemorySample, String)>>,
    /// ⭐ **region 级样本表**（任务 `#310`）：键 ＝ `region.sample_path()` 的**原样字符串**
    samples: Option<Arc<BTreeMap<String, InMemorySample>>>,
    /// 这张表的**来源文案**（第一条成功读到的样本描述）。
    describe: String,
    /// ⭐ T-FIX-2003195：本轨样本表里**读不到**的条目（`(.sfz 里的 sample= 原文, 原因)`）。
    missing: Vec<(String, String)>,
    /// ⭐ **每个音符的轮替序号**（任务 `#310`）：同一音高上**第几次**触发（`0` 起，
    occurrences: Vec<u32>,
    /// ⭐ **CC 初值表**（`<control>` 段的 `set_ccN`，128 项定长，缺省 `None`）。
    cc_seeds: Option<Box<[u8; 128]>>,
    /// 引擎采样率。
    engine_hz: f32,
    /// 声道数。
    channels: usize,
    /// ⭐ **引擎层的轨增益门**（可闻门 ＝ 静音/独奏 × 推子；默认 **`1.0`＝单位增益**）。
    track_gain: f32,
    /// ⭐ **轨声相**（`(左, 右)`；默认 **`(1.0, 1.0)`＝居中**，任务单 `#255`）。
    pan: (f32, f32),
    /// 每个音符的渲染状态。
    notes: Vec<SfzNoteState>,
    /// 下一个尚未进入活跃集合的音符下标（`notes` 按 `start_frame` 升序）。
    next_note: usize,
    /// 当前活跃音符下标（升序保序，仅遍历在播复音）。
    active_indices: Vec<usize>,
}

/// 一个音符的离线渲染状态。
struct SfzNoteState {
    /// 起始帧。
    start_frame: u64,
    /// 时值（帧；上限）。
    target_frames: u64,
    /// 音高。
    pitch: u8,
    /// 力度。
    velocity: u8,
    /// 整段渲染结果的左声道（单声道样本时与 `scratch_r` 逐位相同）。
    scratch_l: Vec<f32>,
    /// 整段渲染结果的右声道（立体声样本取源声道 1；单声道样本自动复制）。
    scratch_r: Vec<f32>,
    /// `scratch` 里有效样本数（`render_note_into` 的返回值）。
    rendered: usize,
}

impl SfzTrackSource {
    /// 用一份已装载的 SFZ 造一条轨道源。
    #[must_use]
    pub fn new(
        instrument: std::sync::Arc<SfzInstrument>,
        notes: &[(u64, u64, u8, u8)],
        engine_hz: f32,
        channels: usize,
    ) -> Self {
        Self {
            cc_seeds: cc_seeds_of(&instrument),
            instrument,
            sample: cached_fallback_sine(engine_hz),
            engine_hz,
            channels: channels.max(1),
            track_gain: 1.0,
            pan: (1.0, 1.0),
            notes: notes
                .iter()
                .map(|(start, duration, pitch, velocity)| SfzNoteState {
                    start_frame: *start,
                    target_frames: (*duration).max(1),
                    pitch: *pitch,
                    velocity: *velocity,
                    scratch_l: Vec::new(),
                    scratch_r: Vec::new(),
                    rendered: 0,
                })
                .collect(),
            next_note: 0,
            active_indices: Vec::new(),
            per_note: Vec::new(),
            samples: None,
            describe: String::new(),
            missing: Vec::new(),
            occurrences: occurrences_of(notes),
        }
    }

    /// 与 [`Self::new`] 相同，但**按 SFZ 文件路径解析每条音符的区域样本**（`sample=` 真读文件）。
    pub fn new_from_sfz_path(
        instrument: std::sync::Arc<SfzInstrument>,
        sfz_path: &Path,
        notes: &[(u64, u64, u8, u8)],
        engine_hz: f32,
        channels: usize,
    ) -> Result<Self, SfzLoadError> {
        let mut source = Self::new(instrument.clone(), notes, engine_hz, channels);
        let built = build_region_samples(&instrument, sfz_path)?;
        source.samples = Some(built.samples);
        source.describe = built.describe;
        source.missing = built.missing;
        source.per_note = notes
            .iter()
            .map(|(_, _, pitch, velocity)| {
                match region_sample_for(&instrument, sfz_path, *pitch, *velocity) {
                    Ok(entry) => entry,
                    Err(reason) => Some((
                        InMemorySample::sine(440.0, 48_000.0, 48_000),
                        format!("in-memory-sine(440Hz, 回退: {reason})"),
                    )),
                }
            })
            .collect();
        Ok(source)
    }

    /// 本次导出用的样本来源文案（**文件样本优先**，取第一条；否则内存正弦）。
    #[must_use]
    pub fn sample_source(&self) -> String {
        let base = self
            .per_note
            .iter()
            .flatten()
            .map(|(_, describe)| describe.clone())
            .next()
            .or_else(|| (!self.describe.is_empty()).then(|| self.describe.clone()))
            .unwrap_or_else(|| SAMPLE_SOURCE.to_owned());
        if self.missing.is_empty() || base.starts_with("in-memory-sine") {
            return base;
        }
        format!(
            "{base}, fallback=sine(missing={})",
            self.missing_samples().len()
        )
    }

    /// ⭐ T-FIX-2003195：本轨有几条样本是**回退的正弦**（＝ [`Self::missing_samples`] 条数）。
    #[must_use]
    pub const fn fallback_sine_count(&self) -> usize {
        self.missing.len()
    }

    /// ⭐ 写入**引擎层的轨增益门**（推子 × 静音/独奏；构造期一次）。
    #[must_use]
    pub const fn with_track_gain(mut self, track_gain: f32) -> Self {
        self.track_gain = track_gain;
        self
    }

    /// ⭐ 本源的**轨增益门**（与力度无关：可闻门 × 推子）。
    #[must_use]
    pub const fn track_gain(&self) -> f32 {
        self.track_gain
    }

    /// ⭐ 写入**轨声相**（`(左, 右)`；构造期一次，任务单 `#255`）。
    #[must_use]
    pub const fn with_pan(mut self, pan: (f32, f32)) -> Self {
        self.pan = pan;
        self
    }

    /// ⭐ **注入跨轨共享的 region 级样本表**（任务 `#310`）。
    #[must_use]
    pub fn with_shared_samples(
        mut self,
        samples: Arc<BTreeMap<String, InMemorySample>>,
        describe: String,
    ) -> Self {
        self.samples = Some(samples);
        self.describe = describe;
        self
    }

    /// ⭐ T-FIX-2003195：把**共享表**的失败清单也接进来（与 [`Self::with_shared_samples`] 配对用）。
    #[must_use]
    pub fn with_missing_samples(mut self, missing: Vec<(String, String)>) -> Self {
        self.missing = missing;
        self
    }

    /// ⭐ T-FIX-2003195：本轨样本表里**读不到**的条目（`sample=` 原文 ＋ 原因）。
    #[must_use]
    pub fn missing_samples(&self) -> &[(String, String)] {
        &self.missing
    }

    /// 保证第 `index` 个音符**整段**渲染完成（只做一次）。
    fn ensure_rendered(&mut self, index: usize) {
        if self.notes[index].rendered > 0 {
            return;
        }
        let held = self.notes[index].target_frames;
        let pitch = self.notes[index].pitch;
        let velocity = self.notes[index].velocity;
        let occurrence = self.occurrences.get(index).copied().unwrap_or(0);
        let ceiling =
            held.saturating_add((self.engine_hz.max(0.0) as u64).saturating_mul(MAX_TAIL_SECONDS));
        let mut cap = held.saturating_add(2_048_u64.min(ceiling.saturating_sub(held)));
        let (mut scratch_l, mut scratch_r, written) = loop {
            let size = usize::try_from(cap).unwrap_or(usize::MAX).max(1);
            let mut buf_l = vec![0.0_f32; size];
            let mut buf_r = vec![0.0_f32; size];
            let seeds = self.cc_seeds.as_deref().copied();
            let got = match (self.samples.as_deref(), seeds.as_ref()) {
                (Some(table), Some(seeds)) => {
                    let probe = |cc: u8| seeds.get(usize::from(cc)).copied().unwrap_or(0);
                    self.instrument
                        .render_note_into_from_samples_stereo_with_cc(
                            table,
                            pitch,
                            velocity,
                            Some(held),
                            Some(occurrence),
                            &mut buf_l,
                            &mut buf_r,
                            self.engine_hz,
                            Some(&probe),
                        )
                }
                (Some(table), None) => self
                    .instrument
                    .render_note_into_from_samples_stereo_with_cc(
                        table,
                        pitch,
                        velocity,
                        Some(held),
                        Some(occurrence),
                        &mut buf_l,
                        &mut buf_r,
                        self.engine_hz,
                        None,
                    ),
                (None, _) => {
                    let sample = self
                        .per_note
                        .get(index)
                        .and_then(|entry| entry.as_ref())
                        .map_or(&self.sample, |(in_memory, _)| in_memory);
                    let left = self.instrument.render_note_into(
                        sample,
                        pitch,
                        velocity,
                        &mut buf_l,
                        self.engine_hz,
                    );
                    let right = self.instrument.render_note_into(
                        sample,
                        pitch,
                        velocity,
                        &mut buf_r,
                        self.engine_hz,
                    );
                    left.map(|written| written.max(right.unwrap_or(0)))
                }
            }
            .unwrap_or(0);
            if got == size && cap < ceiling {
                cap = cap.saturating_mul(2).min(ceiling);
                continue;
            }
            break (buf_l, buf_r, got);
        };
        let mut written = written;
        if let Some(table) = self.samples.as_deref() {
            let seeds = self.cc_seeds.as_deref().copied();
            loop {
                let got = match seeds.as_ref() {
                    Some(seeds) => {
                        let probe = |cc: u8| seeds.get(usize::from(cc)).copied().unwrap_or(0);
                        self.instrument
                            .render_release_into_from_samples_stereo_with_cc(
                                table,
                                pitch,
                                velocity,
                                held,
                                Some(occurrence),
                                &mut scratch_l,
                                &mut scratch_r,
                                self.engine_hz,
                                Some(&probe),
                            )
                    }
                    None => self
                        .instrument
                        .render_release_into_from_samples_stereo_with_cc(
                            table,
                            pitch,
                            velocity,
                            held,
                            Some(occurrence),
                            &mut scratch_l,
                            &mut scratch_r,
                            self.engine_hz,
                            None,
                        ),
                }
                .unwrap_or(0);
                let end = usize::try_from(held)
                    .unwrap_or(usize::MAX)
                    .saturating_add(got);
                if end >= scratch_l.len() && (scratch_l.len() as u64) < ceiling {
                    let next = (scratch_l.len().saturating_mul(2))
                        .min(usize::try_from(ceiling).unwrap_or(usize::MAX));
                    let want = next.max(scratch_l.len() + 1);
                    scratch_l.resize(want, 0.0);
                    scratch_r.resize(want, 0.0);
                    continue;
                }
                written = written.max(end.min(scratch_l.len()));
                break;
            }
        }
        let track_gain = self.track_gain;
        if track_gain != 1.0 {
            let limit = written.min(scratch_l.len());
            for sample in &mut scratch_l[..limit] {
                *sample *= track_gain;
            }
            for sample in &mut scratch_r[..limit] {
                *sample *= track_gain;
            }
        }
        let written = written.max(1).min(scratch_l.len());
        let state = &mut self.notes[index];
        state.scratch_l = scratch_l;
        state.scratch_r = scratch_r;
        state.rendered = written;
    }
}

impl yeban_render::render::AudioSource for SfzTrackSource {
    /// ⭐ 定位语义（第五份报告 B-1 的冷启动定位 + 跨起点追补，与引擎源同口径）。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        let mut keep = Vec::with_capacity(self.notes.len());
        for note in &self.notes {
            let ended = note.start_frame < frame
                && note.start_frame.saturating_add(note.target_frames) <= frame;
            keep.push(!ended);
        }
        let mut i = 0usize;
        self.notes.retain(|_| {
            let k = keep[i];
            i += 1;
            k
        });
        if !self.per_note.is_empty() {
            let mut j = 0usize;
            self.per_note.retain(|_| {
                let k = keep.get(j).copied().unwrap_or(true);
                j += 1;
                k
            });
        }
        if !self.occurrences.is_empty() {
            let mut j = 0usize;
            self.occurrences.retain(|_| {
                let k = keep.get(j).copied().unwrap_or(true);
                j += 1;
                k
            });
        }
        for note in &mut self.notes {
            note.scratch_l = Vec::new();
            note.scratch_r = Vec::new();
            note.rendered = 0;
        }
        self.next_note = 0;
        self.active_indices.clear();
        Ok(())
    }

    fn render_block(
        &mut self,
        context: yeban_render::render::BlockContext,
        out: &mut [f32],
    ) -> Result<(), yeban_render::render::RenderError> {
        out.fill(0.0);
        let channels = self.channels;
        let frames = context.frames.min(out.len() / channels);
        let block_start = context.first_frame;
        let block_end = block_start + frames as u64;
        let (gain_l, gain_r) = self.pan;
        while self.next_note < self.notes.len()
            && self.notes[self.next_note].start_frame < block_end
        {
            self.active_indices.push(self.next_note);
            self.next_note += 1;
        }
        let mut write = 0usize;
        for read in 0..self.active_indices.len() {
            let index = self.active_indices[read];
            let note_start = self.notes[index].start_frame;
            let window_start = block_start.saturating_sub(note_start);
            let window_end = (block_end - note_start).min(u64::from(u32::MAX));
            if window_end <= window_start {
                self.active_indices[write] = index;
                write += 1;
                continue;
            }
            self.ensure_rendered(index);
            let state = &self.notes[index];
            let limit = state
                .rendered
                .min(state.scratch_l.len())
                .min(state.scratch_r.len());
            let lo = usize::try_from(window_start).unwrap_or(usize::MAX);
            let hi = usize::try_from(window_end).unwrap_or(usize::MAX).min(limit);
            if lo < hi {
                for offset in lo..hi {
                    let frame_in_block = if note_start >= block_start {
                        usize::try_from(note_start - block_start).unwrap_or(usize::MAX) + offset
                    } else {
                        offset - lo
                    };
                    if frame_in_block >= frames {
                        break;
                    }
                    let value_l = state.scratch_l[offset];
                    let value_r = state.scratch_r[offset];
                    let base = frame_in_block * channels;
                    if gain_l == 1.0 && gain_r == 1.0 {
                        out[base] += value_l;
                        if channels > 1 {
                            out[base + 1] += value_r;
                        }
                        for channel in 2..channels {
                            out[base + channel] += value_l;
                        }
                    } else {
                        out[base] += value_l * gain_l;
                        if channels > 1 {
                            out[base + 1] += value_r * gain_r;
                        }
                    }
                }
            }
            if block_end >= note_start.saturating_add(limit as u64) {
                let done = &mut self.notes[index];
                done.scratch_l = Vec::new();
                done.scratch_r = Vec::new();
            } else {
                self.active_indices[write] = index;
                write += 1;
            }
        }
        self.active_indices.truncate(write);
        Ok(())
    }
}

#[cfg(test)]
mod sfz_load_cancel_progress_tests {
    use super::{SfzLoadGeneration, build_region_samples_cancellable, load_sfz_with_instrument};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;

    /// 写一份 3 region 的小 SFZ + 每 region 一个有效 WAV（48kHz 单声道
    /// 16-bit、0.05s 正弦），返回 SFZ 路径。
    ///
    /// ⭐ T-FIX-2019869：目录名带**每次调用的序号**。同模块三个判据并行跑在同一进程里，
    /// 只按 pid 命名时会互相 `remove_dir_all` ⇒ 后写者 `NotFound` 偶发红（与产品码无关）。
    fn write_sfz_fixture(regions: usize) -> PathBuf {
        static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = FIXTURE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("yeban-t2016177-sfz-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        let sample_rate: u32 = 48_000;
        let frames: usize = 2_400;
        for i in 0..regions {
            let mut data = Vec::with_capacity(44 + frames * 2);
            data.extend_from_slice(b"RIFF");
            data.extend_from_slice(&((36 + frames * 2) as u32).to_le_bytes());
            data.extend_from_slice(b"WAVEfmt ");
            data.extend_from_slice(&16u32.to_le_bytes());
            data.extend_from_slice(&1u16.to_le_bytes());
            data.extend_from_slice(&1u16.to_le_bytes());
            data.extend_from_slice(&sample_rate.to_le_bytes());
            data.extend_from_slice(&(sample_rate * 2).to_le_bytes());
            data.extend_from_slice(&2u16.to_le_bytes());
            data.extend_from_slice(&16u16.to_le_bytes());
            data.extend_from_slice(b"data");
            data.extend_from_slice(&((frames * 2) as u32).to_le_bytes());
            for value in (0..frames).map(|_| 0i16) {
                data.extend_from_slice(&value.to_le_bytes());
            }
            std::fs::write(dir.join(format!("s{i:04}.wav")), data).expect("写样本 WAV");
        }
        let mut sfz = String::new();
        for i in 0..regions {
            sfz.push_str(&format!(
                "<region> sample=s{i:04}.wav key={}\n",
                36 + (i % 61)
            ));
        }
        let path = dir.join("small.sfz");
        std::fs::write(&path, sfz).expect("写 SFZ");
        path
    }

    fn never_cancelled() -> (Arc<AtomicU64>, SfzLoadGeneration) {
        let counter = Arc::new(AtomicU64::new(0));
        let generation = SfzLoadGeneration::new(Arc::clone(&counter), 0);
        (counter, generation)
    }

    #[test]
    fn progress_percent_guards_empty_total() {
        let empty = super::SfzLoadProgress::default();
        assert_eq!(empty.percent(), 0, "无文件样本时百分比不得谎报");
        let half = super::SfzLoadProgress {
            decoded: 1,
            total: 2,
            current_file: "s0000.wav".to_owned(),
        };
        assert_eq!(half.percent(), 50);
        let two_thirds = super::SfzLoadProgress {
            decoded: 2,
            total: 3,
            current_file: String::new(),
        };
        assert_eq!(two_thirds.percent(), 66, "百分比向下取整，不虚报");
    }

    #[test]
    fn progress_reports_each_file_sample_once() {
        let sfz = write_sfz_fixture(3);
        let (_, instrument) =
            load_sfz_with_instrument(&sfz, None, 48_000.0).expect("夹具 SFZ 须能解析");
        let (_, generation) = never_cancelled();
        let seen = std::cell::RefCell::new(Vec::new());
        let table = build_region_samples_cancellable(&instrument, &sfz, &generation, &|progress| {
            seen.borrow_mut().push(progress);
        })
        .expect("未取消时装载应成功");
        assert_eq!(table.samples.len(), 3, "3 份去重样本须全部落表");
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 3, "每份文件样本恰回调一次");
        assert!(
            seen.windows(2)
                .all(|pair| pair[0].decoded < pair[1].decoded),
            "decoded 须单调递增：{seen:?}"
        );
        let last = seen.last().expect("至少一次回调");
        assert_eq!((last.decoded, last.total), (3, 3), "末次回调须报满格");
        assert_eq!(last.percent(), 100);
        assert_eq!(
            last.current_file, "s0002.wav",
            "当前文件只报文件名，不带目录"
        );
    }

    #[test]
    fn pre_cancelled_generation_aborts_before_decode() {
        let sfz = write_sfz_fixture(3);
        let (_, instrument) =
            load_sfz_with_instrument(&sfz, None, 48_000.0).expect("夹具 SFZ 须能解析");
        let (counter, generation) = never_cancelled();
        counter.store(1, std::sync::atomic::Ordering::SeqCst);
        assert!(generation.is_cancelled(), "前置条件：代际须已前进");
        let calls = std::cell::Cell::new(0);
        let result = build_region_samples_cancellable(&instrument, &sfz, &generation, &|_| {
            calls.set(calls.get() + 1);
        });
        assert!(
            matches!(result, Err(super::SfzLoadError::Cancelled(_))),
            "已取消的代际须返回 Cancelled，而不是静默空表：{result:?}"
        );
        assert_eq!(calls.get(), 0, "取消后不得再报进度");
    }
}
