//! ⭐ `ADR-0030`：`yeban_export_stems` —— **一次调用**把每条轨弹成一个 32-bit Float WAV。
//!
//! ## 它补的是哪个缺口（`G9b`）
//!
//! 工具面此前**只有母带**。想要"每条轨一个 WAV"，调用方必须自己完成
//! `N × (克隆工程 → 只留一条轨 → yeban_render_master → 换文件名)` 的往返，
//! 还要自己保证落点不覆盖、命名不漂移。渲染器**早就**能单轨出声（`track_contributions`
//! 就是这么做的），缺的只是"一次调用"这件事。本片把它做成一个扩展工具。
//!
//! ## 两条路径：两阶段（`export` + `write`）与流式（`export_streaming`）
//!
//! [`export`] 是**纯只读**的：`N + 1` 次渲染全部在这里完成，产物是内存里的容器字节。
//! [`write`] 落盘，且**逐条**写 —— 跨 N 个文件没有事务
//! （[`store::write_project_atomic`] 只保证**单文件**原子），所以第 k 条失败时
//! 前 k−1 条已经在盘上。这条事实决定了 D5 的响应形状：部分成功是**一等状态**。
//!
//! 两阶段的代价是"全部字节同时在内存里"（每条 95.8 MB / 266 s 立体声 32-bit Float）。
//! 需要 `dryRun` 的调用方（MCP 的 `plan`/`apply`）只能走它 —— 预览要报**实测**
//! 字节数，就必须先渲出来。不需要 `dryRun` 的批处理走 [`export_streaming`]：
//! 渲一条、写一条、立刻把那条的字节还回去，峰值从 `N × 单轨` 降到 `1 × 单轨`，
//! 产物与两阶段**逐字节相同**（判据 `streaming_export_writes_the_same_bytes_and_releases_the_buffers`）。
//!
//! ⛔ 不回滚删除：删用户盘上的文件比留一个如实的 `orphanedFiles` 危险。
//!
//! ## 为什么 `N + 1` 次，不是 `N` 次（D3a）
//!
//! [`render::build`] 的帧数由**可闻**源的末端推导（`end_tick = max(report.end_tick)`）。
//! 逐轨渲染时"只留一条轨"必然缩短这个末端 ⇒ 各条分轨长度不齐，下游没法对齐。
//! 因此先做**一次**全工程基线渲染（试听状态已复位，见 D4）取 `frames`，
//! 再把这个帧数钉死进每一条分轨。多出来的那一次是真实成本，
//! 所以 [`render::build`] 的复用次数与 `stemsBasis.renders` 都报 `N + 1`。
//!
//! ## 为什么分轨是 32-bit Float（D2）
//!
//! 口径来自 `ARCH-DSP-003`（音轨冻结与母带分轨：**32-bit Float**），不是选型自由。
//! 容器侧由 [`render::write_stem_container`] 走 `PcmFormat::float(...)`，
//! `yeban-render` 的 `ContainerPlan` 对非 PCM 容器**自动**补 `fact` chunk
//! （⚠ 漏掉它就是个坏文件，见 `crates/yeban-render/src/rf64.rs` 的容器规则）。
//! 母带那条 24-bit + TPDF 的路径一位都不经过这里。
//!
//! ## 总线轨 stem（线 G ⑪ 治本）
//!
//! 总线/分组/Aux 轨的信号不在它自己的 clip/采样器里，而在**喂入边的求和**里。
//! 旧实现有两道墙：选轨时的空判定只看自身 clip/采样器（不看入边）⇒ 总线轨被
//! 判 `emptyTrack`；源节点集只取无入边节点 ⇒ 总线轨又被判 `notASourceNode`。
//! 现行口径：有音频入边、能到达主总线、且祖先集带内容的总线轨是分轨的**一等
//! 类别** —— 隔离渲染时只留喂入祖先的内容、只留流经本总线的边，取主总线输出，
//! 得到它在混音里的实际贡献（判据见 `crates/yeban-mcp/tests/export_stems.rs`
//! 的总线判据：总线 stem 与"只留喂入轨的混音"逐字节一致、且不含旁路轨）。
//!
//! ⚠ 32-bit Float 能容纳**超过 0 dBFS** 的样本而不削波 —— 这正是分轨的价值，
//! 但也埋着一个下游陷阱：转 24-bit 整数时这些样本会被硬削平，而回执若只报
//! `bitDepth: 32`，调用方无从知道哪条轨有这回事。因此逐轨回执在样本峰值
//! 超过 1.0 时条件出现 `peakWarning`（见 [`StemRow::peak_warning`]，P3⑥）：
//! 只点名、不改字节，不超限的轨不长这个键。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value, json};
use yeban_model::{EntityId, RoutingKind, TrackKind, YebanProjectV1};

use super::error::Fault;
use super::{render, store};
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
/// 上限；汉字每字 3 字节，清洗后的名字超限时按整字截断（见 [`stem_file_name`]）。
pub const STEM_FILE_NAME_MAX_BYTES: usize = 255;

/// Windows 传统 `MAX_PATH` 的总长（含结尾 NUL，单位 UTF-16 单元）。
/// 路径本身最多 [`WINDOWS_MAX_PATH_UTF16_UNITS`] − 1 = 259 个单元；
/// 长 `outDir` 再加一个合法的长文件名即可越线（Issue ISS-MX333M7J-E8FF6F）。
pub const WINDOWS_MAX_PATH_UTF16_UNITS: usize = 260;

/// 路径按 Windows 口径计的 UTF-16 单元数（不依赖运行平台，便于判据直接测边界）。
fn path_utf16_units(path: &Path) -> usize {
    path.as_os_str().to_string_lossy().encode_utf16().count()
}

/// `path` 超出 `max_utf16_units` 时给 `INVALID_PARAMETER_RANGE`，否则 `None`。
///
/// 只做判定、不读盘；调用方负责把相对路径先转成绝对路径（Windows 的真实
/// 落点是绝对路径，cwd 也算进 `MAX_PATH`）。
fn path_length_fault(path: &Path, out_dir: &Path, max_utf16_units: usize) -> Option<Fault> {
    let units = path_utf16_units(path);
    if units <= max_utf16_units {
        return None;
    }
    Some(Fault::domain_with_data(
        ErrorCode::InvalidParameterRange,
        format!(
            "分轨输出完整路径超出 Windows MAX_PATH 上限: {} 个 UTF-16 单元 (上限 {}): {}",
            units,
            max_utf16_units,
            path.display()
        ),
        json!({
            "rule": "stemPathTooLong",
            "outputPath": path.display().to_string(),
            "outDir": out_dir.display().to_string(),
            "pathChars": units,
            "maxPathChars": max_utf16_units,
        }),
    ))
}

/// Windows 上在渲染前拒绝超 `MAX_PATH` 的落点；其它平台不套用 Windows 的
/// 260 单元限制（Linux/macOS 的路径上限远大于此，套用会误伤合法长路径）。
///
/// 相对 `outDir` 先转绝对路径：Windows 实际打开的是 `cwd + outDir + 文件名`，
/// 只数 `outDir` 本身会少算盘符与当前目录。
fn enforce_windows_path_limit(path: &Path, request: &StemRequest) -> Result<(), Fault> {
    if !cfg!(windows) {
        return Ok(());
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    match path_length_fault(
        &absolute,
        &request.out_dir,
        WINDOWS_MAX_PATH_UTF16_UNITS - 1,
    ) {
        Some(fault) => Err(fault),
        None => Ok(()),
    }
}

/// `stemsBasis.basis` 的固定措辞（成本读数必须**自己说清**代价，`WALL ⑦` 的先例）。
pub const STEMS_BASIS_TEXT: &str = "per-track re-render of the full project window (one project-wide basis render + one render per stem)";

/// 落盘 manifest 的文件名（固定名，住在 `outDir` 里，与分轨同目录）。
///
/// manifest 是**机器可读的批次索引**：每条 stem 的 `trackId` / 轨名 / 文件名 /
/// `sha256` / 字节数等回执字段落盘一份，进程退出后仍可据它判定哪些轨已导出、
/// 文件是否仍与回执一致（续跑判定依据，报告 ⑩）。它不是音频产物：同目录再次
/// 成功导出时由 [`write_manifest`] 原子覆盖更新，⛔ 不走分轨的「已存在即拒绝」。
pub const STEMS_MANIFEST_FILE_NAME: &str = "stems-manifest.json";

/// manifest 的格式标识（`format` 字段的固定值；消费方据它认文件）。
pub const STEMS_MANIFEST_FORMAT: &str = "yeban-stems-manifest";

/// manifest 的格式版本（整数；字段形状不兼容变更时抬它）。
pub const STEMS_MANIFEST_VERSION: u64 = 1;

/// 一次已校验的分轨导出请求（**还没有渲染**）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemRequest {
    /// 输出目录：调用方给定；**不存在时在写盘口创建**（[`write`] /
    /// [`export_streaming`] 的 `create_dir_all`，B6 修订，2026-11-14 —— 与
    /// `--export-wav` 的口径对齐）。[`validate`] 只读不建（plan 只读契约，
    /// `dryRun` 同走 plan ⇒ 不落盘也不建目录）；已存在但**不是目录**仍被
    /// [`validate`] 响亮拒绝。
    pub out_dir: PathBuf,
    /// 选中的轨；`None` = 工程里**全部**非 master 轨（D4：批次内容不随试听状态漂移）。
    pub track_ids: Option<Vec<EntityId>>,
    /// 缺省不导 AuxReturn 总线（T-FIX-1932：它与单喂入源轨逐字节重复）；
    /// `true` 时把 AuxReturn 总线也当成一等分轨导出。
    pub include_buses: bool,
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
        })
    }
}

/// 校验 `yeban_export_stems` 的实参（**纯函数**，不读盘、不碰工程）。
///
/// # Errors
///
/// - `INVALID_PARAMETER_RANGE`：`outDir` 缺失/空/非字符串，或已存在但不是目录
///   （不存在**不再**拒绝 —— 目录由写盘口创建，见 [`StemRequest::out_dir`]）；
///   `trackIds` 不是字符串数组或含非法 ULID；`includeBuses` 非布尔值。
pub fn validate(arguments: &Map<String, Value>) -> Result<StemRequest, Fault> {
    let out_dir = match arguments.get("outDir") {
        Some(Value::String(text)) if !text.trim().is_empty() => PathBuf::from(text),
        Some(other) => {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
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
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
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
    // B6（2026-11-14）：不存在**不再拒绝** —— 目录在写盘口创建（[`write`] /
    // [`export_streaming`]），与 `--export-wav` 的口径对齐。⛔ 不在这里建：
    // `validate` 是 plan 的只读一半，`dryRun` 同走 plan，在这里建目录就是
    // 让只读规划产生落盘副作用。已存在但不是目录仍响亮拒绝（把文件当目录
    // 继续写，只会得到更晚、更糊的 IO 错误）。
    if out_dir.exists() && !out_dir.is_dir() {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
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
    let track_ids = match arguments.get("trackIds") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) if items.is_empty() => {
            // 空数组 ⛔ 不是「全部轨」也不是「零条也算成功」：它只可能来自
            // 调用方把筛选条件算空了。响亮拒绝，让它在渲染之前就暴露
            // （缺省选全部的唯一拼法是**省略** `trackIds` 或给 `null`）。
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                "`trackIds` 不能为空数组: 省略它 (或给 null) 才是导出全部轨",
                json!({ "field": "trackIds", "received": [] }),
            ));
        }
        Some(Value::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let text = item.as_str().ok_or_else(|| {
                    Fault::domain_with_data(
                        ErrorCode::InvalidParameterRange,
                        "`trackIds` 的每一项必须是 26 字符 ULID 字符串",
                        json!({ "received": item }),
                    )
                })?;
                let id = EntityId::from_str(text).map_err(|error| {
                    Fault::domain_with_data(
                        ErrorCode::InvalidParameterRange,
                        format!("`trackIds` 里有一项不是合法 ULID: {error}"),
                        json!({ "received": text }),
                    )
                })?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            Some(ids)
        }
        Some(other) => {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                "`trackIds` 必须是字符串数组",
                json!({ "field": "trackIds", "received": other }),
            ));
        }
    };
    // T-FIX-1932：`includeBuses` 缺省 `false`（AuxReturn 总线不导、不占序号）。
    let include_buses = match arguments.get("includeBuses") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                "`includeBuses` 必须是布尔值",
                json!({ "field": "includeBuses", "received": other }),
            ));
        }
    };
    Ok(StemRequest {
        out_dir,
        track_ids,
        include_buses,
    })
}

/// 一条轨**不出文件**的原因 —— 封闭枚举，每支都在
/// `crates/yeban-mcp/tests/fault_vocabulary.rs` 的黄金表里登记。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// 主总线不是"一条轨的素材"（它就是母带本身）。
    MasterBusTrack,
    /// 该轨在路由图里既不是源节点、也不是有喂入的总线轨（不在图里 / 没有通往
    /// 主总线的可用边 / 有入边但上游无内容）⇒ 没有可弹的信号。
    /// ⭐ 有喂入且能到达主总线的总线/分组/Aux 轨**不在此列**：它们是总线 stem
    /// 的一等类别（见 [`export_with_sink`] 的总线隔离渲染）。
    NotASourceNode,
    /// T-FIX-1932：AuxReturn 总线缺省不导 —— 它与单喂入源轨逐字节重复；
    /// `includeBuses: true` 时才当成一等分轨导出。
    AuxReturnBus,
    /// 该轨**没有 clip、也没有绑采样器** ⇒ 它确定输出静音，弹出来会是一个
    /// 时长与母带相同、样本全 0 的文件。
    ///
    /// 一条这样的文件是 95.8 MB（266 s / 44.1 kHz / 32-bit Float 立体声），
    /// 而 `stems::export` 把**全部**分轨的字节攒在内存里，只在 [`write`] 时落盘
    /// ⇒ 78 条轨的工程（其中 71 条空轨）要 7.5 GB，实测在 8 GB 的 cgroup 上限被
    /// OOM 杀（`exit=137`，无 traceback），一个文件都没落地。
    EmptyTrack,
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
    /// 「在图里但无边到主总线」两种情形 —— 两者的修法不同（先加节点 vs 只补边）。
    /// 其余 reason 为 `None`，回执形状逐字不变。
    pub hint: Option<String>,
}

impl SkippedTrack {
    #[must_use]
    fn to_value(&self) -> Value {
        let track_id = self.track_id.to_canonical_string();
        // 字面量 `reason`（`crates/yeban-mcp/tests/fault_vocabulary.rs` 的冻结面只认字面站点）。
        let mut value = match self.reason {
            SkipReason::MasterBusTrack => json!({
                "trackId": track_id,
                "name": self.name,
                "reason": "masterBusTrack",
            }),
            SkipReason::NotASourceNode => json!({
                "trackId": track_id,
                "name": self.name,
                "reason": "notASourceNode",
            }),
            SkipReason::AuxReturnBus => json!({
                "trackId": track_id,
                "name": self.name,
                "reason": "auxReturnBus",
                "hint": "AuxReturn 总线缺省不导：它与单喂入源轨逐字节重复；确需导出时传 includeBuses: true",
            }),
            SkipReason::EmptyTrack => json!({
                "trackId": track_id,
                "name": self.name,
                "reason": "emptyTrack",
            }),
        };
        if let Some(hint) = &self.hint {
            value
                .as_object_mut()
                .expect("跳过行是对象")
                .insert("hint".to_owned(), json!(hint));
        }
        value
    }
}

/// 一条**已渲染、尚未落盘**的分轨。
///
/// 刻意**不实现 `Clone`**：`artifact.bytes` 是几十万到几百万字节的容器负载，
/// 复制一条等于复制整段音频；`RenderArtifact` 本身也因此不 `Clone`。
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
    /// 本条分轨里**真的参与渲染**的音频片段摆放数（T-FIX-418：`artifact.audio_clips`
    /// 的同一批读数 —— 其它轨在分轨渲染里被静音，它们的摆放数在门控口径里，
    /// 不进这个数）。
    pub audio_clips_rendered: u64,
    /// 本条分轨里因为资产字节不在会话池里而**没有**渲染的音频片段摆放数
    /// （T-FIX-418：`artifact.audio_clips_unrendered` 的同一批读数 —— 索引有、
    /// 池里无 ⇒ 登记 + 静音的摆放；文件照常落盘、却是静音的，调用方必须从
    /// 这个数看出来，而不是只看到"分轨完成"）。
    pub audio_clips_skipped: u64,
    /// 产物字节数。
    ///
    /// ⚠ **独立于 `artifact.bytes.len()`**：流式落盘（[`export_streaming`]）写完一条
    /// 就把 `artifact.bytes` 清空以释放内存，回执必须仍报**真实**的文件大小。
    pub bytes_len: usize,
    /// 已编码的分轨容器。
    pub artifact: render::RenderArtifact,
    /// T-FIX-647：本轨的通道条遮挡预警（`stripWarning` 的原值）。
    ///
    /// 在行构造时（[`export_with_sink`]）按**原工程**逐轨现算 —— 同一判定、同一形状
    /// 复用 [`render::ignored_strip_devices_warning`]（⛔ 不另写第二条规则、不从
    /// `artifact.warnings` 里筛：分轨渲染的源节点集含其它被静音的轨，从产物里筛会
    /// 把别轨的遮挡也挂到本行上）。`None` ⇒ 本轨干净，`to_value` 里**没有这个键**
    /// （与 `peakWarning` 同一条"条件键"纪律）；`Some` ⇒ 逐字照搬母带那条预警。
    pub strip_warning: Option<Value>,
    /// T-FIX-1932：本轨的轨种（manifest 里以 `trackKind` 标注：`Midi` / `Audio` /
    /// `AuxReturn` / `Master`）。
    pub track_kind: TrackKind,
    /// T-FIX-1932：本条分轨的字节与哪条已出分轨**逐字节重复**（`None` ⇒ 首条；
    /// `Some` ⇒ manifest 里以 `duplicateOf` 标出首条轨的身份）。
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
        });
        // ⭐ P3⑥：峰值警告是**条件键** —— 不超 0 dBFS 的轨一位都不加，
        // 回执形状与从前逐键相同；超了才出现（见 [`Self::peak_warning`]）。
        if let Some(warning) = self.peak_warning() {
            value
                .as_object_mut()
                .expect("to_value 产出对象")
                .insert("peakWarning".to_owned(), warning);
        }
        // ⭐ T-FIX-647：通道条遮挡警告同样是**条件键** —— 本轨没有被忽略的通道条
        // 参数时一位都不加；有才出现（见 [`Self::strip_warning`] 字段的构造处注释）。
        // `dryRun` 预览与真实落盘都走这里 ⇒ 两处读数逐字相同。
        if let Some(warning) = &self.strip_warning {
            value
                .as_object_mut()
                .expect("to_value 产出对象")
                .insert("stripWarning".to_owned(), warning.clone());
        }
        value
    }

    /// ⭐ P3⑥：本轨峰值**超过 0 dBFS** 时的逐轨警告（`peakWarning`）。
    ///
    /// 形状与母带 `data.warnings[]` 的元素同族（`code` / `severity` /
    /// `blocking` / `hint`，见 `render::clipping_warning`）：分轨回执没有
    /// 批次级 `warnings[]`，警告就挂在**出事的那一条轨**上。
    ///
    /// 触发口径是**样本峰值**（`artifact.peak_after` > 1.0；分轨恒不归一化，
    /// `peak_after` 即渲染原峰值）：会被整数 PCM 钳住的是**样本**本身，
    /// 与母带 `clipped_samples` 的判据（`|sample| > 1.0`）同一条线。
    /// `truePeakDbtp` 一并给出（测不出 ⇒ `null`，⛔ 不编一个数）。
    ///
    /// ⛔ 只生成 JSON：不改样本、不改 `bytes`、不改 `sha256`（与母带削波
    /// 预警同一条纪律）—— 带警告的导出与不带警告的导出逐字节相同，
    /// 警告说的正是「文件没事、下游转换有事」。
    /// 峰值不超限 ⇒ `None`（**没有这个键**，不是恒报）。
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

/// `export` 的产物：全部字节在内存里，只差落盘。
///
/// 与 [`StemRow`] 同理**不实现 `Clone`**：这批字节按"一次构造、一次落盘"的路线走，
/// 复制整批等于复制整张唱片的分轨素材。
#[derive(Debug)]
pub struct StemBatch {
    /// 已校验的请求（原样回显）。
    pub request: StemRequest,
    /// 逐轨产物，顺序 = 工程内轨顺序（`BTreeMap` 序 = 跨进程确定序 [MODEL-AST-003]）。
    pub stems: Vec<StemRow>,
    /// 点名但**不出文件**的轨（`masterBusTrack` / `notASourceNode`）—— D4 的"⛔ 不静默丢轨"。
    pub skipped: Vec<SkippedTrack>,
    /// [`render::build`] 的**实测**调用次数：基线那一次 + 每一条**出文件**的分轨各一次
    /// （判据钉 `renders == stems.len() + 1`，见 D3a）。
    ///
    /// 被跳过的总线轨**不**进这个数 —— 成本读数数"真的花了多少次"，⛔ 不数"点名了几条"。
    pub renders: usize,
    /// 基线渲染的**实测**帧数 = 每一条分轨被钉死的帧数（批次对齐的唯一来源）。
    pub basis_frames: u64,
    /// 本批的采样率（Hz）= **工程**采样率（⛔ 不新增 `sampleRate` 实参：分轨的口径是
    /// "不掉精度的素材"，重采样属于下游的事）。
    pub sample_rate: u32,
    /// ⭐ 本批是否**已经写穿**（[`export_streaming`]）。
    ///
    /// `true` ⇒ 每条分轨在渲染完成的那一刻就落了盘、`artifact.bytes` 已释放；
    /// [`write`] 因此不再重写，直接出回执。这是"同一批字节只写一次"的护栏。
    pub streamed: bool,
    /// T-FIX-691：本批落盘时各文件的持久化警告（`rename` 成功但刷目录失败 =
    /// 已提交、持久化未确认），每条是一份文件的警告文案。
    ///
    /// 只有流式路径（[`export_streaming`]）在这里填：`sink` 每写一条就把
    /// [`store::Durability::Warning`] 的文案收进来。两阶段路径（[`export`] +
    /// [`write`]）写盘发生在 [`write`] 里，那边的警告由 `write` 直接并进响应
    /// （见 [`write`]）；`manifest` 的警告同理。空 ⇒ 回执里**没有**
    /// `durabilityWarnings` 这个键（与 `peakWarning` / `stripWarning` 同一条
    /// "条件键"纪律）。有警告**仍是**一次成功的导出，调用方必须如实显示，
    /// ⛔ 不回滚、⛔ 不说"导出失败"。
    pub durability_warnings: Vec<String>,
    /// T-FIX-2003176：本批是否被**用户取消**（只可能来自可取消的流式入口；
    /// CLI / MCP 的非取消入口恒 `false`）。
    ///
    /// `true` ⇒ `stems` 里的文件都已完整落盘（原子写，不存在半截文件），
    /// `missing_track_ids` 点名还没跑的轨；manifest 会写 `cancelled:true` +
    /// `partial:true` + `missingTracks`，续跑只需补缺失轨，⛔ 不重跑已完成的轨。
    pub cancelled: bool,
    /// T-FIX-2003176：取消 / 写失败时**没进本批**的轨身份（工程内确定序）。
    /// 空 ⇒ 完整批次，manifest 一位都不多（保持既有干净批次逐字不变）。
    pub missing_track_ids: Vec<EntityId>,
}

impl StemBatch {
    /// 本批产物的字节合计（单位：字节）。
    #[must_use]
    pub fn bytes_total(&self) -> usize {
        self.stems.iter().map(|row| row.bytes_len).sum()
    }

    /// 本批**真的参与渲染**的音频片段摆放数合计（T-FIX-418：各条
    /// [`StemRow::audio_clips_rendered`] 之和）。
    #[must_use]
    pub fn audio_clips_rendered(&self) -> u64 {
        self.stems.iter().map(|row| row.audio_clips_rendered).sum()
    }

    /// 本批因为资产字节不在会话池里而**没有**渲染的音频片段摆放数合计
    /// （T-FIX-418：各条 [`StemRow::audio_clips_skipped`] 之和 —— 口径与
    /// 轨级 `skipped`（整轨不出文件）**不同**，不重复计数：一条轨只要出了
    /// 文件就不进 `skipped`，哪怕它的音频片段全是这个口径）。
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

    /// manifest 的落点（`outDir` + 固定文件名）。
    #[must_use]
    pub fn manifest_path(&self) -> PathBuf {
        self.request.out_dir.join(STEMS_MANIFEST_FILE_NAME)
    }

    /// ⭐ 落盘 manifest 的**机器可读**内容（报告 ⑩）。
    ///
    /// 字段全部来自现有回执的同一批读数（逐轨走 [`StemRow::to_value`]、跳过轨走
    /// [`SkippedTrack::to_value`]、成本走 [`Self::stems_basis`]）⛔ 不另算第二份：
    /// 每条 stem 带 `trackId` / `name`（轨名）/ `fileName` / `path` / `sha256` /
    /// `bytes` / `frames` / `bitDepth` / `channels` 等，消费方凭 `sha256` 与
    /// `bytes` 即可在进程退出后核对盘上文件、判定续跑还缺哪些轨。
    #[must_use]
    pub fn manifest_value(&self, completed: &[StemRow], durability_warnings: &[String]) -> Value {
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
            "stemsBasis": self.stems_basis(),
            "stems": completed.iter().map(manifest_stem_value).collect::<Vec<_>>(),
            "skippedTracks": self.skipped.iter().map(SkippedTrack::to_value).collect::<Vec<_>>(),
        });
        if let Some(gaps) = stem_index_gaps(completed.iter().map(|row| row.file_name.as_str()))
            && let Some(object) = value.as_object_mut()
        {
            object.insert("stemIndexGaps".to_owned(), json!(gaps));
        }
        // T-FIX-691：批次级持久化警告槽位 —— 条件键，无警告时一位都不加。
        insert_durability_warnings(&mut value, durability_warnings);
        // T-FIX-2003176：取消 / 部分成功才写这两个条件键；完整批次逐字不变。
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
        if let Some(gaps) = stem_index_gaps(self.stems.iter().map(|row| row.file_name.as_str())) {
            map.insert("stemIndexGaps".to_owned(), json!(gaps));
        }
        map.insert(
            "manifestFileName".to_owned(),
            json!(STEMS_MANIFEST_FILE_NAME),
        );
        map.insert("willWrite".to_owned(), json!(true));
        map.insert("written".to_owned(), json!(false));
        Value::Object(map)
    }

    /// 成功落盘后的响应 `data`（D5：`partial:false`）。
    ///
    /// `durability_warnings` 是本次落盘各文件的持久化警告（调用方 [`write`] 现算；
    /// 流式批次也可以直接传 `&batch.durability_warnings`）。空 ⇒ 回执里**没有**
    /// `durabilityWarnings` 这个键（T-FIX-691，与 `peakWarning` / `stripWarning`
    /// 同一条"条件键"纪律）。
    #[must_use]
    pub fn response_data(&self, completed: &[StemRow], durability_warnings: &[String]) -> Value {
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
        let mut value = Value::Object(map);
        insert_durability_warnings(&mut value, durability_warnings);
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
///
/// - `trackKind`：本轨的轨种（`Midi` / `Audio` / `AuxReturn` / `Master`）。
/// - `duplicateOf`：**条件键** —— 本条分轨的字节与某条已出分轨逐字节重复时才出现，
///   值为首条轨的身份；首条与不重复的轨没有这个键。调用方凭它判定"这条 stem
///   是另一条的复本"，而不必自己对两份几十 MB 的字节做哈希比对。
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
/// 文案逐字相同（只差目录路径，而同批文件同目录），留一条即可，⛔ 不刷屏。
fn push_durability_warning(warnings: &mut Vec<String>, warning: &str) {
    if !warnings.iter().any(|existing| existing == warning) {
        warnings.push(warning.to_owned());
    }
}

/// 批次级持久化警告槽位（T-FIX-691）的**唯一**拼装点。
///
/// `warnings` 为空 ⇒ 一位都不加（`manifest_value` / `response_data` / 部分成功
/// 回执三处共用，⛔ 不各写一份条件）；非空 ⇒ 在对象上挂 `"durabilityWarnings"`：
/// 文案字符串数组（与工程保存回执的 `durabilityWarning` 同一句话型，不另造
/// `code` —— 故障词汇表冻结面只登记 `Fault` 的 `code`，警告文案不在其中）。
/// 已有该键时**追加**不覆盖（`write` 先拼行级警告、后并 manifest 警告）。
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

/// 批次级成本读数（D6）的**唯一**拼装点。
///
/// `StemBatch::stems_basis`（成功回执）与 [`write_failed`]（部分成功回执）共用它 ——
/// 两处各写一份 `json!` 迟早会在加字段时漂移，而这两份读数会被放在同一份响应里对照。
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
enum StemKind {
    /// 源节点轨：静音其余源节点后取主总线输出（既有 D3 路径）。
    Source,
    /// 总线轨（线 G ⑪ 治本）：信号 = 喂入边的求和，本身没有可 solo 的源。
    /// 隔离集是路由图的**祖先集**（能到达本总线的全部节点，含本总线自身）与
    /// **后代集**（本总线能到达的全部节点，含主总线）：只留祖先的内容、
    /// 只留流经本总线的边，再取主总线输出 —— 得到的正是这条总线在混音里
    /// 的实际贡献（经它自身的插入链/推子/声相与下游通路），不是导出后补救。
    Bus {
        /// 能到达本总线的节点（含自身）：这些节点的内容属于本总线的信号。
        ancestors: BTreeSet<EntityId>,
        /// 本总线能到达的节点（含自身与主总线）：信号的下游通路。
        descendants: BTreeSet<EntityId>,
    },
}

/// 路由图里的**音频**边（源, 目的）：`Sidechain` 是键输入、不载音频求和，
/// 与渲染层 `edge_ids()` 的口径一致（`#337`）。
fn audio_edges(project: &YebanProjectV1) -> Vec<(EntityId, EntityId)> {
    project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind != RoutingKind::Sidechain)
        .map(|edge| (edge.source_node, edge.destination_node))
        .collect()
}

/// 沿音频边**反向**可达的节点集（含起点自身）。
fn reachable_reverse(edges: &[(EntityId, EntityId)], start: EntityId) -> BTreeSet<EntityId> {
    let mut seen = BTreeSet::from([start]);
    let mut frontier = vec![start];
    while let Some(node) = frontier.pop() {
        for &(source, destination) in edges {
            if destination == node && seen.insert(source) {
                frontier.push(source);
            }
        }
    }
    seen
}

/// 沿音频边**正向**可达的节点集（含起点自身）。
fn reachable_forward(edges: &[(EntityId, EntityId)], start: EntityId) -> BTreeSet<EntityId> {
    let mut seen = BTreeSet::from([start]);
    let mut frontier = vec![start];
    while let Some(node) = frontier.pop() {
        for &(source, destination) in edges {
            if source == node && seen.insert(destination) {
                frontier.push(destination);
            }
        }
    }
    seen
}

/// 判定一条轨是不是**可出 stem 的总线轨**，是则给出它的隔离集。
///
/// 条件（全部是图与内容的事实，⛔ 不看轨名/轨类型字符串）：在路由图里、
/// 有音频入边、能沿音频边到达主总线、且祖先集（含自身）里至少一个节点
/// 自带内容（片段或采样器）。上游全空的总线输出恒为静音 ⇒ 返回 `None`，
/// 由调用方按空轨/非源节点点名。
fn bus_stem_kind(project: &YebanProjectV1, track_id: EntityId) -> Option<StemKind> {
    if !project.routing_graph.nodes.contains(&track_id) {
        return None;
    }
    let edges = audio_edges(project);
    if !edges
        .iter()
        .any(|&(_, destination)| destination == track_id)
    {
        return None;
    }
    let ancestors = reachable_reverse(&edges, track_id);
    let descendants = reachable_forward(&edges, track_id);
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
/// （与渲染层探针 `bus_source_nodes` 同一条判据）。
/// 这类节点的自有内容在总线 stem 隔离时不能只靠 `mute` 处理：`mute` 会把
/// 它的输出级一并归零、连**路过**它的目标信号也消掉；正确做法是只摘掉
/// 它自己的片段/采样器、保留总线通路（见渲染步）。
fn bus_source_nodes(project: &YebanProjectV1) -> BTreeSet<EntityId> {
    let edges = audio_edges(project);
    let reach_master = reachable_reverse(&edges, project.master_bus_track_id);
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

/// 分轨字节的去向：`None` = 全留内存；`Some(f)` = 每渲完一条立刻 `f(path, bytes)`。
///
/// T-FIX-691：`f` 返回持久化读数（[`store::Durability`]），不只是 `()` ——
/// 旧入口 `store::write_project_atomic` 把第 3.5 步（rename 后刷父目录）的警告
/// 静默吞掉；这里必须用 `write_project_atomic_with_durability`，调用方把警告
/// 收进 [`StemBatch::durability_warnings`]。
type StemWriter<'a> = Option<&'a mut dyn FnMut(&Path, &[u8]) -> Result<store::Durability, Fault>>;

/// ⭐ 渲染整个批次（**只读**：`N + 1` 次 [`render::build`]，零字节落盘）。
///
/// 这是 MCP 的两阶段路径：`plan` 渲完 → `apply` 落盘，`dryRun` 因此能报**实测**的
/// 每条字节数与 SHA-256。代价是**内存峰值随"要出的轨数"线性涨**（每条约 95.8 MB：
/// 266 s / 44.1 kHz / 32-bit Float 立体声）。不需要 `dryRun` 的批处理走
/// [`export_streaming`] —— 那条路径的峰值只有一条分轨的字节。
///
/// # Errors
///
/// - `CONFLICT`：某个既有目标文件已被占用（`conflictingPaths`，见 [`collisions_fault`]）；
/// - `INVALID_PARAMETER_RANGE`：`outDir` 与工程文件/锁文件同路径（`store::guard_file_output` / `guard_directory_output`）；
/// - `TRACK_NOT_FOUND`：`trackIds` 里的身份不在工程里；
/// - `RENDER_FAILED`：渲染层拒绝（含"工程里没有可渲染的内容"）。
pub fn export(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
) -> Result<StemBatch, Fault> {
    export_with_sink(
        project,
        project_path,
        request,
        now_ms,
        assets,
        None,
        None,
        &mut |_| {},
    )
}

/// 一次分轨进度采样（T-FIX-936：流式落盘的检查点发出；与
/// SFZ Doctor 的 `DoctorProgress` 同一条"采样在产生数据的地方换算"
/// 纪律 —— 调用方只拿到计数与轨名，人话读数由宿主侧按当前语言拼）。
#[derive(Clone, Debug)]
pub struct StemProgress {
    /// 已完成并落盘的分轨数（基线渲染刚结束、逐轨循环未起时为 `0`）。
    pub done: usize,
    /// 本批计划导出的分轨总数（分类完成后才知道；循环起时已定）。
    pub total: usize,
    /// 刚完成的那条分轨的轨名（`done == 0` 的起始采样为 `None`）。
    pub current: Option<String>,
}

impl StemProgress {
    /// 本批百分比（`-1` = 总数为 0，无从算起；与下载读数同一口径）。
    #[must_use]
    pub fn percent(&self) -> i32 {
        self.done
            .checked_mul(100)
            .and_then(|scaled| scaled.checked_div(self.total))
            .map_or(-1, |value| value as i32)
    }
}

/// ⭐ **流式落盘**：渲一条、写一条、立刻释放那条的字节。
///
/// ## 为什么需要它（这不是优化，是能不能跑完的区别）
///
/// [`export`] 把 `N` 条分轨**全部**攒在内存里再交给 [`write`] 统一写盘。7 条有声轨
/// 时那是 0.67 GB，够用；**40 条有声轨**时是 3.8 GB，叠上渲染器自身（79 轨 / 8 GB
/// cgroup 的实测基线是 1.1 GB）就会撞上进程上限 —— 而失败的位置在 [`write`] 之前，
/// 于是一个文件都不会落盘。
///
/// 本函数把 `StemRow.artifact.bytes` 的生命周期压到"一条"：写成功就 `Vec::new()`。
/// 单条产物与 [`export`] 逐字节相同（同一条渲染链、同一条容器编码、同一条写盘路径
/// `store::write_project_atomic_with_durability`），差别只在内存曲线。
///
/// ## 失败语义（与 [`write`] 同一条 D5）
///
/// 第 k 条写失败时：前 k−1 条**保留不删**，回一条 `IO_ERROR` +
/// `errorKind:"stemWriteFailed"`，`data` 里有 `completedStems` / `failedTrackId` /
/// `orphanedFiles` / `resumeFrom`。⚠ `resumeFrom.trackIds` 是**还没渲染**的轨
/// （含失败那条）—— 比 [`write`] 的版本更准：流式下后面的轨确实一次都没跑过。
///
/// # Errors
///
/// 与 [`export`] 相同，另加落盘失败（上一条的 `IO_ERROR`）。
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
///
/// `progress` 在逐轨循环起时报一次起始采样（`done == 0`、总数已定），此后每条
/// 分轨渲染＋落盘完成后报一次（`done` 逐条 +1、带刚完成那条的轨名）；基线渲染
/// 本身没有单独的采样 —— 它在第一个可数单位之前，宿主侧的同步"正在导出"写态
/// 覆盖那一段（见 `yeban-app` 的 `report_stems_progress`）。回调在调用线程
/// （GUI 侧是工作线程）同步执行，⛔ 不得在里面阻塞或做 I/O —— 只记数、只投递。
///
/// 本函数是 [`export_streaming`] 的带进度版（历史调用点不动）。
pub fn export_streaming_with_progress(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
    progress: &mut dyn FnMut(&StemProgress),
) -> Result<StemBatch, Fault> {
    export_streaming_with_progress_cancellable(
        project,
        project_path,
        request,
        now_ms,
        assets,
        None,
        progress,
    )
}

/// T-FIX-2003176：带**取消令牌**的流式落盘。
///
/// 取消是协作式的：令牌在基线渲染前/后、每条轨渲染前/写盘前/写盘后检查。
/// 已完整落盘的轨**保留**（原子写，不存在半截文件），未跑的轨写进
/// [`StemBatch::missing_track_ids`]；manifest 由调用方补写，带 `cancelled:true`
/// 与 `missingTracks`，可从断点续跑。⛔ 不删除已完成的文件、⛔ 不把取消伪装成
/// 写失败。
///
/// # Errors
///
/// 与 [`export_streaming`] 相同；取消本身**不是**错误。
pub fn export_streaming_with_progress_cancellable(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
    cancel: Option<&AtomicBool>,
    progress: &mut dyn FnMut(&StemProgress),
) -> Result<StemBatch, Fault> {
    // B6（2026-11-14）：写盘口建目录（[`validate`] 只读不建）。流式路径的
    // 第一笔写发生在本函数内，因此创建也在这里、且在任何渲染之前 ——
    // 目录建不出来就不必先付 `N + 1` 次渲染的代价。
    // T-FIX-1023：先过统一门再建目录 —— 否则 outDir 指向 .yeban 或 .yeban.lock
    // 时 `create_dir_all` 可能先造出一个目录，拒绝就不再是"没有写盘"。
    store::guard_directory_output(&request.out_dir, Some(project_path))?;
    // Issue ISS-MX333M7J-E8FF6F：outDir 本身就超 Windows MAX_PATH 时先拒，
    // 不去 `create_dir_all` 等一句更晚、更糊的 IO_ERROR。
    enforce_windows_path_limit(&request.out_dir, request)?;
    std::fs::create_dir_all(&request.out_dir)
        .map_err(|error| super::error::from_io("创建分轨输出目录", &error))?;
    // T-FIX-2003176：取消提前于基线渲染也可受理 —— 目录已建好，manifest 可以
    // 落一份「零完成、全部缺失」的取消索引，避免用户点了取消却只看到空目录。
    if cancel.is_some_and(|token| token.load(Ordering::SeqCst)) {
        let missing = project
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
            .collect::<Vec<_>>();
        return Ok(cancelled_batch(
            request,
            Vec::new(),
            Vec::new(),
            0,
            0,
            project.sample_rate().hz(),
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
        // T-FIX-691：走带持久化读数的入口（旧入口把第 3.5 步的警告静默吞掉）。
        Some(&mut |path, bytes| store::write_project_atomic_with_durability(path, bytes)),
        cancel,
        progress,
    )
}

/// T-FIX-2003176：令牌是否已置位（`None` = 不可取消入口）。
fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|token| token.load(Ordering::SeqCst))
}

/// T-FIX-2003176：构造「用户取消」的批次结果（已完成轨保留，缺失轨点名）。
#[allow(clippy::too_many_arguments)]
fn cancelled_batch(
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
        cancelled,
        missing_track_ids,
    }
}

/// [`export`] 与 [`export_streaming`] 的**唯一**实现（差别只在 `sink`）。
///
/// 两个入口共用它，是为了让"选哪些轨、跳哪些轨、文件名怎么排、帧数怎么钉"只有一份
/// 判据 —— 复制一份迟早会漂移（`export_streaming` 出的字节必须与 `export` 相同，
/// 那是本文件的硬约束）。
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn export_with_sink(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &StemRequest,
    now_ms: u64,
    assets: &dyn render::AssetStore,
    mut sink: StemWriter<'_>,
    cancel: Option<&AtomicBool>,
    progress: &mut dyn FnMut(&StemProgress),
) -> Result<StemBatch, Fault> {
    // T-FIX-1023：outDir 本身先过统一门；下面的每个落点、manifest 也各过一次。
    store::guard_directory_output(&request.out_dir, Some(project_path))?;
    // Issue ISS-MX333M7J-E8FF6F：outDir 自身的绝对路径先过 Windows MAX_PATH，
    // 这样两阶段 `export` 也能在基线渲染前拒绝明显超限的目录；逐文件落点
    // 还要在下面按实际文件名再查一次。
    enforce_windows_path_limit(&request.out_dir, request)?;
    // 0. `trackIds` 里的陌生身份 ⇒ 响亮拒绝（⛔ 不静默忽略拼错的 ULID，`G1` 的教训）。
    if let Some(ids) = &request.track_ids {
        let unknown = ids
            .iter()
            .filter(|id| !project.tracks.contains_key(id))
            .map(|id| id.to_canonical_string())
            .collect::<Vec<_>>();
        if !unknown.is_empty() {
            return Err(Fault::domain_with_data(
                ErrorCode::TrackNotFound,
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
    // 1. 选轨 + 序号：`tracks` 是 `BTreeMap` ⇒ 顺序是身份的确定序 [MODEL-AST-003]。
    //    master 总线不是"一条轨"（分轨的产物喂回总线没有意义），因此不占序号。
    let selected = request
        .track_ids
        .as_ref()
        .map(|ids| ids.iter().copied().collect::<BTreeSet<_>>());
    // `skipped` 带工程内轨序，分类在基线渲染之后才完成，最后按轨序归位
    // ⇒ `skippedTracks` 的顺序与从前（单遍遍历）逐字相同。
    let mut queue: Vec<(usize, usize, EntityId, &str)> = Vec::with_capacity(project.tracks.len());
    let mut skipped: Vec<(usize, SkippedTrack)> = Vec::new();
    let mut next_index = 1_usize;
    for (order, (&track_id, track)) in project.tracks.iter().enumerate() {
        if track_id == project.master_bus_track_id {
            // 主总线不是"一条轨的素材"（它就是母带本身，`yeban_render_master` 那条工具）。
            // ⛔ 不静默消失：它在 `skippedTracks` 里点名（D4）。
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
        // T-FIX-1932：AuxReturn 总线缺省不导 —— 它与单喂入源轨逐字节重复；
        // `includeBuses: true` 时才当成一等分轨导出。不导时在 `skippedTracks`
        // 里以 `auxReturnBus` 点名（⛔ 不静默消失、不占序号）。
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
        let index = next_index;
        next_index = next_index.saturating_add(1);
        if selected
            .as_ref()
            .is_some_and(|set| !set.contains(&track_id))
        {
            continue;
        }
        // ⭐ 空轨/总线轨的分类**不在这里做**：一条没有 clip/采样器的轨可能
        // 是总线轨（内容在喂入边上），必须等基线渲染给出源集、并结合路由图
        // 才能判定（线 G ⑪ 的第一道墙正是这里旧版的"不看入边"空判定）。
        // 序号照样占位 ⇒ 文件名序号与工程里的轨序号一致，不因跳过而重排。
        queue.push((order, index, track_id, track.name.as_str()));
    }
    // 2. 基线渲染：全工程可闻（试听状态已复位），帧数**由时间轴推导**。
    //    ⛔ 不自己算"工程有多长"：那条公式只有 `build` 一处实现（D3a）。
    let basis_project = project_without_audition(project);
    let basis_request = stem_render_request(&basis_project, None, None);
    let basis = render::build(&basis_project, project_path, &basis_request, now_ms, assets)?;
    let source_nodes = basis.source_nodes.iter().copied().collect::<BTreeSet<_>>();
    // 3. 分类（**渲染之前**做完，`skippedTracks` 于是与"哪些轨真的要渲"同源
    //    —— `resumeFrom` 也就不必猜后续轨的身份）：
    //    - 在基线源集里 ⇒ 源节点 stem；
    //    - 是有喂入的总线轨（[`bus_stem_kind`]）⇒ 总线 stem（线 G ⑪ 治本：
    //      总线信号是入边求和，旧版在这里被一律剔除、且更早被空判定拦下，
    //      两道墙叠加 ⇒ 总线轨永远不出文件）；
    //    - 自身无 clip/采样器、也不是有内容的总线 ⇒ 空轨点名；
    //    - 其余 ⇒ 非源节点点名。
    let content_bus_nodes = bus_source_nodes(project);
    let mut planned: Vec<(EntityId, String, String, PathBuf, StemKind)> =
        Vec::with_capacity(queue.len());
    for (order, index, track_id, name) in queue {
        let kind = if source_nodes.contains(&track_id) {
            Some(StemKind::Source)
        } else {
            bus_stem_kind(project, track_id)
        };
        let Some(kind) = kind else {
            let track = project
                .tracks
                .get(&track_id)
                .expect("轨来自同一份 tracks 遍历");
            if track.clips.is_empty() && track.sampler.is_none() {
                // ⭐ **空轨不出文件**（判据与 CLI 渲染核心同一条：没有 clip 也没有
                // 采样器、且没有带内容的喂入边 ⇒ 输出确定是 0）。⛔ 不静默丢：
                // 走 `skippedTracks` 点名。
                skipped.push((
                    order,
                    SkippedTrack {
                        track_id,
                        name: name.to_owned(),
                        reason: SkipReason::EmptyTrack,
                        hint: None,
                    },
                ));
                continue;
            }
            // ⭐ `notASourceNode` 的修法分两种情形，`hint` 必须区分（否则调用方
            //    分不清是缺节点还是缺边）：身份不在 `routing_graph.nodes` 里 ⇒
            //    先加节点再补边；在图里但不在基线源集里 ⇒ 只缺通往主总线的边。
            let hint = if project.routing_graph.nodes.contains(&track_id) {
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
                order,
                SkippedTrack {
                    track_id,
                    name: name.to_owned(),
                    reason: SkipReason::NotASourceNode,
                    hint: Some(hint),
                },
            ));
            continue;
        };
        let file_name = stem_file_name(index, project.tracks.len(), name);
        planned.push((track_id, name.to_owned(), file_name, PathBuf::new(), kind));
    }
    skipped.sort_by_key(|(order, _)| *order);
    let skipped: Vec<SkippedTrack> = skipped.into_iter().map(|(_, row)| row).collect();
    // 4. 落点预检（**一次做完**，⛔ 不边渲边发现）：每个落点先过 `store::guard_file_output`
    //    （工程文件 / 锁文件），再加一条批内预检——目标已存在就整批拒绝
    //    （`write_project_atomic` 会覆盖它）。
    for (_, _, file_name, path, _) in &mut planned {
        *path = request.out_dir.join(&file_name);
        // 生成文件名只来自清洗后的 `stem_file_name`；这里再用父目录钉一次，
        // 防止未来清洗规则漂移后文件名里的分隔符把落点带出 outDir。
        let within_out_dir = path
            .strip_prefix(&request.out_dir)
            .ok()
            .is_some_and(|tail| tail.components().count() == 1 && tail.file_name().is_some());
        if !within_out_dir {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!("分轨文件名逃出了 outDir: {}", path.display()),
                serde_json::json!({
                    "rule": "stemFileEscapedOutDir",
                    "outputPath": path.display().to_string(),
                    "outDir": request.out_dir.display().to_string(),
                }),
            ));
        }
        // Issue ISS-MX333M7J-E8FF6F：文件名封顶 255 字节不等于完整路径能落盘。
        // Windows 传统 MAX_PATH 下，长 outDir + 合法长文件名要到第 k 条才报
        // IO_ERROR；这里在逐轨渲染/写盘**之前**一次拒绝，批次不会写出前 k−1 条。
        enforce_windows_path_limit(path, request)?;
        store::guard_file_output(path, Some(project_path), "wav")?;
        if path.exists() {
            return Err(collisions_fault(&[path], "目标文件已存在"));
        }
    }
    // manifest 也是本批的生成落点：不得是工程/锁文件或目录；既有 manifest
    // 仍按原语义由原子写覆盖（这里只在受保护目标上拒绝）。
    let manifest_path = request.out_dir.join(STEMS_MANIFEST_FILE_NAME);
    enforce_windows_path_limit(&manifest_path, request)?;
    store::guard_file_output(&manifest_path, Some(project_path), "json")?;
    let planned_ids = planned
        .iter()
        .map(|(track_id, _, _, _, _)| *track_id)
        .collect::<Vec<_>>();
    // T-FIX-2003176：基线渲染期间也可能置位；进入逐轨循环前先收手，
    // 此时一条文件都还没写，missing = 全部计划轨。
    if is_cancelled(cancel) {
        return Ok(cancelled_batch(
            request,
            Vec::new(),
            skipped,
            1,
            basis.frames,
            project.sample_rate().hz(),
            planned_ids,
            Vec::new(),
        ));
    }
    // 5. 逐轨渲染（`sink` 有值 ⇒ 渲完这条立刻写盘并释放字节）。
    let mut stems = Vec::with_capacity(planned.len());
    // T-FIX-691：流式落盘各文件的持久化警告（`sink` 的 `Durability` 读数），
    // 随批次带回（[`StemBatch::durability_warnings`]）。
    let mut durability_warnings: Vec<String> = Vec::new();
    let mut renders = 1_usize;
    // T-FIX-1932：已出分轨的逐字节哈希（`artifact.sha256` = 盘上文件字节的哈希）
    // → 首条轨的身份；后来者字节重复时在 manifest 里标 `duplicateOf`。
    let mut seen_hashes: BTreeMap<String, EntityId> = BTreeMap::new();
    // T-FIX-936：逐轨循环起时报一次起始采样（总数已定）；此后每条分轨
    // 渲染＋落盘完成后报一次。基线渲染本身没有单独的采样 —— 它在第一个
    // 可数单位之前，宿主侧的同步"正在导出"写态覆盖那一段。
    let total = planned.len();
    progress(&StemProgress {
        done: 0,
        total,
        current: None,
    });
    for (position, (track_id, name, file_name, path, kind)) in planned.into_iter().enumerate() {
        // 渲染前：取消立即收手，当前轨及其后全部记 missing。
        if is_cancelled(cancel) {
            return Ok(cancelled_batch(
                request,
                stems,
                skipped,
                renders,
                basis.frames,
                project.sample_rate().hz(),
                planned_ids[position..].to_vec(),
                durability_warnings,
            ));
        }
        let mut stem_project = project_without_audition(project);
        match &kind {
            StemKind::Source => {
                // 只留这一条源节点可闻：其余源节点**在克隆上**静音（D3 的克隆-改-重渲染）。
                // 总线与 master 不动 —— 它们是这一条信号的通路，静音它们会连目标一起消掉。
                for &node in &source_nodes {
                    if node == track_id {
                        continue;
                    }
                    if let Some(track) = stem_project.tracks.get_mut(&node) {
                        track.mute = true;
                    }
                }
            }
            StemKind::Bus {
                ancestors,
                descendants,
            } => {
                // ⭐ 总线隔离（线 G ⑪）：只留**喂入祖先**的内容，其余一律摘除，
                // 再取主总线输出 —— 主总线上剩下的就只有这条总线的贡献。
                // - 祖先之外的源节点：静音（与源 stem 同一条手法）；
                // - 祖先之外的总线源节点：只摘它自己的片段/采样器、**不**静音
                //   —— 静音会把它的输出级归零，连路过它的目标信号一起消掉
                //   （下游总线正是目标到主总线的通路）；
                // - 音频边只留"祖先 ∪ 后代"内部且流经本总线的边：喂入源绕过
                //   本总线直达下游/主总线的旁路边必须剪除，否则同一份信号会
                //   绕开总线再混进来一份。侧链边不载音频，原样保留。
                for &node in &source_nodes {
                    if ancestors.contains(&node) {
                        continue;
                    }
                    if let Some(track) = stem_project.tracks.get_mut(&node) {
                        track.mute = true;
                    }
                }
                for &node in &content_bus_nodes {
                    if ancestors.contains(&node) {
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
                        return true;
                    }
                    let (source, destination) = (edge.source_node, edge.destination_node);
                    if !flow.contains(&source) || !flow.contains(&destination) {
                        return false;
                    }
                    // 旁路边：祖先 → 后代、两端都不是本总线 ⇒ 不流经本总线。
                    !(ancestors.contains(&source)
                        && descendants.contains(&destination)
                        && source != track_id
                        && destination != track_id)
                });
            }
        }
        let stem_request = stem_render_request(&stem_project, Some(basis.frames), Some(path));
        let artifact = render::build(&stem_project, project_path, &stem_request, now_ms, assets)?;
        renders = renders.saturating_add(1);
        // 写盘前：若渲染期间点了取消，当前轨的字节一个都不落盘。
        if is_cancelled(cancel) {
            return Ok(cancelled_batch(
                request,
                stems,
                skipped,
                renders,
                basis.frames,
                project.sample_rate().hz(),
                planned_ids[position..].to_vec(),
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
            // ⛔ 先读数再挪走 `artifact`：`bytes_len` 同理（见下方字段注释）。
            audio_clips_rendered: artifact.audio_clips,
            audio_clips_skipped: artifact.audio_clips_unrendered,
            bytes_len: artifact.bytes.len(),
            // T-FIX-647：本轨的通道条遮挡预警 —— 按**原工程**逐轨现算（见字段注释）。
            // 判定与 `artifact` 无关，在挪走它之前算好。
            strip_warning: render::ignored_strip_devices_warning(&project.tracks, &[track_id]),
            track_kind: source.kind,
            duplicate_of: None,
            artifact,
        };
        // T-FIX-1932：逐字节重复 ⇒ 后来者标 `duplicateOf`（前者不动）。
        // `artifact.sha256` 是盘上文件字节的哈希（manifest 判据已核对过二者一致），
        // 不必对几十 MB 的字节再算一次哈希；⛔ 必须在流式落盘清空 `bytes` 之前读。
        let duplicate_of = seen_hashes.get(&row.artifact.sha256).copied();
        if duplicate_of.is_none() {
            seen_hashes.insert(row.artifact.sha256.clone(), track_id);
        }
        row.duplicate_of = duplicate_of;
        if let Some(write) = sink.as_mut() {
            match (**write)(&row.path, &row.artifact.bytes) {
                Ok(durability) => {
                    // T-FIX-691：`rename` 成功但刷目录失败 = 已提交、持久化未确认 ——
                    // 警告收进批次，不回滚、不说失败（同文案去重）。
                    if let Some(warning) = durability.warning() {
                        push_durability_warning(&mut durability_warnings, warning);
                    }
                }
                Err(fault) => {
                    let remaining = planned_ids[position..].to_vec();
                    // T-FIX-2003176：部分成功语义必须落进 manifest —— 已完成的
                    // stem 保留，缺失轨点名，续跑无需重渲已完成轨。manifest 自身
                    // 写失败不覆盖原始写盘错误（原 Fault 仍是主回执）。
                    write_partial_manifest_on_write_failure(
                        request,
                        &stems,
                        &skipped,
                        renders,
                        basis.frames,
                        project.sample_rate().hz(),
                        &remaining,
                        &durability_warnings,
                    );
                    return Err(write_failed(
                        request,
                        &stems,
                        &row,
                        &remaining,
                        renders,
                        basis.frames,
                        project.sample_rate().hz(),
                        &fault,
                        &durability_warnings,
                    ));
                }
            }
            // ⭐ 已落盘 ⇒ 这份字节不再有读者。`Vec::new()` 立刻归还，峰值因此只有
            //    "一条"而不是"一条 × 已出轨数"。
            row.artifact.bytes = Vec::new();
        }
        // T-FIX-936：这条分轨渲染＋落盘完成，报一次进度（轨名带给宿主拼读数）。
        progress(&StemProgress {
            done: position + 1,
            total,
            current: Some(row.name.clone()),
        });
        stems.push(row);
    }
    // ⛔ 不做隐式 ` (1)` 去重：文件名前缀的序号在**全部**非 master 轨上唯一，
    //    两条不同轨不可能撞同一个落点（清洗只改字符、不改序号）。
    let cancelled = is_cancelled(cancel) && stems.len() < total;
    let missing_track_ids = if cancelled {
        planned_ids.into_iter().skip(stems.len()).collect()
    } else {
        Vec::new()
    };
    Ok(StemBatch {
        request: request.clone(),
        stems,
        skipped,
        renders,
        basis_frames: basis.frames,
        sample_rate: project.sample_rate().hz(),
        streamed: sink.is_some(),
        durability_warnings,
        cancelled,
        missing_track_ids,
    })
}

/// ⭐ 逐条原子落盘（唯一的副作用点，D5）。
///
/// 第 k 条失败时：前 k−1 条**保留不删**，回一条 `IO_ERROR` + `errorKind:"stemWriteFailed"`，
/// `data` 里给出 `completedStems` / `failedTrackId` / `failedReason` / `orphanedFiles` /
/// `resumeFrom`。⛔ 不用 `"reason"` 这个键名 —— 它是故障词汇表冻结面的字面量，新增一处
/// 就要重钉一次金标（见 `docs/DEVELOPMENT_LEDGER.md` 的 `fault_vocabulary` 条目）。
/// ⭐ 把批次 manifest 原子写到 `outDir/stems-manifest.json`（报告 ⑩）。
///
/// 内容 = [`StemBatch::manifest_value`] 的 pretty JSON + 末尾换行。写失败
/// ⇒ 原样回 [`Fault`]（`IO_ERROR`）：分轨已落盘但 manifest 没落盘时**不许**
/// 假装整批完整成功，调用方据错误知道索引缺失、可重跑补齐。
///
/// # Errors
///
/// 序列化失败或原子写失败时返回 [`Fault`]。
pub fn write_manifest(batch: &StemBatch) -> Result<PathBuf, Fault> {
    write_manifest_with_durability(batch, &[]).map(|(path, _)| path)
}

/// [`write_manifest`] 的带持久化读数版（T-FIX-691）。
///
/// `durability_warnings` 是各分轨文件的警告（写进 manifest 内容的
/// `durabilityWarnings` 槽位）；返回值第二项是 **manifest 自身**写盘的警告
/// （`None` = 完全落盘）。manifest 自己的警告不能写进 manifest 内容（先有鸡
/// 还是先有蛋），由调用方并进响应回执。
pub fn write_manifest_with_durability(
    batch: &StemBatch,
    durability_warnings: &[String],
) -> Result<(PathBuf, Option<String>), Fault> {
    let path = batch.manifest_path();
    // 这里刻意不再做目录形状检查：`write_manifest` 是历史公开入口，T-FIX-501
    // 用"manifest 落点是目录"制造 I/O 失败来钉部分成功回执。MCP 的导出路径已在
    // `export_with_sink` 的落点预检里过统一门（目录/工程/锁都会在渲染前拒绝）。
    let mut text =
        serde_json::to_string_pretty(&batch.manifest_value(&batch.stems, durability_warnings))
            .map_err(|error| {
                super::error::from_io(
                    "序列化分轨 manifest",
                    &std::io::Error::new(std::io::ErrorKind::InvalidData, error),
                )
            })?;
    text.push('\n');
    // ⭐ T-FIX-501：manifest 失败时**如实说明分轨已落盘**（见 [`manifest_failed`]）。
    // 修前这里是裸 `?`：错误只带 `write_project_atomic` 的 I/O 原因，用户看不出
    // "N 条分轨已经完整躺在盘上、只需补写 manifest"，最可能的反应是重跑整批渲染
    // （大工程数分钟到数十分钟，全部白付）。
    // T-FIX-691：走带持久化读数的入口（旧入口把 manifest 自身的第 3.5 步警告
    // 静默吞掉）；失败口径不变（仍是 `Fault`），警告随返回值带回。
    let durability = store::write_project_atomic_with_durability(&path, text.as_bytes())
        .map_err(|fault| manifest_failed(batch, &fault, durability_warnings))?;
    Ok((path, durability.warning().map(str::to_owned)))
}

/// manifest 落盘失败的**部分成功回执**（T-FIX-501）。
///
/// 与 [`write_failed`]（D5：第 k 条分轨写失败）同一族纪律 —— 部分成功是一等状态，
/// 必须如实报出来，⛔ 不许让"manifest 没写成"看起来像"整批作废"：
///
/// - `message` 里直接写出**已落盘几条**、以及"只需补写 manifest，⛔ 不必重跑渲染"；
/// - `data.completedStems` 给已落盘的清单（**逐条实测盘上存在**，⛔ 不按"应该写过"推断）；
/// - `data.resumeFrom.action = "rewriteManifestOnly"`：续跑口径与 D5 的"剩下的轨"
///   不同 —— 分轨全在，只差 manifest 这一个文件；
/// - `data.manifestPath` 指出缺的是哪个文件。
///
/// ⚠ `write_manifest` 是 `pub`，理论上可以在"一条分轨都没写"时被单独调用 ⇒ 这里的
/// "已落盘 N 条"一律用 `path.exists()` **实测**，0 条时就照实说 0 条（⛔ 不撒谎）。
fn manifest_failed(
    batch: &StemBatch,
    fault: &Fault,
    // T-FIX-691：失败前已落盘各文件的持久化警告 —— 部分成功回执同样不得静默丢弃。
    durability_warnings: &[String],
) -> Fault {
    // ⭐ 错误码**原样继承**：`write_project_atomic` 在磁盘满时给的是 `DiskFull`，
    // 不许在这里统一降级成 `IoError` —— 那会把"磁盘满"这条可操作信息洗掉。
    let (failed_code, failed_reason, inner_data) = match fault {
        Fault::Domain {
            code,
            message,
            data,
        } => (*code, message.clone(), data.clone()),
        Fault::Impl { error } => (ErrorCode::IoError, error.message.clone(), None),
    };
    // 实测：盘上真的存在的才算"已落盘"。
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
            // ⭐ 与 D5 的 resumeFrom（剩下的轨）**语义不同**：分轨已经全在，
            //    续跑只需要写 manifest 这一个文件。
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
    // T-FIX-691：已落盘文件的持久化警告同样进部分成功回执（条件键，无警告不加）。
    let mut data = Value::Object(data);
    insert_durability_warnings(&mut data, durability_warnings);
    Fault::domain_with_data(failed_code, message, data)
}

/// ⭐ 逐条原子落盘（唯一的副作用点，D5）。
///
/// 第 k 条失败时：前 k−1 条**保留不删**，回一条 `IO_ERROR` + `errorKind:"stemWriteFailed"`，
/// `data` 里给出 `completedStems` / `failedTrackId` / `failedReason` / `orphanedFiles` /
/// `resumeFrom`。全部成功后另写 manifest（[`write_manifest`]）。
pub fn write(batch: &StemBatch) -> Result<Value, Fault> {
    // T-FIX-1023：`write` 是公开落盘口，不能假设调用方一定先走过 `export`。
    // 这里没有活跃工程上下文，仍能拒绝目录、既有 `.yeban` / `.yeban.lock`
    // 与 outDir 里的受保护 manifest 落点。
    store::guard_directory_output(&batch.request.out_dir, None)?;
    for row in &batch.stems {
        store::guard_file_output(&row.path, None, "wav")?;
    }
    store::guard_file_output(&batch.manifest_path(), None, "json")?;
    // ⭐ 已经在 [`export_streaming`] 里写穿的批次：⛔ 不重写。
    //    重写一次不会错（同一条 `write_project_atomic`、同样的字节），但它会白花
    //    一倍磁盘带宽，而且在"字节已释放"之后 `artifact.bytes` 是空数组 —— 那会写出
    //    一个 0 字节文件。这条短路是"同一批字节只写一次"的护栏。
    if batch.streamed {
        // T-FIX-691：行级警告已在流式落盘时收进批次；这里再并 manifest 自身的警告。
        let (_path, manifest_warning) =
            write_manifest_with_durability(batch, &batch.durability_warnings)?;
        let mut warnings = batch.durability_warnings.clone();
        if let Some(warning) = manifest_warning.as_deref() {
            push_durability_warning(&mut warnings, warning);
        }
        return Ok(batch.response_data(&batch.stems, &warnings));
    }
    // B6（2026-11-14）：写盘口建目录（[`validate`] 只读不建；`dryRun` 不走到
    // 这里 ⇒ 预览不落盘也不建目录）。
    std::fs::create_dir_all(&batch.request.out_dir)
        .map_err(|error| super::error::from_io("创建分轨输出目录", &error))?;
    // T-FIX-691：逐条走带持久化读数的入口，警告收进本批（失败时同样进部分成功回执）。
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
                );
                return Err(write_failed(
                    &batch.request,
                    &batch.stems[..position],
                    row,
                    &remaining,
                    batch.renders,
                    batch.basis_frames,
                    batch.sample_rate,
                    &fault,
                    &warnings,
                ));
            }
        }
    }
    let (_path, manifest_warning) = write_manifest_with_durability(batch, &warnings)?;
    if let Some(warning) = manifest_warning.as_deref() {
        push_durability_warning(&mut warnings, warning);
    }
    Ok(batch.response_data(&batch.stems, &warnings))
}

/// T-FIX-2003176：写盘失败时尽力写一份**部分成功 manifest**。
///
/// D5 的真意是"前 k−1 条保留"：既然如此，就必须留下可恢复索引，否则进程退出后
/// 只剩一堆无 manifest 的 wav，调用方无法知道缺哪条。这里在返回 `write_failed`
/// **之前**写 manifest：`partial:true` + `missingTracks` + `resumeFrom`，已完成轨
/// 带 `sha256/bytes/frames` 可供断点核对。
///
/// ⚠ 这是 best-effort：磁盘满 / 目标被占时 manifest 也可能写不成，此时原样返回
/// 写盘错误（manifest 自身失败 ⛔ 不覆盖、不降级原始 `Fault`）。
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
) {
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
        // 与 `StemBatch::manifest_value` 同一口径：写失败也是部分批次。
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
///
/// 参数是**显式**的一批，而不是 `&StemBatch`：流式路径失败时批次还没构造出来
/// （后面的轨一次都没渲染），而有用的读数（已写清单 / 剩余清单 / 成本）全都已经
/// 在手上了。硬造一个假的 `StemBatch` 只会让"剩余"变成谎话。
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
    // T-FIX-691：失败前已落盘各文件的持久化警告 —— 部分成功回执也是"导出路径"，
    // 已写文件的警告同样不得静默丢弃。
    durability_warnings: &[String],
) -> Fault {
    let (failed_reason, inner_data) = match fault {
        Fault::Domain { message, data, .. } => (message.clone(), data.clone()),
        Fault::Impl { error } => (error.message.clone(), None),
    };
    // `orphanedFiles`：**实测**盘上存在、却不属于 `completed` 的落点。
    //
    // 只有"写过的"才可能在盘上，而写过的都在 `completed` 里 ⇒ 唯一候选是失败那条
    // 自己的残留（`write_project_atomic` 失败时可能已经 rename 了一部分）。这条
    // 口径对流式与两阶段**同一条**：两阶段里"已渲未写"的行根本不存在于盘上。
    let orphaned = std::iter::once(failed.path.clone())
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
    data.insert(
        "rollback".to_owned(),
        json!("none: 已落盘的分轨不会被删除 (删用户盘上的文件比留一个如实的 orphanedFiles 危险)"),
    );
    // T-FIX-691：已落盘文件的持久化警告同样进部分成功回执（条件键，无警告不加）。
    let mut data = Value::Object(data);
    insert_durability_warnings(&mut data, durability_warnings);
    Fault::domain_with_data(
        ErrorCode::IoError,
        format!(
            "分轨落盘在第 {} 条失败: {} (前 {} 条已保留在盘上)",
            completed.len() + 1,
            failed.file_name,
            completed.len()
        ),
        data,
    )
}

/// 落点冲突的结构化拒绝（预检阶段，还没写任何字节）。
///
/// ⭐ T-FIX-62 / P1-D：码是 `CONFLICT` 不是 `INVALID_PARAMETER_RANGE` ——
/// 参数本身合法（目录、文件名都对），拒绝的理由是**盘上现状与请求相撞**
/// （目标已被既有文件占用），那是冲突类语义；`INVALID_PARAMETER_RANGE`
/// 留给「参数值本身非法」（如 `outDir` 不是目录、空 `trackIds`）。
/// （`store::guard_file_output` 的工程/锁文件同路径仍是 `INVALID_PARAMETER_RANGE`：
/// 那是参数指向受保护文件，与占用无关，且是多条导出路径共用的守卫。）
fn collisions_fault(paths: &[&PathBuf], why: &str) -> Fault {
    Fault::domain_with_data(
        ErrorCode::Conflict,
        format!("分轨落点冲突: {why} (⛔ 不做隐式改名, 也不覆盖既有文件)"),
        json!({
            "conflictingPaths": paths
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
            "why": why,
            "hint": "换一个空目录 (outDir), 或先移走这些文件",
        }),
    )
}

/// 把工程里的**试听状态**复位成"全部可闻"（D4）。
///
/// `track_is_audible(track, any_solo)` 的语义是 `!mute && (!any_solo || solo || solo_safe)`：
/// 工程里只要有任何 `solo`，非 `solo_safe` 的轨就不发声 ⇒ 照搬这条门，批次内容会随
/// 用户上一次按了哪个独听键而漂移。分轨是给下游用的素材，不是试听快照。
///
/// 同时按 D3 摘掉**母带链上的插入**：分轨是轨后输出，不是总线快照。
fn project_without_audition(project: &YebanProjectV1) -> YebanProjectV1 {
    let mut clone = project.clone();
    for track in clone.tracks.values_mut() {
        track.mute = false;
        track.solo = false;
        track.solo_safe = false;
    }
    if let Some(master) = clone.tracks.get_mut(&clone.master_bus_track_id) {
        master.devices.clear();
    }
    clone
}

/// 构造一次分轨渲染请求：32-bit Float、**不归一化**、帧数钉死、逐轨不同落点。
///
/// ⚠ `normalize` 恒 `false` 是有意的：归一化是**母带**动作（整批共用一个增益），
/// 逐轨各归一次会让各条之间的电平关系失真，下游就没法混了。
fn stem_render_request(
    project: &YebanProjectV1,
    frames: Option<u64>,
    path: Option<PathBuf>,
) -> render::RenderRequest {
    render::RenderRequest {
        // 分轨只有 WAV 口径（`STEM_FILE_EXTENSION`）；超过 4 GiB 时 `yeban-render`
        // 自己把容器升级成 RF64，`container` 字段如实回报。
        format_index: 0,
        sample_rate: project.sample_rate(),
        normalize: false,
        frames,
        duration_seconds_bits: None,
        target_lufs_bits: None,
        mastering_clipper_bits: None,
        path,
        contributions: false,
        // ⭐ 审评 2026-10-31（P1-1）：分轨工具没有 threads 实参 ⇒ 基线走缺省多线程
        //（本函数不接调用方请求，`request` 也不在作用域里，⛔ 不虚构继承）。
        threads: None,
        sample_format: render::SampleFormat::Float32,
        // 分轨与母带**同一份**预算：`stems` 没有预算实参 ⇒ 用缺省（缺省必须容得下
        // 真实乐器，见 `SampleLimits` 的文档）⇒ 分轨出的每一轨与母带里那一轨逐位同源。
        sample_limits: render::SampleLimits::default(),
        // 分轨没有区间实参 ⇒ 恒全程渲染（部分渲染只在 `yeban_render_master`）。
        start_tick: None,
        end_tick: None,
        adm: render::AdmMetadata::empty(),
    }
}

/// 从分轨文件名前缀找出**可见的序号空档**，返回 `0001-0004,0007-0008` 形状。
///
/// 序号规则是工程非 master 轨序；被 `trackIds` 过滤或最终跳过的轨照样占号。
/// 本函数只报**从 1 到已导出最大序号**之间实际缺失的号，尾随未导出的轨不制造
/// 虚构空档；没有可见空档（或没有任何可解析的文件名）⇒ `None`。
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
///
/// 规则：保留 **Unicode 字母与数字**（`char::is_alphanumeric`，含汉字、假名、谚文、
/// 带重音的拉丁字母等）与 `.`/`_`/`-`，其余**逐个**换成 `_`；去掉首尾的 `.`/`_`；
/// 空结果回退成 `track`（回退是**确定的**，不是随机）。路径分隔符、控制字符与
/// Windows 禁用字符（`< > : " / \ | ? *`）都不在保留集内，照旧被换掉 ⇒ 清洗
/// 结果里不存在目录分隔，轨名带不进路径穿越。
/// 文件名总长封顶 [`STEM_FILE_NAME_MAX_BYTES`] 字节：超限时把清洗后的名字按
/// **整字**截断到预算内，截断后尾部的 `.`/`_` 再剥一次。汉字每字 3 字节，
/// 不封顶时八十余字的中文轨名即越过 255 字节的文件系统上限，写盘必然失败。
/// 形状 = `<index>.<sanitized-track-name>.wav`，`index` 是**工程内轨顺序**的十进制（`1` 起）。
///
/// 序号宽度 = [`STEM_INDEX_MIN_WIDTH`] 起，按 `track_count`（工程里的**全部**轨数，含
/// master —— 宽度只要随总量增长即可，⛔ 不需要精确）加宽。用全量而不是"本批条数"是为了
/// 让"导出其中 2 条"与"导出全部 20 条"给出**同一个文件名**：同一工程的分轨名不随筛选条件
/// 漂移，否则两次导出的产物无法互认。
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
    // 名字段的字节预算 = 总长上限 − 序号 − 两个 `.` − 扩展名。
    let base_budget = STEM_FILE_NAME_MAX_BYTES - width - 1 - 1 - STEM_FILE_EXTENSION.len();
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
mod tests {
    use super::*;

    /// 清洗规则的唯一权威是 **ADR-0030 D7**（2026-11-13 修订）：保留 Unicode
    /// 字母/数字与 `.`/`_`/`-`、其余逐个 `_`、首尾的 `.`/`_` 剥掉、空结果回退
    /// `track`、总长封顶 [`STEM_FILE_NAME_MAX_BYTES`] 字节。下面的期望值全部
    /// 按这条规则实测得出。
    #[test]
    fn file_name_keeps_unicode_letters_and_pads_the_index() {
        // 空格换成一个 `_`；汉字是 Unicode 字母，原样保留（修订前被削成 `_`
        // 再被首尾剥离吃掉，纯中文轨名整段消失）。
        assert_eq!(
            stem_file_name(1, 3, "Lead Vox 主唱"),
            "0001.Lead_Vox_主唱.wav"
        );
        assert_eq!(stem_file_name(42, 99, "drum-kit.2"), "0042.drum-kit.2.wav");
    }

    #[test]
    fn pure_chinese_track_names_survive_and_stay_distinct() {
        // 两条纯中文轨名各自可读，不再一起塌成 `track`。
        assert_eq!(stem_file_name(1, 3, "鼓组"), "0001.鼓组.wav");
        assert_eq!(stem_file_name(2, 3, "帮腔"), "0002.帮腔.wav");
        // `/` 仍是路径分隔符：逐个换成 `_`，名字里带不进目录。
        assert_eq!(stem_file_name(1, 3, "鼓组/帮腔"), "0001.鼓组_帮腔.wav");
        // 符号（emoji）不在保留集内：换成 `_` 后被首尾剥离吃掉。
        assert_eq!(stem_file_name(1, 3, "鼓组🥁"), "0001.鼓组.wav");
    }

    #[test]
    fn overlong_names_are_truncated_on_a_char_boundary_within_the_byte_cap() {
        // 名字段预算 = 255 − 4（序号）− 1 − 1 − 3（`.wav`）= 246 字节。
        // 汉字每字 3 字节 ⇒ 82 字封顶，截断点落在整字边界上。
        let chinese = "鼓".repeat(200);
        let file_name = stem_file_name(1, 3, &chinese);
        assert_eq!(file_name, format!("0001.{}.wav", "鼓".repeat(82)));
        assert!(file_name.len() <= STEM_FILE_NAME_MAX_BYTES);
        // ASCII 长名同口径：246 个字符封顶。
        let ascii = "a".repeat(300);
        assert_eq!(
            stem_file_name(1, 3, &ascii),
            format!("0001.{}.wav", "a".repeat(246))
        );
    }

    #[test]
    fn path_separators_and_dot_only_names_fall_back_to_track() {
        // 纯点号：整个被首尾剥离吃掉 ⇒ 空结果 ⇒ 确定回退。
        assert_eq!(stem_file_name(1, 3, ".."), "0001.track.wav");
        // `/` 换成 `_` 后名字里**不再有分隔符**，中段的 `..` 因此只是普通字符，
        // 既不构成目录穿越也无需改写（`.` 在保留集内）。
        assert_eq!(stem_file_name(1, 3, "a/../../b"), "0001.a_.._.._b.wav");
        assert_eq!(stem_file_name(1, 3, "   "), "0001.track.wav");
    }

    #[test]
    fn stem_index_gaps_name_the_visible_holes_in_global_order() {
        assert_eq!(
            stem_index_gaps(["0005.Track5.wav", "0006.Track6.wav", "0009.Track9.wav"]),
            Some("0001-0004,0007-0008".to_owned())
        );
        assert_eq!(
            stem_index_gaps(["0001.Lead.wav", "0002.Pad.wav", "0003.Bass.wav"]),
            None
        );
        assert_eq!(
            stem_index_gaps(["0002.Pad.wav", "0003.Bass.wav"]),
            Some("0001".to_owned())
        );
        assert_eq!(stem_index_gaps(["not-a-stem.wav"]), None);
    }

    #[test]
    fn index_width_grows_with_the_project_track_count() {
        // 下限 [`STEM_INDEX_MIN_WIDTH`] = 4；总轨数的十进制位数更宽时按位数加宽。
        assert_eq!(stem_file_name(7, 3, "a"), "0007.a.wav");
        assert_eq!(stem_file_name(7, 99_999, "a"), "00007.a.wav");
        assert_eq!(stem_file_name(7, 999_999, "a"), "000007.a.wav");
    }

    /// Windows 传统 `MAX_PATH = 260` 含结尾 NUL ⇒ 路径本身最多 259 个 UTF-16 单元。
    /// 260 必须拒；259 必须放行。用合成路径直接测判定，不依赖运行平台。
    #[test]
    fn windows_path_budget_rejects_260_units_and_accepts_259() {
        let out_dir = Path::new("C:\\stems");
        // `C:\` 是 3 个单元：257 个 a ⇒ 260；256 个 a ⇒ 259。
        let too_long = PathBuf::from(format!("C:\\{}", "a".repeat(257)));
        let at_limit = PathBuf::from(format!("C:\\{}", "a".repeat(256)));

        let fault = path_length_fault(&too_long, out_dir, 259).expect("260 单元必须拒绝");
        assert_eq!(
            fault.domain_code(),
            Some(ErrorCode::InvalidParameterRange),
            "超限必须走既有的参数错误码"
        );
        match fault {
            Fault::Domain {
                data: Some(data), ..
            } => {
                assert_eq!(data["rule"], json!("stemPathTooLong"));
                assert_eq!(data["pathChars"], json!(260));
                assert_eq!(data["maxPathChars"], json!(259));
            }
            other => panic!("期望带 data 的领域失败，实际 {other:?}"),
        }
        assert!(
            path_length_fault(&at_limit, out_dir, 259).is_none(),
            "259 单元正好是给结尾 NUL 留一位的合法上限"
        );
    }

    /// 两条豁免的 `reason` 必须是**字面量**站点（`crates/yeban-mcp/tests/fault_vocabulary.rs`
    /// 的冻结面只认字面站点），同级键也必须就是黄金表登记的那三个。
    #[test]
    fn skipped_rows_carry_a_literal_reason_and_exactly_three_keys() {
        use std::str::FromStr;
        let track_id = EntityId::from_str("01J8ZR00000000000000000001").expect("合法 ULID");
        for (reason, label) in [
            (SkipReason::MasterBusTrack, "masterBusTrack"),
            (SkipReason::NotASourceNode, "notASourceNode"),
        ] {
            let row = SkippedTrack {
                track_id,
                name: "Lead".to_owned(),
                reason,
                hint: None,
            }
            .to_value();
            assert_eq!(row["reason"], json!(label));
            // 键**集合**必须就是黄金表登记的那三个。顺序上 `serde_json::Map` 默认由
            // `BTreeMap` 承载（本仓库不开 `preserve_order`），实测序即字典序 ——
            // 这与 `json!` 里的书写顺序无关，且同样是**确定**的。
            assert_eq!(
                row.as_object().expect("对象").keys().collect::<Vec<_>>(),
                vec!["name", "reason", "trackId"],
                "同级键集合必须和黄金表一致（字典序 = BTreeMap 承载）"
            );
        }
    }

    /// 空 `trackIds` 数组必须响亮拒绝（⛔ 不静默导出零条、也不当成全部）。
    #[test]
    fn empty_track_ids_array_is_rejected_loudly() {
        let dir = std::env::temp_dir();
        let mut arguments = Map::new();
        arguments.insert("outDir".to_owned(), Value::from(dir.display().to_string()));
        arguments.insert("trackIds".to_owned(), json!([]));
        let fault = validate(&arguments).expect_err("空 trackIds 必须被拒绝");
        match fault {
            Fault::Domain { code, message, .. } => {
                assert_eq!(code, ErrorCode::InvalidParameterRange);
                assert!(message.contains("trackIds"), "文案必须点名: {message}");
            }
            other => panic!("必须是领域故障: {other:?}"),
        }
    }

    /// manifest 形状：格式标识 + 每条 stem 的 trackId/轨名/文件名/sha256 都在。
    #[test]
    fn manifest_value_carries_format_and_per_stem_identity() {
        use std::str::FromStr;
        let track_id = EntityId::from_str("01J8ZR00000000000000000001").expect("合法 ULID");
        let batch = StemBatch {
            request: StemRequest {
                out_dir: PathBuf::from("/tmp/stems-out"),
                track_ids: Some(vec![track_id]),
                include_buses: false,
            },
            stems: Vec::new(),
            skipped: vec![SkippedTrack {
                track_id,
                name: "Master".to_owned(),
                reason: SkipReason::MasterBusTrack,
                hint: None,
            }],
            renders: 1,
            basis_frames: 48_000,
            sample_rate: 48_000,
            streamed: false,
            durability_warnings: Vec::new(),
            cancelled: false,
            missing_track_ids: Vec::new(),
        };
        let value = batch.manifest_value(&batch.stems, &[]);
        assert_eq!(value["format"], json!(STEMS_MANIFEST_FORMAT));
        assert_eq!(value["version"], json!(STEMS_MANIFEST_VERSION));
        assert_eq!(value["manifestFileName"], json!(STEMS_MANIFEST_FILE_NAME));
        assert_eq!(value["stemCount"], json!(0));
        assert_eq!(
            batch.manifest_path(),
            PathBuf::from("/tmp/stems-out").join(STEMS_MANIFEST_FILE_NAME)
        );
        assert_eq!(
            value["skippedTracks"][0]["trackId"],
            json!(track_id.to_canonical_string())
        );
        assert_eq!(
            value["request"]["trackIds"][0],
            json!(track_id.to_canonical_string())
        );
    }

    /// `notASourceNode` 行带 `hint` 时，`hint` 作为第四个同级键出现，且两种
    /// 情形（不在图 / 无边到 master）的文案必须可区分。
    #[test]
    fn not_a_source_node_row_carries_its_hint_as_a_fourth_key() {
        use std::str::FromStr;
        let track_id = EntityId::from_str("01J8ZR00000000000000000001").expect("合法 ULID");
        let row = SkippedTrack {
            track_id,
            name: "Lead".to_owned(),
            reason: SkipReason::NotASourceNode,
            hint: Some("这条轨不在 routing_graph.nodes 里".to_owned()),
        }
        .to_value();
        assert_eq!(row["reason"], json!("notASourceNode"));
        assert_eq!(row["hint"], json!("这条轨不在 routing_graph.nodes 里"));
        assert_eq!(
            row.as_object().expect("对象").keys().collect::<Vec<_>>(),
            vec!["hint", "name", "reason", "trackId"],
            "带 hint 的行必须是四键（字典序 = BTreeMap 承载）"
        );
    }

    /// ⭐ T-FIX-501：manifest 落盘失败、且盘上**一条分轨都没有**时，回执必须照实说
    /// "0 条"（⛔ 不许为了显得好看而谎称"部分成功"）。
    ///
    /// `write_manifest` 是 `pub`，可以在任何时刻被单独调用 ⇒ "已落盘几条"一律
    /// 由 `path.exists()` **实测**，这条判据钉的就是实测口径的下界。
    #[test]
    fn a_manifest_failure_with_nothing_on_disk_says_zero_instead_of_claiming_partial() {
        let dir =
            std::env::temp_dir().join(format!("yeban-manifest-fail-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        // 占住 manifest 落点：同名**目录** ⇒ `write_project_atomic` 必失败
        // （跨平台、不依赖只读权限 —— 只读在 root 下挡不住写入）。
        std::fs::create_dir(dir.join(STEMS_MANIFEST_FILE_NAME)).expect("占住 manifest 落点");
        let batch = StemBatch {
            request: StemRequest {
                out_dir: dir.clone(),
                track_ids: None,
                include_buses: false,
            },
            stems: Vec::new(),
            skipped: Vec::new(),
            renders: 1,
            basis_frames: 48_000,
            sample_rate: 48_000,
            streamed: false,
            durability_warnings: Vec::new(),
            cancelled: false,
            missing_track_ids: Vec::new(),
        };
        let fault = write_manifest(&batch).expect_err("manifest 落点是目录 ⇒ 必须失败");
        match fault {
            Fault::Domain {
                code,
                message,
                data,
            } => {
                assert_eq!(code, ErrorCode::IoError, "manifest 写失败是 IO_ERROR");
                assert!(
                    message.contains("没有分轨落在盘上"),
                    "0 条落盘时必须照实说 0 条（⛔ 不许谎称部分成功）: {message}"
                );
                assert!(
                    !message.contains("条分轨已完整落盘"),
                    "0 条落盘时不许说「已完整落盘」: {message}"
                );
                let data = data.expect("必须带结构化回执（D5 同族纪律）");
                assert_eq!(data["errorKind"], json!("stemManifestWriteFailed"));
                assert_eq!(data["partial"], json!(true));
                assert_eq!(
                    data["completedStems"].as_array().map(Vec::len),
                    Some(0),
                    "completedStems 必须是实测的 0 条"
                );
                assert_eq!(
                    data["resumeFrom"]["action"],
                    json!("rewriteManifestOnly"),
                    "续跑口径必须是「只补写 manifest」（与 D5 的剩下的轨不同）"
                );
                assert!(
                    data["manifestPath"]
                        .as_str()
                        .is_some_and(|path| path.ends_with(STEMS_MANIFEST_FILE_NAME)),
                    "回执必须点名缺的是哪个文件: {:?}",
                    data["manifestPath"]
                );
            }
            other => panic!("必须是领域故障: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// ⭐ T-FIX-501：manifest 落盘失败、且分轨**已经落盘**时，回执必须说明
    /// 「N 条分轨已完整落盘」并给出只补写 manifest 的续跑口径。
    ///
    /// MCP 导出路径的落点预检会在渲染前拒绝目录形 manifest（T-FIX-1023），
    /// 因此这条部分成功口径在 `write_manifest` 这一层钉（它仍是写失败时的
    /// 唯一回执出口：磁盘满等预检后失败同样走这里）。
    #[test]
    fn a_manifest_failure_with_landed_stems_says_they_are_already_on_disk() {
        use std::str::FromStr;
        fn landed_row(dir: &Path, file_name: &str, id: &str) -> StemRow {
            let path = dir.join(file_name);
            let bytes = vec![0_u8; 100];
            std::fs::write(&path, &bytes).expect("写已落盘分轨");
            StemRow {
                track_id: EntityId::from_str(id).expect("合法 ULID"),
                name: "Lead".to_owned(),
                file_name: file_name.to_owned(),
                path: path.clone(),
                source_mute: false,
                source_solo: false,
                audio_clips_rendered: 0,
                audio_clips_skipped: 0,
                bytes_len: bytes.len(),
                artifact: render::RenderArtifact {
                    request: render::RenderRequest {
                        format_index: 0,
                        sample_rate: yeban_model::SampleRate::Hz48000,
                        normalize: false,
                        frames: None,
                        duration_seconds_bits: None,
                        target_lufs_bits: None,
                        mastering_clipper_bits: None,
                        path: Some(path.clone()),
                        contributions: false,
                        threads: None,
                        sample_format: render::SampleFormat::Float32,
                        sample_limits: crate::domain::sfz::SampleLimits::default(),
                        start_tick: None,
                        end_tick: None,
                        adm: render::AdmMetadata::empty(),
                    },
                    path,
                    container: render::ContainerName::Riff,
                    sample_rate: 48_000,
                    channels: 2,
                    bit_depth: 32,
                    frames: 0,
                    blocks: 0,
                    block_size: 0,
                    header_bytes: 44,
                    payload_bytes: 0,
                    bytes,
                    sha256: String::new(),
                    master_digest: String::new(),
                    longest_path_frames: 0,
                    node_count: 0,
                    source_nodes: Vec::new(),
                    empty_source_nodes: Vec::new(),
                    sources: Vec::new(),
                    contributions: None,
                    render_range: None,
                    audio_clips: 0,
                    audio_clips_unrendered: 0,
                    notes_silenced: 0,
                    notes_ratcheted: 0,
                    ratchet_pulses: 0,
                    rng_seed: 0,
                    audio_assets: Vec::new(),
                    peak_before: 0.0,
                    peak_after: 0.0,
                    clipped_samples: 0,
                    true_peak_dbtp: None,
                    headroom_db: None,
                    warnings: Vec::new(),
                    plugins_executed: Vec::new(),
                    plugins_not_executed: Vec::new(),
                    normalize_applied: false,
                    normalize_true_peak_trim_db: None,
                    normalize_note: None,
                    loudness: render::LoudnessTarget {
                        target_lufs: None,
                        tolerance_lu: 0.5,
                        measured_lufs: None,
                        delta_lu: None,
                        verdict: render::VERDICT_NO_TARGET,
                        measurement_note: None,
                        applied_gain_db: None,
                        gain_bound: None,
                        before_gain_lufs: None,
                        true_peak_ceiling_dbtp: None,
                        mastering_clipper: None,
                        crest_reduction_db: None,
                        reachable_lufs: None,
                    },
                    originator_reference: String::new(),
                    origination_date: String::new(),
                    origination_time: String::new(),
                    coding_history: String::new(),
                    project_digest: String::new(),
                    rendered_at_unix_ms: 0,
                    automation: render::AutomationReport {
                        tracks: Vec::new(),
                        lanes: 0,
                        evaluable: 0,
                        applied: 0,
                        unsupported: 0,
                    },
                    sidechain_edges_summed_as_ordinary_audio: 0,
                    sidechain_edges_in_routing_graph: 0,
                    sidechain_edges_declared_without_key_input: 0,
                    sidechain_lane_edges_evaluated: 0,
                    lane_chains_declared: 0,
                    lane_chains_unapplied: 0,
                    unsupported: BTreeSet::new(),
                    unsupported_counts: std::collections::BTreeMap::new(),
                },
                strip_warning: None,
                track_kind: yeban_model::TrackKind::Midi,
                duplicate_of: None,
            }
        }
        let dir =
            std::env::temp_dir().join(format!("yeban-manifest-fail-landed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        std::fs::create_dir(dir.join(STEMS_MANIFEST_FILE_NAME)).expect("占住 manifest 落点");
        let batch = StemBatch {
            request: StemRequest {
                out_dir: dir.clone(),
                track_ids: None,
                include_buses: false,
            },
            stems: vec![
                landed_row(&dir, "0001.Lead.wav", "01J8ZR00000000000000000001"),
                landed_row(&dir, "0002.Bass.wav", "01J8ZR00000000000000000002"),
            ],
            skipped: Vec::new(),
            renders: 3,
            basis_frames: 48_000,
            sample_rate: 48_000,
            streamed: false,
            durability_warnings: Vec::new(),
            cancelled: false,
            missing_track_ids: Vec::new(),
        };
        let fault = write_manifest(&batch).expect_err("manifest 落点是目录 ⇒ 必须失败");
        match fault {
            Fault::Domain {
                code,
                message,
                data,
            } => {
                assert_eq!(code, ErrorCode::IoError, "manifest 写失败是 IO_ERROR");
                assert!(
                    message.contains("2 条分轨已完整落盘"),
                    "回执必须说明已落盘条数（实测）: {message}"
                );
                assert!(
                    message.contains("rewriteManifestOnly"),
                    "回执必须给出只补写 manifest 的续跑口径: {message}"
                );
                assert!(
                    !message.contains("整批需重跑"),
                    "已落盘时不许说整批需重跑: {message}"
                );
                let data = data.expect("必须带结构化回执");
                assert_eq!(data["errorKind"], json!("stemManifestWriteFailed"));
                assert_eq!(
                    data["completedStems"].as_array().map(Vec::len),
                    Some(2),
                    "completedStems 必须是实测的 2 条"
                );
                assert_eq!(data["resumeFrom"]["action"], json!("rewriteManifestOnly"));
            }
            other => panic!("必须是领域故障: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// T-FIX-691：`durabilityWarnings` 是**条件键** —— 有警告时出现、无警告时一位都不加，
    /// 且响应与 manifest 两处同口径。
    #[test]
    fn durability_warnings_key_is_conditional_in_response_and_manifest() {
        use std::str::FromStr;
        let track_id = EntityId::from_str("01J8ZR00000000000000000001").expect("合法 ULID");
        let batch = StemBatch {
            request: StemRequest {
                out_dir: PathBuf::from("/tmp/stems-out"),
                track_ids: Some(vec![track_id]),
                include_buses: false,
            },
            stems: Vec::new(),
            skipped: Vec::new(),
            renders: 1,
            basis_frames: 48_000,
            sample_rate: 48_000,
            streamed: false,
            durability_warnings: vec![
                "文件已替换，但目录项未确认持久化（刷目录 `/tmp/stems-out` 失败: 注入）".to_owned(),
            ],
            cancelled: false,
            missing_track_ids: Vec::new(),
        };
        let response = batch.response_data(&batch.stems, &batch.durability_warnings);
        assert_eq!(
            response["durabilityWarnings"][0],
            json!("文件已替换，但目录项未确认持久化（刷目录 `/tmp/stems-out` 失败: 注入）"),
            "响应必须带批次级持久化警告槽位"
        );
        let manifest = batch.manifest_value(&batch.stems, &batch.durability_warnings);
        assert_eq!(
            manifest["durabilityWarnings"][0],
            json!("文件已替换，但目录项未确认持久化（刷目录 `/tmp/stems-out` 失败: 注入）"),
            "manifest 必须带同一条警告"
        );
        // 反面：无警告时两处都不许凭空多出这个键（健康路径形状与从前一致）。
        let clean = StemBatch {
            durability_warnings: Vec::new(),
            ..batch
        };
        assert!(
            clean
                .response_data(&clean.stems, &[])
                .get("durabilityWarnings")
                .is_none(),
            "健康路径响应不得凭空多出 durabilityWarnings"
        );
        assert!(
            clean
                .manifest_value(&clean.stems, &[])
                .get("durabilityWarnings")
                .is_none(),
            "健康路径 manifest 不得凭空多出 durabilityWarnings"
        );
    }

    /// T-FIX-691：`write_manifest_with_durability` —— manifest 自身刷目录失败时
    /// 返回警告（不是 `Err`），文件内容完整在位。
    #[cfg(unix)]
    #[test]
    fn manifest_write_with_directory_sync_failure_returns_a_warning() {
        use std::str::FromStr;
        let track_id = EntityId::from_str("01J8ZR00000000000000000001").expect("合法 ULID");
        let dir = std::env::temp_dir().join(format!(
            "yeban-stems-manifest-dirsync-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let batch = StemBatch {
            request: StemRequest {
                out_dir: dir.clone(),
                track_ids: None,
                include_buses: false,
            },
            stems: Vec::new(),
            skipped: vec![SkippedTrack {
                track_id,
                name: "Master".to_owned(),
                reason: SkipReason::MasterBusTrack,
                hint: None,
            }],
            renders: 1,
            basis_frames: 48_000,
            sample_rate: 48_000,
            streamed: false,
            durability_warnings: Vec::new(),
            cancelled: false,
            missing_track_ids: Vec::new(),
        };
        store::DIR_SYNC_INJECTION.with(|cell| cell.set(true));
        let outcome = write_manifest_with_durability(&batch, &[]);
        store::DIR_SYNC_INJECTION.with(|cell| cell.set(false));

        let (path, warning) = outcome.expect("manifest 刷目录失败必须是警告，不是失败");
        assert_eq!(path, batch.manifest_path());
        let warning = warning.expect("刷目录失败时必须带回警告");
        assert!(
            warning.contains("目录项未确认持久化"),
            "警告必须说清'文件已替换、目录项未确认': {warning}"
        );
        assert!(path.exists(), "manifest 文件必须完整在位");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 三条 MIDI 源轨（`Lead` / `Pad` / `Bass`）汇入 Master —— 与
    /// `crates/yeban-mcp/tests/export_stems.rs` 的夹具同构（各 1 秒音符、音高不同）。
    /// 只在 T-FIX-691 的流式判据里用：`export_streaming` 需要真渲染。
    #[cfg(unix)]
    fn three_track_project_for_durability() -> yeban_model::YebanProjectV1 {
        use std::str::FromStr as _;
        use yeban_model::{
            ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, MidiNote, RoutingEdge,
            RoutingKind, SampleRate, TrackKind, TrackV3, YebanProjectV1,
        };
        fn id(seed: u32) -> EntityId {
            let text = format!("01J8ZR{:0>16}{seed:04}", 0);
            EntityId::from_str(&text).expect("合法 Crockford Base32 ULID")
        }
        let master = id(1);
        let mut project = YebanProjectV1 {
            id: id(999),
            title: "stem durability".to_owned(),
            bpm: 120.0,
            master_bus_track_id: master,
            ..YebanProjectV1::default()
        };
        project.audio_config.sample_rate = SampleRate::Hz48000;
        project.tracks.insert(
            master,
            TrackV3 {
                id: master,
                name: "Master".to_owned(),
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        );
        for (index, name) in ["Lead", "Pad", "Bass"].iter().enumerate() {
            let seed = u32::try_from(index).expect("夹具规模放得进 u32");
            let track = id(2 + seed);
            let clip = id(10 + seed);
            let placement = id(20 + seed);
            let note = id(30 + seed);
            let edge = id(40 + seed);
            let mut params = TrackV3 {
                id: track,
                name: (*name).to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            };
            params.clips.insert(
                placement,
                ClipPlacement {
                    id: placement,
                    clip_id: clip,
                    start_tick: 0,
                    duration_ticks: 1_920,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
            let mut notes = std::collections::BTreeMap::new();
            notes.insert(
                note,
                MidiNote::new(note, 0, 48 + u8::try_from(index * 12).expect("取模"), 1_920),
            );
            project.clip_pool.insert(
                clip,
                ClipPoolEntry {
                    id: clip,
                    name: format!("{name}Clip"),
                    content: ClipContent::Midi { notes },
                },
            );
            project.tracks.insert(track, params);
            project.routing_graph.edges.insert(
                edge,
                RoutingEdge {
                    id: edge,
                    source_node: track,
                    destination_node: master,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            );
        }
        project.routing_graph.nodes = vec![id(2), id(3), id(4), master];
        project
            .validate()
            .unwrap_or_else(|error| panic!("分轨夹具必须合法: {error}"));
        project
    }

    /// T-FIX-2003176：取消令牌在逐轨循环里生效 —— 已完成轨保留、缺失轨点名，
    /// manifest 写 `partial/cancelled/missingTracks/resumeFrom`。
    #[cfg(unix)]
    #[test]
    fn cancellable_streaming_stops_after_first_stem_and_leaves_resumable_manifest() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use yeban_model::ids::AssetHash;

        let dir = std::env::temp_dir().join(format!("yeban-stems-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out_dir = dir.join("stems");
        std::fs::create_dir_all(&out_dir).expect("建分轨目录");
        let project_path = dir.join("demo.yebanproject");
        let project = three_track_project_for_durability();
        let request = StemRequest {
            out_dir: out_dir.clone(),
            track_ids: None,
            include_buses: false,
        };
        let assets: std::collections::BTreeMap<AssetHash, Vec<u8>> =
            std::collections::BTreeMap::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let token = Arc::clone(&cancel);

        let batch = export_streaming_with_progress_cancellable(
            &project,
            &project_path,
            &request,
            1_700_000_000_000,
            &assets,
            Some(token.as_ref()),
            &mut |sample: &StemProgress| {
                // 第一条写完立刻按停止：下一轮渲染前必被检查点拦下。
                if sample.done >= 1 {
                    token.store(true, Ordering::SeqCst);
                }
            },
        )
        .expect("取消不是错误");

        assert!(batch.cancelled, "批次必须标 cancelled");
        assert_eq!(batch.stems.len(), 1, "已完成的第一条必须保留");
        assert_eq!(batch.missing_track_ids.len(), 2, "剩下两条必须点名");
        for row in &batch.stems {
            assert!(
                row.path.exists(),
                "已完成的 stem 必须完整在盘: {}",
                row.path.display()
            );
        }
        // 域入口把 manifest 留给调用方（CLI/GUI 都紧跟着写）；这里照同一顺序补写。
        let manifest_path = write_manifest(&batch).expect("取消也要写 manifest");
        let manifest_text = std::fs::read_to_string(manifest_path).expect("取消也要写 manifest");
        let manifest: Value = serde_json::from_str(&manifest_text).expect("manifest 是 JSON");
        assert_eq!(manifest["cancelled"], json!(true));
        assert_eq!(manifest["partial"], json!(true));
        assert_eq!(manifest["stemCount"], json!(1));
        assert_eq!(manifest["missingStems"], json!(2));
        assert_eq!(
            manifest["resumeFrom"]["action"],
            json!("resumeMissingStems")
        );
        assert_eq!(
            manifest["missingTracks"].as_array().map(Vec::len),
            Some(2),
            "manifest 必须点名缺失轨: {manifest}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 判据（T-FIX-691）：流式落盘时目录刷盘失败 ⇒ 三条分轨仍成功落盘，但批次必须
    /// 带持久化警告；随后 `write` 的响应回执同样带 `durabilityWarnings`
    /// （行级 + manifest 自身的警告去重后同一条）。
    #[cfg(unix)]
    #[test]
    fn streaming_export_carries_directory_sync_warnings_into_the_receipt() {
        use yeban_model::ids::AssetHash;
        let dir = std::env::temp_dir().join(format!("yeban-stems-dirsync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out_dir = dir.join("stems");
        std::fs::create_dir_all(&out_dir).expect("建分轨目录");
        let project_path = dir.join("demo.yebanproject");
        let project = three_track_project_for_durability();
        let request = StemRequest {
            out_dir: out_dir.clone(),
            track_ids: None,
            include_buses: false,
        };
        let assets: std::collections::BTreeMap<AssetHash, Vec<u8>> =
            std::collections::BTreeMap::new();

        store::DIR_SYNC_INJECTION.with(|cell| cell.set(true));
        let batch = export_streaming(
            &project,
            &project_path,
            &request,
            1_700_000_000_000,
            &assets,
        )
        .expect("刷目录失败不是落盘失败");
        let response = write(&batch).expect("写盘必须成功");
        store::DIR_SYNC_INJECTION.with(|cell| cell.set(false));

        assert_eq!(batch.stems.len(), 3, "三条源轨 ⇒ 三条分轨");
        assert_eq!(
            batch.durability_warnings.len(),
            1,
            "同目录三文件文案相同 ⇒ 去重后只留一条: {:?}",
            batch.durability_warnings
        );
        assert!(
            batch.durability_warnings[0].contains("目录项未确认持久化"),
            "警告必须说清'文件已替换、目录项未确认': {:?}",
            batch.durability_warnings
        );
        // 分轨文件完整在位（警告不是失败，不回滚）。
        for row in &batch.stems {
            assert!(row.path.exists(), "分轨文件必须在: {}", row.path.display());
        }
        // 响应回执带批次级槽位（行级 + manifest 自身警告同文案 ⇒ 仍是一条）。
        let warnings = response["durabilityWarnings"]
            .as_array()
            .expect("响应必须带 durabilityWarnings");
        assert_eq!(
            warnings.len(),
            1,
            "响应里的警告去重后应为一条: {warnings:?}"
        );
        assert!(
            warnings[0]
                .as_str()
                .is_some_and(|text| text.contains("目录项未确认持久化")),
            "响应警告必须说清'文件已替换、目录项未确认': {warnings:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
