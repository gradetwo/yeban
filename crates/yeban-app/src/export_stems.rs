//! `--export-stems <dir>` —— 分轨导出的**批处理**出口。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::stems::{self, StemBatch, StemProgress, StripWarning};
use yeban_model::{AssetHash, YebanProjectV1};

/// 回执前缀（稳定前缀，判据与脚本据此切片）。
pub const RECEIPT_PREFIX: &str = "exported-stems:";
/// 每条已写分轨的回执前缀。
pub const STEM_LINE_PREFIX: &str = "stem:";
/// 每条跳过轨的回执前缀。
pub const SKIPPED_LINE_PREFIX: &str = "stem-skipped:";
/// 主总线跳过原因的字面量（`SkippedLine::reason` 与 manifest 共用；回执
pub const MASTER_BUS_SKIP_REASON: &str = stems::SkipReason::MasterBusTrack.label();
/// 每条通道条忽略警告的回执前缀（T-FIX-2016253：手册 ch08 承诺的 `stripWarning`）。
pub const STRIP_WARNING_PREFIX: &str = "stripWarning:";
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
    /// T-FIX-2020771：上次 manifest 登记、本次未再产出的旧分轨清理读数。
    pub stale_stem_cleanup: Option<stems::StaleStemCleanup>,
    /// T-FIX-691：本批落盘的持久化警告（分轨文件 + manifest 自身；`rename` 成功但
    pub durability_warnings: Vec<String>,
    /// T-FIX-2016253：本批计划导出轨的通道条忽略警告（与 `StemBatch.strip_warnings`
    /// 同值；取消批次为空）。
    pub strip_warnings: Vec<StripWarning>,
    /// T-FIX-2003176：用户取消（只可能来自 GUI 的可取消入口）。
    pub cancelled: bool,
    /// T-FIX-2003176：取消 / 写失败时没进本批的轨（ULID 文本，manifest 同值）。
    pub missing_tracks: Vec<String>,
    /// T-FIX-2021013：导出启动时捕获的未合并提案披露快照（无 pending 为
    /// `None`）；同一份载荷已写入 manifest 的 `pendingProposals`/`warnings`。
    pub pending_disclosure: Option<crate::open::ExportPendingDisclosure>,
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
        // T-FIX-2016300：有通道条忽略时在汇总行补双计数（轨级警告数 / 被忽略设备数），
        // 与 manifest 的 `stripWarningCount`/`ignoredStripCount`、GUI 回执同一口径。
        let (strip_tracks, strip_devices) = stems::strip_warning_counts(&self.strip_warnings);
        let strip_counts = if strip_tracks == 0 {
            String::new()
        } else {
            format!(" stripWarnings={strip_tracks} ignoredStrips={strip_devices}")
        };
        lines.push(format!(
            "{RECEIPT_PREFIX} dir={} stems={} skipped={} bytes={} renders={} sampleRate={} bitDepth=32 audioClipsRendered={} audioClipsSkipped={} manifest={} stemIndexRule={}{strip_counts}",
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
        for warning in &self.strip_warnings {
            lines.push(strip_warning_line(warning));
        }
        if let Some(gaps) =
            stems::stem_index_gaps(self.stems.iter().map(|stem| stem.file_name.as_str()))
        {
            lines.push(format!(
                "{INDEX_GAPS_PREFIX} {gaps}；{}",
                stems::STEM_INDEX_RULE_NOTE
            ));
        }
        if let Some(cleanup) = &self.stale_stem_cleanup {
            if !cleanup.removed.is_empty() {
                lines.push(format!(
                    "stale-stem-removed: {}",
                    cleanup.removed.join(", ")
                ));
            }
            for warning in cleanup.warnings() {
                lines.push(format!("stale-stem-warning: {warning}"));
            }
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

/// 一条通道条忽略警告的文本行（T-FIX-2016253：`lines()` 与 GUI 回执字段共用同一拼装）。
/// T-FIX-2016300：补机读 `reason`（稳定枚举串）与设备条目计数，四面同源。
#[must_use]
pub fn strip_warning_line(warning: &StripWarning) -> String {
    let ignored = warning
        .ignored_strips
        .iter()
        .map(|strip| {
            format!(
                "{}:{}[{}]",
                strip.slot,
                strip.device,
                strip.params.join(",")
            )
        })
        .collect::<Vec<_>>()
        .join(";");
    format!(
        "{STRIP_WARNING_PREFIX} track={} trackId={} sourceStrip={}:{} reason={} ignoredStrips={} ignoredStripCount={}",
        warning.name,
        warning.track_id.to_canonical_string(),
        warning.source_slot,
        warning.source_device,
        warning.reason,
        ignored,
        warning.ignored_strips.len(),
    )
}

/// 通道条忽略的**双计数短摘要**（T-FIX-2016300：toast 只放这一句，整条明细不再塞进
/// 310px 单行；与常驻状态行、GUI 回执同一计数口径 `stems::strip_warning_counts`）。
#[must_use]
pub fn strip_warning_summary(lang: crate::cli::Language, warnings: &[StripWarning]) -> String {
    let (tracks, devices) = stems::strip_warning_counts(warnings);
    crate::l9!(lang;
        format!("通道条忽略 {tracks} 轨 / {devices} 台设备（原因：无离线执行路径）");
        format!("Channel strip ignored on {tracks} track(s) / {devices} device(s) (reason: no offline strip path)");
        format!("Bande de canal ignorée : {tracks} piste(s) / {devices} appareil(s) (raison : pas de chemin hors ligne)");
        format!("Tira de canal ignorada: {tracks} pista(s) / {devices} dispositivo(s) (motivo: sin ruta sin conexión)");
        format!("Tira de canal ignorada: {tracks} faixa(s) / {devices} dispositivo(s) (motivo: sem caminho offline)");
        format!("チャンネルストリップを {tracks} トラック / {devices} 台で無視（理由：オフライン実行経路なし）");
        format!("{tracks}개 트랙 / {devices}대 장치에서 채널 스트립 무시됨 (이유: 오프라인 실행 경로 없음)");
        format!("Канальная полоса проигнорирована: {tracks} дор. / {devices} устр. (причина: нет офлайн-пути)");
        format!("Kanalzug ignoriert: {tracks} Spur(en) / {devices} Gerät(e) (Grund: kein Offline-Pfad)")
    )
}

/// 被忽略设备的**名字清单**（设备链顺序、按名去重；超过 3 台折成“等 N 台”）。
/// T-FIX-2016300：2 台以上设备也要能在常驻状态行看到设备名。
#[must_use]
fn ignored_device_names(warnings: &[StripWarning]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for warning in warnings {
        for strip in &warning.ignored_strips {
            if !names.contains(&strip.device.as_str()) {
                names.push(&strip.device);
            }
        }
    }
    let total = names.len();
    let head = names.iter().take(3).copied().collect::<Vec<_>>().join("、");
    if total > 3 {
        format!("{head} 等 {total} 台")
    } else {
        head
    }
}

/// 常驻状态行里的通道条忽略后缀（空警告 = 空串；与 [`strip_warning_summary`] 同源）。
#[must_use]
pub fn strip_warning_status_clause(
    lang: crate::cli::Language,
    warnings: &[StripWarning],
) -> String {
    if warnings.is_empty() {
        return String::new();
    }
    let summary = strip_warning_summary(lang, warnings);
    let names = ignored_device_names(warnings);
    crate::l9!(lang;
        format!(" · {summary} · 被忽略设备：{names}");
        format!(" · {summary} · ignored devices: {names}");
        format!(" · {summary} · appareils ignorés : {names}");
        format!(" · {summary} · dispositivos omitidos: {names}");
        format!(" · {summary} · dispositivos ignorados: {names}");
        format!(" · {summary} · 無視されたデバイス: {names}");
        format!(" · {summary} · 무시된 장치: {names}");
        format!(" · {summary} · проигнорированные устройства: {names}");
        format!(" · {summary} · ignorierte Geräte: {names}")
    )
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
    if !report.strip_warnings.is_empty() {
        // T-FIX-2016300：toast 只放双计数短摘要；逐台明细走「复制详情」与常驻状态行。
        let (tracks, devices) = stems::strip_warning_counts(&report.strip_warnings);
        clauses.push(crate::trf!(
            "通道条忽略 {} 轨 / {} 台设备（无离线路径）",
            tracks,
            devices
        ));
    }
    if let Some(cleanup) = &report.stale_stem_cleanup {
        if !cleanup.removed.is_empty() {
            clauses.push(crate::trf!("已清理旧分轨 {} 条", cleanup.removed.len()));
        }
        if !cleanup.residual.is_empty() {
            clauses.push(crate::trf!("残留旧分轨文件 {} 个", cleanup.residual.len()));
        }
    }
    if clauses.is_empty() {
        format!(
            "[导出] 分轨完成：{} 条（跳过 {}）→ {}",
            report.stems.len(),
            report.skipped.len(),
            dir.display(),
        )
    } else if !report.strip_warnings.is_empty() {
        // T-FIX-2016300：有通道条忽略时，可见 toast 只放摘要（不再塞路径与逐台明细，
        // 否则 310/560px 单行必被 elide）；路径、跳过数与逐台参数在常驻状态行、
        // GUI 回执、manifest 与「复制详情」里。
        format!(
            "[导出] {} · 分轨 {} 条",
            clauses.join("；"),
            report.stems.len()
        )
    } else {
        format!(
            "[导出] 分轨完成：{} 条（{}；跳过 {}）→ {}",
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

/// T-FIX-2005915/2017111：列出本次会写到的既有目标文件。
/// 排队/编号/命名复用后端唯一定义 [`stems::stem_target_paths`]，⛔ 不另算一份：
/// GUI 导出请求只给 `outDir`（不设 `trackIds`/`includeBuses`，见
/// `export_stems_with_progress_cancellable` 的请求构造），预检请求与之同形，
/// 故预检序号与后端规划逐一相等（跳过轨占号留空，T-FIX-2020594）。
#[must_use]
pub fn existing_target_files(
    project: &YebanProjectV1,
    out_dir: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    let request = stems::StemRequest {
        out_dir: out_dir.to_path_buf(),
        track_ids: None,
        duplicate_track_ids: Vec::new(),
        include_buses: false,
        include_muted: false,
        sample_rate: None,
        start_tick: None,
        end_tick: None,
        section: None,
        overwrite: false,
    };
    let mut targets: Vec<std::path::PathBuf> = stems::stem_target_paths(project, &request)
        .into_iter()
        .filter(|path| path.exists())
        .collect();
    let manifest = out_dir.join(stems::STEMS_MANIFEST_FILE_NAME);
    if manifest.exists() && !targets.contains(&manifest) {
        targets.push(manifest);
    }
    // T-FIX-2020771：上次 manifest 登记、本次不再产出的旧分轨也会在覆盖导出时清理，
    // 预检必须把它们一并列入用户确认清单。
    for path in stems::previous_manifest_owned_files(out_dir) {
        if !targets.contains(&path) {
            targets.push(path);
        }
    }
    targets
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
                Fault::Impl { error } => write!(
                    formatter,
                    "{}",
                    crate::trf!("分轨导出失败（实现级）: {}", format!("{error:?}"))
                ),
            },
        }
    }
}

impl From<Fault> for ExportStemsError {
    fn from(fault: Fault) -> Self {
        Self::Fault(Box::new(fault))
    }
}

/// app 界面语言 → MCP Locale（九语同序同码，一处映射多处复用）。
fn locale_of(lang: crate::cli::Language) -> yeban_mcp::Locale {
    use crate::cli::Language as L;
    use yeban_mcp::Locale as M;
    match lang {
        L::ZhCn => M::ZhCn,
        L::EnUs => M::EnUs,
        L::FrFr => M::FrFr,
        L::EsEs => M::EsEs,
        L::PtBr => M::PtBr,
        L::JaJp => M::JaJp,
        L::KoKr => M::KoKr,
        L::RuRu => M::RuRu,
        L::DeDe => M::DeDe,
    }
}

/// 导出全部非 master 源节点轨到已存在的目录，返回实测读数。
pub fn export_stems(
    lang: crate::cli::Language,
    project: &YebanProjectV1,
    project_path: &Path,
    out_dir: &Path,
    track_ids: Option<&[String]>,
    assets: &[(AssetHash, Vec<u8>)],
) -> Result<ExportStemsReport, ExportStemsError> {
    export_stems_with_progress(
        lang,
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
    lang: crate::cli::Language,
    project: &YebanProjectV1,
    project_path: &Path,
    out_dir: &Path,
    track_ids: Option<&[String]>,
    assets: &[(AssetHash, Vec<u8>)],
    progress: &mut (dyn FnMut(&StemProgress) + Send),
) -> Result<ExportStemsReport, ExportStemsError> {
    export_stems_with_progress_cancellable(
        lang,
        project,
        project_path,
        out_dir,
        track_ids,
        assets,
        None,
        progress,
        None,
        None,
    )
}

/// 零拷贝只读资产池适配器（直接借用调用方的 `Vec<u8>` 或 `Arc<Vec<u8>>` 切片）。
struct BorrowedAssetStore<'a>(BTreeMap<AssetHash, &'a [u8]>);

impl yeban_mcp::domain::render::AssetStore for BorrowedAssetStore<'_> {
    fn asset(&self, hash: &AssetHash) -> Option<&[u8]> {
        self.0.get(hash).copied()
    }
}

/// T-FIX-2003176：带取消令牌的分轨导出（GUI 专用入口）。
/// T-FIX-2016182/2017111：`confirmed_overwrite_targets` 为用户已确认可覆盖的
/// 既有目标文件集（仅 GUI worker 传 `Some`，来自覆盖确认门）；其余入口传
/// `None`。后端逐一核对，清单外既有目标响亮拒绝。
#[allow(clippy::too_many_arguments)]
pub fn export_stems_with_progress_cancellable<B: AsRef<[u8]>>(
    lang: crate::cli::Language,
    project: &YebanProjectV1,
    project_path: &Path,
    out_dir: &Path,
    track_ids: Option<&[String]>,
    assets: &[(AssetHash, B)],
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    progress: &mut (dyn FnMut(&StemProgress) + Send),
    confirmed_overwrite_targets: Option<&[PathBuf]>,
    pending_disclosure: Option<&crate::open::ExportPendingDisclosure>,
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
    let mut request = stems::validate(locale_of(lang), &arguments)?;
    // T-FIX-2021333: a GUI-confirmed overwrite set is the effective
    // overwrite mode; echo it in the manifest request like MCP does.
    request.overwrite = confirmed_overwrite_targets.is_some();
    let pool = BorrowedAssetStore(
        assets
            .iter()
            .map(|(hash, bytes)| (hash.clone(), bytes.as_ref()))
            .collect(),
    );
    let mut batch: StemBatch = if confirmed_overwrite_targets.is_some() {
        stems::with_user_picked_output_dir(|| {
            stems::export_streaming_with_progress_cancellable(
                project,
                project_path,
                &request,
                crate::host::now_ms(),
                &pool,
                cancel.as_deref(),
                progress,
                confirmed_overwrite_targets,
            )
        })?
    } else {
        stems::export_streaming_with_progress_cancellable(
            project,
            project_path,
            &request,
            crate::host::now_ms(),
            &pool,
            cancel.as_deref(),
            progress,
            confirmed_overwrite_targets,
        )?
    };
    if let Some(pending) = pending_disclosure {
        batch.pending_disclosure = Some(pending.attachment.clone());
    }
    let mut durability_warnings = batch.durability_warnings.clone();
    let (manifest_path, manifest_warning, stale_stem_cleanup) =
        stems::write_manifest_with_durability_with_cleanup(&batch, &durability_warnings)?;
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
        let reason = skipped.reason.label();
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
        stale_stem_cleanup,
        durability_warnings,
        strip_warnings: batch.strip_warnings.clone(),
        cancelled: batch.cancelled,
        missing_tracks: batch
            .missing_track_ids
            .iter()
            .map(|id| id.to_canonical_string())
            .collect(),
        pending_disclosure: pending_disclosure.cloned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GUI 可取消入口的覆盖导出：确认集取预检列出的既有目标（与 GUI 门同口径）。
    fn export_overwrite(
        project: &YebanProjectV1,
        project_path: &Path,
        out_dir: &Path,
        track_ids: Option<&[String]>,
        assets: &[(AssetHash, Vec<u8>)],
        cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
        progress: &mut (dyn FnMut(&StemProgress) + Send),
    ) -> Result<ExportStemsReport, ExportStemsError> {
        let confirmed = super::existing_target_files(project, out_dir);
        super::export_stems_with_progress_cancellable(
            crate::cli::Language::ZhCn,
            project,
            project_path,
            out_dir,
            track_ids,
            assets,
            cancel,
            progress,
            Some(&confirmed),
            None,
        )
    }

    /// 对照导出：把演示工程全轨导出到 fresh 目录（用于取文件名/轨 id/对照字节）。
    fn control_export(
        project: &YebanProjectV1,
        project_path: &Path,
        dir: &Path,
    ) -> ExportStemsReport {
        let assets = yeban_model::samples::filled_project_assets();
        super::export_stems(
            crate::cli::Language::ZhCn,
            project,
            project_path,
            dir,
            None,
            &assets,
        )
        .expect("对照导出应成功")
    }

    /// 断言目录内无 `.tmp-` 暂存残留。
    fn assert_no_temp_files(dir: &Path) {
        let mut temps = Vec::new();
        for entry in std::fs::read_dir(dir).expect("读 out_dir") {
            let entry = entry.expect("dir entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.contains(".tmp-") {
                temps.push(name);
            }
        }
        assert!(temps.is_empty(), "out_dir 不应残留暂存文件：{temps:?}");
    }

    /// 准备：对照导出 + 在 out_dir 写 2 条旧文件。
    /// 返回（工程，out_dir，对照报告，前 2 条轨 id）。
    fn prepare_overwrite_case(
        temp: &tempfile::TempDir,
    ) -> (YebanProjectV1, PathBuf, ExportStemsReport, Vec<String>) {
        let project_path = temp.path();
        let project = crate::bridge::demo_project();
        let control_dir = temp.path().join("control");
        let control = control_export(&project, project_path, &control_dir);
        assert!(
            control.stems.len() >= 2,
            "演示工程至少应导出 2 条分轨，实际 {} 条",
            control.stems.len()
        );
        let out_dir = temp.path().join("out");
        std::fs::create_dir_all(&out_dir).expect("建 out_dir");
        for (index, stem) in control.stems.iter().take(2).enumerate() {
            std::fs::write(out_dir.join(&stem.file_name), format!("old-{index}"))
                .expect("写旧文件");
        }
        let track_ids: Vec<String> = control
            .stems
            .iter()
            .take(2)
            .map(|stem| stem.track_id.clone())
            .collect();
        (project, out_dir, control, track_ids)
    }

    /// T-FIX-2016182 判据 1：确认覆盖后取消，旧文件逐字节不变，无暂存残留。
    #[test]
    fn cancel_after_first_stem_leaves_old_files_unchanged() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (project, out_dir, control, track_ids) = prepare_overwrite_case(&temp);
        let project_path = temp.path();
        let manifest_path = out_dir.join(stems::STEMS_MANIFEST_FILE_NAME);
        std::fs::write(&manifest_path, b"old-manifest").expect("写旧 manifest");
        let assets = yeban_model::samples::filled_project_assets();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_flag = std::sync::Arc::clone(&cancel);
        let mut progress = |sample: &StemProgress| {
            if sample.done >= 1 {
                cancel_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        };
        let report = export_overwrite(
            &project,
            project_path,
            &out_dir,
            Some(track_ids.as_slice()),
            &assets,
            Some(cancel),
            &mut progress,
        )
        .expect("取消应返回 Ok（取消是终局，不是错误）");
        assert!(report.cancelled, "取消后 report.cancelled 应为 true");
        assert!(
            report.stems.is_empty(),
            "取消时零提交：stems 应为空，实际 {} 条",
            report.stems.len()
        );
        assert_eq!(
            report.missing_tracks.len(),
            2,
            "取消时缺失应为全部 2 条计划轨"
        );
        assert_eq!(
            std::fs::read(&manifest_path).expect("读旧 manifest"),
            b"old-manifest",
            "取消零提交后旧 manifest 应逐字节不变"
        );
        assert_eq!(report.manifest_path, manifest_path);
        for (index, stem) in control.stems.iter().take(2).enumerate() {
            let bytes = std::fs::read(out_dir.join(&stem.file_name)).expect("读旧文件");
            assert_eq!(
                bytes,
                format!("old-{index}").into_bytes(),
                "旧文件 {} 应逐字节不变",
                stem.file_name
            );
        }
        assert_no_temp_files(&out_dir);
    }

    /// T-FIX-2016182 判据 2：确认覆盖成功，新文件与对照导出逐字节相同，无暂存残留。
    #[test]
    fn successful_overwrite_replaces_old_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (project, out_dir, control, track_ids) = prepare_overwrite_case(&temp);
        let project_path = temp.path();
        let control_dir = temp.path().join("control");
        let assets = yeban_model::samples::filled_project_assets();
        let report = export_overwrite(
            &project,
            project_path,
            &out_dir,
            Some(track_ids.as_slice()),
            &assets,
            None,
            &mut |_| {},
        )
        .expect("覆盖导出应成功");
        assert!(!report.cancelled, "成功覆盖不应标记 cancelled");
        assert_eq!(report.stems.len(), 2, "成功覆盖应导出 2 条分轨");
        assert!(report.missing_tracks.is_empty(), "成功覆盖不应有缺失轨");
        for stem in control.stems.iter().take(2) {
            let new_bytes = std::fs::read(out_dir.join(&stem.file_name)).expect("读新文件");
            let control_bytes =
                std::fs::read(control_dir.join(&stem.file_name)).expect("读对照文件");
            assert_eq!(
                new_bytes, control_bytes,
                "新文件 {} 应与对照导出逐字节相同",
                stem.file_name
            );
        }
        assert_no_temp_files(&out_dir);
    }

    /// T-FIX-2016182 判据 3：提交预检发现最后一条目标被换成目录时返回 Err，
    /// 第 1 条旧文件完好，目标仍为目录，无暂存残留。
    #[test]
    fn commit_precheck_rejects_directory_target() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (project, out_dir, control, track_ids) = prepare_overwrite_case(&temp);
        let project_path = temp.path();
        let last_file_name = control.stems[1].file_name.clone();
        let assets = yeban_model::samples::filled_project_assets();
        let mut swapped = false;
        let mut progress = |sample: &StemProgress| {
            if sample.done >= 1 && !swapped {
                swapped = true;
                let target = out_dir.join(&last_file_name);
                let _ = std::fs::remove_file(&target);
                std::fs::create_dir(&target).expect("把最后一条目标换成目录");
            }
        };
        let result = export_overwrite(
            &project,
            project_path,
            &out_dir,
            Some(track_ids.as_slice()),
            &assets,
            None,
            &mut progress,
        );
        assert!(result.is_err(), "提交预检应拒绝目录目标，返回 Err");
        assert!(swapped, "进度回调应已执行目录替换");
        let first_bytes =
            std::fs::read(out_dir.join(&control.stems[0].file_name)).expect("读第 1 条旧文件");
        assert_eq!(
            first_bytes.as_slice(),
            b"old-0",
            "第 1 条旧文件应逐字节不变"
        );
        assert!(
            out_dir.join(&last_file_name).is_dir(),
            "被换成的目录目标应仍为目录"
        );
        assert_no_temp_files(&out_dir);
    }

    /// ISS-MY9VA6BQ-58536E 判据：含两台通道条的轨导出后**不得**报
    /// stripWarning——现行投影逐台执行全部通道条，第二台静态参数实际生效，
    /// 旧「首台之后全忽略」警告与实际渲染相反（误报）。
    #[test]
    fn second_channel_strip_not_reported_ignored() {
        use yeban_model::{DeviceDefinition, DeviceKind, ParameterValue};

        let temp = tempfile::tempdir().expect("tempdir");
        let project_path = temp.path();
        let mut project = crate::bridge::demo_project();
        let control_dir = temp.path().join("control");
        let control = control_export(&project, project_path, &control_dir);
        assert!(
            !control.stems.is_empty(),
            "演示工程至少应导出 1 条分轨，实际 0 条"
        );
        let target_id = control.stems[0].track_id.clone();
        let track = project
            .tracks
            .values_mut()
            .find(|track| track.id.to_canonical_string() == target_id)
            .expect("对照首条分轨的轨应在工程内");
        track.devices.push(DeviceDefinition {
            name: "strip-first".to_owned(),
            kind: DeviceKind::InternalEffect,
            params: vec![ParameterValue {
                name: "trim_db".to_owned(),
                value: 1.0,
                unit: None,
                param_id: None,
            }],
            ..Default::default()
        });
        track.devices.push(DeviceDefinition {
            name: "strip-second".to_owned(),
            kind: DeviceKind::InternalEffect,
            params: vec![ParameterValue {
                name: "output_gain_db".to_owned(),
                value: -6.0,
                unit: None,
                param_id: None,
            }],
            ..Default::default()
        });
        let out_dir = temp.path().join("out");
        let report = super::export_stems(
            crate::cli::Language::ZhCn,
            &project,
            project_path,
            &out_dir,
            None,
            &yeban_model::samples::filled_project_assets(),
        )
        .expect("含两台通道条的导出应成功");
        assert_eq!(
            report.stems.len(),
            control.stems.len(),
            "追加通道条设备不应改变导出分轨数"
        );
        assert!(
            report.strip_warnings.is_empty(),
            "两台通道条都实际执行，不得报忽略警告: {:?}",
            report.strip_warnings
        );
        let manifest_text = std::fs::read_to_string(out_dir.join(stems::STEMS_MANIFEST_FILE_NAME))
            .expect("读 manifest");
        let manifest: Value = serde_json::from_str(&manifest_text).expect("解析 manifest");
        assert!(
            manifest.get("stripWarning").is_none() && manifest.get("ignoredStripCount").is_none(),
            "manifest 不得带 stripWarning 误报: {manifest}"
        );
        assert!(
            !report
                .lines()
                .iter()
                .any(|line| line.starts_with("stripWarning:")),
            "文本回执不得含 stripWarning 行"
        );
    }

    /// T-FIX-2017111 判据（红对照）：含 AuxReturn 的工程里，GUI 覆盖预检集合
    /// 必须与后端实际规划/写入集合逐一相等。编号唯一定义在后端
    /// `stem_queue`（非 master 轨先占号再判跳过，T-FIX-2020594），
    /// 预检复用同一定义，故 AuxReturn 占号留空、其后轨序号不重排，
    /// 预检不漏列后端真目标、也不误列 AuxReturn 名。
    #[test]
    fn preflight_matches_backend_targets_with_aux_return() {
        use std::str::FromStr as _;

        use yeban_model::{EntityId, RoutingEdge, RoutingKind};

        let temp = tempfile::tempdir().expect("tempdir");
        let project_path = temp.path();
        let mut project = yeban_model::samples::filled_project();
        // filled_project 轨 ID 序：master/Lead/Bass/AuxReturn（1..4）。
        // 在 AuxReturn 之后（ID 序 5）加 Tail 轨（克隆 Bass 片段），使错位可观测。
        let bass_id = EntityId::from_str("01J8ZQ00000000000000000003").expect("bass id");
        let tail_id = EntityId::from_str("01J8ZQ00000000000000000005").expect("tail id");
        let mut tail = project.tracks.get(&bass_id).expect("bass 轨").clone();
        tail.id = tail_id;
        tail.name = "Tail".to_owned();
        project.tracks.insert(tail_id, tail);
        project.routing_graph.nodes.push(tail_id);
        project.routing_graph.sort_nodes();
        let edge_id = EntityId::from_str("01J8ZQ00000000000000000065").expect("edge id");
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: tail_id,
                destination_node: project.master_bus_track_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        // 后端规划集合：对照导出实际写出的文件名（AuxReturn 应被跳过）。
        let control_dir = temp.path().join("control");
        let control = super::export_stems(
            crate::cli::Language::ZhCn,
            &project,
            project_path,
            &control_dir,
            None,
            &yeban_model::samples::filled_project_assets(),
        )
        .expect("对照导出应成功");
        assert!(
            control
                .skipped
                .iter()
                .any(|skipped| skipped.reason == "auxReturnBus"),
            "对照导出应跳过 AuxReturn，实际 skipped={:?}",
            control
                .skipped
                .iter()
                .map(|skipped| skipped.reason)
                .collect::<Vec<_>>()
        );
        let out_dir = temp.path().join("out");
        std::fs::create_dir_all(&out_dir).expect("建 out_dir");
        let mut expected: Vec<PathBuf> = control
            .stems
            .iter()
            .map(|stem| out_dir.join(&stem.file_name))
            .collect();
        for path in &expected {
            std::fs::write(path, b"old").expect("写旧文件");
        }
        // AuxReturn 若占号会用的名字也放一个文件：预检不得误列它。
        let aux_name = stems::stem_file_name(3, project.tracks.len(), "Aux Reverb");
        std::fs::write(out_dir.join(&aux_name), b"aux-old").expect("写 aux 旧文件");
        let mut actual = super::existing_target_files(&project, &out_dir);
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected, "预检集合应与后端规划集合逐一相等");
    }

    /// T-FIX-2017111 判据 2：确认清单外既有目标响亮拒绝（CONFLICT 点名文件），
    /// 旧文件逐字节不变——⛔ 不静默覆盖未列文件。
    #[test]
    fn unconfirmed_existing_target_is_refused_loudly() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (project, out_dir, control, track_ids) = prepare_overwrite_case(&temp);
        let project_path = temp.path();
        let assets = yeban_model::samples::filled_project_assets();
        // 确认清单只含第 1 条，第 2 条既有目标未确认。
        let confirmed = vec![out_dir.join(&control.stems[0].file_name)];
        let result = super::export_stems_with_progress_cancellable(
            crate::cli::Language::ZhCn,
            &project,
            project_path,
            &out_dir,
            Some(track_ids.as_slice()),
            &assets,
            None,
            &mut |_| {},
            Some(&confirmed),
            None,
        );
        let err = result.expect_err("清单外既有目标应响亮拒绝");
        assert_eq!(err.code(), "CONFLICT", "拒绝码应为 CONFLICT");
        let details = err.conflict_details().expect("冲突应带结构化路径");
        assert_eq!(
            details.paths,
            vec![
                out_dir
                    .join(&control.stems[1].file_name)
                    .display()
                    .to_string()
            ],
            "冲突应只点名未确认的那条目标"
        );
        for (index, stem) in control.stems.iter().take(2).enumerate() {
            let bytes = std::fs::read(out_dir.join(&stem.file_name)).expect("读旧文件");
            assert_eq!(
                bytes,
                format!("old-{index}").into_bytes(),
                "旧文件 {} 应逐字节不变",
                stem.file_name
            );
        }
        assert_no_temp_files(&out_dir);
    }
}
