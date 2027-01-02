//! ⭐ `ADR-0030`：`yeban_export_stems` —— **一次调用**把每条轨弹成一个 32-bit Float WAV。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value, json};
use yeban_model::path_limits::{WindowsPathLength, windows_path_limit_violation};
use yeban_model::render_range::RenderRange;
use yeban_model::{EntityId, RoutingKind, TrackKind, YebanProjectV1};

use super::error::Fault;
use super::{render, store};
use crate::locale::{Locale, Msg};
use crate::tools::ErrorCode;

/// 分轨文件的扩展名（⛔ 不提供 `format` 实参：分轨的下游是二次混音，容器只有 WAV 一种口径）。
pub const STEM_FILE_EXTENSION: &str = "wav";

/// 文件名序号的最小宽度（`0001.wav`）。轨数超过 4 位时按实际位数加宽。
pub const STEM_INDEX_MIN_WIDTH: usize = 4;

/// 文件名序号的稳定规则标识：`index` 是**工程非 master 轨序**，不随选轨/跳过重排。
pub const STEM_INDEX_RULE: &str = "globalTrackOrder";

/// 序号规则的完整说明（回执/帮助/manifest 共用这一句，⛔ 不另写第二份）。
pub const STEM_INDEX_RULE_NOTE: &str = "序号按工程非 master 轨序占位（0001 起）；被 trackIds 过滤或跳过的轨不重排，所以文件名序号可能不连续；文件名不是稳定 ID，脚本请用 manifest 的 trackId。";

/// 分轨文件名总长上限（字节）。255 是 ext4 / APFS / NTFS 共同的单个文件名
pub const STEM_FILE_NAME_MAX_BYTES: usize = 255;

/// 分轨响度读数的测量口径披露（响应 / manifest / dryRun 预览共用；⛔ 不各写一份）。
#[must_use]
pub fn loudness_measurement_value() -> Value {
    json!({
        "blocks": {
            "blockSeconds": yeban_render::loudness::GATING_BLOCK_SECONDS,
            "hopSeconds": yeban_render::loudness::GATING_HOP_SECONDS,
            "overlap": "75%",
            "weighting": "K-weighted (ITU-R BS.1770-4)",
        },
        "gatedIntegrated": {
            "field": "integratedLufs",
            "standard": "ITU-R BS.1770-4",
            "absoluteGateLufs": yeban_render::loudness::ABSOLUTE_GATE_LUFS,
            "relativeGateLu": yeban_render::loudness::RELATIVE_GATE_LU,
            "renderedWindowScanned": true,
            "trailingSilentPaddingParticipates": false,
            "note": "保留标准门限积分原值：整段渲染窗口按 400 ms/100 ms 切块，过绝对门限 -70 LUFS 后再过相对门限 -10 LU；零能量/静音填充块不参与平均。短音效在绝对门限跨阈时该读数会跳变，故同时给出 scaleInvariantIntegratedLufs 供线性外推。",
        },
        "scaleInvariantIntegrated": {
            "field": "scaleInvariantIntegratedLufs",
            "standard": null,
            "absoluteGateLufs": null,
            "blockEligibilityLuBelowMax": yeban_render::loudness::SCALE_INVARIANT_FLOOR_BELOW_MAX_LU,
            "relativeGateLu": yeban_render::loudness::RELATIVE_GATE_LU,
            "renderedWindowScanned": true,
            "trailingSilentPaddingParticipates": false,
            "gainLinear": true,
            "recommendedForGainAlignment": true,
            "note": "非标准参考读数：无绝对 -70 LUFS 门限；块入围线为距最响 400 ms 块不超过 60 LU（随电平同比平移），再过相对门限 -10 LU；零能量/静音填充块不参与。读数随增益严格平移（1 dB 增益 = 1 LU），用 targetLufs - scaleInvariantIntegratedLufs 一遍计算短音效增益；不得当作 BS.1770-4 gated 值。",
        },
    })
}

/// 通道条被忽略的**机读原因**（T-FIX-2016300，稳定枚举串）：首台通道条来源之后的
/// 设备参数没有离线执行路径。manifest / MCP 响应 / CLI 文本行 / GUI 回执四面共用本
/// 常量，⛔ 不另写第二份字面量。
pub const STRIP_WARNING_REASON: &str = "noOfflineStripPath";

/// 通道条忽略的**批次级双计数**（T-FIX-2016300）：`(轨级警告数, 被忽略设备条目数)`。
/// manifest / GUI 回执 / toast / 常驻状态行共用本口径，⛔ 不各算一份。
#[must_use]
pub fn strip_warning_counts(warnings: &[StripWarning]) -> (usize, usize) {
    (
        warnings.len(),
        warnings
            .iter()
            .map(|warning| warning.ignored_strips.len())
            .sum(),
    )
}

/// Windows 传统 `MAX_PATH` 的总长（含结尾 NUL，单位 UTF-16 单元）。
pub use yeban_model::path_limits::WINDOWS_MAX_PATH_UTF16_UNITS;

/// `path` 超出 `max_utf16_units` 时给 `INVALID_PARAMETER_RANGE`，否则 `None`。
fn path_length_fault(length: &WindowsPathLength, out_dir: &Path) -> Fault {
    Fault::invalid_param(
        format!(
            "分轨输出完整路径超出 Windows MAX_PATH 上限: {} 个 UTF-16 单元 (上限 {}): {}",
            length.utf16_units,
            length.max_utf16_units,
            length.path.display()
        ),
        json!({
            "rule": "stemPathTooLong",
            "outputPath": length.path.display().to_string(),
            "outDir": out_dir.display().to_string(),
            "pathChars": length.utf16_units,
            "maxPathChars": length.max_utf16_units,
        }),
    )
}

/// Windows 上在渲染前拒绝超 `MAX_PATH` 的落点；其它平台不套用 Windows 的
fn enforce_windows_path_limit(path: &Path, request: &StemRequest) -> Result<(), Fault> {
    if !cfg!(windows) {
        return Ok(());
    }
    match windows_path_limit_violation(path) {
        Some(length) => Err(path_length_fault(&length, &request.out_dir)),
        None => Ok(()),
    }
}

/// `stemsBasis.basis` 的固定措辞（成本读数必须**自己说清**代价，`WALL ⑦` 的先例）。
pub const STEMS_BASIS_TEXT: &str = "per-track re-render of the full project window (one project-wide basis render + one render per stem)";

/// 落盘 manifest 的文件名（固定名，住在 `outDir` 里，与分轨同目录）。
pub const STEMS_MANIFEST_FILE_NAME: &str = "stems-manifest.json";

/// manifest 的格式标识（`format` 字段的固定值；消费方据它认文件）。
pub const STEMS_MANIFEST_FORMAT: &str = "yeban-stems-manifest";

/// manifest 的格式版本（整数；字段形状不兼容变更时抬它）。
pub const STEMS_MANIFEST_VERSION: u64 = 1;

/// T-FIX-2020771：上次 manifest 登记、本次不再产出的旧分轨清理读数。
///
/// 只删除上次 manifest 里 `fileName` 合法且在当前 `outDir` 内的普通文件；
/// 无关文件（`keep.txt`、未登记的 WAV）永不删除，缺少/损坏的 manifest 绝不猜测删除。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleStemCleanup {
    /// 上次 manifest 状态：`valid` / `missing` / `unreadable` / `invalid`。
    pub previous_manifest: &'static str,
    /// 缺失之外的原因细节（损坏 / 校验失败 / 删除失败）；无则 `None`。
    pub detail: Option<String>,
    /// 已删除的旧分轨文件名（相对 `outDir`，按字典序）。
    pub removed: Vec<String>,
    /// 仍留在 `outDir` 的旧分轨/未知 WAV 文件名（相对 `outDir`，按字典序）。
    pub residual: Vec<String>,
}

impl StaleStemCleanup {
    /// 是否需要在校验回执与 manifest 里披露：成功清理、或者任何需要人看一眼的异常。
    fn is_reportable(&self) -> bool {
        match self.previous_manifest {
            "valid" => !self.removed.is_empty() || !self.residual.is_empty(),
            "missing" => !self.residual.is_empty(),
            _ => true,
        }
    }

    /// 机器可读读数（响应 `staleStemCleanup` 与 manifest 同源）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut value = json!({
            "previousManifest": self.previous_manifest,
            "removed": self.removed,
            "residual": self.residual,
        });
        if let Some(detail) = &self.detail
            && let Some(object) = value.as_object_mut()
        {
            object.insert("detail".to_owned(), Value::from(detail.as_str()));
        }
        value
    }

    /// 响亮告警（并入响应/manifest 的 `warnings`；成功清理本身只走 `staleStemCleanup`）。
    #[must_use]
    pub fn warnings(&self) -> Vec<Value> {
        let detail = self.detail.as_deref().unwrap_or("");
        match self.previous_manifest {
            "missing" if !self.residual.is_empty() => vec![json!({
                "code": "staleStemCleanupSkipped",
                "severity": "warning",
                "blocking": false,
                "reason": "manifestMissing",
                "residualFiles": self.residual,
                "message": format!(
                    "上次分轨 manifest 缺失，无法确认哪些旧 WAV 是上次自有产物；本次未删除任何旧文件，保留：{}",
                    self.residual.join(", ")
                ),
                "hint": "核对 residualFiles 是否为旧分轨；需要清理时请手动移走后再导出。",
            })],
            "missing" => Vec::new(),
            "invalid" => vec![json!({
                "code": "staleStemCleanupSkipped",
                "severity": "warning",
                "blocking": false,
                "reason": "manifestInvalid",
                "detail": detail,
                "residualFiles": self.residual,
                "message": format!(
                    "上次分轨 manifest 损坏或校验失败（{detail}）；本次未删除任何旧文件，保留：{}",
                    if self.residual.is_empty() { "（无）".to_owned() } else { self.residual.join(", ") }
                ),
                "hint": "修复或移走 stems-manifest.json 后重新导出；本次不会按损坏的清单猜测删除。",
            })],
            "unreadable" => vec![json!({
                "code": "staleStemCleanupSkipped",
                "severity": "warning",
                "blocking": false,
                "reason": "manifestUnreadable",
                "detail": detail,
                "residualFiles": self.residual,
                "message": format!(
                    "上次分轨 manifest 无法读取（{detail}）；本次未删除任何旧文件，保留：{}",
                    if self.residual.is_empty() { "（无）".to_owned() } else { self.residual.join(", ") }
                ),
                "hint": "检查 stems-manifest.json 权限/可读性后重新导出。",
            })],
            "valid" if !self.residual.is_empty() => vec![json!({
                "code": "staleStemCleanupIncomplete",
                "severity": "warning",
                "blocking": false,
                "reason": "staleStemNotRemoved",
                "removedFiles": self.removed,
                "residualFiles": self.residual,
                "detail": detail,
                "message": format!(
                    "上次 manifest 登记、本次未产出的旧分轨未能全部删除：保留：{}；{}",
                    self.residual.join(", "), detail
                ),
                "hint": "检查 residualFiles 是否为目录/符号链接或无权限删除；手动清理后再导出。",
            })],
            _ => Vec::new(),
        }
    }
}

/// 上次 manifest 的解析结果（只读、不删文件；唯一解析入口）。
enum PreviousManifest {
    Missing,
    Valid(BTreeSet<String>),
    Unreadable(String),
    Invalid(String),
}

/// 仅接受单个普通 `.wav` 文件名：拒绝路径分隔符、`..`、绝对路径、隐藏/临时名。
fn is_safe_stem_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.ends_with(&format!(".{STEM_FILE_EXTENSION}"))
        && !name.contains(['/', '\\', '\0'])
        && Path::new(name).components().count() == 1
        && matches!(
            Path::new(name).components().next(),
            Some(std::path::Component::Normal(_))
        )
}

/// 读取并严格校验 `<outDir>/stems-manifest.json`；不合法时返回原因，绝不部分信任。
fn read_previous_manifest(out_dir: &Path) -> PreviousManifest {
    let manifest_path = out_dir.join(STEMS_MANIFEST_FILE_NAME);
    let bytes = match std::fs::read(&manifest_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return PreviousManifest::Missing;
        }
        Err(error) => return PreviousManifest::Unreadable(error.to_string()),
    };
    let value: Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => return PreviousManifest::Invalid(format!("JSON 解析失败: {error}")),
    };
    let Some(object) = value.as_object() else {
        return PreviousManifest::Invalid("manifest 根不是 JSON 对象".to_owned());
    };
    if object.get("format").and_then(Value::as_str) != Some(STEMS_MANIFEST_FORMAT) {
        return PreviousManifest::Invalid(format!("format 不是 {STEMS_MANIFEST_FORMAT}"));
    }
    if object.get("version").and_then(Value::as_u64) != Some(STEMS_MANIFEST_VERSION) {
        return PreviousManifest::Invalid(format!("version 不是 {STEMS_MANIFEST_VERSION}"));
    }
    let Some(stems) = object.get("stems").and_then(Value::as_array) else {
        return PreviousManifest::Invalid("stems 缺失或不是数组".to_owned());
    };
    let mut names = BTreeSet::new();
    for (index, row) in stems.iter().enumerate() {
        let Some(name) = row
            .as_object()
            .and_then(|row| row.get("fileName"))
            .and_then(Value::as_str)
        else {
            return PreviousManifest::Invalid(format!("stems[{index}].fileName 缺失或不是字符串"));
        };
        if !is_safe_stem_file_name(name) {
            return PreviousManifest::Invalid(format!(
                "stems[{index}].fileName 非法或不安全: {name:?}"
            ));
        }
        names.insert(name.to_owned());
    }
    PreviousManifest::Valid(names)
}

/// 枚举 `outDir` 直接子项里本次未产出的 `.wav`（只读，供缺失/损坏 manifest 的残留告警）。
fn unowned_wav_files(out_dir: &Path, current: &BTreeSet<&str>) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(out_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name.ends_with(&format!(".{STEM_FILE_EXTENSION}")) && !current.contains(name.as_str()))
                .then_some(name)
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// T-FIX-2020771：只在上次 manifest 登记的文件里清理本次未再产出的旧分轨。
///
/// 委托方在写新 manifest 之前调用（`write` 与 GUI/CLI 落盘入口共用同一路径）；
/// 取消/部分批次不清理（旧 manifest 与旧分轨保持不动）。
pub fn reconcile_stale_stems(batch: &StemBatch) -> Option<StaleStemCleanup> {
    if batch.cancelled || !batch.missing_track_ids.is_empty() {
        return None;
    }
    let out_dir = &batch.request.out_dir;
    let current: BTreeSet<&str> = batch
        .stems
        .iter()
        .map(|row| row.file_name.as_str())
        .collect();
    let cleanup = match read_previous_manifest(out_dir) {
        PreviousManifest::Missing => StaleStemCleanup {
            previous_manifest: "missing",
            detail: None,
            removed: Vec::new(),
            residual: unowned_wav_files(out_dir, &current),
        },
        PreviousManifest::Unreadable(reason) => StaleStemCleanup {
            previous_manifest: "unreadable",
            detail: Some(reason),
            removed: Vec::new(),
            residual: unowned_wav_files(out_dir, &current),
        },
        PreviousManifest::Invalid(reason) => StaleStemCleanup {
            previous_manifest: "invalid",
            detail: Some(reason),
            removed: Vec::new(),
            residual: unowned_wav_files(out_dir, &current),
        },
        PreviousManifest::Valid(previous) => {
            let mut removed = Vec::new();
            let mut residual = Vec::new();
            let mut details = Vec::new();
            for name in previous {
                if current.contains(name.as_str()) {
                    continue;
                }
                let Some(path) = out_dir
                    .join(&name)
                    .strip_prefix(out_dir)
                    .ok()
                    .and_then(|tail| {
                        (tail.components().count() == 1 && tail.file_name().is_some())
                            .then(|| out_dir.join(tail))
                    })
                else {
                    residual.push(name);
                    continue;
                };
                match std::fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        details.push(format!("{name}: {error}"));
                        residual.push(name);
                    }
                    Ok(metadata) if metadata.file_type().is_file() => {
                        match std::fs::remove_file(&path) {
                            Ok(()) => removed.push(name),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            Err(error) => {
                                details.push(format!("{name}: {error}"));
                                residual.push(name);
                            }
                        }
                    }
                    Ok(_) => {
                        details.push(format!("{name}: 不是普通文件（目录/符号链接等），未删除"));
                        residual.push(name);
                    }
                }
            }
            removed.sort();
            residual.sort();
            StaleStemCleanup {
                previous_manifest: "valid",
                detail: (!details.is_empty()).then(|| details.join("; ")),
                removed,
                residual,
            }
        }
    };
    cleanup.is_reportable().then_some(cleanup)
}

/// GUI 覆盖预检用：上次有效 manifest 登记且仍存在的自有分轨路径（与清理同一校验）。
#[must_use]
pub fn previous_manifest_owned_files(out_dir: &Path) -> Vec<PathBuf> {
    let PreviousManifest::Valid(names) = read_previous_manifest(out_dir) else {
        return Vec::new();
    };
    names
        .into_iter()
        .map(|name| out_dir.join(name))
        .filter(|path| path.exists())
        .collect()
}

/// 把清理读数与告警并入响应/manifest（唯一拼装点，与持久化警告槽位互不覆盖）。
fn insert_stale_cleanup(value: &mut Value, cleanup: Option<&StaleStemCleanup>) {
    let Some(cleanup) = cleanup.filter(|cleanup| cleanup.is_reportable()) else {
        return;
    };
    let Some(map) = value.as_object_mut() else {
        return;
    };
    map.insert("staleStemCleanup".to_owned(), cleanup.to_value());
    let extra = cleanup.warnings();
    if extra.is_empty() {
        return;
    }
    let warnings = map
        .entry("warnings".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Value::Array(warnings) = warnings {
        warnings.extend(extra);
        let total = warnings.len();
        if map.contains_key("warningCount") {
            map.insert("warningCount".to_owned(), Value::from(total));
        }
    }
}

/// 一次已校验的分轨导出请求（**还没有渲染**）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemRequest {
    /// 输出目录：调用方给定；**不存在时在写盘口创建**（[`write`] /
    pub out_dir: PathBuf,
    /// 选中的轨；`None` = 工程里**全部**非 master 轨（D4：批次内容不随试听状态漂移）。
    pub track_ids: Option<Vec<EntityId>>,
    /// `ISS-MY9M9DLU-5DA34E`：实参 `trackIds` 里**重复出现**的轨 id（首次出现之外的多余项，
    /// 按首次重复顺序）。schema 声明重复去重，`track_ids` 保留去重后列表；这份记录只用于
    /// 在三面（dryRun 预览 / 回执 / manifest）响亮披露去重事实，⛔ 不得静默丢弃。
    pub duplicate_track_ids: Vec<EntityId>,
    /// 缺省不导 AuxReturn 总线（T-FIX-1932：它与单喂入源轨逐字节重复）；
    pub include_buses: bool,
    /// Whether to include muted tracks (default `false`: skip with `SkipReason::MutedTrack`).
    pub include_muted: bool,
    /// 可选输出采样率；`None` = 工程采样率（`RenderRequest.sampleRate` 会重采样素材）。
    pub sample_rate: Option<yeban_model::SampleRate>,
    /// 可选区间起点 tick（与 `yeban_render_master` 的 `startTick` 同一语义/校验，左闭右开）。
    pub start_tick: Option<u64>,
    /// 可选区间终点 tick（与 `yeban_render_master` 的 `endTick` 同一语义/校验）。
    pub end_tick: Option<u64>,
    /// section 寻址时的 `(id, name)` 回显（ISS-MY9ZPVUY-F1C0BF）。
    pub section: Option<(EntityId, String)>,
    /// T-FIX-2021333 (ISS-MYCEFC9P-3C7707): caller explicitly allowed
    /// replacing existing stem files and the manifest (default `false`:
    /// existing targets refuse with CONFLICT). Echoed in every request
    /// surface so a successful overwrite is never silent about its mode.
    pub overwrite: bool,
}

impl StemRequest {
    /// `dryRun` 与响应共用的请求回显。
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "outDir": self.out_dir.display().to_string(),
            "trackIds": self.track_ids.as_ref().map(|ids| {
                Value::Array(
                    ids.iter()
                        .map(|id| Value::from(id.to_canonical_string()))
                        .collect::<Vec<_>>(),
                )
            }),
            "includeBuses": self.include_buses,
            "includeMuted": self.include_muted,
            "sampleRate": self.sample_rate.map_or(Value::Null, |rate| Value::from(rate.hz())),
            "startTick": self.start_tick,
            "endTick": self.end_tick,
            "sectionId": self.section.as_ref().map(|(id, _)| id.to_canonical_string()),
            "sectionName": self.section.as_ref().map(|(_, name)| name.clone()),
            "overwrite": self.overwrite,
        })
    }

    /// 是否带 `startTick`/`endTick` 区间（两者都缺省 = 全工程区间）。
    #[must_use]
    pub fn has_render_range(&self) -> bool {
        self.start_tick.is_some() || self.end_tick.is_some()
    }

    /// 本次导出实际使用的采样率。
    #[must_use]
    pub fn effective_sample_rate(&self, project: &YebanProjectV1) -> yeban_model::SampleRate {
        self.sample_rate.unwrap_or_else(|| project.sample_rate())
    }
}

/// 一条进入分轨排队的轨（序号已按后端规则占位）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemQueueEntry {
    /// 工程轨序（`tracks` 迭代序，跳过轨合并排序用）。
    pub order: usize,
    /// 文件名序号（1 起）。
    pub index: usize,
    /// 轨身份。
    pub track_id: EntityId,
    /// 轨名（原样，清洗只作用于文件名）。
    pub name: String,
}

/// 分轨排队/编号的**唯一**定义（T-FIX-2017111）：后端导出与 GUI 覆盖预检共用，
/// ⛔ 不得在调用方复制第二份编号逻辑。
///
/// 规则：按工程轨序遍历；主总线（`master_bus_track_id`）跳过且不占号；
/// 其余每条非 master 轨先占号再判跳过——AuxReturn 缺省跳过、静音跳过、
/// 被 `track_ids` 过滤掉的轨都保留自己的序号（与 `STEM_INDEX_RULE_NOTE`
/// 一致：跳过不重排，文件名序号可能不连续）。返回
/// `(排队轨, 跳过轨)`，跳过轨带工程轨序供后续合并排序。
#[must_use]
pub fn stem_queue(
    project: &YebanProjectV1,
    request: &StemRequest,
) -> (Vec<StemQueueEntry>, Vec<(usize, SkippedTrack)>) {
    let selected = request
        .track_ids
        .as_ref()
        .map(|ids| ids.iter().copied().collect::<BTreeSet<_>>());
    let mut queue = Vec::with_capacity(project.tracks.len());
    let mut skipped = Vec::new();
    let mut next_index = 1_usize;
    for (order, (&track_id, track)) in project.tracks.iter().enumerate() {
        if track_id == project.master_bus_track_id {
            skipped.push((
                order,
                SkippedTrack {
                    track_id,
                    name: track.name.clone(),
                    reason: SkipReason::MasterBusTrack,
                    hint: None,
                },
            ));
            continue;
        }
        // T-FIX-2020594 (ISS-MYA0TSS5-FC55E8): every non-master track takes
        // its index slot before any skip decision, so muted / AuxReturn /
        // empty / filtered tracks leave a gap instead of renumbering the
        // stems after them (the rule stemIndexRuleNote already promises).
        let index = next_index;
        next_index = next_index.saturating_add(1);
        if !request.include_buses && track.kind == TrackKind::AuxReturn {
            skipped.push((
                order,
                SkippedTrack {
                    track_id,
                    name: track.name.clone(),
                    reason: SkipReason::AuxReturnBus,
                    hint: None,
                },
            ));
            continue;
        }
        if !request.include_muted && track.mute {
            skipped.push((
                order,
                SkippedTrack {
                    track_id,
                    name: track.name.clone(),
                    reason: SkipReason::MutedTrack,
                    hint: None,
                },
            ));
            continue;
        }
        if selected
            .as_ref()
            .is_some_and(|set| !set.contains(&track_id))
        {
            continue;
        }
        queue.push(StemQueueEntry {
            order,
            index,
            track_id,
            name: track.name.clone(),
        });
    }
    (queue, skipped)
}

/// 本次请求排队轨的目标落点（与后端规划同一排队/命名/宽度口径，T-FIX-2017111）。
/// 后端后续还会按源节点判定剔除空轨/非源轨，故本集合是实际写入集合的超集：
/// 覆盖确认按本集合列文件只会多列、不会漏列。
#[must_use]
pub fn stem_target_paths(project: &YebanProjectV1, request: &StemRequest) -> Vec<PathBuf> {
    stem_queue(project, request)
        .0
        .iter()
        .map(|entry| {
            request.out_dir.join(stem_file_name(
                entry.index,
                project.tracks.len(),
                &entry.name,
            ))
        })
        .collect()
}

/// 解析 `startTick`/`endTick`：必须 ≥ 0 整数 tick（与 `yeban_render_master` 同文案/口径）。
fn parse_tick_argument(
    arguments: &Map<String, Value>,
    name: &'static str,
) -> Result<Option<u64>, Fault> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| {
            Fault::invalid_param(
                format!("`{name}` 必须是 ≥ 0 的整数 tick, 实际收到 {number}"),
                json!({ "field": name, "reason": "invalidRangeTick", "received": number }),
            )
        }),
        Some(other) => Err(Fault::invalid_param(
            format!("`{name}` 必须是 ≥ 0 的整数 tick, 实际收到 {other}"),
            json!({ "field": name, "reason": "invalidRangeTick", "received": other }),
        )),
    }
}

/// 校验 `yeban_export_stems` 的实参（**纯函数**，不读盘、不碰工程）。
pub fn validate(locale: Locale, arguments: &Map<String, Value>) -> Result<StemRequest, Fault> {
    let out_dir = match arguments.get("outDir") {
        Some(Value::String(text)) if !text.trim().is_empty() => {
            store::expand_tilde_path(Path::new(text))?
        }
        Some(other) => {
            return Err(Fault::invalid_param(
                "`outDir` 必须是非空目录路径字符串 (分轨要写 N 个文件; 目录不存在时会在写盘阶段创建)",
                json!({
                    "field": "outDir",
                    "reason": "invalidOutDir",
                    "received": other,
                    "expected": "non-empty directory path string",
                    "hint": "把 outDir 改成例如 `/tmp/yeban-stems` 的非空路径；不要传文件句柄或空串",
                }),
            ));
        }
        None => {
            return Err(Fault::invalid_param(
                "`outDir` 是必填目录路径: 分轨导出会写 N 个文件, 不接受缺省目录",
                json!({
                    "field": "outDir",
                    "reason": "missingOutDir",
                    "expected": "non-empty directory path string",
                    "hint": "显式给 `outDir`，例如 `/tmp/yeban-stems`；目录不存在会被创建",
                }),
            ));
        }
    };
    if out_dir.exists() && !out_dir.is_dir() {
        return Err(Fault::invalid_param(
            format!(
                "`outDir` 不是目录: {}（它已存在但是文件）",
                out_dir.display()
            ),
            json!({
                "field": "outDir",
                "reason": "notADirectory",
                "received": out_dir.display().to_string(),
                "notADirectory": out_dir.display().to_string(),
                "expected": "an existing directory path (or a non-existing path to create)",
                "hint": "换一个目录路径，或先移走同名文件；outDir 不存在时会在写盘时创建",
            }),
        ));
    }
    let (track_ids, duplicate_track_ids) = match arguments.get("trackIds") {
        None | Some(Value::Null) => (None, Vec::new()),
        Some(Value::Array(items)) if items.is_empty() => {
            return Err(Fault::invalid_param(
                locale.render(Msg::TrackIdsEmpty, &[]),
                json!({ "field": "trackIds", "received": [] }),
            ));
        }
        Some(Value::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            let mut duplicate_track_ids = Vec::new();
            for item in items {
                let text = item.as_str().ok_or_else(|| {
                    Fault::invalid_param(
                        locale.render(Msg::TrackIdsItemNotUlid, &[]),
                        json!({ "received": item }),
                    )
                })?;
                let id = EntityId::from_str(text).map_err(|error| {
                    Fault::invalid_param(
                        locale.render(Msg::TrackIdsItemInvalidUlid, &[&error.to_string()]),
                        json!({ "received": text }),
                    )
                })?;
                if !ids.contains(&id) {
                    ids.push(id);
                } else if !duplicate_track_ids.contains(&id) {
                    duplicate_track_ids.push(id);
                }
            }
            (Some(ids), duplicate_track_ids)
        }
        Some(other) => {
            return Err(Fault::invalid_param(
                locale.render(Msg::TrackIdsNotArray, &[]),
                json!({ "field": "trackIds", "received": other }),
            ));
        }
    };
    let include_buses = match arguments.get("includeBuses") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(Fault::invalid_param(
                "`includeBuses` 必须是布尔值",
                json!({ "field": "includeBuses", "received": other }),
            ));
        }
    };
    let include_muted = match arguments.get("includeMuted") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(Fault::invalid_param(
                "`includeMuted` must be a boolean",
                json!({ "field": "includeMuted", "received": other }),
            ));
        }
    };
    let sample_rate = match arguments.get("sampleRate") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            let hz = number
                .as_u64()
                .and_then(|raw| u32::try_from(raw).ok())
                .unwrap_or(0);
            let rate = yeban_model::SampleRate::from_hz(hz).map_err(|_| {
                Fault::invalid_param(
                    format!(
                        "`sampleRate` 必须是受支持的采样率之一: 44100 / 48000 / 88200 / 96000 / 192000 Hz, 实际收到 {number}"
                    ),
                    json!({
                        "field": "sampleRate",
                        "reason": "sampleRateOutOfRange",
                        "received": number,
                        "supported": [44100, 48000, 88200, 96000, 192000],
                    }),
                )
            })?;
            Some(rate)
        }
        Some(other) => {
            return Err(Fault::invalid_param(
                "`sampleRate` 必须是整数 Hz",
                json!({ "field": "sampleRate", "received": other }),
            ));
        }
    };
    let overwrite = match arguments.get("overwrite") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(Fault::invalid_param(
                "`overwrite` must be a boolean",
                json!({ "field": "overwrite", "received": other }),
            ));
        }
    };
    let start_tick = parse_tick_argument(arguments, "startTick")?;
    let end_tick = parse_tick_argument(arguments, "endTick")?;
    if let (Some(start), Some(end)) = (start_tick, end_tick)
        && !yeban_model::render_range::tick_range_ordered(start_tick, end_tick)
    {
        let start_text = start.to_string();
        let end_text = end.to_string();
        return Err(fault_json!(
            invalid_param,
            locale.render(Msg::RangeStartLessEnd, &[&start_text, &end_text]),
            "field": "startTick",
            "reason": "invalidRenderRange",
            "startTick": start,
            "endTick": end
        ));
    }
    Ok(StemRequest {
        out_dir,
        track_ids,
        duplicate_track_ids,
        include_buses,
        include_muted,
        sample_rate,
        start_tick,
        end_tick,
        section: None,
        overwrite,
    })
}

/// 一条轨**不出文件**的原因 —— 封闭枚举，每支都在
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// 主总线不是"一条轨的素材"（它就是母带本身）。
    MasterBusTrack,
    /// 该轨在路由图里既不是源节点、也不是有喂入的总线轨（不在图里 / 没有通往
    NotASourceNode,
    /// T-FIX-1932：AuxReturn 总线缺省不导 —— 它与单喂入源轨逐字节重复；
    AuxReturnBus,
    /// 该轨**没有 clip、也没有绑采样器** ⇒ 它确定输出静音，弹出来会是一个
    EmptyTrack,
    /// Track is muted and `includeMuted` is false (default).
    MutedTrack,
}

/// 一条**被登记但不出文件**的轨（D4：⛔ 不静默丢轨）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedTrack {
    /// 轨身份。
    pub track_id: EntityId,
    /// 轨名（原样，⛔ 不清洗 —— 清洗只作用于文件名）。
    pub name: String,
    /// 为什么不出文件。
    pub reason: SkipReason,
    /// 修法提示（只在 `notASourceNode` 时有值）：区分「不在路由图」与
    pub hint: Option<String>,
}

impl SkipReason {
    /// 跳过原因的机器可读字面量（camelCase）—— dryRun 预览、真实回执、
    /// manifest 与 GUI 报告共用的**唯一**定义（T-FIX-2021207，
    /// ISS-MYC9JV9U-5D7255：预览曾独用 PascalCase，客户端按 `reason`
    /// 匹配在两面之间静默失效）。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::MasterBusTrack => "masterBusTrack",
            Self::NotASourceNode => "notASourceNode",
            Self::AuxReturnBus => "auxReturnBus",
            Self::EmptyTrack => "emptyTrack",
            Self::MutedTrack => "mutedTrack",
        }
    }

    /// 与原因绑定的修法提示（`notASourceNode` / `emptyTrack` 的提示
    /// 依赖具体轨况，由 [`SkippedTrack::hint`] 携带，此处为 `None`）。
    #[must_use]
    const fn default_hint(self) -> Option<&'static str> {
        match self {
            Self::MasterBusTrack => Some(
                "master bus track is the full mix itself and is never exported \
                 as a stem; use yeban_render_master for the master mix",
            ),
            Self::AuxReturnBus => Some(
                "AuxReturn 总线缺省不导：它与单喂入源轨逐字节重复；确需导出时传 includeBuses: true",
            ),
            Self::MutedTrack => {
                Some("track is muted; pass includeMuted: true to export muted stems")
            }
            Self::NotASourceNode | Self::EmptyTrack => None,
        }
    }
}

impl SkippedTrack {
    #[must_use]
    pub(crate) fn to_value(&self) -> Value {
        let mut value = json!({
            "trackId": self.track_id.to_canonical_string(),
            "name": self.name,
            "reason": self.reason.label(),
        });
        if let Some(hint) = self.hint.as_deref().or_else(|| self.reason.default_hint()) {
            value
                .as_object_mut()
                .expect("跳过行是对象")
                .insert("hint".to_owned(), json!(hint));
        }
        value
    }
}

/// 一条**已渲染、尚未落盘**的分轨。
#[derive(Debug)]
pub struct StemRow {
    /// 轨身份。
    pub track_id: EntityId,
    /// 轨名（工程里的原文）。
    pub name: String,
    /// 清洗后的文件名（`<index>.<sanitized>.wav`）。
    pub file_name: String,
    /// 绝对/给定的落点（`out_dir` + `file_name`）。
    pub path: PathBuf,
    /// 导出**当时**该轨的 `mute` 读数（回执必须让调用方看出"这条本来在工程里是静音的"）。
    pub source_mute: bool,
    /// 导出**当时**该轨的 `solo` 读数。
    pub source_solo: bool,
    /// 导出**当时**该轨是否冻结（freeze 披露缺口修复）。
    pub source_frozen: bool,
    /// 本条分轨里**真的参与渲染**的音频片段摆放数（T-FIX-418：`artifact.audio_clips`
    pub audio_clips_rendered: u64,
    /// 本条分轨里因为资产字节不在会话池里而**没有**渲染的音频片段摆放数
    pub audio_clips_skipped: u64,
    /// 产物字节数。
    pub bytes_len: usize,
    /// 已编码的分轨容器。
    pub artifact: render::RenderArtifact,
    /// T-FIX-1932：本轨的轨种（manifest 里以 `trackKind` 标注：`Midi` / `Audio` /
    pub track_kind: TrackKind,
    /// T-FIX-1932：本条分轨的字节与哪条已出分轨**逐字节重复**（`None` ⇒ 首条；
    pub duplicate_of: Option<EntityId>,
}

impl StemRow {
    /// 逐轨回执（与母带的同名键**同形**，便于调用方复用同一套校验代码）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut value = json!({
            "trackId": self.track_id.to_canonical_string(),
            "name": self.name,
            "fileName": self.file_name,
            "path": self.path.display().to_string(),
            "sha256": self.artifact.sha256.clone(),
            "bytes": self.bytes_len,
            "headerBytes": self.artifact.header_bytes,
            "payloadBytes": self.artifact.payload_bytes,
            "bitDepth": self.artifact.bit_depth,
            "channels": self.artifact.channels,
            "frames": self.artifact.frames,
            "audioClipsRendered": self.audio_clips_rendered,
            "audioClipsSkipped": self.audio_clips_skipped,
            "container": self.artifact.container_name(),
            "sourceMute": self.source_mute,
            "sourceSolo": self.source_solo,
            "sourceFrozen": self.source_frozen,
            "peak": self.artifact.peak_after,
            "peakDbfs": super::render_math::amplitude_dbfs(self.artifact.peak_after),
            "truePeakDbtp": self.artifact.true_peak_dbtp,
            "integratedLufs": self.artifact.loudness.measured_lufs,
            "scaleInvariantIntegratedLufs": self.artifact.loudness.scale_invariant_integrated_lufs,
            "pluginsExecuted": self.artifact.plugins_executed,
            "pluginsNotExecuted": self.artifact.plugins_not_executed,
        });
        if let Some(warning) = self.peak_warning() {
            value
                .as_object_mut()
                .expect("to_value 产出对象")
                .insert("peakWarning".to_owned(), warning);
        }
        // ISS-MYBYWE0Q-FB420E: forward SFZ missing-sample warnings from each stem render.
        let sfz_warnings: Vec<Value> = self
            .artifact
            .warnings
            .iter()
            .filter(|w| w.get("code").and_then(Value::as_str) == Some("sfzSamplesUnreadable"))
            .cloned()
            .collect();
        if !sfz_warnings.is_empty() {
            value
                .as_object_mut()
                .expect("to_value 产出对象")
                .insert("sfzWarnings".to_owned(), Value::Array(sfz_warnings));
        }
        value
    }

    /// ⭐ P3⑥：本轨峰值**超过 0 dBFS** 时的逐轨警告（`peakWarning`）。
    #[must_use]
    fn peak_warning(&self) -> Option<Value> {
        let peak = self.artifact.peak_after;
        if !peak.is_finite() || peak <= 1.0 {
            return None;
        }
        let peak_dbfs = super::render_math::amplitude_dbfs(peak);
        let number_or_null = |value: Option<f32>| match value {
            Some(number) if number.is_finite() => Value::from(number),
            _ => Value::Null,
        };
        Some(json!({
            "code": "peakAboveFullScale",
            "severity": "warning",
            "blocking": false,
            "peak": peak,
            "peakDbfs": number_or_null(peak_dbfs),
            "truePeakDbtp": number_or_null(self.artifact.true_peak_dbtp),
            "bitDepth": self.artifact.bit_depth,
            "hint": "本轨峰值超过 0 dBFS：分轨文件是 32-bit float，超过满量程的样本被\
                     **原样容纳**、在文件里不削波；但任何把本轨转成 24-bit（或更低）\
                     整数 PCM 的环节都会把这些样本**硬削平**到满量程。下游若要转\
                     整数格式，请先把本轨电平压到 0 dBFS 以下再转。\
                     ⛔ 本警告只读不改：导出的字节与无警告时逐字节相同。",
        }))
    }

    /// `dryRun` 预览（**不**声称已落盘）。
    #[must_use]
    fn to_preview_value(&self) -> Value {
        let mut value = self
            .to_value()
            .as_object()
            .expect("to_value 产出对象")
            .clone();
        value.insert("wouldWrite".to_owned(), json!(true));
        value.insert("bytesRenderedInMemory".to_owned(), json!(self.bytes_len));
        Value::Object(value)
    }
}

/// 被忽略的通道条（T-FIX-2016253）：轨上首台通道条来源之后的通道条设备。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IgnoredStrip {
    /// 设备在轨设备链中的下标（0 起）。
    pub slot: usize,
    /// 设备显示名（原样）。
    pub device: String,
    /// 该设备上被忽略的通道条参数名（原样，设备内顺序）。
    pub params: Vec<String>,
}

impl IgnoredStrip {
    /// JSON 读数（manifest / MCP 响应共用）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "slot": self.slot,
            "device": self.device,
            "params": self.params,
        })
    }
}

/// 逐轨的通道条忽略警告（T-FIX-2016253）：手册 ch08 承诺的 `stripWarning`——
/// 首台通道条来源之后的设备参数没有离线执行路径，会被忽略。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StripWarning {
    /// 轨身份。
    pub track_id: EntityId,
    /// 轨名（原样）。
    pub name: String,
    /// 首台通道条来源的设备链下标（0 起）。
    pub source_slot: usize,
    /// 首台通道条来源的设备显示名（原样；手册救济措施“把参数并进该轨首台设备”
    /// 的合并目标）。
    pub source_device: String,
    /// 为什么被忽略（稳定枚举串，见 [`STRIP_WARNING_REASON`]）：该轨首台通道条来源
    /// 之后的设备参数没有离线执行路径。
    pub reason: &'static str,
    /// 被忽略的通道条（设备链顺序）。
    pub ignored_strips: Vec<IgnoredStrip>,
}

impl StripWarning {
    /// JSON 读数（manifest / MCP 响应 / 预览共用）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "trackId": self.track_id.to_canonical_string(),
            "name": self.name,
            "sourceStrip": {
                "slot": self.source_slot,
                "device": self.source_device,
            },
            "reason": self.reason,
            "ignoredStripCount": self.ignored_strips.len(),
            "ignoredStrips": self.ignored_strips.iter().map(IgnoredStrip::to_value).collect::<Vec<_>>(),
        })
    }
}

/// `export` 的产物：全部字节在内存里，只差落盘。
#[derive(Debug)]
pub struct StemBatch {
    /// 已校验的请求（原样回显）。
    pub request: StemRequest,
    /// 逐轨产物，顺序 = 工程内轨顺序（`BTreeMap` 序 = 跨进程确定序 [MODEL-AST-003]）。
    pub stems: Vec<StemRow>,
    /// 点名但**不出文件**的轨（`masterBusTrack` / `notASourceNode`）—— D4 的"⛔ 不静默丢轨"。
    pub skipped: Vec<SkippedTrack>,
    /// [`render::build`] 的**实测**调用次数：基线那一次 + 每一条**出文件**的分轨各一次
    pub renders: usize,
    /// 基线渲染的**实测**帧数 = 每一条分轨被钉死的帧数（批次对齐的唯一来源）。
    pub basis_frames: u64,
    /// 本批的采样率（Hz）= **工程**采样率（⛔ 不新增 `sampleRate` 实参：分轨的口径是
    pub sample_rate: u32,
    /// ⭐ 本批是否**已经写穿**（[`export_streaming`]）。
    pub streamed: bool,
    /// T-FIX-691：本批落盘时各文件的持久化警告（`rename` 成功但刷目录失败 =
    pub durability_warnings: Vec<String>,
    /// T-FIX-2016253：本批计划导出轨的通道条忽略警告（首台通道条来源之后的设备；
    /// 取消批次为空——取消时零提交，没有分轨落盘）。
    pub strip_warnings: Vec<StripWarning>,
    /// T-FIX-2003176：本批是否被**用户取消**（只可能来自可取消的流式入口；
    pub cancelled: bool,
    /// T-FIX-2003176：取消 / 写失败时**没进本批**的轨身份（工程内确定序）。
    pub missing_track_ids: Vec<EntityId>,
    /// 本批分轨中实际执行过的外部插件（`ISS-MXWFMNKB-EA7B6A`）。
    pub plugins_executed: Vec<String>,
    /// 本批分轨中未能执行的外部插件（`ISS-MXWFMNKB-EA7B6A`）：逐轨归属 +
    /// Master 轨未执行外部插件（`ISS-MY7Y9FRU-9B18F9`）。
    pub plugins_not_executed: Vec<String>,
    /// 本批实际施加的 headroom / trim 披露（`ISS-MY7YT7CD-EA0DE4`）。
    pub headroom_disclosure: Value,
    /// 区间渲染的已解析区间（与 `render_master` 同一 `RenderRange`；无区间 = `None`）。
    pub render_range: Option<yeban_model::render_range::RenderRange>,
    /// 未合并提案披露（`{pendingProposals, warnings}`，由领域层在落盘前
    /// 注入；分轨只含主分支，响应与 manifest 同带一份，无提案为 `None`）。
    pub pending_disclosure: Option<Value>,
    /// T-FIX-2020754: 本批时长来源（与 render_master `durationSource` 同口径）。
    pub duration_source: &'static str,
    /// T-FIX-2020754: exportEnd 截断/回退警告（无则 `None`）。
    pub export_end_warning: Option<Value>,
    /// T-FIX-2020926：基线渲染携带的 SFZ 解析告警（含缺失 #include）。
    pub sfz_warnings: Vec<Value>,
    /// `ISS-MYCEFC9P-3C7707` / T-FIX-2021333：本次调用是否带 `overwrite:true`
    /// （回执/manifest/预览回显）。
    pub overwrite: bool,
    /// T-FIX-2021333：本次实际被覆盖的既有文件（分轨目标 + 既有 manifest）；
    /// `overwrite=false` 或无既有目标时为空。响应/manifest 同时以
    /// `overwrittenFiles` 与 `overwrittenPaths` / `overwrittenCount` 披露。
    pub overwritten_paths: Vec<PathBuf>,
    /// `ISS-MYAHZ171-038273`：上次导出留下的 manifest 里登记过、本次未再产出的旧分轨
    /// 文件（仍留在 outDir，新 manifest 只描述本次导出）；无则空。
    pub stale_stem_files: Vec<PathBuf>,
}

impl StemBatch {
    /// 本批产物的字节合计（单位：字节）。
    #[must_use]
    pub fn bytes_total(&self) -> usize {
        self.stems.iter().map(|row| row.bytes_len).sum()
    }

    /// 本批**真的参与渲染**的音频片段摆放数合计（T-FIX-418：各条
    #[must_use]
    pub fn audio_clips_rendered(&self) -> u64 {
        self.stems.iter().map(|row| row.audio_clips_rendered).sum()
    }

    /// 本批因为资产字节不在会话池里而**没有**渲染的音频片段摆放数合计
    #[must_use]
    pub fn audio_clips_skipped(&self) -> u64 {
        self.stems.iter().map(|row| row.audio_clips_skipped).sum()
    }

    /// 最长的清洗后文件名的**UTF-8 字节数**（目录名由调用方控制，这里只报自己造的那一段）。
    #[must_use]
    pub fn max_file_name_bytes(&self) -> usize {
        self.stems
            .iter()
            .map(|row| row.file_name.len())
            .max()
            .unwrap_or(0)
    }

    /// 批次级成本读数（D6）。
    #[must_use]
    pub fn stems_basis(&self) -> Value {
        stems_basis_value(self.renders, self.basis_frames, self.sample_rate)
    }

    /// T-FIX-2020754: 时长披露（frames/上限/来源 + exportEnd 警告），
    /// manifest / dryRun 预览 / 响应三面共用，与 render_master 同口径。
    fn insert_duration_disclosure(&self, value: &mut Value) {
        let Some(object) = value.as_object_mut() else {
            return;
        };
        object.insert("frames".to_owned(), json!(self.basis_frames));
        object.insert("maxFrames".to_owned(), json!(render::MAX_RENDER_FRAMES));
        object.insert(
            "durationSeconds".to_owned(),
            json!(self.basis_frames as f64 / f64::from(self.sample_rate.max(1))),
        );
        object.insert("durationSource".to_owned(), json!(self.duration_source));
        if let Some(warning) = &self.export_end_warning {
            match object.get_mut("warnings") {
                Some(Value::Array(existing)) => existing.push(warning.clone()),
                _ => {
                    object.insert("warnings".to_owned(), Value::Array(vec![warning.clone()]));
                }
            }
        }
    }

    /// manifest 的落点（`outDir` + 固定文件名）。
    #[must_use]
    pub fn manifest_path(&self) -> PathBuf {
        self.request.out_dir.join(STEMS_MANIFEST_FILE_NAME)
    }

    /// ⭐ 落盘 manifest 的**机器可读**内容（报告 ⑩）。
    #[must_use]
    pub fn manifest_value(&self, completed: &[StemRow], durability_warnings: &[String]) -> Value {
        self.manifest_value_with_cleanup(completed, durability_warnings, None)
    }

    /// [`manifest_value`] 的 T-FIX-2020771 版本：并入旧分轨清理读数/告警。
    #[must_use]
    fn manifest_value_with_cleanup(
        &self,
        completed: &[StemRow],
        durability_warnings: &[String],
        stale_cleanup: Option<&StaleStemCleanup>,
    ) -> Value {
        let mut value = json!({
            "format": STEMS_MANIFEST_FORMAT,
            "version": STEMS_MANIFEST_VERSION,
            "outputDir": self.request.out_dir.display().to_string(),
            "manifestFileName": STEMS_MANIFEST_FILE_NAME,
            "request": self.request.to_value(),
            "stemCount": completed.len(),
            "bytesTotal": completed.iter().map(|row| row.bytes_len).sum::<usize>(),
            "partial": self.cancelled || !self.missing_track_ids.is_empty(),
            "auditionStateIgnored": true,
            "stemIndexRule": STEM_INDEX_RULE,
            "stemIndexRuleNote": STEM_INDEX_RULE_NOTE,
            "loudnessMeasurement": loudness_measurement_value(),
            "stemsBasis": self.stems_basis(),
            "stems": completed.iter().map(manifest_stem_value).collect::<Vec<_>>(),
            "skippedTracks": self.skipped.iter().map(SkippedTrack::to_value).collect::<Vec<_>>(),
            "frozenTracks": completed
                .iter()
                .filter(|row| row.source_frozen)
                .map(|row| json!({
                    "trackId": row.track_id.to_canonical_string(),
                    "name": row.name,
                    "kind": format!("{:?}", row.track_kind),
                }))
                .collect::<Vec<_>>(),
        });
        if let Some(gaps) = stem_index_gaps(completed.iter().map(|row| row.file_name.as_str()))
            && let Some(object) = value.as_object_mut()
        {
            object.insert("stemIndexGaps".to_owned(), json!(gaps));
        }
        if !self.plugins_executed.is_empty() {
            value["pluginsExecuted"] = json!(self.plugins_executed);
        }
        value["pluginsNotExecuted"] = json!(self.plugins_not_executed);
        value["headroomCalibration"] = self.headroom_disclosure.clone();
        insert_durability_warnings(&mut value, durability_warnings);
        insert_strip_warnings(&mut value, &self.strip_warnings);
        insert_sfz_warnings(&mut value, &self.sfz_warnings);
        insert_render_range(
            &mut value,
            self.render_range,
            self.sample_rate,
            tail_fade_frames_for_rows(completed),
        );
        self.insert_duration_disclosure(&mut value);
        insert_pending_disclosure(&mut value, &self.pending_disclosure);
        insert_duplicate_track_ids_warning(&mut value, &self.request.duplicate_track_ids);
        insert_overwrite_disclosure(&mut value, self.overwrite, &self.overwritten_paths);
        insert_stale_stem_files_disclosure(&mut value, &self.stale_stem_files);
        insert_zero_stem_warning(&mut value, completed.len());
        insert_stale_cleanup(&mut value, stale_cleanup);
        if self.cancelled {
            value["cancelled"] = json!(true);
        }
        if !self.missing_track_ids.is_empty() {
            let missing = self
                .missing_track_ids
                .iter()
                .map(EntityId::to_canonical_string)
                .collect::<Vec<_>>();
            value["missingStems"] = json!(missing.len());
            value["missingTracks"] = json!(missing);
            value["resumeFrom"] = json!({
                "outDir": self.request.out_dir.display().to_string(),
                "trackIds": missing,
                "action": "resumeMissingStems",
            });
        }
        value
    }

    /// `dryRun` 预览：全部实测数字，一个字节都不写盘。
    #[must_use]
    pub fn preview(&self) -> Value {
        let mut map = Map::new();
        map.insert("stems".to_owned(), self.preview_stems());
        map.insert("skippedTracks".to_owned(), self.preview_skipped());
        map.insert("stemsBasis".to_owned(), self.stems_basis());
        map.insert("bytesTotal".to_owned(), json!(self.bytes_total()));
        map.insert(
            "maxFileNameBytes".to_owned(),
            json!(self.max_file_name_bytes()),
        );
        map.insert("auditionStateIgnored".to_owned(), json!(true));
        map.insert("bitDepth".to_owned(), json!(render::STEM_BIT_DEPTH));
        map.insert(
            "outputDir".to_owned(),
            json!(self.request.out_dir.display().to_string()),
        );
        map.insert("request".to_owned(), self.request.to_value());
        map.insert("stemIndexRule".to_owned(), json!(STEM_INDEX_RULE));
        map.insert("stemIndexRuleNote".to_owned(), json!(STEM_INDEX_RULE_NOTE));
        map.insert(
            "loudnessMeasurement".to_owned(),
            loudness_measurement_value(),
        );
        if let Some(gaps) = stem_index_gaps(self.stems.iter().map(|row| row.file_name.as_str())) {
            map.insert("stemIndexGaps".to_owned(), json!(gaps));
        }
        map.insert(
            "manifestFileName".to_owned(),
            json!(STEMS_MANIFEST_FILE_NAME),
        );
        map.insert("willWrite".to_owned(), json!(true));
        map.insert("written".to_owned(), json!(false));
        map.insert("pluginsExecuted".to_owned(), json!(self.plugins_executed));
        map.insert(
            "pluginsNotExecuted".to_owned(),
            json!(self.plugins_not_executed),
        );
        map.insert(
            "headroomCalibration".to_owned(),
            self.headroom_disclosure.clone(),
        );
        let mut value = Value::Object(map);
        insert_strip_warnings(&mut value, &self.strip_warnings);
        insert_sfz_warnings(&mut value, &self.sfz_warnings);
        insert_render_range(
            &mut value,
            self.render_range,
            self.sample_rate,
            tail_fade_frames_for_rows(&self.stems),
        );
        self.insert_duration_disclosure(&mut value);
        insert_pending_disclosure(&mut value, &self.pending_disclosure);
        insert_duplicate_track_ids_warning(&mut value, &self.request.duplicate_track_ids);
        insert_overwrite_disclosure(&mut value, self.overwrite, &self.overwritten_paths);
        insert_stale_stem_files_disclosure(&mut value, &self.stale_stem_files);
        insert_zero_stem_warning(&mut value, self.stems.len());
        value
    }

    /// 成功落盘后的响应 `data`（D5：`partial:false`）。
    #[must_use]
    pub fn response_data(&self, completed: &[StemRow], durability_warnings: &[String]) -> Value {
        self.response_data_with_cleanup(completed, durability_warnings, None)
    }

    /// [`response_data`] 的 T-FIX-2020771 版本：并入旧分轨清理读数/告警。
    #[must_use]
    fn response_data_with_cleanup(
        &self,
        completed: &[StemRow],
        durability_warnings: &[String],
        stale_cleanup: Option<&StaleStemCleanup>,
    ) -> Value {
        let mut map = Map::new();
        map.insert(
            "stems".to_owned(),
            Value::Array(completed.iter().map(StemRow::to_value).collect()),
        );
        map.insert("partial".to_owned(), json!(false));
        map.insert("stemCount".to_owned(), json!(completed.len()));
        map.insert("skippedTracks".to_owned(), self.preview_skipped());
        map.insert("stemsBasis".to_owned(), self.stems_basis());
        map.insert(
            "bytesTotal".to_owned(),
            json!(completed.iter().map(|row| row.bytes_len).sum::<usize>()),
        );
        map.insert(
            "maxFileNameBytes".to_owned(),
            json!(self.max_file_name_bytes()),
        );
        map.insert("auditionStateIgnored".to_owned(), json!(true));
        map.insert(
            "outputDir".to_owned(),
            json!(self.request.out_dir.display().to_string()),
        );
        map.insert("request".to_owned(), self.request.to_value());
        map.insert("stemIndexRule".to_owned(), json!(STEM_INDEX_RULE));
        map.insert("stemIndexRuleNote".to_owned(), json!(STEM_INDEX_RULE_NOTE));
        map.insert(
            "loudnessMeasurement".to_owned(),
            loudness_measurement_value(),
        );
        if let Some(gaps) = stem_index_gaps(completed.iter().map(|row| row.file_name.as_str())) {
            map.insert("stemIndexGaps".to_owned(), json!(gaps));
        }
        map.insert(
            "manifestFileName".to_owned(),
            json!(STEMS_MANIFEST_FILE_NAME),
        );
        map.insert(
            "manifestPath".to_owned(),
            json!(self.manifest_path().display().to_string()),
        );
        map.insert("pluginsExecuted".to_owned(), json!(self.plugins_executed));
        map.insert(
            "pluginsNotExecuted".to_owned(),
            json!(self.plugins_not_executed),
        );
        map.insert(
            "headroomCalibration".to_owned(),
            self.headroom_disclosure.clone(),
        );
        map.insert(
            "frozenTracks".to_owned(),
            json!(
                completed
                    .iter()
                    .filter(|row| row.source_frozen)
                    .map(|row| json!({
                        "trackId": row.track_id.to_canonical_string(),
                        "name": row.name,
                        "kind": format!("{:?}", row.track_kind),
                    }))
                    .collect::<Vec<_>>()
            ),
        );
        if self.request.include_buses {
            map.insert(
                "auxReturnOverlapNote".to_owned(),
                json!("includeBuses=true includes AuxReturn bus stems; summing all stems with AuxReturn buses double-counts wet/bus signal fed from source tracks."),
            );
        }
        let mut value = Value::Object(map);
        insert_durability_warnings(&mut value, durability_warnings);
        insert_strip_warnings(&mut value, &self.strip_warnings);
        insert_sfz_warnings(&mut value, &self.sfz_warnings);
        insert_render_range(
            &mut value,
            self.render_range,
            self.sample_rate,
            tail_fade_frames_for_rows(completed),
        );
        self.insert_duration_disclosure(&mut value);
        insert_pending_disclosure(&mut value, &self.pending_disclosure);
        insert_duplicate_track_ids_warning(&mut value, &self.request.duplicate_track_ids);
        insert_overwrite_disclosure(&mut value, self.overwrite, &self.overwritten_paths);
        insert_stale_stem_files_disclosure(&mut value, &self.stale_stem_files);
        insert_zero_stem_warning(&mut value, completed.len());
        insert_stale_cleanup(&mut value, stale_cleanup);
        if self.cancelled {
            value["cancelled"] = json!(true);
            value["partial"] = json!(true);
        }
        if !self.missing_track_ids.is_empty() {
            value["missingTracks"] = json!(
                self.missing_track_ids
                    .iter()
                    .map(EntityId::to_canonical_string)
                    .collect::<Vec<_>>()
            );
        }
        value
    }

    fn preview_stems(&self) -> Value {
        Value::Array(
            self.stems
                .iter()
                .map(StemRow::to_preview_value)
                .collect::<Vec<_>>(),
        )
    }

    fn preview_skipped(&self) -> Value {
        Value::Array(self.skipped.iter().map(SkippedTrack::to_value).collect())
    }
}

/// T-FIX-1932：manifest 里的分轨行 = 响应行（[`StemRow::to_value`]）＋两处标注。
fn manifest_stem_value(row: &StemRow) -> Value {
    let mut value = row.to_value();
    let object = value.as_object_mut().expect("分轨行是对象");
    let kind = match row.track_kind {
        TrackKind::Midi => "Midi",
        TrackKind::Audio => "Audio",
        TrackKind::AuxReturn => "AuxReturn",
        TrackKind::Master => "Master",
    };
    object.insert("trackKind".to_owned(), json!(kind));
    if let Some(first) = &row.duplicate_of {
        object.insert("duplicateOf".to_owned(), json!(first.to_canonical_string()));
    }
    value
}

/// 往警告表里追加一条（T-FIX-691）：同文案去重 —— 同目录多文件刷目录失败时
fn insert_sfz_warnings(value: &mut Value, warnings: &[Value]) {
    if warnings.is_empty() {
        return;
    }
    match value.get_mut("warnings") {
        Some(Value::Array(existing)) => existing.extend(warnings.iter().cloned()),
        _ => {
            if let Some(object) = value.as_object_mut() {
                object.insert("warnings".to_owned(), Value::Array(warnings.to_vec()));
            }
        }
    }
}

fn push_durability_warning(warnings: &mut Vec<String>, warning: &str) {
    if !warnings.iter().any(|existing| existing == warning) {
        warnings.push(warning.to_owned());
    }
}

/// 批次级持久化警告槽位（T-FIX-691）的**唯一**拼装点。
/// 未合并提案披露并入响应/manifest：`pendingProposals` 原样带出，
/// 警告追加进既有 `warnings`（不覆盖 strip/durability 警告），
/// `warningCount` 在场时同步为明细长度。
pub(crate) fn insert_pending_disclosure(value: &mut Value, pending: &Option<Value>) {
    let Some(pending) = pending else { return };
    let Some(map) = value.as_object_mut() else {
        return;
    };
    if let Some(disclosure) = pending.get("pendingProposals") {
        map.insert("pendingProposals".to_owned(), disclosure.clone());
    }
    if let Some(extra) = pending.get("warnings").and_then(Value::as_array) {
        let warnings = map
            .entry("warnings".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(warnings) = warnings {
            warnings.extend(extra.iter().cloned());
            let total = warnings.len();
            if map.contains_key("warningCount") {
                map.insert("warningCount".to_owned(), Value::from(total));
            }
        }
    }
}

fn insert_durability_warnings(value: &mut Value, warnings: &[String]) {
    if warnings.is_empty() {
        return;
    }
    let Some(object) = value.as_object_mut() else {
        return;
    };
    match object.get_mut("durabilityWarnings") {
        Some(Value::Array(existing)) => {
            existing.extend(warnings.iter().map(|warning| Value::from(warning.as_str())));
        }
        _ => {
            object.insert(
                "durabilityWarnings".to_owned(),
                Value::Array(
                    warnings
                        .iter()
                        .map(|warning| Value::from(warning.as_str()))
                        .collect(),
                ),
            );
        }
    }
}

/// 批次级通道条忽略警告槽位（T-FIX-2016253）的**唯一**拼装点（空 = 不写键，
/// 与 `insert_durability_warnings` 同口径）。
fn insert_strip_warnings(value: &mut Value, warnings: &[StripWarning]) {
    if warnings.is_empty() {
        return;
    }
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let (track_count, ignored_count) = strip_warning_counts(warnings);
    object.insert(
        "stripWarning".to_owned(),
        Value::Array(warnings.iter().map(StripWarning::to_value).collect()),
    );
    object.insert("stripWarningCount".to_owned(), json!(track_count));
    object.insert("ignoredStripCount".to_owned(), json!(ignored_count));
}

/// 0-stem 警告（ISS-MY9PODJE-C763DF）：导出成功但一条 stem 都没有时
/// 必须响亮披露，自动化不得把空导出当完整交付。
#[must_use]
pub fn zero_stem_warning() -> Value {
    json!({
        "code": "zeroStemsExported",
        "severity": "warning",
        "blocking": false,
        "stemCount": 0,
        "message": "本次分轨导出 stemCount=0：没有一条轨产生 stem（空轨/静音/无通路见 skippedTracks），outDir 里只有 manifest",
        "hint": "工程没有可导出的分轨内容（空工程为 0 片段/0 素材）：先添加轨道并写入 MIDI 音符或音频片段摆放，或检查 skippedTracks 的静音/无通路原因，再重新导出；不要把本次成功读作完整交付。",
    })
}

/// `trackIds` 重复 id 去重披露（`ISS-MY9M9DLU-5DA34E`）：schema 声明重复去重，
/// 去重后的 `request.trackIds` 是实际导出集合；本警告把被去重的 id 逐个点名，
/// ⛔ 不得静默改写输入而不留痕。dryRun 预览 / 回执 / manifest 共用本构造点。
#[must_use]
pub fn duplicate_track_ids_warning(duplicate_ids: &[EntityId]) -> Value {
    let duplicates = duplicate_ids
        .iter()
        .map(EntityId::to_canonical_string)
        .collect::<Vec<_>>();
    let duplicate_count = duplicates.len();
    json!({
        "code": "duplicateTrackIdsDeduplicated",
        "severity": "warning",
        "blocking": false,
        "duplicateTrackIds": duplicates,
        "duplicateCount": duplicate_count,
        "message": "实参 `trackIds` 含重复轨 id：已按首次出现顺序去重后导出（同一轨只导一次）；request.trackIds 是去重后的列表。",
        "hint": "逐项核对输入看 `duplicateTrackIds`；子集导出每个轨 id 只列一次即可。",
    })
}

/// `overwrite:true` 覆盖既有文件的明确披露（`ISS-MYCEFC9P-3C7707` / T-FIX-2021333）。
#[must_use]
pub fn overwritten_files_warning(files: &[PathBuf]) -> Value {
    let paths = files
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>();
    let count = paths.len();
    json!({
        "code": "existingFilesOverwritten",
        "severity": "warning",
        "blocking": false,
        "overwrittenFiles": paths,
        "overwrittenPaths": paths,
        "overwrittenCount": count,
        "message": "overwrite=true 覆盖了既有文件（按确认清单原子替换）；被覆盖文件见 overwrittenFiles / overwrittenPaths。",
        "hint": "需要保留旧产物时换一个空 outDir 或先备份；新回执/manifest 描述的只是本次导出的文件。",
    })
}

/// 回执 / manifest / 预览共用：回显 `overwrite` 并披露被覆盖的既有文件
/// （同时提供 `overwrittenFiles` 与 T-FIX-2021333 的
/// `overwrittenPaths` / `overwrittenCount` 两个命名面）。
pub(crate) fn insert_overwrite_disclosure(
    value: &mut Value,
    overwrite: bool,
    overwritten_paths: &[PathBuf],
) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    object.insert("overwrite".to_owned(), json!(overwrite));
    if overwritten_paths.is_empty() {
        return;
    }
    let paths: Vec<String> = overwritten_paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    object.insert("overwrittenFiles".to_owned(), json!(paths));
    object.insert("overwrittenPaths".to_owned(), json!(paths));
    object.insert("overwrittenCount".to_owned(), json!(paths.len()));
    let warning = overwritten_files_warning(overwritten_paths);
    match object.get_mut("warnings") {
        Some(Value::Array(existing)) => existing.push(warning),
        _ => {
            object.insert("warnings".to_owned(), Value::Array(vec![warning]));
        }
    }
    if let Some(count) = object
        .get("warnings")
        .and_then(Value::as_array)
        .map(Vec::len)
        && object.contains_key("warningCount")
    {
        object.insert("warningCount".to_owned(), Value::from(count));
    }
}

/// `overwrite:true` 重导后仍留在 outDir 的旧分轨文件（`ISS-MYAHZ171-038273`）。
#[must_use]
pub fn stale_stem_files_warning(files: &[PathBuf]) -> Value {
    let paths = files
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>();
    let count = paths.len();
    json!({
        "code": "staleStemFilesRemain",
        "severity": "warning",
        "blocking": false,
        "staleStemFiles": paths,
        "staleStemCount": count,
        "message": "overwrite=true 未清理上次导出留下的分轨文件：本次 trackIds 子集未再产出它们，旧 WAV 仍在 outDir，但新 manifest 只描述本次导出的文件。",
        "hint": "用 `staleStemFiles` 定位旧文件并手动删除或换空目录；不要让下游按 outDir 通配 *.wav 读成本次导出全集。",
    })
}

/// 回执 / manifest / 预览共用：披露上次导出遗留、本次未再产出的旧分轨文件。
pub(crate) fn insert_stale_stem_files_disclosure(value: &mut Value, files: &[PathBuf]) {
    if files.is_empty() {
        return;
    }
    let Some(object) = value.as_object_mut() else {
        return;
    };
    object.insert(
        "staleStemFiles".to_owned(),
        json!(
            files
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
        ),
    );
    let warning = stale_stem_files_warning(files);
    match object.get_mut("warnings") {
        Some(Value::Array(existing)) => existing.push(warning),
        _ => {
            object.insert("warnings".to_owned(), Value::Array(vec![warning]));
        }
    }
}

/// 读 outDir 里现有 manifest，列出上次导出登记过、本次 targets 不再包含且仍存在的
/// 旧分轨文件（按路径排序；不含 manifest 自身）。
pub(crate) fn stale_stem_files(out_dir: &Path, current_targets: &[PathBuf]) -> Vec<PathBuf> {
    let manifest_path = out_dir.join(STEMS_MANIFEST_FILE_NAME);
    let Ok(text) = std::fs::read_to_string(&manifest_path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(stems) = value.get("stems").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut stale = Vec::new();
    for row in stems {
        let Some(file_name) = row.get("fileName").and_then(Value::as_str) else {
            continue;
        };
        if Path::new(file_name).components().count() != 1 {
            continue;
        }
        let path = out_dir.join(file_name);
        if current_targets.iter().any(|target| target == &path) {
            continue;
        }
        if path.is_file() && !stale.contains(&path) {
            stale.push(path);
        }
    }
    stale.sort();
    stale
}

fn insert_duplicate_track_ids_warning(value: &mut Value, duplicate_ids: &[EntityId]) {
    if duplicate_ids.is_empty() {
        return;
    }
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let warning = duplicate_track_ids_warning(duplicate_ids);
    match object.get_mut("warnings") {
        Some(Value::Array(existing)) => existing.push(warning),
        _ => {
            object.insert("warnings".to_owned(), Value::Array(vec![warning]));
        }
    }
}

fn insert_zero_stem_warning(value: &mut Value, stem_count: usize) {
    if stem_count > 0 {
        return;
    }
    let Some(object) = value.as_object_mut() else {
        return;
    };
    match object.get_mut("warnings") {
        Some(Value::Array(existing)) => existing.push(zero_stem_warning()),
        _ => {
            object.insert(
                "warnings".to_owned(),
                Value::Array(vec![zero_stem_warning()]),
            );
        }
    }
}

/// 一批分轨实际施加的尾帧淡出帧数（各轨取最大；无区间/全静音时为 0）。
fn tail_fade_frames_for_rows(rows: &[StemRow]) -> u64 {
    rows.iter()
        .map(|row| row.artifact.tail_fade_frames)
        .max()
        .unwrap_or(0)
}

/// 区间披露 + 结构化 `tailFade` + 钳位警告（manifest / 响应 / 预览共用唯一拼装点）。
pub(crate) fn insert_render_range(
    value: &mut Value,
    range: Option<yeban_model::render_range::RenderRange>,
    sample_rate: u32,
    tail_fade_frames: u64,
) {
    let Some(range) = range else {
        return;
    };
    let Some(object) = value.as_object_mut() else {
        return;
    };
    object.insert(
        "renderRange".to_owned(),
        render::render_range_value_with_tail_fade(&range, tail_fade_frames, sample_rate),
    );
    if let Some(warning) = range.clamp_warning_value() {
        match object.get_mut("warnings") {
            Some(Value::Array(existing)) => existing.push(warning),
            _ => {
                object.insert("warnings".to_owned(), Value::Array(vec![warning]));
            }
        }
    }
}

/// 计划导出轨的通道条忽略警告：**恒为空**（ISS-MY9VA6BQ-58536E）。
///
/// 旧口径（T-FIX-2016253）假设离线路径只执行每轨首台通道条、其后设备被忽略；
/// 现行投影（`InsertProjection::from_devices_resolved`）把全部非 bypass 通道条
/// 设备逐台 push 进 `strip: Vec`，运行链逐级执行，黑盒实测第二台静态参数完整
/// 生效。继续按旧口径报 `ignoredStripCount` 是与实际渲染相反的误报。
/// 第二台通道条上的 automation 泳道不可应用，已由 `automationLanesNotApplied`
/// 残留警告覆盖，不在此重复。`StripWarning` 类型与回执拼装保留作兼容面，
/// 无警告时 manifest/响应不写 `stripWarning*` 键（既有口径）。
#[must_use]
pub fn strip_warnings_for_project(
    _project: &YebanProjectV1,
    _planned_ids: &[EntityId],
) -> Vec<StripWarning> {
    Vec::new()
}

/// 从一批警告里只留 `ids` 内轨的（部分成功回执口径）。
#[must_use]
pub fn strip_warnings_for_ids(
    warnings: &[StripWarning],
    ids: &BTreeSet<EntityId>,
) -> Vec<StripWarning> {
    warnings
        .iter()
        .filter(|warning| ids.contains(&warning.track_id))
        .cloned()
        .collect()
}

/// 批次级成本读数（D6）的**唯一**拼装点。
#[must_use]
fn stems_basis_value(renders: usize, basis_frames: u64, sample_rate: u32) -> Value {
    json!({
        "renders": renders,
        "basisRender": "projectWide",
        "audioFramesPerRender": basis_frames,
        "sampleRate": sample_rate,
        "bitDepth": render::STEM_BIT_DEPTH,
        "basis": STEMS_BASIS_TEXT,
    })
}

/// 一条分轨的隔离方式（渲染克隆上"只留谁可闻"的判据来源）。
#[derive(Clone)]
enum StemKind {
    /// 源节点轨：静音其余源节点后取主总线输出（既有 D3 路径）。
    Source,
    /// 总线轨（线 G ⑪ 治本）：信号 = 喂入边的求和，本身没有可 solo 的源。
    Bus {
        /// 能到达本总线的节点（含自身）：这些节点的内容属于本总线的信号。
        ancestors: BTreeSet<EntityId>,
        /// 本总线能到达的节点（含自身与主总线）：信号的下游通路。
        descendants: BTreeSet<EntityId>,
    },
}

/// 判定一条轨是不是**可出 stem 的总线轨**，是则给出它的隔离集。
fn bus_stem_kind(project: &YebanProjectV1, track_id: EntityId) -> Option<StemKind> {
    if !project.routing_graph.nodes.contains(&track_id) {
        return None;
    }
    let edges = project.routing_graph.audio_edges();
    if !edges
        .iter()
        .any(|&(_, destination)| destination == track_id)
    {
        return None;
    }
    let ancestors = yeban_model::RoutingGraph::reachable_reverse(&edges, track_id);
    let descendants = yeban_model::RoutingGraph::reachable_forward(&edges, track_id);
    if !descendants.contains(&project.master_bus_track_id) {
        return None;
    }
    let has_content = ancestors.iter().any(|node| {
        project
            .tracks
            .get(node)
            .is_some_and(|track| !track.clips.is_empty() || track.sampler.is_some())
    });
    if !has_content {
        return None;
    }
    Some(StemKind::Bus {
        ancestors,
        descendants,
    })
}

/// **总线源节点**集：有音频入边、能到达主总线、且自带片段的节点
fn bus_source_nodes(project: &YebanProjectV1) -> BTreeSet<EntityId> {
    let edges = project.routing_graph.audio_edges();
    let reach_master =
        yeban_model::RoutingGraph::reachable_reverse(&edges, project.master_bus_track_id);
    project
        .routing_graph
        .nodes
        .iter()
        .copied()
        .filter(|node| {
            *node != project.master_bus_track_id
                && reach_master.contains(node)
                && edges.iter().any(|&(_, destination)| destination == *node)
                && project
                    .tracks
                    .get(node)
                    .is_some_and(|track| !track.clips.is_empty())
        })
        .collect()
}

/// 把排队轨分成「真出 stem」与「跳过」两堆的**唯一**定义
/// （T-FIX-2020594，ISS-MYA0TSS5-FC55E8）：真实导出与 `dryRun` 预览共用，
/// ⛔ 预览不得只看排队结果——空轨 / 非源轨必须同样进 `skippedTracks`，
/// 否则预览会承诺永不落盘的幻影 stem。`source_nodes` 来自基线渲染
/// （真实导出）或同口径的轻量 `plan_basis`（预览）。
fn classify_stem_plan(
    project: &YebanProjectV1,
    queue: Vec<StemQueueEntry>,
    mut skipped: Vec<(usize, SkippedTrack)>,
    source_nodes: &BTreeSet<EntityId>,
) -> (Vec<(StemQueueEntry, StemKind)>, Vec<SkippedTrack>) {
    let mut planned = Vec::with_capacity(queue.len());
    for entry in queue {
        let kind = if source_nodes.contains(&entry.track_id) {
            Some(StemKind::Source)
        } else {
            bus_stem_kind(project, entry.track_id)
        };
        let Some(kind) = kind else {
            let track = project
                .tracks
                .get(&entry.track_id)
                .expect("轨来自同一份 tracks 遍历");
            let has_renderable_clip = track.clips.values().any(|placement| {
                if !project.placement_is_audible(placement) {
                    return false;
                }
                project
                    .clip_pool
                    .get(&placement.clip_id)
                    .is_some_and(|entry| match &entry.content {
                        yeban_model::ClipContent::Midi { notes } => !notes.is_empty(),
                        yeban_model::ClipContent::Audio { .. } => true,
                    })
            });
            if track.sampler.is_none() && !has_renderable_clip {
                let hint = (!track.clips.is_empty()).then(|| {
                    "这条轨的摆放全部静音，或引用的片段没有音符/音频事件（空片段），\
                     不产生任何可渲染源；先给片段写入内容或解除静音后再导出"
                        .to_owned()
                });
                skipped.push((
                    entry.order,
                    SkippedTrack {
                        track_id: entry.track_id,
                        name: entry.name.clone(),
                        reason: SkipReason::EmptyTrack,
                        hint,
                    },
                ));
                continue;
            }
            let hint = if project.routing_graph.nodes.contains(&entry.track_id) {
                "这条轨在 routing_graph.nodes 里，但没有通往主总线的可用边（无边或边已断开），\
                 因此不是渲染源节点。修法：用 yeban_edit_notes 的 connectRouting 建一条到主总线\
                 的边（普通音轨 edgeKind 用 TrackToBus，AuxReturn 用 BusToMaster）。"
                    .to_owned()
            } else {
                "这条轨不在 routing_graph.nodes 里，因此不是渲染源节点。修法：先用 \
                 yeban_edit_notes 的 addRoutingNode 把它加进路由图，再用 connectRouting 建一条\
                 到主总线的边（普通音轨 edgeKind 用 TrackToBus，AuxReturn 用 BusToMaster）。\
                 经 addTrack 新建的轨已自动接线，本情形针对未入图的存量轨。"
                    .to_owned()
            };
            skipped.push((
                entry.order,
                SkippedTrack {
                    track_id: entry.track_id,
                    name: entry.name.clone(),
                    reason: SkipReason::NotASourceNode,
                    hint: Some(hint),
                },
            ));
            continue;
        };
        planned.push((entry, kind));
    }
    skipped.sort_by_key(|(order, _)| *order);
    (planned, skipped.into_iter().map(|(_, row)| row).collect())
}

/// `dryRun` 预览计划：`(计划 stem 及落点, 跳过轨)`。
pub type StemPreviewPlan = (Vec<(StemQueueEntry, PathBuf)>, Vec<SkippedTrack>);

/// `dryRun` 预览的真实计划（T-FIX-2020594）：与真实导出同一基线工程、
/// 同一排队/编号、同一空轨/非源轨分类，只是用轻量 `plan_basis` 取
/// `source_nodes` 而不渲染 PCM。
pub fn preview_plan(
    project: &YebanProjectV1,
    request: &StemRequest,
) -> Result<StemPreviewPlan, Fault> {
    let basis_project = project_without_audition(project);
    let basis_request = stem_render_request(
        &basis_project,
        None,
        None,
        request.effective_sample_rate(project),
        None,
        request.start_tick,
        request.end_tick,
    );
    let basis = render::plan_basis(&basis_project, &basis_request)?;
    let source_nodes = basis.source_nodes.iter().copied().collect::<BTreeSet<_>>();
    let (queue, skipped) = stem_queue(project, request);
    let (planned, skipped) = classify_stem_plan(project, queue, skipped, &source_nodes);
    let planned = planned
        .into_iter()
        .map(|(entry, _kind)| {
            let path = request.out_dir.join(stem_file_name(
                entry.index,
                project.tracks.len(),
                &entry.name,
            ));
            (entry, path)
        })
        .collect();
    Ok((planned, skipped))
}

/// 分轨字节的去向：`None` = 全留内存；`Some(f)` = 每渲完一条立刻 `f(path, bytes)`。
type StemWriter<'a> = Option<&'a mut dyn FnMut(&Path, &[u8]) -> Result<store::Durability, Fault>>;

/// ⭐ 渲染整个批次（**只读**：`N + 1` 次 [`render::build`]，零字节落盘）。
pub fn export(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
) -> Result<StemBatch, Fault> {
    export_with_overwrite(project, project_path, request, now_ms, assets, false)
}

/// [`export`] 的显式 `overwrite` 入口（`overwrite=true` 允许覆盖已有分轨与清单）。
pub fn export_with_overwrite(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
    overwrite: bool,
) -> Result<StemBatch, Fault> {
    // T-FIX-2021333: the batch request echo must carry the effective
    // overwrite value even when a caller passes it beside the request.
    let mut request = request.clone();
    request.overwrite = overwrite;
    let request = &request;
    let all_existing: Vec<PathBuf> = if overwrite {
        let mut paths = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&request.out_dir) {
            for entry in entries.flatten() {
                paths.push(entry.path());
            }
        }
        paths
    } else {
        Vec::new()
    };
    let confirmed = overwrite.then_some(all_existing.as_slice());
    export_with_sink(
        project,
        project_path,
        request,
        now_ms,
        assets,
        None,
        None,
        &mut |_| {},
        confirmed,
    )
}

/// 一次分轨进度采样（T-FIX-936：流式落盘的检查点发出；与
#[derive(Clone, Debug)]
pub struct StemProgress {
    /// 已完成并落盘的分轨数（基线渲染刚结束、逐轨循环未起时为 `0`）。
    pub done: usize,
    /// 本批计划导出的分轨总数（分类完成后才知道；循环起时已定）。
    pub total: usize,
    /// 刚完成的那条分轨的轨名（`done == 0` 的起始采样为 `None`）。
    pub current: Option<String>,
    /// 当前轨已渲染的帧数（T-FIX-2016751：轨内进度；0 表示尚未进入渲染）。
    pub track_done: u64,
    /// 当前轨需要渲染的总帧数（`0` 表示未知/未开始）。
    pub track_total: u64,
}

impl StemProgress {
    /// 本批百分比（`-1` = 总数为 0，无从算起；与下载读数同一口径）。
    /// T-FIX-2020660：按真实渲染工作量计——全工程基准渲染是 N+1 次渲染
    /// 中的 1 次，逐轨各 1 次，轨内帧数折算当前轨份额；不再用与轨数无关
    /// 的固定准备份额。未全部完成前封顶 99%，100% 只在全部落盘后出现。
    #[must_use]
    pub fn percent(&self) -> i32 {
        if self.total == 0 {
            return -1;
        }
        if self.done >= self.total {
            return 100;
        }
        // 当前渲染的完成千分比（基准渲染或当前轨；未知总帧按 0）。
        let current_milli = if self.track_total > 0 {
            self.track_done
                .min(self.track_total)
                .saturating_mul(1000)
                .checked_div(self.track_total)
                .unwrap_or(0)
        } else {
            0
        };
        // 已完成工作量（千分之一次渲染）：基准渲染期间只有其自身份额；
        // 进入逐轨后基准已完成（1 次）+ 已落盘轨数 + 当前轨份额。
        // done>0 且无当前轨是取消/终局快照口径（2016184），同样按此计。
        let work_milli = if self.current.is_none() && self.done == 0 {
            current_milli
        } else {
            (1 + self.done as u64)
                .saturating_mul(1000)
                .saturating_add(current_milli)
        };
        let renders = (self.total as u64).saturating_add(1);
        let percent = work_milli
            .saturating_mul(100)
            .checked_div(renders.saturating_mul(1000))
            .unwrap_or(0);
        percent.min(99) as i32
    }

    /// 当前轨内的百分比（无当前轨/未知总帧时 `-1`）。
    #[must_use]
    pub fn track_percent(&self) -> i32 {
        if self.track_total == 0 {
            return -1;
        }
        self.track_done
            .min(self.track_total)
            .saturating_mul(100)
            .checked_div(self.track_total)
            .map_or(-1, |value| value as i32)
    }
}

/// ⭐ **流式落盘**：渲一条、写一条、立刻释放那条的字节。
pub fn export_streaming(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
) -> Result<StemBatch, Fault> {
    export_streaming_with_progress(project, project_path, request, now_ms, assets, &mut |_| {})
}

/// 带进度的流式落盘（T-FIX-936）。
pub fn export_streaming_with_progress(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
    progress: &mut (dyn FnMut(&StemProgress) + Send),
) -> Result<StemBatch, Fault> {
    export_streaming_with_progress_cancellable(
        project,
        project_path,
        request,
        now_ms,
        assets,
        None,
        progress,
        None,
    )
}

/// 在作用域内放行 GUI 用户显式选定的分轨输出目录（仍保留锁文件、活跃工程、
/// 符号链接、扩展名及目录逃逸检查；显式 `YEBAN_MCP_EXPORT_ROOT` 依然生效）。
pub fn with_user_picked_output_dir<R>(f: impl FnOnce() -> R) -> R {
    store::with_user_picked_output_dir(f)
}

/// T-FIX-2003176：带**取消令牌**的流式落盘。
/// T-FIX-2016182/2017111：`confirmed_overwrite_targets` 为用户已确认可覆盖的
/// 既有目标文件集（仅 GUI 可取消入口传 `Some`）；`None` = 不允许覆盖，
/// 既有目标一律 CONFLICT。实际既有目标不在确认集内时响亮拒绝，
/// ⛔ 不静默覆盖未列文件。
#[allow(clippy::too_many_arguments)]
pub fn export_streaming_with_progress_cancellable(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
    cancel: Option<&AtomicBool>,
    progress: &mut (dyn FnMut(&StemProgress) + Send),
    confirmed_overwrite_targets: Option<&[PathBuf]>,
) -> Result<StemBatch, Fault> {
    store::guard_directory_output(&request.out_dir, Some(project_path))?;
    enforce_windows_path_limit(&request.out_dir, request)?;
    std::fs::create_dir_all(&request.out_dir)
        .map_err(|error| super::error::from_io("创建分轨输出目录", &error))?;
    if cancel.is_some_and(|token| token.load(Ordering::SeqCst)) {
        let missing = missing_ids_for_cancel(project, request);
        return Ok(cancelled_batch(
            project,
            request,
            Vec::new(),
            Vec::new(),
            0,
            0,
            request.effective_sample_rate(project).hz(),
            missing,
            Vec::new(),
        ));
    }
    export_with_sink(
        project,
        project_path,
        request,
        now_ms,
        assets,
        Some(&mut |path, bytes| store::write_project_atomic_with_durability(path, bytes)),
        cancel,
        progress,
        confirmed_overwrite_targets,
    )
}

/// T-FIX-2003176：令牌是否已置位（`None` = 不可取消入口）。
fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|token| token.load(Ordering::SeqCst))
}

/// T-FIX-2016184：取消时缺失的轨（本次请求范围内的全部非主总线轨；
//  渲染中途取消时计划表尚未算出，用它与入口预检共用同一口径）。
fn missing_ids_for_cancel(project: &YebanProjectV1, request: &StemRequest) -> Vec<EntityId> {
    project
        .tracks
        .iter()
        .filter(|(id, _)| **id != project.master_bus_track_id)
        .filter(|(id, _)| {
            request
                .track_ids
                .as_ref()
                .is_none_or(|ids| ids.contains(id))
        })
        .map(|(id, _)| *id)
        .collect()
}

/// T-FIX-2003176：构造「用户取消」的批次结果（T-FIX-2016182：零提交——
/// 取消时本批无任何分轨落盘，调用方应传空 `stems` 与全部计划轨作 `missing`）。
#[allow(clippy::too_many_arguments)]
fn cancelled_batch(
    project: &YebanProjectV1,
    request: &StemRequest,
    stems: Vec<StemRow>,
    skipped: Vec<SkippedTrack>,
    renders: usize,
    basis_frames: u64,
    sample_rate: u32,
    missing_track_ids: Vec<EntityId>,
    durability_warnings: Vec<String>,
) -> StemBatch {
    let cancelled = true;
    StemBatch {
        request: request.clone(),
        stems,
        skipped,
        renders,
        basis_frames,
        sample_rate,
        streamed: true,
        durability_warnings,
        // T-FIX-2016253：取消时零提交，没有分轨落盘，stripWarning 为空。
        strip_warnings: Vec::new(),
        cancelled,
        missing_track_ids,
        plugins_executed: Vec::new(),
        plugins_not_executed: Vec::new(),
        headroom_disclosure: headroom_disclosure(project, None),
        render_range: preview_render_range(project, request).ok().flatten(),
        pending_disclosure: None,
        duration_source: "auto.lastNote",
        export_end_warning: None,
        sfz_warnings: Vec::new(),
        overwrite: false,
        // Cancelled batches commit nothing, so nothing was overwritten.
        overwritten_paths: Vec::new(),
        stale_stem_files: Vec::new(),
    }
}

/// T-FIX-2016182：丢弃本批全部暂存（取消/失败时调用；只删暂存，旧文件不受影响）。
fn discard_staged_temps(staged: &[(PathBuf, PathBuf)]) {
    for (temp, _) in staged {
        let _ = std::fs::remove_file(temp);
    }
}

/// T-FIX-2016182：提交本批暂存——先预检（暂存齐全、最终目标均非目录），
/// 再逐条 rename 暂存→最终并把行路径指向最终文件。
/// 预检失败：删全部暂存，返回 loud Err（本批零提交，旧文件未改动）。
/// 预检后 rename 失败（同文件系统下近不可能）：已 rename 的保留，
/// 剩余暂存删除，返回 loud Err。
fn commit_staged_temps(
    stems: &mut [StemRow],
    staged: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), Fault> {
    for (temp, final_path) in staged.iter() {
        if !temp.exists() {
            discard_staged_temps(staged);
            return Err(Fault::io_error(
                format!(
                    "分轨提交失败：暂存缺失 {}（本批未提交任何分轨，旧文件未改动）",
                    temp.display()
                ),
                json!({
                    "errorKind": "stemCommitFailed",
                    "missingTempPath": temp.display().to_string(),
                }),
            ));
        }
        if final_path
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir())
        {
            discard_staged_temps(staged);
            return Err(Fault::io_error(
                format!(
                    "分轨提交失败：目标已变为目录 {}（本批未提交任何分轨，旧文件未改动）",
                    final_path.display()
                ),
                json!({
                    "errorKind": "stemCommitFailed",
                    "targetPath": final_path.display().to_string(),
                }),
            ));
        }
    }
    for (index, ((temp, final_path), row)) in staged.iter().zip(stems.iter_mut()).enumerate() {
        if let Err(error) = std::fs::rename(temp, final_path) {
            for (rest_temp, _) in &staged[index..] {
                let _ = std::fs::remove_file(rest_temp);
            }
            return Err(super::error::from_io("提交分轨暂存", &error));
        }
        row.path = final_path.clone();
        row.artifact.path = final_path.clone();
    }
    staged.clear();
    Ok(())
}

/// [`export`] 与 [`export_streaming`] 的**唯一**实现（差别只在 `sink`）。
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
/// 单条分轨渲染结果：(序号, 轨 ID, 轨名, 文件名, 渲染产物或失败)。
type WaveStemResult = (
    usize,
    EntityId,
    String,
    String,
    Result<render::RenderArtifact, Fault>,
);

/// 并行分轨 worker panic 的 render fault 形态（T-FIX-2019682 F4）：
/// join 失败映射为与普通渲染失败同形的 `Fault`，不二次 panic。
fn stem_worker_panicked_fault(track_id: EntityId, name: &str) -> Fault {
    Fault::render_failed(
        // ISS-MXO2A2BH-B024E8 同批残留：MCP 面的 Fault 文案一律英文
        // （结构化字段 reason/trackId/trackName 才是客户端判据，文案只给人看）。
        format!(
            "Stem render worker exited unexpectedly (track {name}); this stem was not rendered"
        ),
        json!({
            "reason": "stemWorkerPanicked",
            "trackId": track_id.to_canonical_string(),
            "trackName": name,
        }),
    )
}

/// 分轨导出主流程。9 个参数均为调用点直传的独立输入（工程、请求、写盘、取消、进度）；
/// 拆包会多一层无收益的转发，故此处保留原签名。
#[allow(clippy::too_many_arguments)]
fn export_with_sink(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
    mut sink: StemWriter<'_>,
    cancel: Option<&AtomicBool>,
    progress: &mut (dyn FnMut(&StemProgress) + Send),
    confirmed_overwrite_targets: Option<&[PathBuf]>,
) -> Result<StemBatch, Fault> {
    let _has_progress_sink = sink.is_some();
    store::guard_directory_output(&request.out_dir, Some(project_path))?;
    enforce_windows_path_limit(&request.out_dir, request)?;
    if let Some(ids) = &request.track_ids {
        let unknown = ids
            .iter()
            .filter(|id| !project.tracks.contains_key(id))
            .map(|id| id.to_canonical_string())
            .collect::<Vec<_>>();
        if !unknown.is_empty() {
            return Err(Fault::track_not_found(
                "`trackIds` 里有工程中不存在的音轨",
                json!({
                    "unknownTrackIds": unknown,
                    "knownTrackIds": project
                        .tracks
                        .keys()
                        .map(|id| id.to_canonical_string())
                        .collect::<Vec<_>>(),
                }),
            ));
        }
    }
    let (queue, skipped) = stem_queue(project, request);
    let total_hint = queue.len();
    // T-FIX-2016751：渲染线程要上报轨内帧数；`FnMut` 回调用互斥量串行化，
    // 避免并行波次同时重入调用方回调。基线预渲染也走同一写点，前 2 秒不再
    // 一直停在 0%。
    let progress = std::sync::Mutex::new(progress);
    let emit_progress = |sample: &StemProgress| {
        if let Ok(mut callback) = progress.lock() {
            (**callback)(sample);
        }
    };
    emit_progress(&StemProgress {
        done: 0,
        total: total_hint,
        current: None,
        track_done: 0,
        track_total: 0,
    });
    let basis_project = project_without_audition(project);
    let basis_request = stem_render_request(
        &basis_project,
        None,
        None,
        request.effective_sample_rate(project),
        None,
        request.start_tick,
        request.end_tick,
    );
    let baseline_progress = |track_done: u64, track_total: u64| {
        emit_progress(&StemProgress {
            done: 0,
            total: total_hint,
            current: None,
            track_done,
            track_total,
        });
    };
    // T-FIX-2016184：基线渲染本身就是一次全工程渲染，取消令牌须在渲染块
    // 内生效；否则取消要等整条基线渲完才停。取消时零提交（计划表尚未算出，
    // 缺失按请求范围计）。
    let basis = match render::build_cancellable_with_progress(
        &basis_project,
        project_path,
        &basis_request,
        now_ms,
        assets,
        cancel,
        Some(&baseline_progress),
    ) {
        Ok(basis) => basis,
        Err(fault) if fault.is_render_cancelled() => {
            return Ok(cancelled_batch(
                project,
                request,
                Vec::new(),
                Vec::new(),
                0,
                0,
                request.effective_sample_rate(project).hz(),
                missing_ids_for_cancel(project, request),
                Vec::new(),
            ));
        }
        Err(fault) => return Err(fault),
    };
    // The basis render itself resolves and validates the tick range against the
    // real render window (same shared resolver as `render_master`), so its
    // `render_range` is the single authoritative disclosure for every stem and
    // the manifest (no second `plan_basis` guess that can drift on note tails).
    let resolved_range = basis.render_range;
    let source_nodes = basis.source_nodes.iter().copied().collect::<BTreeSet<_>>();
    let content_bus_nodes = bus_source_nodes(project);
    // T-FIX-2020594: classification is shared with the dryRun preview
    // (classify_stem_plan) so the preview is the real plan.
    let (classified, skipped) = classify_stem_plan(project, queue, skipped, &source_nodes);
    let mut planned: Vec<(EntityId, String, String, PathBuf, StemKind)> = classified
        .into_iter()
        .map(|(entry, kind)| {
            let file_name = stem_file_name(entry.index, project.tracks.len(), &entry.name);
            (entry.track_id, entry.name, file_name, PathBuf::new(), kind)
        })
        .collect();
    let mut stem_targets = Vec::with_capacity(planned.len());
    for (_, _, file_name, path, _) in &mut planned {
        *path = request.out_dir.join(&file_name);
        let within_out_dir = path
            .strip_prefix(&request.out_dir)
            .ok()
            .is_some_and(|tail| tail.components().count() == 1 && tail.file_name().is_some());
        if !within_out_dir {
            return Err(
                fault_json!(invalid_param, format!("分轨文件名逃出了 outDir: {}", path.display()), "rule": "stemFileEscapedOutDir",
                    "outputPath": path.display().to_string(),
                    "outDir": request.out_dir.display().to_string(),),
            );
        }
        enforce_windows_path_limit(path, request)?;
        store::guard_file_output(path, Some(project_path), "wav")?;
        stem_targets.push(path.clone());
    }
    // T-FIX-2016182/2017111：覆盖确认按文件集核对——实际既有目标必须逐一在
    // 确认清单内，清单外目标响亮拒绝（⛔ 不静默覆盖未列文件）；确认清单可为
    // 超集（排队轨中后续被剔除的空轨/非源轨文件不会被写），多列安全、漏列拒绝。
    // 无确认清单（None）时既有目标一律冲突。确认通过后走暂存+原子提交。
    let conflicting_targets = existing_stem_targets(&stem_targets);
    let manifest_path = request.out_dir.join(STEMS_MANIFEST_FILE_NAME);
    enforce_windows_path_limit(&manifest_path, request)?;
    let overwrite = confirmed_overwrite_targets.is_some();
    let manifest_existed = manifest_path.symlink_metadata().is_ok();
    let stale_stem_files = if overwrite {
        stale_stem_files(&request.out_dir, &stem_targets)
    } else {
        Vec::new()
    };
    let mut unconfirmed_targets: Vec<PathBuf> = match confirmed_overwrite_targets {
        Some(confirmed) => conflicting_targets
            .iter()
            .filter(|path| !confirmed.contains(path))
            .cloned()
            .collect(),
        None => conflicting_targets.clone(),
    };
    // ISS-MXX4R3W4：wav 与 manifest 同时已存在时，冲突回执必须一并列出两者。
    let manifest_conflict = manifest_existed
        && confirmed_overwrite_targets.is_none_or(|confirmed| !confirmed.contains(&manifest_path));
    if manifest_conflict {
        unconfirmed_targets.push(manifest_path.clone());
    }
    if !unconfirmed_targets.is_empty() {
        let why = if confirmed_overwrite_targets.is_some() {
            "目标文件已存在且未在覆盖确认清单内"
        } else {
            "目标文件已存在"
        };
        return Err(collisions_fault(&unconfirmed_targets, why));
    }
    store::guard_file_output(&manifest_path, Some(project_path), "json")?;
    // T-FIX-2021333: preflight passed, so every pre-existing target here
    // is confirmed for replacement; record exactly those paths (stem
    // WAVs plus a pre-existing manifest) for response/manifest disclosure.
    let mut overwritten_paths = existing_stem_targets(&stem_targets);
    if manifest_path.symlink_metadata().is_ok() {
        overwritten_paths.push(manifest_path.clone());
    }
    let planned_ids = planned
        .iter()
        .map(|(track_id, _, _, _, _)| *track_id)
        .collect::<Vec<_>>();
    // T-FIX-2016253：计划导出轨的通道条忽略警告（只算计划轨；取消路径不用它，
    // `cancelled_batch` 的 stripWarning 为空）。
    let strip_warnings = strip_warnings_for_project(project, &planned_ids);
    if is_cancelled(cancel) {
        return Ok(cancelled_batch(
            project,
            request,
            Vec::new(),
            skipped,
            1,
            basis.frames,
            request.effective_sample_rate(project).hz(),
            planned_ids,
            Vec::new(),
        ));
    }
    let mut stems = Vec::with_capacity(planned.len());
    let mut durability_warnings: Vec<String> = Vec::new();
    let mut renders = 1_usize;
    let mut seen_hashes: BTreeMap<String, EntityId> = BTreeMap::new();
    // T-FIX-2016182：本批暂存的批次 id（全批共用）与已暂存的
    // （暂存路径，最终路径）对；取消/失败时删暂存，成功时逐条提交。
    let batch_id = EntityId::new().to_canonical_string();
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(planned.len());
    let total = planned.len();
    /// 零拷贝 `Sync` 资产池视图：在主线程上按工程引用的资产哈希一次性借出 `&[u8]`，
    /// 使有界多轨并行渲染无需给 `AssetStore` trait 加 `Sync` 约束。
    struct ScopedAssetStore<'a>(BTreeMap<yeban_model::AssetHash, &'a [u8]>);

    impl render::AssetStore for ScopedAssetStore<'_> {
        fn asset(&self, hash: &yeban_model::AssetHash) -> Option<&[u8]> {
            self.0.get(hash).copied()
        }
    }

    let mut scoped_assets_map: BTreeMap<yeban_model::AssetHash, &[u8]> = BTreeMap::new();
    let mut insert_if_present = |hash: &yeban_model::AssetHash| {
        if !scoped_assets_map.contains_key(hash)
            && let Some(bytes) = assets.asset(hash)
        {
            scoped_assets_map.insert(hash.clone(), bytes);
        }
    };
    for hash in project.assets.keys() {
        insert_if_present(hash);
    }
    for entry in project.clip_pool.values() {
        if let yeban_model::ClipContent::Audio { asset, .. } = &entry.content {
            insert_if_present(asset);
        }
    }
    for track in project.tracks.values() {
        for device in &track.devices {
            for param in &device.params {
                if let Some(raw) = param.unit.as_deref()
                    && let Ok(hash) = yeban_model::AssetHash::parse(raw)
                {
                    insert_if_present(&hash);
                }
            }
        }
        if let Some(sampler) = &track.sampler
            && let Ok(hash) = yeban_model::AssetHash::parse(&sampler.path)
        {
            insert_if_present(&hash);
        }
    }
    // `setTrackSampler` stores the SFZ path. Save embeds those bytes under
    // `embedded_samples` (path → CAS hash). Those hashes live in the session
    // pool and `yeban_render_master` reads them from there; stem export must
    // copy the same hashes into the scoped pool used by per-track renders.
    for hash_text in project.embedded_samples.values() {
        if let Ok(hash) = yeban_model::AssetHash::parse(hash_text) {
            insert_if_present(&hash);
        }
    }
    let scoped_assets = ScopedAssetStore(scoped_assets_map);

    // T2-1：有界多轨波次并行渲染（最多 4 线程并发，按原轨序确定性汇总、去重与落盘）。
    // 每波次内存峰值有界（<= max_workers 条 WAV 缓冲），落盘后立即释放 `artifact.bytes`；
    // 取消/报错时同样遵守 T-FIX-2016182 零提交约定（清理全部暂存，旧文件不动）。
    // Bounded parallel stem rendering (up to 8 workers, deterministic join order).
    // Previously `total <= 8 && has_progress_sink` forced serial execution for GUI exports.
    let max_workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .clamp(1, 8)
        .min(total.max(1));
    let inner_threads = (max_workers > 1).then_some(1);
    let completed_stems = std::sync::atomic::AtomicUsize::new(0);
    let worker_frames: Vec<(std::sync::atomic::AtomicU64, std::sync::atomic::AtomicU64)> = (0
        ..max_workers)
        .map(|_| {
            (
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
            )
        })
        .collect();
    let progress_hwm = std::sync::Mutex::new((0usize, 0u64));
    let report_monotonic_progress =
        |worker_idx: usize, current: Option<String>, track_done: u64, track_total: u64| {
            if let Some((slot_done, slot_total)) = worker_frames.get(worker_idx) {
                slot_done.store(track_done, std::sync::atomic::Ordering::Relaxed);
                slot_total.store(track_total, std::sync::atomic::Ordering::Relaxed);
            }
            let done = completed_stems
                .load(std::sync::atomic::Ordering::Relaxed)
                .min(total);
            let active_done = worker_frames
                .iter()
                .map(|(d, _)| d.load(std::sync::atomic::Ordering::Relaxed))
                .max()
                .unwrap_or(0);
            let active_total = worker_frames
                .iter()
                .map(|(_, t)| t.load(std::sync::atomic::Ordering::Relaxed))
                .max()
                .unwrap_or(0);
            let mut hwm = progress_hwm.lock().unwrap_or_else(|e| e.into_inner());
            let (mono_done, mono_track_done) = if done > hwm.0 {
                hwm.0 = done;
                hwm.1 = 0;
                (done, 0)
            } else {
                let best_track = active_done.max(hwm.1);
                hwm.1 = best_track;
                (hwm.0, best_track)
            };
            // Keep the high-water-mark lock across `emit_progress` so concurrent
            // workers can never deliver an older progress snapshot after a newer one.
            emit_progress(&StemProgress {
                done: mono_done,
                total,
                current,
                track_done: mono_track_done,
                track_total: active_total.max(mono_track_done),
            });
            drop(hwm);
        };
    let render_single_stem = |worker_idx: usize,
                              _position: usize,
                              track_id: EntityId,
                              name: String,
                              path: PathBuf,
                              kind: &StemKind| {
        let mut stem_project = project_without_audition(project);
        let sidechain_sources: BTreeSet<EntityId> = stem_project
            .routing_graph
            .edges
            .values()
            .filter(|e| {
                e.kind == RoutingKind::Sidechain
                    && match kind {
                        StemKind::Source => e.destination_node == track_id,
                        StemKind::Bus { ancestors, .. } => ancestors.contains(&e.destination_node),
                    }
            })
            .map(|e| e.source_node)
            .collect();
        let relevant_tracks = stem_relevant_track_ids(project, track_id, kind, &sidechain_sources);
        match kind {
            StemKind::Source => {
                for &node in &source_nodes {
                    if node == track_id {
                        continue;
                    }
                    if sidechain_sources.contains(&node) {
                        // Ghost sidechain key source: keep audible for detector tap,
                        // strip its outgoing non-sidechain edges so it never leaks into the stem.
                        if let Some(track) = stem_project.tracks.get_mut(&node) {
                            track.mute = false;
                        }
                        stem_project.routing_graph.edges.retain(|_, e| {
                            e.source_node != node || e.kind == RoutingKind::Sidechain
                        });
                        continue;
                    }
                    if let Some(track) = stem_project.tracks.get_mut(&node) {
                        track.mute = true;
                        track.sampler = None;
                    }
                }
            }
            StemKind::Bus {
                ancestors,
                descendants,
            } => {
                for &node in &source_nodes {
                    if ancestors.contains(&node) {
                        continue;
                    }
                    if sidechain_sources.contains(&node) {
                        if let Some(track) = stem_project.tracks.get_mut(&node) {
                            track.mute = false;
                        }
                        continue;
                    }
                    if let Some(track) = stem_project.tracks.get_mut(&node) {
                        track.mute = true;
                        track.sampler = None;
                    }
                }
                for &node in &content_bus_nodes {
                    if ancestors.contains(&node) || sidechain_sources.contains(&node) {
                        continue;
                    }
                    if let Some(track) = stem_project.tracks.get_mut(&node) {
                        track.clips.clear();
                        track.sampler = None;
                    }
                }
                let flow: BTreeSet<EntityId> = ancestors.union(descendants).copied().collect();
                stem_project.routing_graph.edges.retain(|_, edge| {
                    if edge.kind == RoutingKind::Sidechain {
                        return ancestors.contains(&edge.destination_node);
                    }
                    if sidechain_sources.contains(&edge.source_node)
                        && !ancestors.contains(&edge.source_node)
                    {
                        return false;
                    }
                    let (source, destination) = (edge.source_node, edge.destination_node);
                    if !flow.contains(&source) || !flow.contains(&destination) {
                        return false;
                    }
                    !(ancestors.contains(&source)
                        && descendants.contains(&destination)
                        && source != track_id
                        && destination != track_id)
                });
            }
        }
        for (&node, track) in stem_project.tracks.iter_mut() {
            if !relevant_tracks.contains(&node) {
                track.devices.clear();
            }
        }
        // Pin the per-stem total window to the resolved range end so a short
        // stem (or a clamped tail) cannot silently shrink or shift the range.
        let (stem_frames, stem_end_tick) = match resolved_range {
            Some(range) => (
                Some(range.end_frame),
                if range.clamped_frames() > 0 {
                    None
                } else {
                    request.end_tick
                },
            ),
            None => (Some(basis.frames), None),
        };
        let stem_request = stem_render_request(
            &stem_project,
            stem_frames,
            Some(path),
            request.effective_sample_rate(project),
            inner_threads,
            request.start_tick,
            stem_end_tick,
        );
        let track_name = name;
        let track_progress = move |track_done: u64, track_total: u64| {
            report_monotonic_progress(
                worker_idx,
                Some(track_name.clone()),
                track_done,
                track_total,
            );
        };
        let result = render::build_cancellable_with_progress(
            &stem_project,
            project_path,
            &stem_request,
            now_ms,
            &scoped_assets,
            cancel,
            Some(&track_progress),
        );
        if let Some((slot_done, slot_total)) = worker_frames.get(worker_idx) {
            slot_done.store(0, std::sync::atomic::Ordering::Relaxed);
            slot_total.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        result
    };
    let all_results: BTreeMap<usize, WaveStemResult> = if !planned.is_empty() {
        if is_cancelled(cancel) {
            discard_staged_temps(&staged);
            return Ok(cancelled_batch(
                project,
                request,
                Vec::new(),
                skipped,
                renders,
                basis.frames,
                request.effective_sample_rate(project).hz(),
                planned_ids.clone(),
                durability_warnings,
            ));
        }
        report_monotonic_progress(0, Some(planned[0].1.clone()), 0, 0);
        if max_workers == 1 || planned.len() == 1 {
            let mut ordered = BTreeMap::new();
            for (position, (track_id, name, file_name, path, kind)) in
                planned.into_iter().enumerate()
            {
                if is_cancelled(cancel) {
                    discard_staged_temps(&staged);
                    return Ok(cancelled_batch(
                        project,
                        request,
                        Vec::new(),
                        skipped,
                        renders,
                        basis.frames,
                        request.effective_sample_rate(project).hz(),
                        planned_ids.clone(),
                        durability_warnings,
                    ));
                }
                let rendered = render_single_stem(0, position, track_id, name.clone(), path, &kind);
                let is_ok = rendered.is_ok();
                ordered.insert(position, (position, track_id, name, file_name, rendered));
                if is_ok {
                    completed_stems.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
            ordered
        } else {
            let next_idx = std::sync::atomic::AtomicUsize::new(0);
            let abort = std::sync::atomic::AtomicBool::new(false);
            let results: std::sync::Mutex<BTreeMap<usize, WaveStemResult>> =
                std::sync::Mutex::new(BTreeMap::new());
            let planned_ref = &planned;
            let render_ref = &render_single_stem;
            let completed_ref = &completed_stems;
            let report_ref = &report_monotonic_progress;
            std::thread::scope(|scope| {
                let handles: Vec<_> = (0..max_workers)
                    .map(|worker_idx| {
                        let next_idx = &next_idx;
                        let abort = &abort;
                        let results = &results;
                        scope.spawn(move || {
                            loop {
                                if is_cancelled(cancel)
                                    || abort.load(std::sync::atomic::Ordering::Acquire)
                                {
                                    break;
                                }
                                let position =
                                    next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some((track_id, name, file_name, path, kind)) =
                                    planned_ref.get(position).cloned()
                                else {
                                    break;
                                };
                                let meta_name = name.clone();
                                let meta_file = file_name.clone();
                                let outcome =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        render_ref(
                                            worker_idx, position, track_id, name, path, &kind,
                                        )
                                    }));
                                let rendered = match outcome {
                                    Ok(r) => r,
                                    Err(_) => {
                                        abort.store(true, std::sync::atomic::Ordering::Release);
                                        Err(stem_worker_panicked_fault(track_id, &meta_name))
                                    }
                                };
                                if let Err(ref fault) = rendered
                                    && !fault.is_render_cancelled()
                                {
                                    abort.store(true, std::sync::atomic::Ordering::Release);
                                }
                                let is_ok = rendered.is_ok();
                                results.lock().unwrap_or_else(|e| e.into_inner()).insert(
                                    position,
                                    (position, track_id, meta_name.clone(), meta_file, rendered),
                                );
                                if is_ok {
                                    completed_ref
                                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    report_ref(worker_idx, Some(meta_name), 0, 0);
                                }
                            }
                        })
                    })
                    .collect();
                for handle in handles {
                    let _ = handle.join();
                }
            });
            results.into_inner().unwrap_or_else(|e| e.into_inner())
        }
    } else {
        BTreeMap::new()
    };
    let wave_results: Vec<WaveStemResult> = all_results.into_values().collect();
    if true {
        for (position, track_id, name, file_name, rendered) in wave_results {
            let artifact = match rendered {
                Ok(artifact) => artifact,
                Err(fault) if fault.is_render_cancelled() => {
                    discard_staged_temps(&staged);
                    return Ok(cancelled_batch(
                        project,
                        request,
                        Vec::new(),
                        skipped,
                        renders,
                        basis.frames,
                        request.effective_sample_rate(project).hz(),
                        planned_ids.clone(),
                        durability_warnings,
                    ));
                }
                Err(fault) => {
                    discard_staged_temps(&staged);
                    return Err(fault);
                }
            };
            renders = renders.saturating_add(1);
            if is_cancelled(cancel) {
                discard_staged_temps(&staged);
                return Ok(cancelled_batch(
                    project,
                    request,
                    Vec::new(),
                    skipped,
                    renders,
                    basis.frames,
                    request.effective_sample_rate(project).hz(),
                    planned_ids.clone(),
                    durability_warnings,
                ));
            }
            let source = project
                .tracks
                .get(&track_id)
                .expect("轨来自同一份 tracks 遍历");
            let mut row = StemRow {
                track_id,
                name,
                file_name,
                path: artifact.path.clone(),
                source_mute: source.mute,
                source_solo: source.solo,
                source_frozen: source.is_frozen(),
                audio_clips_rendered: artifact.audio_clips,
                audio_clips_skipped: artifact.audio_clips_unrendered,
                bytes_len: artifact.bytes.len(),
                track_kind: source.kind,
                duplicate_of: None,
                artifact,
            };
            let duplicate_of = seen_hashes.get(&row.artifact.sha256).copied();
            if duplicate_of.is_none() {
                seen_hashes.insert(row.artifact.sha256.clone(), track_id);
            }
            row.duplicate_of = duplicate_of;
            if let Some(write) = sink.as_mut() {
                let temp_path = request.out_dir.join(format!(
                    ".{}{}{batch_id}",
                    row.file_name,
                    store::TEMP_INFIX,
                ));
                match (**write)(&temp_path, &row.artifact.bytes) {
                    Ok(durability) => {
                        if let Some(warning) = durability.warning() {
                            push_durability_warning(&mut durability_warnings, warning);
                        }
                        staged.push((temp_path, row.path.clone()));
                    }
                    Err(fault) => {
                        discard_staged_temps(&staged);
                        let remaining = planned_ids.clone();
                        write_partial_manifest_on_write_failure(
                            request,
                            &[],
                            &skipped,
                            renders,
                            basis.frames,
                            request.effective_sample_rate(project).hz(),
                            &remaining,
                            &durability_warnings,
                            &strip_warnings,
                        );
                        return Err(write_failed(
                            request,
                            &[],
                            &row,
                            &remaining,
                            renders,
                            basis.frames,
                            request.effective_sample_rate(project).hz(),
                            &fault,
                            &temp_path,
                            position + 1,
                            &durability_warnings,
                            &strip_warnings,
                        ));
                    }
                }
                row.artifact.bytes = Vec::new();
            }
            report_monotonic_progress(0, Some(row.name.clone()), 0, 0);
            stems.push(row);
        }
    }
    // T-FIX-2016182：流式落盘时提交本批暂存——预检通过后逐条 rename 暂存→
    // 最终并把行路径指向最终文件；非流式（`sink` 为 `None`）无暂存可提交。
    if sink.is_some() {
        commit_staged_temps(&mut stems, &mut staged)?;
    }
    let cancelled = is_cancelled(cancel) && stems.len() < total;
    let missing_track_ids = if cancelled {
        planned_ids.into_iter().skip(stems.len()).collect()
    } else {
        Vec::new()
    };
    let mut plugins_executed: BTreeSet<String> = BTreeSet::new();
    let mut plugins_not_executed: BTreeSet<String> = BTreeSet::new();
    plugins_executed.extend(basis.plugins_executed.iter().cloned());
    plugins_not_executed.extend(basis.plugins_not_executed.iter().cloned());
    for row in &stems {
        plugins_executed.extend(row.artifact.plugins_executed.iter().cloned());
        plugins_not_executed.extend(row.artifact.plugins_not_executed.iter().cloned());
    }
    if let Some(master) = project.tracks.get(&project.master_bus_track_id) {
        plugins_not_executed.extend(yeban_render::plugin_hosting::unexecuted_master_bus_labels(
            master,
        ));
    }
    // T-FIX-2021333: only claim paths this batch actually replaces --
    // completed stems, plus the manifest unless a zero-commit cancel
    // leaves the old manifest untouched.
    let manifest_path = request.out_dir.join(STEMS_MANIFEST_FILE_NAME);
    let overwritten_paths: Vec<PathBuf> = overwritten_paths
        .into_iter()
        .filter(|path| {
            stems.iter().any(|row| &row.path == path)
                || (path == &manifest_path && !(cancelled && stems.is_empty()))
        })
        .collect();
    Ok(StemBatch {
        request: request.clone(),
        stems,
        skipped,
        renders,
        basis_frames: basis.frames,
        sample_rate: request.effective_sample_rate(project).hz(),
        streamed: sink.is_some(),
        durability_warnings,
        strip_warnings,
        cancelled,
        missing_track_ids,
        plugins_executed: plugins_executed.into_iter().collect(),
        plugins_not_executed: plugins_not_executed.into_iter().collect(),
        headroom_disclosure: headroom_disclosure(project, basis.headroom_calibration.as_ref()),
        render_range: resolved_range,
        pending_disclosure: None,
        duration_source: basis.duration_source,
        export_end_warning: basis
            .warnings
            .iter()
            .find(|warning| {
                warning["code"]
                    .as_str()
                    .is_some_and(|code| code.starts_with("exportEnd"))
            })
            .cloned(),
        sfz_warnings: basis
            .warnings
            .iter()
            .filter(|warning| warning["code"].as_str() == Some("sfzParserWarning"))
            .cloned()
            .collect(),
        overwrite,
        overwritten_paths,
        stale_stem_files,
    })
}

/// ⭐ 逐条原子落盘（唯一的副作用点，D5）。
pub fn write_manifest(batch: &StemBatch) -> Result<PathBuf, Fault> {
    write_manifest_with_durability(batch, &[]).map(|(path, _)| path)
}

/// [`write_manifest`] 的带持久化读数版（T-FIX-691）。
pub fn write_manifest_with_durability(
    batch: &StemBatch,
    durability_warnings: &[String],
) -> Result<(PathBuf, Option<String>), Fault> {
    write_manifest_with_durability_with_cleanup(batch, durability_warnings)
        .map(|(path, warning, _)| (path, warning))
}

/// [`write_manifest_with_durability`] 的 T-FIX-2020771 版本：先清理上次
/// manifest 登记、本次不再产出的旧分轨，并把清理读数一并交给调用方披露。
pub fn write_manifest_with_durability_with_cleanup(
    batch: &StemBatch,
    durability_warnings: &[String],
) -> Result<(PathBuf, Option<String>, Option<StaleStemCleanup>), Fault> {
    let path = batch.manifest_path();
    // T-FIX-2016182：取消且零提交时不写 manifest——旧 manifest 与旧分轨
    // 一并保持逐字节不变，与“旧文件未改动”文案一致。
    if batch.cancelled && batch.stems.is_empty() {
        return Ok((path, None, None));
    }
    let stale_cleanup = reconcile_stale_stems(batch);
    let mut text = serde_json::to_string_pretty(&batch.manifest_value_with_cleanup(
        &batch.stems,
        durability_warnings,
        stale_cleanup.as_ref(),
    ))
    .map_err(|error| {
        super::error::from_io(
            "序列化分轨 manifest",
            &std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        )
    })?;
    text.push('\n');
    let durability = store::write_project_atomic_with_durability(&path, text.as_bytes())
        .map_err(|fault| manifest_failed(batch, &fault, durability_warnings))?;
    Ok((path, durability.warning().map(str::to_owned), stale_cleanup))
}

/// manifest 落盘失败的**部分成功回执**（T-FIX-501）。
fn manifest_failed(batch: &StemBatch, fault: &Fault, durability_warnings: &[String]) -> Fault {
    let (failed_code, failed_reason, inner_data) = match fault {
        Fault::Domain {
            code,
            message,
            data,
        } => (*code, message.clone(), data.clone()),
        Fault::Impl { error } => (ErrorCode::IoError, error.message.clone(), None),
    };
    let completed: Vec<&StemRow> = batch.stems.iter().filter(|row| row.path.exists()).collect();
    let manifest_path = batch.manifest_path();
    let mut data = Map::new();
    data.insert("errorKind".to_owned(), json!("stemManifestWriteFailed"));
    data.insert(
        "manifestPath".to_owned(),
        json!(manifest_path.display().to_string()),
    );
    data.insert("failedReason".to_owned(), json!(failed_reason));
    if let Some(inner) = inner_data {
        data.insert("failedData".to_owned(), inner);
    }
    data.insert(
        "completedStems".to_owned(),
        Value::Array(completed.iter().map(|row| row.to_value()).collect()),
    );
    data.insert(
        "resumeFrom".to_owned(),
        json!({
            "outDir": batch.request.out_dir.display().to_string(),
            "manifestPath": manifest_path.display().to_string(),
            "action": "rewriteManifestOnly",
            "trackIds": batch
                .stems
                .iter()
                .map(|row| row.track_id.to_canonical_string())
                .collect::<Vec<_>>(),
        }),
    );
    data.insert("partial".to_owned(), json!(true));
    data.insert(
        "writtenBeforeFailure".to_owned(),
        json!(completed.iter().map(|row| row.bytes_len).sum::<usize>()),
    );
    data.insert(
        "rollback".to_owned(),
        json!("none: 已落盘的分轨不会被删除 (删用户盘上的文件比留一份如实的 completedStems 危险)"),
    );
    data.insert(
        "stemsBasis".to_owned(),
        stems_basis_value(batch.renders, batch.basis_frames, batch.sample_rate),
    );
    let message = if completed.is_empty() {
        format!(
            "分轨 manifest 落盘失败 ({}): {failed_reason} — 本次没有分轨落在盘上, 整批需重跑",
            manifest_path.display()
        )
    } else {
        format!(
            "分轨 manifest 落盘失败 ({}): {failed_reason} — 但 {} 条分轨已完整落盘、可直接使用; \
             只需补写 manifest (resumeFrom.action=rewriteManifestOnly), ⛔ 不必重跑渲染",
            manifest_path.display(),
            completed.len()
        )
    };
    let mut data = Value::Object(data);
    insert_durability_warnings(&mut data, durability_warnings);
    let completed_ids: BTreeSet<EntityId> = completed.iter().map(|row| row.track_id).collect();
    insert_strip_warnings(
        &mut data,
        &strip_warnings_for_ids(&batch.strip_warnings, &completed_ids),
    );
    Fault::domain_with_data(failed_code, message, data)
}

/// ⭐ 逐条原子落盘（唯一的副作用点，D5）。
pub fn write(batch: &StemBatch) -> Result<Value, Fault> {
    store::guard_directory_output(&batch.request.out_dir, None)?;
    for row in &batch.stems {
        store::guard_file_output(&row.path, None, "wav")?;
    }
    store::guard_file_output(&batch.manifest_path(), None, "json")?;
    if batch.streamed {
        let (_path, manifest_warning, stale_cleanup) =
            write_manifest_with_durability_with_cleanup(batch, &batch.durability_warnings)?;
        let mut warnings = batch.durability_warnings.clone();
        if let Some(warning) = manifest_warning.as_deref() {
            push_durability_warning(&mut warnings, warning);
        }
        return Ok(batch.response_data_with_cleanup(
            &batch.stems,
            &warnings,
            stale_cleanup.as_ref(),
        ));
    }
    std::fs::create_dir_all(&batch.request.out_dir)
        .map_err(|error| super::error::from_io("创建分轨输出目录", &error))?;
    let mut warnings: Vec<String> = Vec::new();
    for (position, row) in batch.stems.iter().enumerate() {
        match store::write_project_atomic_with_durability(&row.path, &row.artifact.bytes) {
            Ok(durability) => {
                if let Some(warning) = durability.warning() {
                    push_durability_warning(&mut warnings, warning);
                }
            }
            Err(fault) => {
                let remaining = batch.stems[position..]
                    .iter()
                    .map(|row| row.track_id)
                    .collect::<Vec<_>>();
                write_partial_manifest_on_write_failure(
                    &batch.request,
                    &batch.stems[..position],
                    &batch.skipped,
                    batch.renders,
                    batch.basis_frames,
                    batch.sample_rate,
                    &remaining,
                    &warnings,
                    &batch.strip_warnings,
                );
                // T-FIX-2016182：非流式 `write` 直接写最终文件，无暂存；
                // 失败路径即最终路径（保持旧 orphaned 语义），位置沿用旧口径。
                return Err(write_failed(
                    &batch.request,
                    &batch.stems[..position],
                    row,
                    &remaining,
                    batch.renders,
                    batch.basis_frames,
                    batch.sample_rate,
                    &fault,
                    &row.path,
                    position + 1,
                    &warnings,
                    &batch.strip_warnings,
                ));
            }
        }
    }
    let (_path, manifest_warning, stale_cleanup) =
        write_manifest_with_durability_with_cleanup(batch, &warnings)?;
    if let Some(warning) = manifest_warning.as_deref() {
        push_durability_warning(&mut warnings, warning);
    }
    Ok(batch.response_data_with_cleanup(&batch.stems, &warnings, stale_cleanup.as_ref()))
}

/// T-FIX-2003176：写盘失败时尽力写一份**部分成功 manifest**。
#[allow(clippy::too_many_arguments)]
fn write_partial_manifest_on_write_failure(
    request: &StemRequest,
    completed: &[StemRow],
    skipped: &[SkippedTrack],
    renders: usize,
    basis_frames: u64,
    sample_rate: u32,
    remaining: &[EntityId],
    durability_warnings: &[String],
    strip_warnings: &[StripWarning],
) {
    // T-FIX-2016182：零提交写失败同样不覆盖旧 manifest。
    if completed.is_empty() {
        return;
    }
    let missing = remaining
        .iter()
        .map(EntityId::to_canonical_string)
        .collect::<Vec<_>>();
    let mut value = json!({
        "format": STEMS_MANIFEST_FORMAT,
        "version": STEMS_MANIFEST_VERSION,
        "outputDir": request.out_dir.display().to_string(),
        "manifestFileName": STEMS_MANIFEST_FILE_NAME,
        "request": request.to_value(),
        "stemCount": completed.len(),
        "bytesTotal": completed.iter().map(|row| row.bytes_len).sum::<usize>(),
        "partial": true,
        "auditionStateIgnored": true,
        "stemsBasis": stems_basis_value(renders, basis_frames, sample_rate),
        "stems": completed.iter().map(StemRow::to_value).collect::<Vec<_>>(),
        "skippedTracks": skipped.iter().map(SkippedTrack::to_value).collect::<Vec<_>>(),
        "missingStems": missing.len(),
        "missingTracks": missing,
        "resumeFrom": {
            "outDir": request.out_dir.display().to_string(),
            "trackIds": missing,
            "action": "resumeMissingStems",
        },
    });
    insert_durability_warnings(&mut value, durability_warnings);
    let completed_ids: BTreeSet<EntityId> = completed.iter().map(|row| row.track_id).collect();
    insert_strip_warnings(
        &mut value,
        &strip_warnings_for_ids(strip_warnings, &completed_ids),
    );
    let Ok(mut text) = serde_json::to_string_pretty(&value) else {
        return;
    };
    text.push('\n');
    let _ = store::write_project_atomic(
        &request.out_dir.join(STEMS_MANIFEST_FILE_NAME),
        text.as_bytes(),
    );
}

/// 把落盘失败包成 D5 形状的部分成功回执。
#[allow(clippy::too_many_arguments)]
fn write_failed(
    request: &StemRequest,
    completed: &[StemRow],
    failed: &StemRow,
    remaining: &[EntityId],
    renders: usize,
    basis_frames: u64,
    sample_rate: u32,
    fault: &Fault,
    failed_temp_path: &Path,
    failed_position: usize,
    durability_warnings: &[String],
    strip_warnings: &[StripWarning],
) -> Fault {
    let (failed_reason, inner_data) = match fault {
        Fault::Domain { message, data, .. } => (message.clone(), data.clone()),
        Fault::Impl { error } => (error.message.clone(), None),
    };
    // T-FIX-2016182：orphaned 检查用暂存路径——最终路径可能存有完好的
    // 旧文件（取消/写失败时零提交），不能把它当成孤儿文件上报。
    let orphaned = std::iter::once(failed_temp_path.to_path_buf())
        .filter(|path| path.exists())
        .collect::<Vec<_>>();
    let remaining = remaining
        .iter()
        .map(EntityId::to_canonical_string)
        .collect::<Vec<_>>();
    let mut data = Map::new();
    data.insert("errorKind".to_owned(), json!("stemWriteFailed"));
    data.insert(
        "failedTrackId".to_owned(),
        json!(failed.track_id.to_canonical_string()),
    );
    data.insert("failedFileName".to_owned(), json!(failed.file_name.clone()));
    data.insert(
        "failedPath".to_owned(),
        json!(failed.path.display().to_string()),
    );
    if failed_temp_path != failed.path {
        data.insert(
            "failedTempPath".to_owned(),
            json!(failed_temp_path.display().to_string()),
        );
    }
    data.insert("failedPosition".to_owned(), json!(failed_position));
    data.insert("failedReason".to_owned(), json!(failed_reason));
    if let Some(inner) = inner_data {
        data.insert("failedData".to_owned(), inner);
    }
    data.insert(
        "completedStems".to_owned(),
        Value::Array(completed.iter().map(StemRow::to_value).collect()),
    );
    data.insert(
        "orphanedFiles".to_owned(),
        Value::Array(
            orphaned
                .iter()
                .map(|path| json!(path.display().to_string()))
                .collect::<Vec<_>>(),
        ),
    );
    data.insert(
        "resumeFrom".to_owned(),
        json!({
            "outDir": request.out_dir.display().to_string(),
            "trackIds": remaining,
        }),
    );
    data.insert("partial".to_owned(), json!(true));
    data.insert("auditionStateIgnored".to_owned(), json!(true));
    data.insert(
        "stemsBasis".to_owned(),
        stems_basis_value(renders, basis_frames, sample_rate),
    );
    data.insert(
        "writtenBeforeFailure".to_owned(),
        json!(completed.iter().map(|row| row.bytes_len).sum::<usize>()),
    );
    // T-FIX-2016182：零提交批次（流式落盘写失败时已提交 0 条）如实说明
    // “本批未提交任何分轨，旧文件未改动”；非流式 `write` 路径仍有已落盘
    // 的前序分轨时保留旧文案。
    let (message, rollback) = if completed.is_empty() {
        (
            format!(
                "分轨落盘在第 {} 条失败: {}（本批未提交任何分轨，旧文件未改动）",
                failed_position, failed.file_name
            ),
            "none: 本批未提交任何分轨（暂存已清理），旧文件未改动",
        )
    } else {
        (
            format!(
                "分轨落盘在第 {} 条失败: {} (前 {} 条已保留在盘上)",
                failed_position,
                failed.file_name,
                completed.len()
            ),
            "none: 已落盘的分轨不会被删除 (删用户盘上的文件比留一个如实的 orphanedFiles 危险)",
        )
    };
    data.insert("rollback".to_owned(), json!(rollback));
    let mut data = Value::Object(data);
    insert_durability_warnings(&mut data, durability_warnings);
    let completed_ids: BTreeSet<EntityId> = completed.iter().map(|row| row.track_id).collect();
    insert_strip_warnings(
        &mut data,
        &strip_warnings_for_ids(strip_warnings, &completed_ids),
    );
    Fault::io_error(message, data)
}

/// 落点冲突的结构化拒绝（预检阶段，还没写任何字节）。
fn existing_stem_targets(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.iter().filter(|path| path.exists()).cloned().collect()
}

fn collisions_fault(paths: &[PathBuf], why: &str) -> Fault {
    Fault::conflict(
        format!("分轨落点冲突: {why} (⛔ 不做隐式改名, 也不覆盖既有文件)"),
        json!({
            "conflictingPaths": paths
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
            "reason": "exportTargetExists",
            "count": paths.len(),
            "why": why,
            "hint": "换一个空目录 (outDir), 或先移走这些文件；也可以显式 overwrite:true 覆盖",
        }),
    )
}

/// 把工程里的**试听状态**复位成"全部可闻"（D4）。
fn project_without_audition(project: &YebanProjectV1) -> YebanProjectV1 {
    let mut clone = project.clone();
    for track in clone.tracks.values_mut() {
        track.mute = false;
        track.solo = false;
        track.solo_safe = false;
    }
    if let Some(master) = clone.tracks.get_mut(&clone.master_bus_track_id) {
        // ISS-MXX9HSND：分轨排除了主总线设备链，也必须排除主总线推子/声像/
        // 延迟/调律/自动化，否则对侧声道会被主总线 pan 或推子静默抹掉。
        master.devices.clear();
        master.volume_db = 0.0;
        master.pan = 0.0;
        master.mute = false;
        master.solo = false;
        master.solo_safe = false;
        master.delay_samples = None;
        master.invert_polarity = None;
        master.tune_offset_cents = None;
        master.automation_lanes.clear();
    }
    // ISS-MY7YT7CD-EA0DE4：分轨必须保持轨间电平平衡，绝不逐轨套用工程级
    // masterAutoHeadroomPeakDb 自动校准（否则每条 stem 都被独立拉到同一峰值）；
    // masterInputTrimDb 是统一前级增益，保留并由 manifest/回执披露。
    clone.set_master_auto_headroom_peak_db(None);
    clone
}

/// 分轨批次实际施加的 trim / headroom 披露（manifest、预览、响应共用一份）。
fn headroom_disclosure(project: &YebanProjectV1, applied: Option<&Value>) -> Value {
    json!({
        "masterAutoHeadroomPeakDb": project.master_auto_headroom_peak_db(),
        "masterAutoHeadroomApplied": false,
        "masterInputTrimDb": project.master_input_trim_db(),
        "applied": applied.cloned().unwrap_or_else(|| json!({"mode": "none", "appliedTrimDb": 0.0})),
        "note": "分轨导出不施加工程级 masterAutoHeadroomPeakDb 自动 headroom 校准（逐轨校准会抹平轨间电平平衡）；仅将 masterInputTrimDb 作为全轨统一前级增益施加。",
    })
}

/// 一条分轨实际会受影响的轨集合（目标轨 + 下游总线链 + sidechain 源），
/// 其它轨的设备在隔离克隆里清空，避免 `pluginsNotExecuted` 被全局复制到无插件轨。
fn stem_relevant_track_ids(
    project: &YebanProjectV1,
    track_id: EntityId,
    kind: &StemKind,
    sidechain_sources: &BTreeSet<EntityId>,
) -> BTreeSet<EntityId> {
    let mut relevant = BTreeSet::from([track_id]);
    match kind {
        StemKind::Source => {
            let edges = project.routing_graph.audio_edges();
            relevant.extend(
                yeban_model::RoutingGraph::reachable_forward(&edges, track_id)
                    .into_iter()
                    .filter(|node| *node != project.master_bus_track_id),
            );
            relevant.extend(sidechain_sources.iter().copied());
        }
        StemKind::Bus {
            ancestors,
            descendants,
        } => {
            relevant.extend(ancestors.iter().copied());
            relevant.extend(
                descendants
                    .iter()
                    .copied()
                    .filter(|node| *node != project.master_bus_track_id),
            );
            relevant.extend(sidechain_sources.iter().copied());
        }
    }
    relevant
}

/// 全工程自然时长帧数（区间验界的参照系；走与 `render_master` 相同的 `plan_basis`）。
fn stems_full_frames(project: &YebanProjectV1, request: &StemRequest) -> Result<u64, Fault> {
    let full_request = stem_render_request(
        project,
        None,
        None,
        request.effective_sample_rate(project),
        None,
        None,
        None,
    );
    Ok(render::plan_basis(project, &full_request)?.frames)
}

/// 解析本次分轨请求的区间（唯一实现 [`yeban_model::render_range::resolve_render_range`]）。
pub fn preview_render_range(
    project: &YebanProjectV1,
    request: &StemRequest,
) -> Result<Option<RenderRange>, Fault> {
    if !request.has_render_range() {
        return Ok(None);
    }
    let sample_rate = request.effective_sample_rate(project);
    let full_frames = stems_full_frames(project, request)?;
    let range_request = stem_render_request(
        project,
        None,
        None,
        sample_rate,
        None,
        request.start_tick,
        request.end_tick,
    );
    render::resolve_render_range(
        &range_request,
        &project.tempo(),
        sample_rate.hz(),
        full_frames,
    )
}

/// T-FIX-2020754: `dryRun` 预览的基线计划（不渲染）：与真实导出同一
/// `plan_basis` 口径，帧上限/区间/exportEnd 在此响亮校验，预览不得
/// 对超限计划报假成功。返回 `(frames, duration_source, export_end_warning)`。
pub fn preview_basis(
    project: &YebanProjectV1,
    request: &StemRequest,
) -> Result<(u64, &'static str, Option<Value>), Fault> {
    let basis_request = stem_render_request(
        project,
        None,
        None,
        request.effective_sample_rate(project),
        None,
        request.start_tick,
        request.end_tick,
    );
    let plan = render::plan_basis(project, &basis_request)?;
    Ok((plan.frames, plan.duration_source, plan.export_end_warning))
}

/// 构造一次分轨渲染请求：32-bit Float、**不归一化**、帧数钉死、逐轨不同落点。
/// 带区间时 `frames` 留空（自然时长）+ `start_tick/end_tick`，与 `render_master` 同口径。
fn stem_render_request(
    project: &YebanProjectV1,
    frames: Option<u64>,
    path: Option<PathBuf>,
    sample_rate: yeban_model::SampleRate,
    threads: Option<usize>,
    start_tick: Option<u64>,
    end_tick: Option<u64>,
) -> render::RenderRequest {
    let _ = project;
    render::RenderRequest {
        format_index: 0,
        sample_rate,
        normalize: false,
        frames,
        duration_seconds_bits: None,
        target_lufs_bits: None,
        target_rms_db_bits: None,
        channels: 2,
        mastering_clipper_bits: None,
        mastering_limiter_bits: None,
        path,
        contributions: false,
        threads,
        threads_requested: None,
        sample_format: render::SampleFormat::Float32,
        sample_limits: render::SampleLimits::default(),
        start_tick,
        end_tick,
        section: None,
        adm: render::AdmMetadata::empty(),
        target_true_peak_db_bits: None,
        tolerance_lu_bits: None,
        max_passes: None,
        auto_headroom_peak_db_bits: None,
        disable_corrections: false,
        auto_limiter: false,
        tail_seconds_bits: None,
        pre_roll_seconds_bits: None,
        automation_detail: render::AutomationDetail::Summary,
    }
}

/// 从分轨文件名前缀找出**可见的序号空档**，返回 `0001-0004,0007-0008` 形状。
#[must_use]
pub fn stem_index_gaps<'a, I>(file_names: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut present = BTreeSet::new();
    for file_name in file_names {
        let Some((prefix, _)) = file_name.split_once('.') else {
            continue;
        };
        if let Ok(index) = prefix.parse::<usize>()
            && index > 0
        {
            present.insert(index);
        }
    }
    let max = present.iter().next_back().copied()?;
    let width = usize::max(STEM_INDEX_MIN_WIDTH, max.to_string().len());
    let mut ranges = Vec::new();
    let mut start: Option<usize> = None;
    let mut end = 0;
    for index in 1..=max {
        if present.contains(&index) {
            if let Some(from) = start.take() {
                ranges.push(format_index_range(from, end, width));
            }
        } else {
            start.get_or_insert(index);
            end = index;
        }
    }
    if let Some(from) = start {
        ranges.push(format_index_range(from, end, width));
    }
    (!ranges.is_empty()).then(|| ranges.join(","))
}

fn format_index_range(start: usize, end: usize, width: usize) -> String {
    if start == end {
        format!("{start:0width$}")
    } else {
        format!("{start:0width$}-{end:0width$}")
    }
}

/// 确定性清洗轨名 → 文件名（D7，2026-11-13 修订）。
#[must_use]
pub fn stem_file_name(index: usize, track_count: usize, name: &str) -> String {
    let width = usize::max(STEM_INDEX_MIN_WIDTH, track_count.to_string().len());
    let sanitized: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches(|ch: char| ch == '.' || ch == '_');
    // ISS-MXTGEUUK-45B94B: reserve room for `.{file_name}{TEMP_INFIX}{batch_id}` (<= 255B on ext4/APFS/NTFS).
    let temp_overhead = 1 + store::TEMP_INFIX.len() + 26;
    let base_budget =
        STEM_FILE_NAME_MAX_BYTES - temp_overhead - width - 1 - 1 - STEM_FILE_EXTENSION.len();
    let mut base = trimmed;
    if base.len() > base_budget {
        let mut cut = base_budget;
        while !base.is_char_boundary(cut) {
            cut -= 1;
        }
        base = base[..cut].trim_end_matches(['.', '_']);
    }
    let base = if base.is_empty() { "track" } else { base };
    format!("{index:0width$}.{base}.{STEM_FILE_EXTENSION}")
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn existing_stem_targets_reports_all_collisions() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-t2016183-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create fixture dir");
        let first = dir.join("0001.kick.wav");
        let second = dir.join("0002.snare.wav");
        let third = dir.join("0003.bass.wav");
        std::fs::write(&first, b"x").expect("write first");
        std::fs::write(&second, b"x").expect("write second");
        std::fs::write(&third, b"x").expect("write third");
        let found = existing_stem_targets(&[first.clone(), second.clone(), third.clone()]);
        assert_eq!(
            found,
            vec![first, second, third],
            "every existing same-name target must be reported"
        );
        std::fs::remove_dir_all(&dir).expect("remove fixture dir");
    }

    #[test]
    fn progress_percent_advances_through_prepare_and_tracks() {
        let initial = StemProgress {
            done: 0,
            total: 6,
            current: None,
            track_done: 0,
            track_total: 0,
        };
        assert_eq!(initial.percent(), 0);
        let preparing_half = StemProgress {
            done: 0,
            total: 6,
            current: None,
            track_done: 50,
            track_total: 100,
        };
        assert_eq!(preparing_half.percent(), 7);
        let first_track_start = StemProgress {
            done: 0,
            total: 6,
            current: Some("Kick".to_owned()),
            track_done: 0,
            track_total: 100,
        };
        assert_eq!(first_track_start.percent(), 14);
        let first_track_half = StemProgress {
            done: 0,
            total: 6,
            current: Some("Kick".to_owned()),
            track_done: 50,
            track_total: 100,
        };
        assert_eq!(first_track_half.percent(), 21);
        let first_done = StemProgress {
            done: 1,
            total: 6,
            current: Some("Kick".to_owned()),
            track_done: 0,
            track_total: 0,
        };
        assert_eq!(first_done.percent(), 28);
        let all_done = StemProgress {
            done: 6,
            total: 6,
            current: Some("Bass".to_owned()),
            track_done: 0,
            track_total: 0,
        };
        // T-FIX-2020660：最后一轨将满也封顶 99，100 只在全部落盘后。
        let last_track_almost = StemProgress {
            done: 5,
            total: 6,
            current: Some("Bass".to_owned()),
            track_done: 999,
            track_total: 1000,
        };
        assert_eq!(last_track_almost.percent(), 99);
        assert_eq!(all_done.percent(), 100);
    }

    #[test]
    fn collisions_fault_reports_every_conflict() {
        let first = PathBuf::from("0001.kick.wav");
        let second = PathBuf::from("0002.snare.wav");
        let third = PathBuf::from("0003.bass.wav");
        let fault = collisions_fault(&[first, second, third.clone()], "目标文件已存在");
        let Fault::Domain { data, .. } = fault else {
            panic!("expected a domain conflict");
        };
        let data = data.expect("collision fault carries structured data");
        let paths = data["conflictingPaths"]
            .as_array()
            .expect("conflictingPaths is an array");
        assert_eq!(paths.len(), 3, "all conflicting targets must be reported");
        assert_eq!(paths[2], third.display().to_string());
    }

    /// T-FIX-2019682 F4：worker panic 映射为 render fault，不二次 panic。
    #[test]
    fn worker_panic_maps_to_render_fault() {
        let track_id = EntityId::new();
        let fault = stem_worker_panicked_fault(track_id, "Kick");
        assert!(!fault.is_render_cancelled());
        let Fault::Domain {
            code,
            message,
            data,
        } = fault
        else {
            panic!("expected a domain render fault");
        };
        assert_eq!(code, ErrorCode::RenderFailed);
        assert!(message.contains("Kick"), "{message}");
        assert!(
            message.starts_with("Stem render worker exited unexpectedly"),
            "Fault 文案必须是英文：{message}"
        );
        assert!(message.is_ascii(), "MCP Fault 文案不得混入中文：{message}");
        let data = data.expect("worker panic fault carries structured data");
        assert_eq!(data["reason"], "stemWorkerPanicked");
        assert_eq!(data["trackId"], track_id.to_canonical_string());
        assert_eq!(data["trackName"], "Kick");
    }

    #[test]
    fn stem_relevant_track_ids_preserves_sidechain_sources_for_bus_stems() {
        let mut project = YebanProjectV1::default();
        let bus_id = EntityId::new();
        let child_id = EntityId::new();
        let key_id = EntityId::new();
        for (id, kind, name) in [
            (bus_id, TrackKind::AuxReturn, "Drum Bus"),
            (child_id, TrackKind::Audio, "Kick"),
            (key_id, TrackKind::Midi, "SC Key"),
        ] {
            project.tracks.insert(
                id,
                yeban_model::TrackV3 {
                    id,
                    name: name.to_owned(),
                    kind,
                    ..yeban_model::TrackV3::default()
                },
            );
        }
        let sidechain_sources = BTreeSet::from([key_id]);
        let kind = StemKind::Bus {
            ancestors: BTreeSet::new(),
            descendants: BTreeSet::from([child_id]),
        };
        let relevant = stem_relevant_track_ids(&project, bus_id, &kind, &sidechain_sources);
        assert!(relevant.contains(&bus_id));
        assert!(relevant.contains(&child_id));
        assert!(
            relevant.contains(&key_id),
            "Bus stem must keep external sidechain key source in relevant set"
        );
    }
}
