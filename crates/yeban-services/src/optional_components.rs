//! 可选组件依赖管理与通用下载框架。
//!
//! 设计口径（T-FIX-2020918）：
//! - 每件组件由**清单**登记（id / 名称词条 / 许可 / 是否可选 / 若干文件工件），
//!   内置清单是首个用例 Stem Fission 权重（Small 约 1.8 GB 为默认必需，
//!   Large 约 4.1 GB 为可选件）；`YEBAN_OPTIONAL_MANIFEST` 可替换为外部 JSON
//!   清单，SVS 第三方接口/声码器权重只需追加 `ComponentSpec`，不复制下载逻辑。
//! - 三态：Ready（全部文件大小与 SHA-256 校验通过）、Missing（任一缺失/不符/.part
//!   不算就绪）、Downloading（含 Failed，保留 `.part` 可续传重试）。
//! - 下载框架只有一份：镜像回退、重试退避、HTTP Range 续传、Content-Length 与
//!   SHA-256 对账、磁盘空间预检、取消保留 `.part`、单件失败继续其余并汇总失败清单。
//! - 校验缓存：`(路径, 长度, mtime, 期望 SHA-256) → 结果`；任一字段变化、清单期望
//!   变化、显式 refresh/invalidate、下载结束/失败/取消后失效；UI 只读快照，不在
//!   UI 线程读盘或计算哈希。

//!
//! ## 署名与许可（Stem Fission，首个内置清单）
//!
//! - 上游：`facebook/stem-fission`（<https://huggingface.co/facebook/stem-fission>）。
//! - 代码与权重：MIT（`LICENSE`）。PupuM2D encoder 另受 `LICENSE_PupuM2D` 约束，
//!   再分发权重时须同时保留两份许可声明（清单 `license` 字段与 UI 页脚均展示）。
//! - 清单只登记文件名、字节数与 SHA-256，不内嵌权重本体；下载由本模块的通用框架完成，
//!   SVS 第三方接口与声码器权重复用同一逻辑（追加清单条目即可）。

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest as _, Sha256};

/// 外部权重清单路径覆盖环境变量（替换内置 Stem Fission 清单；判据/测试用）。
pub const MANIFEST_ENV: &str = "YEBAN_OPTIONAL_MANIFEST";
/// 可选组件落盘根覆盖环境变量（默认走平台用户数据目录）。
pub const DATA_DIR_ENV: &str = "YEBAN_OPTIONAL_COMPONENTS_DIR";

/// 首个用例：Stem Fission Small（默认必需件）。
pub const STEM_FISSION_SMALL_ID: &str = "stem-fission-small";
/// 首个用例：Stem Fission Large（可选件，不进缺失计数）。
pub const STEM_FISSION_LARGE_ID: &str = "stem-fission-large";
/// Stem Fission Small 名称 msgid。
pub const STEM_FISSION_SMALL_NAME_KEY: &str = "Stem Fission Small 权重（约 1.8 GB）";
/// Stem Fission Large 名称 msgid。
pub const STEM_FISSION_LARGE_NAME_KEY: &str = "Stem Fission Large 权重（约 4.1 GB）";
/// Stem Fission Small 功能入口 msgid。
pub const STEM_FISSION_SMALL_FEATURE_KEY: &str = "Stem Fission 分离（Small）";
/// Stem Fission Large 功能入口 msgid。
pub const STEM_FISSION_LARGE_FEATURE_KEY: &str = "Stem Fission 分离（Large，可选）";
/// 许可与署名（UI 词表翻译后仍保留原署名/许可标识）。
pub const STEM_FISSION_LICENSE: &str =
    "MIT（代码与权重：facebook/stem-fission）；PupuM2D encoder 另见 LICENSE_PupuM2D";
/// 上游模型页。
pub const STEM_FISSION_SOURCE_URL: &str = "https://huggingface.co/facebook/stem-fission";

/// 一个可下载工件（文件级校验：字节数 + SHA-256；镜像按顺序回退）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactSpec {
    /// 落盘文件名（纯文件名，禁止路径分隔符与 `..`）。
    pub file_name: String,
    /// 期望字节数（必须 > 0）。
    pub size_bytes: u64,
    /// 期望 SHA-256（64 位十六进制，小写比较）。
    pub sha256: String,
    /// 镜像 URL 列表（按顺序回退；单镜像内按策略重试退避）。
    pub mirrors: Vec<String>,
}

/// 一件可选组件：一个或多个工件全部通过校验才算 Ready。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentSpec {
    /// 稳定组件 id（同时作为落盘子目录名）。
    pub id: String,
    /// 名称 msgid（九语词表以中文为源串）。
    pub name_key: String,
    /// 相关功能入口 msgid。
    pub feature_key: String,
    /// 许可说明。
    pub license: String,
    /// 来源/署名人读说明。
    pub attribution: String,
    /// 可选件：永不算缺失、不进顶部计数；仍可单独下载。
    pub optional: bool,
    /// 工件清单（非空）。
    pub artifacts: Vec<ArtifactSpec>,
}

impl ComponentSpec {
    /// 该组件全部工件总字节数。
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.artifacts
            .iter()
            .fold(0u64, |acc, item| acc.saturating_add(item.size_bytes))
    }
}

/// 组件清单校验后的注册表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentRegistry {
    components: Vec<ComponentSpec>,
}

impl ComponentRegistry {
    /// 由普通清单构造并校验（id/文件名/大小/SHA-256/镜像）。
    pub fn from_components(components: Vec<ComponentSpec>) -> Result<Self, String> {
        if components.is_empty() {
            return Err("component manifest is empty".to_owned());
        }
        let mut ids = std::collections::BTreeSet::new();
        for item in &components {
            if !is_plain_name(&item.id) {
                return Err(format!("invalid component id: {}", item.id));
            }
            if !ids.insert(item.id.clone()) {
                return Err(format!("duplicate component id: {}", item.id));
            }
            if item.name_key.trim().is_empty() || item.feature_key.trim().is_empty() {
                return Err(format!(
                    "component {} missing name or description key",
                    item.id
                ));
            }
            if item.artifacts.is_empty() {
                return Err(format!("component {} has no artifacts", item.id));
            }
            let mut names = std::collections::BTreeSet::new();
            for artifact in &item.artifacts {
                if !is_plain_name(&artifact.file_name) {
                    return Err(format!(
                        "组件 {} 工件文件名非法: {}",
                        item.id, artifact.file_name
                    ));
                }
                if !names.insert(artifact.file_name.clone()) {
                    return Err(format!(
                        "组件 {} 工件文件名重复: {}",
                        item.id, artifact.file_name
                    ));
                }
                if artifact.size_bytes == 0 {
                    return Err(format!(
                        "组件 {} 工件 {} 大小必须大于 0",
                        item.id, artifact.file_name
                    ));
                }
                if artifact.sha256.len() != 64
                    || !artifact.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(format!(
                        "组件 {} 工件 {} 的 SHA-256 必须是 64 位十六进制",
                        item.id, artifact.file_name
                    ));
                }
                if artifact.mirrors.is_empty()
                    || artifact.mirrors.iter().any(|url| {
                        !(url.starts_with("https://")
                            || url.starts_with("http://127.0.0.1")
                            || url.starts_with("http://localhost"))
                    })
                {
                    return Err(format!(
                        "组件 {} 工件 {} 镜像必须是非空 https（本地判据可用 127.0.0.1）",
                        item.id, artifact.file_name
                    ));
                }
            }
        }
        Ok(Self { components })
    }

    /// 内置 Stem Fission 清单（Small 必需 + Large 可选；Small ~1.8GB / Large ~4.1GB）。
    /// 来源 facebook/stem-fission，MIT 代码与权重，PupuM2D encoder 许可另列。
    #[must_use]
    pub fn builtin() -> Self {
        let mirrors = |file: &str| -> Vec<String> {
            vec![
                format!("https://hf-mirror.com/facebook/stem-fission/resolve/main/{file}"),
                format!(
                    "https://modelscope.cn/api/v1/models/facebook/stem-fission/repo?Revision=master&FilePath={file}"
                ),
                format!("https://huggingface.co/facebook/stem-fission/resolve/main/{file}"),
            ]
        };
        let artifact = |file: &str, size_bytes: u64, sha256: &str| ArtifactSpec {
            file_name: file.to_owned(),
            size_bytes,
            sha256: sha256.to_owned(),
            mirrors: mirrors(file),
        };
        let small = ComponentSpec {
            id: STEM_FISSION_SMALL_ID.to_owned(),
            name_key: STEM_FISSION_SMALL_NAME_KEY.to_owned(),
            feature_key: STEM_FISSION_SMALL_FEATURE_KEY.to_owned(),
            license: STEM_FISSION_LICENSE.to_owned(),
            attribution: STEM_FISSION_SOURCE_URL.to_owned(),
            optional: false,
            artifacts: vec![
                artifact(
                    "stem-fission-v1-Small-encoder-da2aaa09.pt",
                    1_612_655_987,
                    "da2aaa09c546e89a4cb7329797e0dc8c7430befb42652e62fe184f6b71b3ceee",
                ),
                artifact(
                    "stem-fission-v1-Small-separator-967e9642.pt",
                    161_745_483,
                    "967e9642af28005e741453542be00846cccb0dbd58bff67c0164514f60ebcef3",
                ),
            ],
        };
        let large = ComponentSpec {
            id: STEM_FISSION_LARGE_ID.to_owned(),
            name_key: STEM_FISSION_LARGE_NAME_KEY.to_owned(),
            feature_key: STEM_FISSION_LARGE_FEATURE_KEY.to_owned(),
            license: STEM_FISSION_LICENSE.to_owned(),
            attribution: STEM_FISSION_SOURCE_URL.to_owned(),
            optional: true,
            artifacts: vec![
                artifact(
                    "stem-fission-v1-Large-encoder-8045edcd.pt",
                    3_358_700_595,
                    "8045edcdb23bb2c459b9a8ffc6d4654a3938d0bc255d7e64f1b551ba56318269",
                ),
                artifact(
                    "stem-fission-v1-Large-bass-ebeedc44.pt",
                    259_293_690,
                    "ebeedc44bbda1b64a4640c20b218326ae4bb34ce2ac99e070b604f1d72b54f5d",
                ),
                artifact(
                    "stem-fission-v1-Large-drums-d6cba0a7.pt",
                    259_293_975,
                    "d6cba0a7d0a549e09a0ade99a0e9678b76b4d3e05b6840b868324fe23a35fac2",
                ),
                artifact(
                    "stem-fission-v1-Large-vocals-9b7b98a7.pt",
                    259_305_076,
                    "9b7b98a72ad7f755ece33f4487fbeaedb1675a5706ea5548097a0d4332ce6331",
                ),
            ],
        };
        Self {
            components: vec![small, large],
        }
    }

    /// 从 JSON 字符串解析可替换清单（顶层 `{"components":[...]}` 或数组）。
    pub fn from_json_str(text: &str) -> Result<Self, String> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|err| format!("failed to parse manifest JSON: {err}"))?;
        let rows = value
            .as_array()
            .or_else(|| {
                value
                    .get("components")
                    .and_then(serde_json::Value::as_array)
            })
            .ok_or_else(|| "manifest JSON must contain a components array".to_owned())?;
        let mut components = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let id = json_string(row, "id", index)?;
            let name_key = json_string(row, "nameKey", index)?;
            let feature_key = json_string(row, "featureKey", index)?;
            let license = row
                .get("license")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(STEM_FISSION_LICENSE)
                .to_owned();
            let attribution = row
                .get("attribution")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(STEM_FISSION_SOURCE_URL)
                .to_owned();
            let optional = row
                .get("optional")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let artifact_rows = row
                .get("artifacts")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| format!("component[{index}] missing artifacts array"))?;
            let mut artifacts = Vec::with_capacity(artifact_rows.len());
            for (artifact_index, item) in artifact_rows.iter().enumerate() {
                let file_name = json_string(item, "file", artifact_index)?;
                let size_bytes = item
                    .get("sizeBytes")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| {
                        format!("组件[{index}].artifacts[{artifact_index}] 缺少 sizeBytes")
                    })?;
                let sha256 = json_string(item, "sha256", artifact_index)?;
                let mirrors = item
                    .get("mirrors")
                    .and_then(serde_json::Value::as_array)
                    .ok_or_else(|| {
                        format!("组件[{index}].artifacts[{artifact_index}] 缺少 mirrors")
                    })?
                    .iter()
                    .map(|mirror| {
                        mirror.as_str().map(str::to_owned).ok_or_else(|| {
                            format!(
                                "组件[{index}].artifacts[{artifact_index}] mirrors 必须是字符串数组"
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                artifacts.push(ArtifactSpec {
                    file_name,
                    size_bytes,
                    sha256,
                    mirrors,
                });
            }
            components.push(ComponentSpec {
                id,
                name_key,
                feature_key,
                license,
                attribution,
                optional,
                artifacts,
            });
        }
        Self::from_components(components)
    }

    /// 加载清单：`YEBAN_OPTIONAL_MANIFEST` 非空读 JSON 文件，否则用内置清单。
    pub fn load_default() -> Result<Self, String> {
        if let Some(path) = std::env::var_os(MANIFEST_ENV).filter(|p| !p.is_empty()) {
            let text = fs::read_to_string(&path).map_err(|err| {
                format!(
                    "读取可选组件清单 {} 失败: {err}",
                    Path::new(&path).display()
                )
            })?;
            return Self::from_json_str(&text);
        }
        Ok(Self::builtin())
    }

    /// 清单条目（注册顺序稳定）。
    #[must_use]
    pub fn components(&self) -> &[ComponentSpec] {
        &self.components
    }

    /// 按 id 查组件。
    #[must_use]
    pub fn component(&self, id: &str) -> Option<&ComponentSpec> {
        self.components.iter().find(|item| item.id == id)
    }
}

fn json_string(row: &serde_json::Value, key: &str, index: usize) -> Result<String, String> {
    row.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("manifest entry[{index}] missing non-empty string field {key}"))
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains(':')
}

/// 组件三态（下载失败归入 Downloading 主态，由界面显示“失败可重试”）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// 全部工件存在且大小/SHA-256 通过。
    Ready,
    /// 缺失或不完整（`.part` 不算就绪）。
    Missing,
    /// 正在下载（含网络重试/镜像回退/校验中）。
    Downloading,
    /// 本次下载失败，保留可重试语义（`.part` 视错误保留）。
    Failed,
}

/// 下载失败分类（界面按分类给本地化下一步）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// 本地文件读写失败。
    Io,
    /// 网络错误/超时/连接失败。
    Network,
    /// 服务器返回 HTTP 非 2xx。
    HttpStatus(u16),
    /// 响应 Range/Content-Length 形态不符。
    Protocol,
    /// 下载流少于期望字节（`.part` 保留可续传）。
    Incomplete,
    /// 磁盘可用空间不足或写入 ENOSPC。
    DiskFull,
    /// 实际字节数与清单不符。
    SizeMismatch {
        /// 期望字节数。
        expected: u64,
        /// 实际字节数。
        actual: u64,
    },
    /// SHA-256 与清单不符（不装半成品，损坏 `.part` 已清）。
    ChecksumMismatch,
    /// 用户取消（`.part` 保留）。
    Cancelled,
}

impl FailureKind {
    /// 该失败是否值得在同一镜像上退避重试。
    #[must_use]
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::Network | Self::Incomplete | Self::HttpStatus(408 | 425 | 429 | 500..=599)
        )
    }

    /// 稳定短码（日志/回执用）。
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::Network => "network",
            Self::HttpStatus(_) => "httpStatus",
            Self::Protocol => "protocol",
            Self::Incomplete => "incomplete",
            Self::DiskFull => "diskFull",
            Self::SizeMismatch { .. } => "sizeMismatch",
            Self::ChecksumMismatch => "checksumMismatch",
            Self::Cancelled => "cancelled",
        }
    }
}

/// 单个工件的失败明细（用于汇总失败清单）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactFailure {
    /// 文件名称。
    pub file_name: String,
    /// 最后尝试的 URL（配置失败时可为空）。
    pub url: String,
    /// 失败分类。
    pub kind: FailureKind,
    /// 技术细节（OS/HTTP 文本；UI 另有本地化分类与下一步）。
    pub detail: String,
}

impl ArtifactFailure {
    fn cancelled(file_name: &str) -> Self {
        Self {
            file_name: file_name.to_owned(),
            url: String::new(),
            kind: FailureKind::Cancelled,
            detail: "cancelled by user; .part kept".to_owned(),
        }
    }
}

/// 下载策略（生产 4 次尝试、0.5/1/2s 退避；测试可缩短）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadPolicy {
    /// 每个镜像最多尝试次数。
    pub attempts: u32,
    /// 重试前退避（不足按最后一档）。
    pub backoff: Vec<Duration>,
    /// 连接超时。
    pub connect_timeout: Duration,
    /// 单次读超时。
    pub read_timeout: Duration,
    /// 磁盘预检额外保留字节。
    pub reserve_bytes: u64,
    /// 进度写快照最小间隔（避免逐块全量重算）。
    pub progress_interval: Duration,
}

impl Default for DownloadPolicy {
    fn default() -> Self {
        Self {
            attempts: 4,
            backoff: vec![
                Duration::from_millis(500),
                Duration::from_millis(1000),
                Duration::from_millis(2000),
            ],
            connect_timeout: Duration::from_secs(30),
            read_timeout: Duration::from_secs(60),
            reserve_bytes: 64 * 1024 * 1024,
            progress_interval: Duration::from_millis(80),
        }
    }
}

/// UI 消费的组件视图快照（只读数据，不含文件句柄）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentView {
    /// 组件 id。
    pub id: String,
    /// 名称 msgid。
    pub name_key: String,
    /// 功能入口 msgid。
    pub feature_key: String,
    /// 许可说明。
    pub license: String,
    /// 来源/署名。
    pub attribution: String,
    /// 是否可选（可选不进缺失计数）。
    pub optional: bool,
    /// 组件总字节数。
    pub size_bytes: u64,
    /// 当前状态。
    pub phase: Phase,
    /// 当前组件已落盘+已校验字节数（下载中约为进度）。
    pub received_bytes: u64,
    /// 本次下载速率（字节/秒，未知为 0）。
    pub bytes_per_sec: u64,
    /// 当前工件序号（从 1 开始；未下载为 0）。
    pub artifact_index: usize,
    /// 工件总数。
    pub artifact_count: usize,
    /// 当前工件文件名。
    pub current_file: String,
    /// 当前尝试次数（从 1 开始；未开始为 0）。
    pub attempt: u32,
    /// 当前镜像基础 URL（已去掉查询）。
    pub mirror: String,
    /// 已校验工件文件名。
    pub verified_artifacts: Vec<String>,
    /// 仍缺失/不符的工件文件名。
    pub missing_artifacts: Vec<String>,
    /// 本次失败汇总（仅 Failed 时）。
    pub failure: Option<ArtifactFailure>,
    /// 失败工件清单（仅 Failed 时非空）。
    pub failed_artifacts: Vec<ArtifactFailure>,
    /// 取消标记（Missing 下提示保留的 .part 可续）。
    pub cancelled: bool,
    /// 可续传的 `.part` 字节数（若存在）。
    pub resumable_bytes: u64,
}

/// 一次批量下载的汇总（单件失败继续其余）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchSummary {
    /// 成功变 Ready 的组件 id。
    pub succeeded_components: Vec<String>,
    /// 全部失败工件清单（跨组件、按发生顺序）。
    pub failed_artifacts: Vec<ArtifactFailure>,
    /// 是否被取消。
    pub cancelled: bool,
}

impl BatchSummary {
    /// 是否存在失败工件。
    #[must_use]
    pub fn has_failures(&self) -> bool {
        !self.failed_artifacts.is_empty()
    }
}

/// 管理器整体快照（UI 一次读取，不在 UI 线程读盘）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// 按清单顺序的组件行。
    pub components: Vec<ComponentView>,
    /// 必需且未就绪的组件数（Downloading/Failed 仍计入待下载）。
    pub missing_required_count: usize,
    /// 必需且未就绪组件的总字节数。
    pub missing_required_bytes: u64,
    /// 正在下载中的组件数。
    pub downloading_count: usize,
    /// 失败待重试组件数（含可选）。
    pub failed_count: usize,
    /// 是否已有就绪的 Small（功能入口门禁）。
    pub stem_fission_ready: bool,
    /// 最近一次批量下载汇总。
    pub last_batch: Option<BatchSummary>,
    /// 最近一次操作错误（启动/刷新/调用失败时非空）。
    pub manager_error: Option<String>,
}

/// 下载控制/状态管理器（可克隆，同一实例共享快照与后台任务）。
#[derive(Clone)]
pub struct ComponentManager {
    inner: Arc<Inner>,
}

struct Inner {
    registry: Arc<ComponentRegistry>,
    root: PathBuf,
    cache: VerificationCache,
    snapshot: Arc<RwLock<Snapshot>>,
    cancel_tokens: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    busy: Arc<AtomicBool>,
}

impl ComponentManager {
    /// 建管理器并写入初始 Missing 快照（不读盘；须调用 `refresh_async` 或
    /// `refresh_blocking` 才会检测已有文件）。
    #[must_use]
    pub fn new(registry: ComponentRegistry, root: impl Into<PathBuf>) -> Self {
        let registry = Arc::new(registry);
        let components = registry
            .components()
            .iter()
            .map(|spec| missing_view(spec, Vec::new(), Vec::new()))
            .collect::<Vec<_>>();
        let snapshot = Snapshot {
            components,
            missing_required_count: 0,
            missing_required_bytes: 0,
            downloading_count: 0,
            failed_count: 0,
            stem_fission_ready: false,
            last_batch: None,
            manager_error: None,
        };
        let snapshot = recompute(snapshot);
        Self {
            inner: Arc::new(Inner {
                registry,
                root: root.into(),
                cache: VerificationCache::default(),
                snapshot: Arc::new(RwLock::new(snapshot)),
                cancel_tokens: Arc::new(Mutex::new(HashMap::new())),
                busy: Arc::new(AtomicBool::new(false)),
            }),
        }
    }

    /// 组件清单。
    #[must_use]
    pub fn registry(&self) -> &ComponentRegistry {
        &self.inner.registry
    }

    /// 落盘根目录。
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// 当前只读快照（O(1) 内存锁 + 克隆，不读盘）。
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        self.inner
            .snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 后台校验所有组件并更新快照（UI 线程调用只 spawn，不读盘）。
    ///
    /// 返回 `false` 表示已有校验/下载任务进行中（不重复排队）。
    pub fn refresh_async(&self) -> bool {
        if self.inner.busy.swap(true, Ordering::SeqCst) {
            return false;
        }
        let inner = Arc::clone(&self.inner);
        match std::thread::Builder::new()
            .name("yeban-optional-verify".to_owned())
            .spawn(move || {
                let outcome = verify_all(&inner, &Cancellation::never());
                if let Err(error) = outcome {
                    let mut snap = write_snapshot(&inner.snapshot);
                    snap.manager_error = Some(error);
                }
                inner.busy.store(false, Ordering::SeqCst);
            }) {
            Ok(_) => true,
            Err(error) => {
                self.inner.busy.store(false, Ordering::SeqCst);
                let mut snap = write_snapshot(&self.inner.snapshot);
                snap.manager_error = Some(format!("failed to start verification thread: {error}"));
                false
            }
        }
    }

    /// 同步校验所有组件（判据/测试用；UI 线程禁止调用）。
    pub fn refresh_blocking(&self) -> Result<(), String> {
        if self.inner.busy.swap(true, Ordering::SeqCst) {
            return Err("a download or verification task is already in progress".to_owned());
        }
        let result = verify_all(&self.inner, &Cancellation::never());
        self.inner.busy.store(false, Ordering::SeqCst);
        result
    }

    /// 后台下载指定组件（顺序执行；空列表或未知 id 直接拒绝）。
    pub fn download_many_async(
        &self,
        ids: &[String],
        policy: DownloadPolicy,
    ) -> Result<(), String> {
        let validated = self.validate_ids(ids)?;
        if self.inner.busy.swap(true, Ordering::SeqCst) {
            return Err("a download or verification task is already in progress".to_owned());
        }
        {
            let mut tokens = lock(&self.inner.cancel_tokens);
            tokens.clear();
            for id in &validated {
                tokens.insert(id.clone(), Arc::new(AtomicBool::new(false)));
            }
        }
        let inner = Arc::clone(&self.inner);
        let spawn_policy = policy.clone();
        match std::thread::Builder::new()
            .name("yeban-optional-download".to_owned())
            .spawn(move || {
                match run_download_batch(&inner, &validated, &spawn_policy) {
                    Ok(summary) => {
                        let mut snap = write_snapshot(&inner.snapshot);
                        snap.last_batch = Some(summary);
                        snap.manager_error = None;
                        recompute_in_place(&mut snap);
                    }
                    Err(error) => {
                        let mut snap = write_snapshot(&inner.snapshot);
                        snap.manager_error = Some(error);
                    }
                }
                inner.busy.store(false, Ordering::SeqCst);
            }) {
            Ok(_) => Ok(()),
            Err(error) => {
                self.inner.busy.store(false, Ordering::SeqCst);
                Err(format!("failed to start download thread: {error}"))
            }
        }
    }

    /// 同步下载指定组件（判据/测试用；UI 线程禁止调用）。
    pub fn download_many_blocking(
        &self,
        ids: &[String],
        policy: DownloadPolicy,
    ) -> Result<BatchSummary, String> {
        let validated = self.validate_ids(ids)?;
        if self.inner.busy.swap(true, Ordering::SeqCst) {
            return Err("a download or verification task is already in progress".to_owned());
        }
        {
            let mut tokens = lock(&self.inner.cancel_tokens);
            tokens.clear();
            for id in &validated {
                tokens.insert(id.clone(), Arc::new(AtomicBool::new(false)));
            }
        }
        let result = run_download_batch(&self.inner, &validated, &policy);
        self.inner.busy.store(false, Ordering::SeqCst);
        match result {
            Ok(summary) => {
                let mut snap = write_snapshot(&self.inner.snapshot);
                snap.last_batch = Some(summary.clone());
                snap.manager_error = None;
                recompute_in_place(&mut snap);
                Ok(summary)
            }
            Err(error) => {
                let mut snap = write_snapshot(&self.inner.snapshot);
                snap.manager_error = Some(error.clone());
                Err(error)
            }
        }
    }

    /// 取消指定组件下载（置位原子标记；下一块前停止并保留 `.part`）。
    pub fn cancel(&self, id: &str) {
        if let Some(token) = lock(&self.inner.cancel_tokens).get(id) {
            token.store(true, Ordering::SeqCst);
        }
    }

    /// 取消当前批次的全部组件。
    pub fn cancel_all(&self) {
        for token in lock(&self.inner.cancel_tokens).values() {
            token.store(true, Ordering::SeqCst);
        }
    }

    /// 是否已有后台任务运行。
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.inner.busy.load(Ordering::SeqCst)
    }

    /// 显式失效全部组件的校验缓存（「重新校验」按钮用）。
    pub fn invalidate_all(&self) {
        for spec in self.inner.registry.components() {
            let dir = self.inner.root.join(&spec.id);
            for artifact in &spec.artifacts {
                self.inner.cache.invalidate(&dir.join(&artifact.file_name));
            }
        }
    }

    /// 显式失效某组件校验缓存并触发后台重扫（例如用户手动删除/替换文件）。
    pub fn invalidate(&self, id: &str) {
        if let Some(spec) = self.inner.registry.component(id) {
            let dir = self.inner.root.join(&spec.id);
            for artifact in &spec.artifacts {
                self.inner.cache.invalidate(&dir.join(&artifact.file_name));
            }
        }
    }

    fn validate_ids(&self, ids: &[String]) -> Result<Vec<String>, String> {
        if ids.is_empty() {
            return Err("no components specified for download".to_owned());
        }
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if self.inner.registry.component(id).is_none() {
                return Err(format!("unknown component id: {id}"));
            }
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
        Ok(out)
    }
}

struct Cancellation {
    token: Option<Arc<AtomicBool>>,
}

impl Cancellation {
    fn never() -> Self {
        Self { token: None }
    }

    fn with(token: Arc<AtomicBool>) -> Self {
        Self { token: Some(token) }
    }

    fn is_cancelled(&self) -> bool {
        self.token
            .as_ref()
            .is_some_and(|token| token.load(Ordering::SeqCst))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_snapshot(lock_ref: &RwLock<Snapshot>) -> std::sync::RwLockWriteGuard<'_, Snapshot> {
    lock_ref
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn read_snapshot(lock_ref: &RwLock<Snapshot>) -> std::sync::RwLockReadGuard<'_, Snapshot> {
    lock_ref
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn missing_view(
    spec: &ComponentSpec,
    verified: Vec<String>,
    missing: Vec<String>,
) -> ComponentView {
    ComponentView {
        id: spec.id.clone(),
        name_key: spec.name_key.clone(),
        feature_key: spec.feature_key.clone(),
        license: spec.license.clone(),
        attribution: spec.attribution.clone(),
        optional: spec.optional,
        size_bytes: spec.total_bytes(),
        phase: Phase::Missing,
        received_bytes: 0,
        bytes_per_sec: 0,
        artifact_index: 0,
        artifact_count: spec.artifacts.len(),
        current_file: String::new(),
        attempt: 0,
        mirror: String::new(),
        verified_artifacts: verified,
        missing_artifacts: missing,
        failure: None,
        failed_artifacts: Vec::new(),
        cancelled: false,
        resumable_bytes: 0,
    }
}

fn recompute(mut snapshot: Snapshot) -> Snapshot {
    recompute_in_place(&mut snapshot);
    snapshot
}

fn recompute_in_place(snapshot: &mut Snapshot) {
    snapshot.missing_required_count = snapshot
        .components
        .iter()
        .filter(|view| !view.optional && view.phase != Phase::Ready)
        .count();
    snapshot.missing_required_bytes = snapshot
        .components
        .iter()
        .filter(|view| !view.optional && view.phase != Phase::Ready)
        .fold(0u64, |acc, view| acc.saturating_add(view.size_bytes));
    snapshot.downloading_count = snapshot
        .components
        .iter()
        .filter(|view| view.phase == Phase::Downloading)
        .count();
    snapshot.failed_count = snapshot
        .components
        .iter()
        .filter(|view| view.phase == Phase::Failed)
        .count();
    snapshot.stem_fission_ready = snapshot
        .components
        .iter()
        .any(|view| view.id == STEM_FISSION_SMALL_ID && view.phase == Phase::Ready);
}

fn update_view(inner: &Inner, id: &str, update: impl FnOnce(&mut ComponentView)) {
    let mut snap = write_snapshot(&inner.snapshot);
    if let Some(view) = snap.components.iter_mut().find(|view| view.id == id) {
        update(view);
    }
    recompute_in_place(&mut snap);
}

fn component_dir(inner: &Inner, id: &str) -> PathBuf {
    inner.root.join(id)
}

fn verify_all(inner: &Inner, cancellation: &Cancellation) -> Result<(), String> {
    let mut compiled = Vec::with_capacity(inner.registry.components().len());
    for spec in inner.registry.components() {
        let dir = component_dir(inner, &spec.id);
        let mut verified = Vec::new();
        let mut missing = Vec::new();
        let mut resumable = 0u64;
        for artifact in &spec.artifacts {
            if cancellation.is_cancelled() {
                return Ok(());
            }
            let final_path = dir.join(&artifact.file_name);
            let part_path = part_path_for(&final_path);
            if let Ok(meta) = fs::metadata(&part_path) {
                resumable = resumable.saturating_add(meta.len());
            }
            if inner.cache.is_verified(&final_path, artifact)? {
                verified.push(artifact.file_name.clone());
            } else {
                missing.push(artifact.file_name.clone());
            }
        }
        compiled.push((spec, verified, missing, resumable));
    }
    let mut snap = write_snapshot(&inner.snapshot);
    for (spec, verified, missing, resumable) in compiled {
        let all_ready = missing.is_empty() && verified.len() == spec.artifacts.len();
        if let Some(view) = snap.components.iter_mut().find(|view| view.id == spec.id) {
            view.verified_artifacts = verified;
            view.missing_artifacts = missing;
            view.resumable_bytes = resumable;
            view.cancelled = false;
            view.failure = None;
            view.failed_artifacts.clear();
            view.bytes_per_sec = 0;
            if all_ready {
                view.phase = Phase::Ready;
                view.received_bytes = view.size_bytes;
            } else {
                view.phase = Phase::Missing;
                view.received_bytes = view.size_bytes.saturating_sub(resumable);
                view.artifact_index = 0;
                view.current_file.clear();
                view.attempt = 0;
            }
        }
    }
    snap.manager_error = None;
    recompute_in_place(&mut snap);
    Ok(())
}

fn run_download_batch(
    inner: &Inner,
    ids: &[String],
    policy: &DownloadPolicy,
) -> Result<BatchSummary, String> {
    let mut succeeded = Vec::new();
    let mut all_failures = Vec::new();
    let mut cancelled = false;
    let token_for =
        |id: &str| -> Option<Arc<AtomicBool>> { lock(&inner.cancel_tokens).get(id).cloned() };

    for spec in inner
        .registry
        .components()
        .iter()
        .filter(|spec| ids.contains(&spec.id))
    {
        let token = token_for(&spec.id);
        let cancellation = token
            .as_ref()
            .map_or_else(Cancellation::never, |t| Cancellation::with(Arc::clone(t)));
        if cancellation.is_cancelled() {
            cancelled = true;
            mark_cancelled(inner, spec);
            continue;
        }
        let dir = component_dir(inner, &spec.id);
        if let Err(error) = fs::create_dir_all(&dir) {
            let failure = ArtifactFailure {
                file_name: spec
                    .artifacts
                    .first()
                    .map_or_else(String::new, |item| item.file_name.clone()),
                url: String::new(),
                kind: if is_disk_full(&error) {
                    FailureKind::DiskFull
                } else {
                    FailureKind::Io
                },
                detail: format!("create dir {} failed: {error}", dir.display()),
            };
            all_failures.push(failure.clone());
            mark_failed(inner, spec, vec![failure]);
            continue;
        }
        let mut verified = Vec::new();
        let mut missing = Vec::new();
        let mut comp_failures = Vec::new();
        let mut comp_cancelled = false;
        let mut resumable = 0u64;
        let mut bytes_prior = 0u64;

        for (index, artifact) in spec.artifacts.iter().enumerate() {
            let final_path = dir.join(&artifact.file_name);
            let part_path = part_path_for(&final_path);
            if let Ok(meta) = fs::metadata(&part_path) {
                resumable = meta.len();
            } else {
                resumable = 0;
            }
            if cancellation.is_cancelled() {
                comp_cancelled = true;
                missing.push(artifact.file_name.clone());
                break;
            }
            match inner.cache.is_verified(&final_path, artifact) {
                Ok(true) => {
                    verified.push(artifact.file_name.clone());
                    bytes_prior = bytes_prior.saturating_add(artifact.size_bytes);
                    continue;
                }
                Ok(false) => {}
                Err(error) => {
                    let failure = ArtifactFailure {
                        file_name: artifact.file_name.clone(),
                        url: String::new(),
                        kind: FailureKind::Io,
                        detail: format!("verify existing file failed: {error}"),
                    };
                    all_failures.push(failure.clone());
                    comp_failures.push(failure);
                    missing.push(artifact.file_name.clone());
                    bytes_prior = bytes_prior.saturating_add(artifact.size_bytes);
                    continue;
                }
            }
            update_view(inner, &spec.id, |view| {
                view.phase = Phase::Downloading;
                view.cancelled = false;
                view.failure = None;
                view.failed_artifacts.clear();
                view.artifact_index = index + 1;
                view.current_file = artifact.file_name.clone();
                view.attempt = 1;
                view.mirror = artifact
                    .mirrors
                    .first()
                    .map(|url| mirror_label(url))
                    .unwrap_or_default();
                view.bytes_per_sec = 0;
                view.received_bytes = bytes_prior
                    .saturating_add(fs::metadata(&part_path).map_or(0, |meta| meta.len()));
            });

            let mut on_progress = |progress: ArtifactProgress| {
                let received = bytes_prior.saturating_add(progress.received_bytes);
                update_view(inner, &spec.id, |view| {
                    view.phase = Phase::Downloading;
                    view.received_bytes = received.min(view.size_bytes);
                    view.bytes_per_sec = progress.bytes_per_sec;
                    view.attempt = progress.attempt;
                    view.mirror = progress.mirror.clone();
                    view.current_file = artifact.file_name.clone();
                    view.artifact_index = index + 1;
                });
            };
            let fetch = fetch_with_policy(
                &inner.cache,
                &final_path,
                artifact,
                policy,
                &cancellation,
                &mut on_progress,
            );
            match fetch {
                Ok(()) => {
                    verified.push(artifact.file_name.clone());
                    bytes_prior = bytes_prior.saturating_add(artifact.size_bytes);
                    resumable = 0;
                }
                Err(failure) => {
                    if failure.kind == FailureKind::Cancelled {
                        comp_cancelled = true;
                        missing.push(artifact.file_name.clone());
                        break;
                    }
                    all_failures.push(failure.clone());
                    comp_failures.push(failure);
                    missing.push(artifact.file_name.clone());
                    bytes_prior = bytes_prior.saturating_add(artifact.size_bytes);
                    if let Ok(meta) = fs::metadata(&part_path) {
                        resumable = meta.len();
                    }
                }
            }
        }

        if comp_cancelled || cancellation.is_cancelled() {
            cancelled = true;
            let resume_now = resumable_on_disk(&dir, spec);
            mark_cancelled_with(inner, spec, verified, missing, resume_now);
            continue;
        }
        if comp_failures.is_empty() && verified.len() == spec.artifacts.len() {
            mark_ready(inner, spec, verified);
            succeeded.push(spec.id.clone());
        } else if comp_failures.is_empty() {
            mark_cancelled_with(inner, spec, verified, missing, resumable);
            cancelled = true;
        } else {
            mark_failed_with(inner, spec, comp_failures, verified, missing, resumable);
        }
    }

    // 取消批次后，其余已选中但未执行的组件落回 Missing，不偷跑。
    if cancelled {
        for spec in inner
            .registry
            .components()
            .iter()
            .filter(|spec| ids.contains(&spec.id))
        {
            let still_downloading = read_snapshot(&inner.snapshot)
                .components
                .iter()
                .any(|view| view.id == spec.id && view.phase == Phase::Downloading);
            if still_downloading {
                mark_cancelled(inner, spec);
            }
        }
    }

    Ok(BatchSummary {
        succeeded_components: succeeded,
        failed_artifacts: all_failures,
        cancelled,
    })
}

fn mark_ready(inner: &Inner, spec: &ComponentSpec, verified: Vec<String>) {
    update_view(inner, &spec.id, |view| {
        view.phase = Phase::Ready;
        view.verified_artifacts = verified;
        view.missing_artifacts.clear();
        view.received_bytes = view.size_bytes;
        view.bytes_per_sec = 0;
        view.artifact_index = spec.artifacts.len();
        view.current_file.clear();
        view.failure = None;
        view.failed_artifacts.clear();
        view.cancelled = false;
        view.resumable_bytes = 0;
    });
}

fn mark_failed(inner: &Inner, spec: &ComponentSpec, failures: Vec<ArtifactFailure>) {
    mark_failed_with(
        inner,
        spec,
        failures,
        Vec::new(),
        spec.artifacts
            .iter()
            .map(|item| item.file_name.clone())
            .collect(),
        0,
    );
}

fn mark_failed_with(
    inner: &Inner,
    spec: &ComponentSpec,
    failures: Vec<ArtifactFailure>,
    verified: Vec<String>,
    missing: Vec<String>,
    resumable: u64,
) {
    let first = failures.first().cloned();
    update_view(inner, &spec.id, |view| {
        view.phase = Phase::Failed;
        view.verified_artifacts = verified;
        view.missing_artifacts = missing;
        view.failure = first;
        view.failed_artifacts = failures;
        view.cancelled = false;
        view.resumable_bytes = resumable;
        view.bytes_per_sec = 0;
        view.current_file.clear();
    });
}

fn resumable_on_disk(dir: &Path, spec: &ComponentSpec) -> u64 {
    spec.artifacts
        .iter()
        .filter_map(|item| fs::metadata(part_path_for(&dir.join(&item.file_name))).ok())
        .fold(0u64, |acc, meta| acc.saturating_add(meta.len()))
}

fn mark_cancelled(inner: &Inner, spec: &ComponentSpec) {
    let dir = component_dir(inner, &spec.id);
    let resumable = resumable_on_disk(&dir, spec);
    update_view(inner, &spec.id, |view| {
        view.phase = if view.phase == Phase::Ready {
            Phase::Ready
        } else {
            Phase::Missing
        };
        view.cancelled = true;
        view.resumable_bytes = resumable;
        view.bytes_per_sec = 0;
        view.current_file.clear();
        view.attempt = 0;
        view.failure = None;
        view.failed_artifacts.clear();
    });
}

fn mark_cancelled_with(
    inner: &Inner,
    spec: &ComponentSpec,
    verified: Vec<String>,
    missing: Vec<String>,
    resumable: u64,
) {
    update_view(inner, &spec.id, |view| {
        view.phase = Phase::Missing;
        view.verified_artifacts = verified;
        view.missing_artifacts = missing;
        view.cancelled = true;
        view.resumable_bytes = resumable;
        view.bytes_per_sec = 0;
        view.current_file.clear();
        view.attempt = 0;
        view.failure = None;
        view.failed_artifacts.clear();
    });
}

#[derive(Default)]
struct VerificationCache {
    entries: Mutex<HashMap<PathBuf, CacheEntry>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheEntry {
    len: u64,
    modified: Option<SystemTime>,
    expected_sha256: String,
    verified: bool,
}

impl VerificationCache {
    fn is_verified(&self, path: &Path, artifact: &ArtifactSpec) -> Result<bool, String> {
        let meta = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                lock(&self.entries).remove(path);
                return Ok(false);
            }
            Err(error) => {
                return Err(format!(
                    "failed to read metadata for {}: {error}",
                    path.display()
                ));
            }
        };
        if !meta.is_file() {
            return Ok(false);
        }
        let modified = meta.modified().ok();
        let expected = artifact.sha256.to_ascii_lowercase();
        if let Some(entry) = lock(&self.entries).get(path)
            && entry.len == meta.len()
            && entry.modified == modified
            && entry.expected_sha256 == expected
        {
            return Ok(entry.verified);
        }
        let verified = if meta.len() != artifact.size_bytes {
            false
        } else {
            let actual = sha256_file(path).map_err(|err| {
                format!("failed to compute SHA-256 for {}: {err}", path.display())
            })?;
            actual.eq_ignore_ascii_case(&expected)
        };
        lock(&self.entries).insert(
            path.to_path_buf(),
            CacheEntry {
                len: meta.len(),
                modified,
                expected_sha256: expected,
                verified,
            },
        );
        Ok(verified)
    }

    fn record_verified(&self, path: &Path, artifact: &ArtifactSpec) {
        if let Ok(meta) = fs::metadata(path) {
            lock(&self.entries).insert(
                path.to_path_buf(),
                CacheEntry {
                    len: meta.len(),
                    modified: meta.modified().ok(),
                    expected_sha256: artifact.sha256.to_ascii_lowercase(),
                    verified: true,
                },
            );
        }
    }

    fn invalidate(&self, path: &Path) {
        lock(&self.entries).remove(path);
    }
}

/// 单个工件下载进度回调载荷。
#[derive(Clone, Debug)]
pub struct ArtifactProgress {
    /// 当前 `.part` 已写字节（含续传前缀）。
    pub received_bytes: u64,
    /// 本工件期望总字节。
    pub total_bytes: u64,
    /// 当前速率（字节/秒，未知 0）。
    pub bytes_per_sec: u64,
    /// 当前尝试次数（从 1 开始）。
    pub attempt: u32,
    /// 当前镜像标签。
    pub mirror: String,
}

/// 工件最终文件路径的 `.part` 旁路文件。
#[must_use]
pub fn part_path_for(final_path: &Path) -> PathBuf {
    let mut name = final_path.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

fn fetch_with_policy(
    cache: &VerificationCache,
    final_path: &Path,
    artifact: &ArtifactSpec,
    policy: &DownloadPolicy,
    cancellation: &Cancellation,
    progress: &mut dyn FnMut(ArtifactProgress),
) -> Result<(), ArtifactFailure> {
    let mut last_failure: Option<ArtifactFailure> = None;
    let attempts = policy.attempts.max(1);
    for mirror in &artifact.mirrors {
        for attempt in 1..=attempts {
            if cancellation.is_cancelled() {
                return Err(ArtifactFailure::cancelled(&artifact.file_name));
            }
            let label = mirror_label(mirror);
            let outcome = fetch_once(
                cache,
                final_path,
                artifact,
                mirror,
                policy,
                cancellation,
                attempt,
                &label,
                progress,
            );
            match outcome {
                Ok(()) => return Ok(()),
                Err(failure) => {
                    if failure.kind == FailureKind::Cancelled || cancellation.is_cancelled() {
                        return Err(ArtifactFailure::cancelled(&artifact.file_name));
                    }
                    let retryable = failure.kind.retryable();
                    last_failure = Some(failure);
                    if !retryable || attempt >= attempts {
                        break;
                    }
                    let delay = policy
                        .backoff
                        .get(usize::try_from(attempt - 1).unwrap_or(usize::MAX))
                        .or_else(|| policy.backoff.last())
                        .copied()
                        .unwrap_or_default();
                    if !cancellable_sleep(delay, cancellation) {
                        return Err(ArtifactFailure::cancelled(&artifact.file_name));
                    }
                }
            }
        }
    }
    Err(last_failure.unwrap_or_else(|| ArtifactFailure {
        file_name: artifact.file_name.clone(),
        url: String::new(),
        kind: FailureKind::Protocol,
        detail: "没有可用镜像".to_owned(),
    }))
}

fn cancellable_sleep(duration: Duration, cancellation: &Cancellation) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if cancellation.is_cancelled() {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let remain = deadline.saturating_duration_since(now);
        std::thread::sleep(remain.min(Duration::from_millis(40)));
    }
}

#[allow(clippy::too_many_arguments)]
fn fetch_once(
    cache: &VerificationCache,
    final_path: &Path,
    artifact: &ArtifactSpec,
    url: &str,
    policy: &DownloadPolicy,
    cancellation: &Cancellation,
    attempt: u32,
    mirror_label_value: &str,
    progress: &mut dyn FnMut(ArtifactProgress),
) -> Result<(), ArtifactFailure> {
    let part_path = part_path_for(final_path);
    let fail = |kind: FailureKind, detail: String| ArtifactFailure {
        file_name: artifact.file_name.clone(),
        url: url.to_owned(),
        kind,
        detail,
    };
    if cancellation.is_cancelled() {
        return Err(ArtifactFailure::cancelled(&artifact.file_name));
    }
    let target_dir = final_path.parent().unwrap_or_else(|| Path::new("."));
    if let Err(error) = fs::create_dir_all(target_dir) {
        return Err(fail(
            if is_disk_full(&error) {
                FailureKind::DiskFull
            } else {
                FailureKind::Io
            },
            format!("create dir {} failed: {error}", target_dir.display()),
        ));
    }

    let mut existing = fs::metadata(&part_path).map_or(0, |meta| meta.len());
    if existing > artifact.size_bytes {
        let _ = fs::remove_file(&part_path);
        return Err(fail(
            FailureKind::SizeMismatch {
                expected: artifact.size_bytes,
                actual: existing,
            },
            format!(
                "existing .part is {existing} bytes, expected {}",
                artifact.size_bytes
            ),
        ));
    }
    if existing == artifact.size_bytes {
        // 续传前缀已是完整长度：先验 SHA-256，合格直接原子落位；不合格丢弃损坏 .part。
        match sha256_file(&part_path) {
            Ok(actual) if actual.eq_ignore_ascii_case(&artifact.sha256) => {
                return finish_download(final_path, &part_path, artifact, cache);
            }
            Ok(_) | Err(_) => {
                let _ = fs::remove_file(&part_path);
                existing = 0;
            }
        }
    }

    if let Some(available) = available_space_bytes(target_dir) {
        let remaining = artifact.size_bytes.saturating_sub(existing);
        let needed = remaining.saturating_add(policy.reserve_bytes);
        if available < needed {
            return Err(fail(
                FailureKind::DiskFull,
                format!(
                    "need {needed} bytes free (incl. reserve {}), only {available} available at {}",
                    policy.reserve_bytes,
                    target_dir.display()
                ),
            ));
        }
    }

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(policy.connect_timeout))
        .timeout_per_read(Some(policy.read_timeout))
        .timeout_global(None)
        .max_redirects(5)
        .build()
        .into();
    let mut request = agent.get(url);
    if existing > 0 {
        request = request.header("Range", &format!("bytes={existing}-"));
    } else {
        request = request.header("Range", "bytes=0-");
    }
    let mut response = match request.call() {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(code)) => {
            if code == 416 && existing > 0 {
                let _ = fs::remove_file(&part_path);
                return Err(fail(
                    FailureKind::Network,
                    format!("HTTP 416 for resume offset {existing}; .part discarded"),
                ));
            }
            return Err(fail(FailureKind::HttpStatus(code), format!("HTTP {code}")));
        }
        Err(error) => {
            return Err(fail(FailureKind::Network, error.to_string()));
        }
    };
    let status = response.status().as_u16();
    if status == 206 {
        if existing == 0 {
            // 服务器对 bytes=0- 回 206 也允许，但必须从 0 起且总量匹配。
        }
        let content_range = response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        match parse_content_range(content_range.as_deref()) {
            Some((start, total)) if start == existing && total == artifact.size_bytes => {}
            _ => {
                return Err(fail(
                    FailureKind::Protocol,
                    format!(
                        "Content-Range 不符: {:?}, resume={existing}, expected={}",
                        content_range, artifact.size_bytes
                    ),
                ));
            }
        }
    } else if status == 200 {
        if existing > 0 {
            // 服务器忽略 Range：丢弃前缀从头下载。
            let _ = fs::remove_file(&part_path);
            existing = 0;
        }
        if let Some(length) = response.body().content_length()
            && length != artifact.size_bytes
        {
            return Err(fail(
                FailureKind::SizeMismatch {
                    expected: artifact.size_bytes,
                    actual: length,
                },
                format!(
                    "Content-Length {length} != expected {}",
                    artifact.size_bytes
                ),
            ));
        }
    } else {
        return Err(fail(
            FailureKind::HttpStatus(status),
            format!("unexpected HTTP status {status}"),
        ));
    }
    if status == 206
        && let Some(length) = response.body().content_length()
    {
        let remaining = artifact.size_bytes.saturating_sub(existing);
        if length != remaining {
            return Err(fail(
                FailureKind::SizeMismatch {
                    expected: remaining,
                    actual: length,
                },
                format!("206 Content-Length {length} != remaining {remaining}"),
            ));
        }
    }

    let mut file = if existing > 0 {
        fs::OpenOptions::new()
            .append(true)
            .open(&part_path)
            .map_err(|error| {
                fail(
                    if is_disk_full(&error) {
                        FailureKind::DiskFull
                    } else {
                        FailureKind::Io
                    },
                    format!("open .part failed: {error}"),
                )
            })?
    } else {
        File::create(&part_path).map_err(|error| {
            fail(
                if is_disk_full(&error) {
                    FailureKind::DiskFull
                } else {
                    FailureKind::Io
                },
                format!("create .part failed: {error}"),
            )
        })?
    };
    let mut received = existing;
    let mut transferred_this_run = 0u64;
    let mut started_at = Instant::now();
    let mut last_progress = Instant::now() - policy.progress_interval;
    let mut reported_bps = 0u64;
    let mut reader = response.body_mut().as_reader();
    let mut buffer = vec![0u8; 64 * 1024];
    progress(ArtifactProgress {
        received_bytes: received,
        total_bytes: artifact.size_bytes,
        bytes_per_sec: 0,
        attempt,
        mirror: mirror_label_value.to_owned(),
    });
    loop {
        if cancellation.is_cancelled() {
            let _ = file.flush();
            return Err(ArtifactFailure::cancelled(&artifact.file_name));
        }
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => {
                let _ = file.flush();
                let kind = if received < artifact.size_bytes {
                    FailureKind::Incomplete
                } else {
                    FailureKind::Network
                };
                return Err(fail(
                    kind,
                    format!(
                        "read stream failed at {received}/{}: {error}",
                        artifact.size_bytes
                    ),
                ));
            }
        };
        let Some(next) = received.checked_add(u64::try_from(read).unwrap_or(u64::MAX)) else {
            return Err(fail(
                FailureKind::SizeMismatch {
                    expected: artifact.size_bytes,
                    actual: u64::MAX,
                },
                "downloaded size overflow".to_owned(),
            ));
        };
        if next > artifact.size_bytes {
            let _ = file.flush();
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(fail(
                FailureKind::SizeMismatch {
                    expected: artifact.size_bytes,
                    actual: next,
                },
                format!("stream exceeded expected {} bytes", artifact.size_bytes),
            ));
        }
        if let Err(error) = file.write_all(&buffer[..read]) {
            let kind = if is_disk_full(&error) {
                FailureKind::DiskFull
            } else {
                FailureKind::Io
            };
            return Err(fail(
                kind,
                format!("write .part failed at {received}: {error}"),
            ));
        }
        received = next;
        transferred_this_run =
            transferred_this_run.saturating_add(u64::try_from(read).unwrap_or(0));
        let now = Instant::now();
        if now.duration_since(last_progress) >= policy.progress_interval {
            let elapsed = now.duration_since(started_at).as_secs_f64();
            if elapsed > 0.0 {
                reported_bps = (transferred_this_run as f64 / elapsed) as u64;
            }
            last_progress = now;
            progress(ArtifactProgress {
                received_bytes: received,
                total_bytes: artifact.size_bytes,
                bytes_per_sec: reported_bps,
                attempt,
                mirror: mirror_label_value.to_owned(),
            });
            started_at = now;
            transferred_this_run = 0;
        }
    }
    if let Err(error) = file.flush() {
        return Err(fail(
            if is_disk_full(&error) {
                FailureKind::DiskFull
            } else {
                FailureKind::Io
            },
            format!("flush .part failed: {error}"),
        ));
    }
    drop(file);
    if received < artifact.size_bytes {
        return Err(fail(
            FailureKind::Incomplete,
            format!(
                "incomplete stream: received {received} / expected {}, .part kept for resume",
                artifact.size_bytes
            ),
        ));
    }
    let actual = sha256_file(&part_path).map_err(|error| {
        fail(
            FailureKind::Io,
            format!("hash downloaded .part failed: {error}"),
        )
    })?;
    if !actual.eq_ignore_ascii_case(&artifact.sha256) {
        let _ = fs::remove_file(&part_path);
        return Err(fail(
            FailureKind::ChecksumMismatch,
            format!(
                "SHA-256 mismatch: expected {}, actual {actual}; corrupt .part discarded",
                artifact.sha256
            ),
        ));
    }
    finish_download(final_path, &part_path, artifact, cache)
}

fn finish_download(
    final_path: &Path,
    part_path: &Path,
    artifact: &ArtifactSpec,
    cache: &VerificationCache,
) -> Result<(), ArtifactFailure> {
    if fs::metadata(final_path).is_ok() {
        let _ = fs::remove_file(final_path);
    }
    fs::rename(part_path, final_path).map_err(|error| ArtifactFailure {
        file_name: artifact.file_name.clone(),
        url: String::new(),
        kind: FailureKind::Io,
        detail: format!(
            "rename {} -> {} failed: {error}",
            part_path.display(),
            final_path.display()
        ),
    })?;
    cache.record_verified(final_path, artifact);
    Ok(())
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_digest(hasher.finalize()))
}

fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn parse_content_range(value: Option<&str>) -> Option<(u64, u64)> {
    let raw = value?.trim();
    let rest = raw.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, _end) = range.split_once('-')?;
    Some((start.trim().parse().ok()?, total.trim().parse().ok()?))
}

fn mirror_label(url: &str) -> String {
    let without_scheme = url.split_once("://").map_or(url, |(_scheme, rest)| rest);
    without_scheme
        .split('/')
        .next()
        .unwrap_or(without_scheme)
        .to_owned()
}

fn is_disk_full(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::StorageFull)
        || matches!(error.raw_os_error(), Some(28 | 112))
}

/// 平台用户数据目录下的默认落盘根（`YEBAN_OPTIONAL_COMPONENTS_DIR` 优先）。
#[must_use]
pub fn default_data_root() -> PathBuf {
    if let Some(raw) = std::env::var_os(DATA_DIR_ENV).filter(|value| !value.is_empty()) {
        return PathBuf::from(raw);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    #[cfg(target_os = "macos")]
    {
        return home.map_or_else(
            || PathBuf::from("yeban/optional-components"),
            |path| path.join("Library/Application Support/dev.yeban.app/optional-components"),
        );
    }
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
        return appdata.map_or_else(
            || PathBuf::from("yeban/optional-components"),
            |path| path.join("yeban/optional-components"),
        );
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(xdg).join("yeban/optional-components");
        }
        return home.map_or_else(
            || PathBuf::from("yeban/optional-components"),
            |path| path.join(".local/share/yeban/optional-components"),
        );
    }
    #[allow(unreachable_code)]
    {
        PathBuf::from("yeban/optional-components")
    }
}

/// 查询目录可用字节（Unix `statvfs`；其他平台返回 `None`，由写入错误兜底）。
#[cfg(unix)]
#[must_use]
pub fn available_space_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` 是纯 C POD 结构体，全零是合法位模式。
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` 是 NUL 结尾有效 C 字符串，`stats` 为本函数可变局部；statvfs 不保留指针。
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stats) };
    if rc != 0 {
        return None;
    }
    let block_size = u128::from(stats.f_frsize);
    let blocks = u128::from(stats.f_bavail);
    u64::try_from(block_size.saturating_mul(blocks)).ok()
}

/// 非 Unix 平台不预检，写入错误映射为 DiskFull。
#[cfg(not(unix))]
#[must_use]
pub fn available_space_bytes(_path: &Path) -> Option<u64> {
    None
}

/// 当前 UI 逻辑读的快照里，必需缺失数量（可选件不计）。
#[must_use]
pub fn missing_required_summary(snapshot: &Snapshot) -> (usize, u64) {
    (
        snapshot.missing_required_count,
        snapshot.missing_required_bytes,
    )
}
