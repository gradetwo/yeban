//! `--export-stems <dir>` —— 分轨导出的**批处理**出口。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::stems::{self, StemBatch, StemProgress};
use yeban_model::{AssetHash, YebanProjectV1};

/// 回执前缀（稳定前缀，判据与脚本据此切片）。
pub const RECEIPT_PREFIX: &str = "exported-stems:";
/// 每条已写分轨的回执前缀。
pub const STEM_LINE_PREFIX: &str = "stem:";
/// 每条跳过轨的回执前缀。
pub const SKIPPED_LINE_PREFIX: &str = "stem-skipped:";
/// 主总线跳过原因的字面量（`SkippedLine::reason` 与 manifest 共用；回执
pub const MASTER_BUS_SKIP_REASON: &str = "masterBusTrack";
/// 有可见序号空档时的说明行前缀（序号规则本身由汇总行的 `stemIndexRule=` 声明）。
pub const INDEX_GAPS_PREFIX: &str = "stem-index-gaps:";

/// 一条已写分轨的实测读数（回执行的数据来源：`StemRow::to_value` 的同一批字段）。
#[derive(Debug)]
pub struct StemLine {
    /// 轨身份（ULID 文本，与 manifest 的 `trackId` 同值）。
    pub track_id: String,
    /// 轨名（原样回显）。
    pub track: String,
    /// 落点文件名（`{序号}.{清洗后的轨名}.wav`）。
    pub file_name: String,
    /// 落点完整路径。
    pub path: PathBuf,
    /// 文件字节数。
    pub bytes: usize,
    /// 位深（恒为 32，`render::STEM_BIT_DEPTH`）。
    pub bit_depth: u16,
    /// 声道数。
    pub channels: u16,
    /// 本条分轨里**真的参与渲染**的音频片段摆放数（T-FIX-418：
    pub audio_clips_rendered: u64,
    /// 本条分轨里因为资产字节不在会话池里而**没有**渲染的音频片段摆放数
    pub audio_clips_skipped: u64,
}

/// 一条跳过轨的实测读数（`SkippedTrack::to_value` 的同一批字段）。
#[derive(Debug)]
pub struct SkippedLine {
    /// 轨身份（ULID 文本，与 manifest 的 `trackId` 同值）。
    pub track_id: String,
    /// 轨名（原样回显）。
    pub track: String,
    /// 跳过原因（`masterBusTrack` / `notASourceNode`）。
    pub reason: &'static str,
}

/// 一次分轨导出的实测读数（回执行的**唯一**来源：⛔ 不从入参抄）。
#[derive(Debug)]
pub struct ExportStemsReport {
    /// 输出目录（原样回显）。
    pub dir: PathBuf,
    /// 已写的分轨（工程内轨顺序）。
    pub stems: Vec<StemLine>,
    /// 跳过的轨（主总线 + 非源节点轨）。
    pub skipped: Vec<SkippedLine>,
    /// 产物字节合计。
    pub bytes_total: usize,
    /// 渲染次数（实测：基线 1 次 + 每条分轨 1 次）。
    pub renders: usize,
    /// 基线渲染的帧数（每条分轨被钉死的帧数）。
    pub basis_frames: u64,
    /// 采样率（Hz，工程采样率）。
    pub sample_rate: u32,
    /// 本批**真的参与渲染**的音频片段摆放数合计（T-FIX-418：
    pub audio_clips_rendered: u64,
    /// 本批因为资产字节不在会话池里而**没有**渲染的音频片段摆放数合计
    pub audio_clips_skipped: u64,
    /// manifest 的落点（`<dir>/stems-manifest.json`，已落盘）。
    pub manifest_path: PathBuf,
    /// T-FIX-691：本批落盘的持久化警告（分轨文件 + manifest 自身；`rename` 成功但
    pub durability_warnings: Vec<String>,
    /// T-FIX-2003176：用户取消（只可能来自 GUI 的可取消入口）。
    pub cancelled: bool,
    /// T-FIX-2003176：取消 / 写失败时没进本批的轨（ULID 文本，manifest 同值）。
    pub missing_tracks: Vec<String>,
}

impl ExportStemsReport {
    /// 回执行：**一行汇总** + 持久化警告行（有才打）+ 序号缺号说明行（有才打）
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.cancelled {
            lines.push(format!(
                "{RECEIPT_PREFIX}-cancelled: dir={} completed={} missing={} manifest={}",
                self.dir.display(),
                self.stems.len(),
                self.missing_tracks.len(),
                self.manifest_path.display(),
            ));
        }
        lines.push(format!(
            "{RECEIPT_PREFIX} dir={} stems={} skipped={} bytes={} renders={} sampleRate={} bitDepth=32 audioClipsRendered={} audioClipsSkipped={} manifest={} stemIndexRule={}",
            self.dir.display(),
            self.stems.len(),
            self.skipped.len(),
            self.bytes_total,
            self.renders,
            self.sample_rate,
            self.audio_clips_rendered,
            self.audio_clips_skipped,
            self.manifest_path.display(),
            stems::STEM_INDEX_RULE,
        ));
        for warning in &self.durability_warnings {
            lines.push(format!("committed=true durability=warning {warning}"));
        }
        if let Some(gaps) =
            stems::stem_index_gaps(self.stems.iter().map(|stem| stem.file_name.as_str()))
        {
            lines.push(format!(
                "{INDEX_GAPS_PREFIX} {gaps}；{}",
                stems::STEM_INDEX_RULE_NOTE
            ));
        }
        for stem in &self.stems {
            lines.push(format!(
                "{STEM_LINE_PREFIX} path={} track={} trackId={} fileName={} bytes={} bitDepth={} channels={} audioClipsRendered={} audioClipsSkipped={}",
                stem.path.display(),
                stem.track,
                stem.track_id,
                stem.file_name,
                stem.bytes,
                stem.bit_depth,
                stem.channels,
                stem.audio_clips_rendered,
                stem.audio_clips_skipped,
            ));
        }
        for skipped in &self.skipped {
            lines.push(format!(
                "{SKIPPED_LINE_PREFIX} track={} trackId={} reason={}",
                skipped.track, skipped.track_id, skipped.reason,
            ));
        }
        lines
    }
}

/// 分轨导出 toast 的**纯文案**（T-FIX-418：GUI 与 CLI 共用同一条判定，判据不
#[must_use]
pub fn toast_message(report: &ExportStemsReport, dir: &std::path::Path) -> String {
    let mut clauses: Vec<String> = Vec::new();
    if report.audio_clips_skipped > 0 {
        clauses.push(format!("{} 个音频片段未渲染", report.audio_clips_skipped));
    }
    if !report.durability_warnings.is_empty() {
        clauses.push(format!(
            "持久化警告 {} 条，首条：{}",
            report.durability_warnings.len(),
            report.durability_warnings[0]
        ));
    }
    if clauses.is_empty() {
        format!(
            "[导出] 分轨完成：{} 条（跳过 {}）→ {}",
            report.stems.len(),
            report.skipped.len(),
            dir.display(),
        )
    } else {
        format!(
            "[导出] 分轨警告：{} 条（{}；跳过 {}）→ {}",
            report.stems.len(),
            clauses.join("；"),
            report.skipped.len(),
            dir.display(),
        )
    }
}

/// `--export-stems` 的失败（退出码由 `cli::CliError` 统一给：都是 `EXIT_EXPORT`）。
#[derive(Debug)]
pub enum ExportStemsError {
    /// 领域失败（`validate` / `export` / `write` 的 `Fault` 原文）。
    Fault(Box<Fault>),
}

/// T-FIX-2005915：列出本次会写到的既有目标文件（非 master 轨序）。
#[must_use]
pub fn existing_target_files(
    project: &YebanProjectV1,
    out_dir: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    let count = project.tracks.len();
    project
        .tracks
        .values()
        .filter(|track| track.kind != yeban_model::TrackKind::Master)
        .enumerate()
        .map(|(index, track)| {
            out_dir.join(yeban_mcp::domain::stems::stem_file_name(
                index + 1,
                count,
                &track.name,
            ))
        })
        .filter(|path| path.exists())
        .collect()
}

/// T-FIX-2005915：同名覆盖三态判定（纯函数判据）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverwriteDecision {
    /// 没有既有目标（或用户已确认）⇒ 直接导出。
    Proceed,
    /// 有既有目标且未确认 ⇒ 弹确认框并列出这些文件。
    NeedConfirm(Vec<std::path::PathBuf>),
    /// 用户取消 ⇒ 一个文件都不写。
    Cancel,
}

/// 决策：既有目标为空或已确认则 Proceed，否则 NeedConfirm。
#[must_use]
pub fn overwrite_decision(existing: &[std::path::PathBuf], confirmed: bool) -> OverwriteDecision {
    if existing.is_empty() || confirmed {
        OverwriteDecision::Proceed
    } else {
        OverwriteDecision::NeedConfirm(existing.to_vec())
    }
}

/// T-FIX-2005915：通用写失败人话原因点名文件。
#[must_use]
pub fn failure_with_path(reason: &str, path: &std::path::Path) -> String {
    format!("{reason}（文件：{}）", path.display())
}

/// 落点冲突的**结构化读点**（T-FIX-2005079）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemConflictDetails {
    /// 冲突的目标文件（绝对路径，来自后端）。
    pub paths: Vec<String>,
    /// 冲突总数（= `paths.len()`，单独给判据读，不为难调用方）。
    pub count: usize,
    /// 后端给的可执行下一步（`data.hint`，缺省时用同一句话的兜底）。
    pub hint: String,
    /// 后端给的冲突原因（`data.why`，如「目标文件已存在」）。
    pub why: String,
}

impl ExportStemsError {
    /// 落点冲突的结构化读点；不是 `CONFLICT` 或没带结构化路径 ⇒ `None`
    #[must_use]
    pub fn conflict_details(&self) -> Option<StemConflictDetails> {
        let Self::Fault(fault) = self;
        let Fault::Domain { code, data, .. } = fault.as_ref() else {
            return None;
        };
        if code.as_str() != "CONFLICT" {
            return None;
        }
        let data = data.as_ref()?;
        let paths: Vec<String> = data
            .get("conflictingPaths")?
            .as_array()?
            .iter()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect();
        if paths.is_empty() {
            return None;
        }
        Some(StemConflictDetails {
            count: paths.len(),
            hint: data.get("hint").and_then(Value::as_str).map_or_else(
                || "换一个空目录, 或先移走这些文件".to_owned(),
                str::to_owned,
            ),
            why: data
                .get("why")
                .and_then(Value::as_str)
                .unwrap_or("目标文件已存在")
                .to_owned(),
            paths,
        })
    }
}

impl ExportStemsError {
    /// 稳定错误码（`CliError::ExportStems::code` 的**唯一**来源，⛔ 不从文案里正则抠）。
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Fault(fault) => match fault.as_ref() {
                Fault::Domain { code, .. } => code.as_str(),
                Fault::Impl { .. } => "INTERNAL_ERROR",
            },
        }
    }

    /// 人话原因（`CliError::ExportStems::reason` 的**唯一**来源：原文逐字带出去。
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::Fault(fault) => match fault.as_ref() {
                Fault::Domain { message, .. } => message.clone(),
                Fault::Impl { error } => format!("{error:?}"),
            },
        }
    }
}

impl core::fmt::Display for ExportStemsError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Fault(fault) => match fault.as_ref() {
                Fault::Domain { message, .. } => write!(formatter, "{message}"),
                Fault::Impl { error } => write!(formatter, "分轨导出失败（实现级）: {error:?}"),
            },
        }
    }
}

impl From<Fault> for ExportStemsError {
    fn from(fault: Fault) -> Self {
        Self::Fault(Box::new(fault))
    }
}

/// 导出全部非 master 源节点轨到已存在的目录，返回实测读数。
pub fn export_stems(
    project: &YebanProjectV1,
    project_path: &Path,
    out_dir: &Path,
    track_ids: Option<&[String]>,
    assets: &[(AssetHash, Vec<u8>)],
) -> Result<ExportStemsReport, ExportStemsError> {
    export_stems_with_progress(
        project,
        project_path,
        out_dir,
        track_ids,
        assets,
        &mut |_| {},
    )
}

/// 带进度的分轨导出（T-FIX-936）。
pub fn export_stems_with_progress(
    project: &YebanProjectV1,
    project_path: &Path,
    out_dir: &Path,
    track_ids: Option<&[String]>,
    assets: &[(AssetHash, Vec<u8>)],
    progress: &mut dyn FnMut(&StemProgress),
) -> Result<ExportStemsReport, ExportStemsError> {
    export_stems_with_progress_cancellable(
        project,
        project_path,
        out_dir,
        track_ids,
        assets,
        None,
        progress,
    )
}

/// T-FIX-2003176：带取消令牌的分轨导出（GUI 专用入口）。
pub fn export_stems_with_progress_cancellable(
    project: &YebanProjectV1,
    project_path: &Path,
    out_dir: &Path,
    track_ids: Option<&[String]>,
    assets: &[(AssetHash, Vec<u8>)],
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    progress: &mut dyn FnMut(&StemProgress),
) -> Result<ExportStemsReport, ExportStemsError> {
    let mut arguments = Map::new();
    arguments.insert(
        "outDir".to_owned(),
        Value::from(out_dir.display().to_string()),
    );
    if let Some(ids) = track_ids {
        arguments.insert(
            "trackIds".to_owned(),
            Value::Array(ids.iter().map(|id| Value::from(id.clone())).collect()),
        );
    }
    let request = stems::validate(&arguments)?;
    let pool: BTreeMap<AssetHash, Vec<u8>> = assets.iter().cloned().collect();
    let batch: StemBatch = stems::export_streaming_with_progress_cancellable(
        project,
        project_path,
        &request,
        crate::host::now_ms(),
        &pool,
        cancel.as_deref(),
        progress,
    )?;
    let mut durability_warnings = batch.durability_warnings.clone();
    let (manifest_path, manifest_warning) =
        stems::write_manifest_with_durability(&batch, &durability_warnings)?;
    if let Some(warning) = manifest_warning.as_deref()
        && !durability_warnings
            .iter()
            .any(|existing| existing == warning)
    {
        durability_warnings.push(warning.to_owned());
    }
    let mut stems_out = Vec::with_capacity(batch.stems.len());
    for row in &batch.stems {
        stems_out.push(StemLine {
            track_id: row.track_id.to_canonical_string(),
            track: row.name.clone(),
            file_name: row.file_name.clone(),
            path: row.path.clone(),
            bytes: row.bytes_len,
            bit_depth: row.artifact.bit_depth,
            channels: row.artifact.channels as u16,
            audio_clips_rendered: row.audio_clips_rendered,
            audio_clips_skipped: row.audio_clips_skipped,
        });
    }
    let mut skipped_out = Vec::with_capacity(batch.skipped.len());
    for skipped in &batch.skipped {
        let reason = match skipped.reason {
            stems::SkipReason::MasterBusTrack => MASTER_BUS_SKIP_REASON,
            stems::SkipReason::NotASourceNode => "notASourceNode",
            stems::SkipReason::EmptyTrack => "emptyTrack",
            stems::SkipReason::AuxReturnBus => "auxReturnBus",
        };
        skipped_out.push(SkippedLine {
            track_id: skipped.track_id.to_canonical_string(),
            track: skipped.name.clone(),
            reason,
        });
    }
    Ok(ExportStemsReport {
        dir: out_dir.to_path_buf(),
        stems: stems_out,
        skipped: skipped_out,
        bytes_total: batch.bytes_total(),
        renders: batch.renders,
        basis_frames: batch.basis_frames,
        sample_rate: batch.sample_rate,
        audio_clips_rendered: batch.audio_clips_rendered(),
        audio_clips_skipped: batch.audio_clips_skipped(),
        manifest_path,
        durability_warnings,
        cancelled: batch.cancelled,
        missing_tracks: batch
            .missing_track_ids
            .iter()
            .map(|id| id.to_canonical_string())
            .collect(),
    })
}
