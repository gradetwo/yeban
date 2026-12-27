//! 宿主入口：扫描、加载与类选择（格式无关层；VST3 细节在 `vst3.rs`）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::clap::ClapInstance;
use crate::error::{ClassKindObservation, HostError, InstantiationFailure};
use crate::probe::ProbeGap;
use crate::stub::{StubEffect, StubInstrument, StubSlowInstrument};
use crate::types::{PluginDescriptor, PluginInstance, PluginKind, tuid_hex};
use crate::vst3::{Vst3Instance, Vst3Module, is_non_component_class};

/// `stub:` 桩的前缀（仅测试夹具与演示工程用，⛔ 不是真实插件路径）。
pub const STUB_PREFIX: &str = "stub:";

/// 平台动态库扩展名（扫描候选过滤用）。
#[cfg(target_os = "windows")]
pub const DYLIB_EXTENSION: &str = "dll";
/// 平台动态库扩展名（扫描候选过滤用）。
#[cfg(target_os = "macos")]
pub const DYLIB_EXTENSION: &str = "dylib";
/// 平台动态库扩展名（扫描候选过滤用）。
#[cfg(all(unix, not(target_os = "macos")))]
pub const DYLIB_EXTENSION: &str = "so";

/// 环境变量 `YEBAN_VST3_PATHS` 的分隔符（Unix `:`、Windows `;`）。
#[cfg(windows)]
const PATH_LIST_SEP: char = ';';
/// 环境变量 `YEBAN_VST3_PATHS` 的分隔符（Unix `:`、Windows `;`）。
#[cfg(not(windows))]
const PATH_LIST_SEP: char = ':';

/// 插件模块路径的**身份键**（T-FIX-2019760）：禁用表、模块级跳过与类级
/// 禁用判定共用同一份规范化口径，不再逐字相等。Windows 多写法——
/// `\` 与 `/` 混写、重复分隔符、尾部分隔符、`\\?\` 前缀、大小写——
/// 规范化后必须同键；`fold_case` 由调用方按平台给（生产传
/// `cfg!(windows)`，大小写敏感平台传 `false` 不误命中异名文件）。
/// 纯字符串变换不读盘、不失败；空串原样返回，调用方须把空路径当
/// 无效条目处理，不得让空键互相命中。
#[must_use]
pub fn plugin_path_key(path: &str, fold_case: bool) -> String {
    let mut rest = path;
    let unc = loop {
        if let Some(stripped) = rest.strip_prefix(r"\\?\UNC\") {
            break Some(stripped);
        }
        match rest.strip_prefix(r"\\?\") {
            Some(stripped) => rest = stripped,
            None => break None,
        }
    };
    let body = unc.unwrap_or(rest).replace('\\', "/");
    let mut key = String::with_capacity(body.len() + 2);
    if unc.is_some() || body.starts_with("//") {
        key.push_str("//");
    }
    let mut previous_slash = key.ends_with('/');
    for ch in body.chars() {
        if ch == '/' {
            if previous_slash {
                continue;
            }
            previous_slash = true;
        } else {
            previous_slash = false;
        }
        key.push(ch);
    }
    while key.len() > 1 && key.ends_with('/') && !key.ends_with(":/") {
        key.pop();
    }
    if fold_case { key.to_lowercase() } else { key }
}

/// 扫描递归的深度上限（只用于防病态目录树／符号链接环；标准根与额外目录下的
/// 厂商子目录照常递归，`MAX_SCAN_DEPTH` 只封顶病态深度，`.vst3` 包内部不进入）。
const MAX_SCAN_DEPTH: usize = 16;

/// 一次扫描的**覆盖范围**（T-FIX-817）：与 [`Host::scan`] 的插件行分开返回，
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanScope {
    /// 调用方传入的全部扫描根（原样保留，含不存在的）。
    pub roots: Vec<PathBuf>,
    /// 其中真实存在、被遍历的根。
    pub existing_roots: Vec<PathBuf>,
    /// 实际进入的目录数（根＋厂商子目录；不会进入 `.vst3` 包内部）。
    pub visited_dirs: usize,
    /// 解析出的候选模块路径数（去重前）。
    pub candidates: usize,
    /// 找到 `.vst3` 包但解析不出当前平台库的数量。
    pub unresolved_bundles: usize,
    /// 递归深度上限（见 [`MAX_SCAN_DEPTH`]）。
    pub depth_limit: usize,
    /// 是否有目录因深度上限被截断（`true` 时 0 结果提示会明说）。
    pub depth_limited: bool,
    /// 读不进去的扫描根／子目录（按原因分类；不再静默 `return`／`continue`）。
    pub unreadable_dirs: Vec<UnreadableDir>,
    /// 逐项 `DirEntry` 读取失败次数（不再用 `flatten()` 静默丢弃）。
    pub entry_errors: usize,
    /// 探针不可用的原因（`None` 表示探针可用、扫描走隔离子进程）。
    pub probe_gap: Option<ProbeGap>,
}

/// 一条读不进去的扫描目录（T-FIX-2019356 / 审计 098 F1）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableDir {
    /// 目录路径（调用方给的原样路径）。
    pub path: PathBuf,
    /// 读失败原因分类。
    pub kind: ReadErrorKind,
}

/// 目录读失败原因（`NotFound` 与 `PermissionDenied` 必须分开说）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadErrorKind {
    /// 目录不存在。
    NotFound,
    /// 目录存在但当前用户无权限读取。
    PermissionDenied,
    /// 其它 I/O 失败。
    Other,
}

impl ReadErrorKind {
    /// 从 `std::io::Error` 分类（不吞错：`Other` 保留原样）。
    #[must_use]
    pub fn of(error: &std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound,
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            _ => Self::Other,
        }
    }
}

impl ScanScope {
    /// 记录一次目录读失败：stderr 响亮 + 入表（同一路径只记一次）。
    fn record_unreadable(&mut self, path: &Path, error: &std::io::Error) {
        let kind = ReadErrorKind::of(error);
        eprintln!(
            "PLUGIN-SCAN state=unreadable kind={} path={} error={error}",
            match kind {
                ReadErrorKind::NotFound => "not-found",
                ReadErrorKind::PermissionDenied => "permission-denied",
                ReadErrorKind::Other => "io-error",
            },
            path.display()
        );
        if self
            .unreadable_dirs
            .iter()
            .any(|entry| entry.path == path && entry.kind == kind)
        {
            return;
        }
        self.unreadable_dirs.push(UnreadableDir {
            path: path.to_path_buf(),
            kind,
        });
    }
}

/// 把一次 `Vst3Instance::open` 失败折成结构化记录。
fn instantiation_failure(
    cid: &crate::types::Tuid,
    name: &str,
    category: &str,
    error: &HostError,
) -> InstantiationFailure {
    let tresult = match error {
        HostError::CallFailed { code, .. } => Some(*code),
        _ => None,
    };
    InstantiationFailure {
        class_name: name.to_owned(),
        class_id: tuid_hex(cid),
        category: category.to_owned(),
        tresult,
        reason: error.to_string(),
    }
}

/// 无目标 kind 时的**归因**：区分“真无此类”“kind 不匹配”“实例化失败”。
fn no_matching_kind_error(
    path: &str,
    wanted: PluginKind,
    total_classes: usize,
    failures: Vec<InstantiationFailure>,
    kind_mismatches: Vec<ClassKindObservation>,
    skipped_non_component: usize,
) -> HostError {
    if !failures.is_empty() {
        return HostError::InstantiationFailed {
            path: path.to_owned(),
            wanted,
            total_classes,
            failures,
            kind_mismatches,
            skipped_non_component,
        };
    }
    let what = match wanted {
        PluginKind::Instrument => "乐器",
        PluginKind::Effect => "效果器",
        PluginKind::Unknown => "Unknown",
    };
    if !kind_mismatches.is_empty() {
        let observed = kind_mismatches
            .iter()
            .take(5)
            .map(|class| format!("`{}`={:?}", class.class_name, class.kind))
            .collect::<Vec<_>>()
            .join("、");
        let detail = format!(
            "模块 `{path}` 没有{what}类（共 {total_classes} 个类；\
             {} 个类可实例化但 kind 不匹配：{observed}）",
            kind_mismatches.len()
        );
        return match wanted {
            PluginKind::Instrument => HostError::NotAnInstrument(detail),
            PluginKind::Effect => HostError::NotAnEffect(detail),
            PluginKind::Unknown => HostError::Other(detail),
        };
    }
    let detail = format!(
        "模块 `{path}` 没有{what}类（共 {total_classes} 个类；\
         {skipped_non_component} 个控制器／兼容类跳过，其余无可实例化类）"
    );
    match wanted {
        PluginKind::Instrument => HostError::NotAnInstrument(detail),
        PluginKind::Effect => HostError::NotAnEffect(detail),
        PluginKind::Unknown => HostError::Other(detail),
    }
}

/// 宿主（无状态；扫描与加载均为关联函数，便于 MCP 层直接调用）。
pub struct Host;

/// 解析环境变量里的路径列表：逐项去掉首尾空白，再跳过空项。
///
/// VST3 与 CLAP 两个入口共用这一处；GUI 的额外目录也按同一口径 trim，
/// 避免 `C:\A; C:\B` 的第二项带前导空格而失效。
fn parse_path_list(value: &str) -> Vec<PathBuf> {
    value
        .split(PATH_LIST_SEP)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Windows 系统插件公共根（`%COMMONPROGRAMFILES%`，标准值
/// `C:\Program Files\Common Files`）的取法，单一实现供 VST3 与 CLAP 两处共用。
///
/// 顺序：`COMMONPROGRAMFILES` → `PROGRAMFILES`＋`Common Files` →
/// `PROGRAMFILES(X86)`＋`Common Files`。前两个都想不起来的环境极少见
/// （被裁剪过的服务账户/继承环境），此时才返回 `None`，由调用方响亮告警。
/// 空串与纯空白一律当缺失，避免 `C:\A; ` 式残值把根拼成当前目录。
///
/// 环境读取走注入的 `lookup`，测试因此能在任意平台覆盖回退路径。
#[must_use]
pub fn windows_common_files_root(lookup: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let read = |name: &str| {
        lookup(name)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    if let Some(common) = read("COMMONPROGRAMFILES") {
        return Some(PathBuf::from(common));
    }
    ["PROGRAMFILES", "PROGRAMFILES(X86)"]
        .iter()
        .find_map(|name| read(name))
        .map(|base| PathBuf::from(base).join("Common Files"))
}

/// 缺变量时只响亮告警一次，不刷屏；点名缺的是哪几个变量。
#[cfg(target_os = "windows")]
static COMMON_FILES_WARNED: std::sync::Once = std::sync::Once::new();

#[cfg(target_os = "windows")]
fn windows_common_dir(sub: &str) -> Option<PathBuf> {
    let root = windows_common_files_root(&|name| std::env::var(name).ok());
    if root.is_none() {
        COMMON_FILES_WARNED.call_once(|| {
            eprintln!(
                "yeban: 环境变量 COMMONPROGRAMFILES / ProgramFiles / ProgramFiles(x86) 均缺失，\
                 Windows 系统插件目录（Common Files\\{sub}）无法确定，本次扫描跳过系统根；\
                 请修复环境变量或用 YEBAN_VST3_PATHS / YEBAN_CLAP_PATHS 显式指定"
            );
        });
    }
    root.map(|path| path.join(sub))
}

/// 隔离探针结果 → 描述符。`None` 表示探针在扫描中途变得不可用
/// （文件被删 / spawn 失败：权限、资源耗尽），降级为带 `error` 的描述符，
/// 与探针超时 / 崩溃的 `Some(error)` 形态一致，绝不 panic（T-FIX-2019682 F1）。
/// 同一坏插件连续重扫的失败原因缓存：`(path, byte_len, mtime_nanos)` → 模块级失败描述。
/// 探测可能在临界超时附近在「异常退出」与「探测超时」间抖动；缓存让同一文件
/// 元数据不漂移，文件被替换/修复（size/mtime 变）后缓存自然失效。
type ScanFailureCache =
    std::sync::Mutex<std::collections::HashMap<(String, u64, u128), PluginDescriptor>>;

fn failed_scan_cache() -> &'static ScanFailureCache {
    static CACHE: std::sync::OnceLock<ScanFailureCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn scan_failure_key(path: &Path, path_string: &str) -> Option<(String, u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    Some((path_string.to_owned(), meta.len(), mtime))
}

fn descriptor_from_probe(
    path: String,
    result: Option<crate::probe::ProbeScanResult>,
) -> PluginDescriptor {
    match result {
        Some(result) => PluginDescriptor {
            path,
            vendor: result.vendor,
            classes: result.classes,
            error: result.error,
            ara: result.ara,
        },
        None => PluginDescriptor {
            path,
            vendor: String::new(),
            classes: Vec::new(),
            error: Some(
                "插件探测子进程不可用（探针文件被删或无法启动），本次扫描未隔离验证该插件"
                    .to_owned(),
            ),
            ara: None,
        },
    }
}

impl Host {
    /// 环境变量 `YEBAN_VST3_PATHS` 列出的目录（空串项跳过）。
    #[must_use]
    pub fn env_search_paths() -> Vec<PathBuf> {
        parse_path_list(&std::env::var("YEBAN_VST3_PATHS").unwrap_or_default())
    }

    /// 平台标准 VST3 目录（Linux `~/.vst3`＋`/usr/lib/vst3`；
    #[must_use]
    pub fn default_search_paths() -> Vec<PathBuf> {
        let mut out = Vec::new();
        #[cfg(target_os = "linux")]
        {
            if let Some(home) = std::env::var_os("HOME") {
                out.push(PathBuf::from(home).join(".vst3"));
            }
            out.push(PathBuf::from("/usr/lib/vst3"));
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(home) = std::env::var_os("HOME") {
                out.push(PathBuf::from(home).join("Library/Audio/Plug-Ins/VST3"));
            }
            out.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
        }
        #[cfg(target_os = "windows")]
        {
            out.extend(windows_common_dir("VST3"));
        }
        out
    }

    /// 环境变量 `YEBAN_CLAP_PATHS` 列出的目录（空串项跳过；CLAP 只接 GUI）。
    #[must_use]
    pub fn env_clap_search_paths() -> Vec<PathBuf> {
        parse_path_list(&std::env::var("YEBAN_CLAP_PATHS").unwrap_or_default())
    }

    /// CLAP 标准目录（Linux `~/.clap`＋`/usr/lib/clap`；
    #[must_use]
    pub fn default_clap_search_paths() -> Vec<PathBuf> {
        let mut out = Vec::new();
        #[cfg(target_os = "linux")]
        {
            if let Some(home) = std::env::var_os("HOME") {
                out.push(PathBuf::from(home).join(".clap"));
            }
            out.push(PathBuf::from("/usr/lib/clap"));
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(home) = std::env::var_os("HOME") {
                out.push(PathBuf::from(home).join("Library/Audio/Plug-Ins/CLAP"));
            }
            out.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
        }
        #[cfg(target_os = "windows")]
        {
            out.extend(windows_common_dir("CLAP"));
        }
        out
    }

    /// VST3 根：平台默认＋`YEBAN_VST3_PATHS`＋调用方额外目录（GUI 额外目录）。
    /// VST3 装载门只认这一组，CLAP 根不放行 `.vst3`（裁决4786）。
    #[must_use]
    pub fn vst3_search_paths(extra: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Self::env_search_paths();
        out.extend(Self::default_search_paths());

        out.extend(extra.iter().cloned());
        out
    }

    /// CLAP 根：平台默认＋`YEBAN_CLAP_PATHS`＋调用方额外目录（GUI 额外目录）。
    #[must_use]
    pub fn clap_search_paths(extra: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Self::env_clap_search_paths();
        out.extend(Self::default_clap_search_paths());
        out.extend(extra.iter().cloned());
        out
    }

    /// 全部扫描根（VST3 根＋CLAP 根；只供双格式扫描目录校验，
    /// 装载门不得用全集，须按格式取 [`Self::vst3_search_paths`]）。
    #[must_use]
    pub fn all_search_paths(extra: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Self::vst3_search_paths(extra);
        out.extend(Self::clap_search_paths(&[]));
        out
    }

    /// 插件路径校验（P0-5）：`dlopen` 之前的准入门。凡按外部实参指定路径
    pub fn validate_plugin_path(path: &str) -> Result<PathBuf, HostError> {
        if path.starts_with(STUB_PREFIX) {
            return Ok(PathBuf::from(path));
        }
        // `.vst3` 按 VST3 根校验，`.clap` 按 CLAP 根校验，互不串根也不允许绕过。
        if is_clap_path(Path::new(path)) {
            Self::validate_plugin_path_in_roots(path, &Self::clap_search_paths(&[]))
        } else {
            Self::validate_plugin_path_in_roots(path, &Self::vst3_search_paths(&[]))
        }
    }

    /// 与 [`Self::validate_plugin_path`] 同口径，但显式追加用户配置的额外扫描目录。
    /// GUI 扫描面板能扫到的额外目录，加载门必须同样允许，否则会「扫出可用却点 Load 被拒」。
    pub fn validate_plugin_path_with_extra_roots(
        path: &str,
        extra_roots: &[PathBuf],
    ) -> Result<PathBuf, HostError> {
        if path.starts_with(STUB_PREFIX) {
            return Ok(PathBuf::from(path));
        }
        if is_clap_path(Path::new(path)) {
            let mut roots = Self::clap_search_paths(&[]);
            roots.extend(extra_roots.iter().cloned());
            Self::validate_plugin_path_in_roots(path, &roots)
        } else {
            let mut roots = Self::vst3_search_paths(&[]);
            roots.extend(extra_roots.iter().cloned());
            Self::validate_plugin_path_in_roots(path, &roots)
        }
    }

    /// 规范根内包含判定（[`Self::validate_plugin_path`] 与
    fn canonical_roots_containing(canonical: &Path, roots: &[PathBuf]) -> Result<(), Vec<PathBuf>> {
        let mut canonical_roots: Vec<PathBuf> = Vec::new();
        for root in roots {
            if let Ok(canonical_root) = root.canonicalize() {
                if canonical.starts_with(&canonical_root) {
                    return Ok(());
                }
                canonical_roots.push(canonical_root);
            }
        }
        Err(canonical_roots)
    }

    /// [`Self::validate_plugin_path`] 的可注入根版本（单测与 ARA 会话共用；
    pub(crate) fn validate_plugin_path_in_roots(
        path: &str,
        roots: &[PathBuf],
    ) -> Result<PathBuf, HostError> {
        let candidate = Path::new(path);
        let extension_ok = has_vst3_extension(candidate)
            || is_clap_path(candidate)
            || has_extension_ignore_case(candidate, DYLIB_EXTENSION);
        if !extension_ok {
            return Err(HostError::InvalidPluginPath(format!(
                "`{path}` 不是 `.vst3`／`.clap` 包或平台动态库（扩展名须为 .vst3／.clap／.{DYLIB_EXTENSION}）"
            )));
        }
        let canonical = candidate.canonicalize().map_err(|error| {
            HostError::InvalidPluginPath(format!(
                "`{path}` 无法规范化（路径不存在或不可达）: {error}"
            ))
        })?;
        let env_hint = if is_clap_path(candidate) {
            "YEBAN_CLAP_PATHS"
        } else {
            "YEBAN_VST3_PATHS"
        };
        match Self::canonical_roots_containing(&canonical, roots) {
            Ok(()) => Ok(canonical),
            Err(canonical_roots) => Err(HostError::InvalidPluginPath(format!(
                "`{path}`（规范路径 {}）不在任何插件根内；允许根：{}。\
                 要加载根外插件，先把其目录加入环境变量 {env_hint}",
                canonical.display(),
                canonical_roots
                    .iter()
                    .map(|root| root.display().to_string())
                    .collect::<Vec<_>>()
                    .join("、"),
            ))),
        }
    }

    /// 扫描目录校验（T-FIX-125）：调用方额外给的扫描目录必须落在某个插件根内。
    pub fn validate_scan_dir(path: &Path) -> Result<PathBuf, HostError> {
        Self::validate_scan_dir_in_roots(path, &Self::all_search_paths(&[]))
    }

    /// [`Self::validate_scan_dir`] 的可注入根版本（单测用；生产走
    fn validate_scan_dir_in_roots(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, HostError> {
        let canonical = path.canonicalize().map_err(|error| {
            HostError::InvalidPluginPath(format!(
                "`{}` 无法规范化（目录不存在或不可达）: {error}",
                path.display()
            ))
        })?;
        match Self::canonical_roots_containing(&canonical, roots) {
            Ok(()) => Ok(canonical),
            Err(canonical_roots) => Err(HostError::InvalidPluginPath(format!(
                "扫描目录 `{}`（规范路径 {}）不在任何插件根内；允许根：{}。\
                 要扫描根外目录，先把其目录加入环境变量 YEBAN_VST3_PATHS（VST3）或 YEBAN_CLAP_PATHS（CLAP）",
                path.display(),
                canonical.display(),
                canonical_roots
                    .iter()
                    .map(|root| root.display().to_string())
                    .collect::<Vec<_>>()
                    .join("、"),
            ))),
        }
    }

    /// 扫描目录：发现候选、逐个加载验证、失败记原因继续。
    #[must_use]
    pub fn scan(dirs: &[PathBuf]) -> Vec<PluginDescriptor> {
        Self::scan_with_scope(dirs).0
    }

    /// [`Host::scan`] 的可诊断版本：同时返回扫描覆盖范围。
    #[must_use]
    pub fn scan_with_scope(dirs: &[PathBuf]) -> (Vec<PluginDescriptor>, ScanScope) {
        Self::scan_with_scope_skipping(dirs, &[])
    }

    /// 与 [`Host::scan_with_scope`] 相同，但按**模块路径**跳过已禁用插件
    #[must_use]
    pub fn scan_with_scope_skipping(
        dirs: &[PathBuf],
        skip_paths: &[String],
    ) -> (Vec<PluginDescriptor>, ScanScope) {
        let mut scope = ScanScope {
            roots: dirs.to_vec(),
            depth_limit: MAX_SCAN_DEPTH,
            ..ScanScope::default()
        };
        let skip: HashSet<String> = skip_paths
            .iter()
            .map(|path| plugin_path_key(path, cfg!(windows)))
            .collect();
        let mut candidates: Vec<PathBuf> = Vec::new();
        for dir in dirs {
            match std::fs::metadata(dir) {
                Ok(meta) if meta.is_dir() => scope.existing_roots.push(dir.clone()),
                Ok(_) => scope.record_unreadable(
                    dir,
                    &std::io::Error::from(std::io::ErrorKind::NotADirectory),
                ),
                Err(error) => scope.record_unreadable(dir, &error),
            }
            let mut seen = HashSet::new();
            collect_scan_candidates(dir, 0, &mut seen, &mut candidates, &mut scope);
        }
        scope.candidates = candidates.len();
        candidates.sort();
        let mut out = Vec::new();
        let probe = crate::probe::probe_binary_lookup();
        if let Err(gap) = &probe {
            eprintln!("{}", gap.log_line());
        }
        scope.probe_gap = probe.as_ref().err().cloned();
        let isolated = probe.is_ok();
        for candidate in candidates {
            let path_string = candidate.to_string_lossy().into_owned();
            if skip.contains(&plugin_path_key(&path_string, cfg!(windows))) {
                continue;
            }
            if isolated {
                // 循环前 lookup 成功不保证此刻仍可 spawn（探针被删 / 资源耗尽）：
                // None 降级为带 error 的描述符，不 panic（T-FIX-2019682 F1）。
                if let Some(key) = scan_failure_key(&candidate, &path_string)
                    && let Ok(cache) = failed_scan_cache().lock()
                    && let Some(cached) = cache.get(&key)
                {
                    out.push(cached.clone());
                    continue;
                }
                let result = crate::probe::spawn_scan(&candidate, crate::probe::probe_timeout());
                let had_probe_result = result.is_some();
                let descriptor = descriptor_from_probe(path_string, result);
                if had_probe_result
                    && descriptor.error.is_some()
                    && descriptor.classes.is_empty()
                    && let Some(key) = scan_failure_key(&candidate, &descriptor.path)
                    && let Ok(mut cache) = failed_scan_cache().lock()
                {
                    if cache.len() >= 512 {
                        cache.clear();
                    }
                    cache.insert(key, descriptor.clone());
                }
                out.push(descriptor);
                continue;
            }
            match Vst3Module::load(&path_string) {
                Ok(module) => {
                    let ara = crate::ara::inspect_ara_factory(&module);
                    match crate::vst3::inspect_loaded_module(&module) {
                        Ok((vendor, classes)) => out.push(PluginDescriptor {
                            path: path_string,
                            vendor,
                            classes,
                            error: None,
                            ara,
                        }),
                        Err(error) => out.push(PluginDescriptor {
                            path: path_string,
                            vendor: String::new(),
                            classes: Vec::new(),
                            error: Some(error.to_string()),
                            ara,
                        }),
                    }
                }
                Err(error) => out.push(PluginDescriptor {
                    path: path_string,
                    vendor: String::new(),
                    classes: Vec::new(),
                    error: Some(error.to_string()),
                    ara: None,
                }),
            }
        }
        (out, scope)
    }

    /// 加载一个乐器插件并做验证激活循环（激活 → 停用），返回未激活实例。
    pub fn load(path: &str, plugin_id: Option<&str>) -> Result<Box<dyn PluginInstance>, HostError> {
        Self::load_kind(path, plugin_id, PluginKind::Instrument)
    }

    /// 加载一个效果器插件并做验证激活循环（激活 → 停用），返回未激活实例。
    pub fn load_effect(
        path: &str,
        plugin_id: Option<&str>,
    ) -> Result<Box<dyn PluginInstance>, HostError> {
        Self::load_kind(path, plugin_id, PluginKind::Effect)
    }

    /// 按 kind 加载（`load`／`load_effect` 的共享实现）。
    fn load_kind(
        path: &str,
        plugin_id: Option<&str>,
        want_kind: PluginKind,
    ) -> Result<Box<dyn PluginInstance>, HostError> {
        if let Some(stub_name) = path.strip_prefix(STUB_PREFIX) {
            return Self::load_stub(stub_name, want_kind);
        }
        if is_clap_path(Path::new(path)) {
            let binary = resolve_clap_binary(Path::new(path)).ok_or_else(|| {
                HostError::InvalidPluginPath(format!("`.clap` 包 `{path}` 内找不到平台动态库"))
            })?;
            let binary = binary.to_string_lossy().into_owned();
            let module = crate::clap::ClapModule::load(&binary)?;
            let mut instance = ClapInstance::open(&module, plugin_id, want_kind)?;
            instance.activate(48_000.0, 4096)?;
            instance.deactivate();
            return Ok(Box::new(instance));
        }
        let module_path = {
            let candidate = Path::new(path);
            if candidate.extension().is_some_and(|ext| ext == "vst3") {
                resolve_bundle_binary(candidate).ok_or_else(|| {
                    HostError::InvalidPluginPath(format!(
                        "`.vst3` 包 `{path}` 内找不到平台动态库（或包内候选经符号链接越出包目录，已拒绝）"
                    ))
                })?
            } else {
                candidate.to_path_buf()
            }
        };
        let module_path = module_path.to_string_lossy().into_owned();
        let module = Vst3Module::load(&module_path)?;
        let raw = module.classes_raw();
        if raw.is_empty() {
            return Err(HostError::ClassNotFound("工厂没有登记任何类".to_owned()));
        }
        let (chosen_name, mut instance) = if let Some(want) = plugin_id {
            let aliases = module.classes_raw_detailed();
            let matches = |cid: &crate::types::Tuid, name: &str| {
                name == want
                    || tuid_hex(cid).eq_ignore_ascii_case(want)
                    || aliases
                        .iter()
                        .any(|class| class.cid == *cid && class.name == want)
            };
            let chosen = raw
                .iter()
                .find(|(cid, name, _)| matches(cid, name))
                .ok_or_else(|| {
                    HostError::ClassNotFound(format!("没有类叫 `{want}`（或 CID 不是它）"))
                })?;
            let inst = Vst3Instance::open(&module, &chosen.0, &chosen.1).map_err(|error| {
                no_matching_kind_error(
                    path,
                    want_kind,
                    raw.len(),
                    vec![instantiation_failure(
                        &chosen.0, &chosen.1, &chosen.2, &error,
                    )],
                    Vec::new(),
                    0,
                )
            })?;
            (chosen.1.clone(), inst)
        } else {
            let mut found: Option<(String, Vst3Instance)> = None;
            let mut failures = Vec::new();
            let mut kind_mismatches = Vec::new();
            let mut skipped_non_component = 0;
            for (cid, name, category) in &raw {
                if is_non_component_class(category) {
                    skipped_non_component += 1;
                    continue;
                }
                match Vst3Instance::open(&module, cid, name) {
                    Ok(instance) if instance.kind() == want_kind => {
                        found = Some((name.clone(), instance));
                        break;
                    }
                    Ok(instance) => kind_mismatches.push(ClassKindObservation {
                        class_name: name.clone(),
                        class_id: tuid_hex(cid),
                        kind: instance.kind(),
                    }),
                    Err(error) => {
                        failures.push(instantiation_failure(cid, name, category, &error));
                    }
                }
            }
            found.ok_or_else(|| {
                no_matching_kind_error(
                    path,
                    want_kind,
                    raw.len(),
                    failures,
                    kind_mismatches,
                    skipped_non_component,
                )
            })?
        };
        if instance.kind() != want_kind {
            return Err(match want_kind {
                PluginKind::Instrument => HostError::NotAnInstrument(format!(
                    "类 `{}` 不是乐器（kind＝{:?}）",
                    chosen_name,
                    instance.kind()
                )),
                PluginKind::Effect => HostError::NotAnEffect(format!(
                    "类 `{}` 不是效果器（kind＝{:?}）",
                    chosen_name,
                    instance.kind()
                )),
                PluginKind::Unknown => {
                    HostError::Other("load_kind 不接受 Unknown 目标 kind".to_owned())
                }
            });
        }
        let _ = chosen_name;
        instance.activate(48_000.0, 4096)?;
        instance.deactivate();
        Ok(Box::new(instance))
    }

    /// `stub:` 桩分发（`stub:sine` 乐器／`stub:gain` 效果器／`stub:latency`
    fn load_stub(name: &str, want_kind: PluginKind) -> Result<Box<dyn PluginInstance>, HostError> {
        match (name, want_kind) {
            ("sine", PluginKind::Instrument) => Ok(Box::new(StubInstrument::new())),
            ("save-state-fails", PluginKind::Instrument) => Ok(Box::new(
                StubInstrument::new().with_save_state_error("判据注入：save_state 必败"),
            )),
            ("slow", PluginKind::Instrument) => {
                std::thread::sleep(crate::stub::STUB_SLOW_ACTIVATE_DELAY);
                Ok(Box::new(StubSlowInstrument::new()))
            }
            ("gain", PluginKind::Effect) => Ok(Box::new(StubEffect::new())),
            ("latency", PluginKind::Effect) => Ok(Box::new(StubEffect::with_latency(64))),
            ("sine", PluginKind::Effect) => Err(HostError::NotAnEffect(
                "测试桩 `stub:sine` 是乐器，不是效果器".to_owned(),
            )),
            ("gain", PluginKind::Instrument) => Err(HostError::NotAnInstrument(
                "测试桩 `stub:gain` 是效果器，不是乐器".to_owned(),
            )),
            ("slow", PluginKind::Effect) => Err(HostError::NotAnEffect(
                "测试桩 `stub:slow` 是乐器，不是效果器".to_owned(),
            )),
            _ => Err(HostError::InvalidPluginPath(format!(
                "未知测试桩 `stub:{name}`（目前仅 `stub:sine`／`stub:gain`／`stub:latency`／`stub:slow`／`stub:save-state-fails`）"
            ))),
        }
    }

    /// 扫描 CLAP 模块（`*.clap`；目录包与单文件都认）。只给 GUI／宿主层用。
    #[must_use]
    pub fn scan_clap(dirs: &[PathBuf]) -> Vec<PluginDescriptor> {
        Self::scan_clap_skipping(dirs, &[])
    }

    /// [`Host::scan_clap`] 的跳过版本（GUI 黑名单重扫用）。
    #[must_use]
    pub fn scan_clap_skipping(dirs: &[PathBuf], skipped: &[String]) -> Vec<PluginDescriptor> {
        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        let mut scope = ScanScope {
            roots: dirs.to_vec(),
            depth_limit: MAX_SCAN_DEPTH,
            ..ScanScope::default()
        };
        for dir in dirs {
            collect_clap_candidates(dir, 0, &mut seen, &mut candidates, &mut scope);
        }
        candidates.sort();
        let skip: HashSet<String> = skipped
            .iter()
            .map(|path| plugin_path_key(path, cfg!(windows)))
            .collect();
        let mut out = Vec::new();
        for candidate in candidates {
            let path = candidate.to_string_lossy().into_owned();
            if skip.contains(&plugin_path_key(&path, cfg!(windows))) {
                continue;
            }
            match crate::clap::inspect(&path) {
                Ok((vendor, classes)) if !classes.is_empty() => out.push(PluginDescriptor {
                    path,
                    vendor,
                    classes,
                    error: None,
                    ara: None,
                }),
                Ok((_vendor, _classes)) => out.push(PluginDescriptor {
                    path,
                    vendor: String::new(),
                    classes: Vec::new(),
                    error: Some("CLAP 工厂没有登记任何插件类".to_owned()),
                    ara: None,
                }),
                Err(error) => out.push(PluginDescriptor {
                    path,
                    vendor: String::new(),
                    classes: Vec::new(),
                    error: Some(error.to_string()),
                    ara: None,
                }),
            }
        }
        out
    }
}

/// 扫描递归：进入普通目录（厂商子目录），但遇到 `.vst3` 包**只解析不进入**。
fn collect_scan_candidates(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
    scope: &mut ScanScope,
) {
    if depth > MAX_SCAN_DEPTH {
        scope.depth_limited = true;
        return;
    }
    let canonical = match dir.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) => {
            scope.record_unreadable(dir, &error);
            return;
        }
    };
    if !seen.insert(canonical) {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            scope.record_unreadable(dir, &error);
            return;
        }
    };
    scope.visited_dirs += 1;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                // 逐项错误：计数 + stderr 响亮，不再被 `flatten()` 静默丢弃。
                scope.entry_errors += 1;
                eprintln!(
                    "PLUGIN-SCAN state=entry-error dir={} error={error}",
                    dir.display()
                );
                continue;
            }
        };
        let path = entry.path();
        if let Some(candidate) = resolve_candidate(&path) {
            out.push(candidate);
            continue;
        }
        if has_vst3_extension(&path) {
            scope.unresolved_bundles += 1;
            continue;
        }
        if path.is_dir() {
            collect_scan_candidates(&path, depth + 1, seen, out, scope);
        }
    }
}

/// 插件扩展名大小写不敏感判定（装载门与各选择门同源，唯一定义处；
/// Windows 文件系统本身不区分大小写，`Foo.CLAP` 与 `foo.clap` 同门）。
fn has_extension_ignore_case(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
}

/// CLAP 后缀判定（大小写不敏感；选择门与装载门共用此一处）。
#[must_use]
pub fn is_clap_path(path: &Path) -> bool {
    has_extension_ignore_case(path, "clap")
}

/// Resolve the platform dynamic library inside a `.clap` bundle or return the file itself.
#[must_use]
pub fn resolve_clap_binary(bundle: &Path) -> Option<PathBuf> {
    if bundle.is_file() {
        return Some(bundle.to_path_buf());
    }
    #[cfg(target_os = "macos")]
    {
        let dir = bundle.join("Contents/MacOS");
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_file())
                .collect();
            files.sort();
            return files.into_iter().next();
        }
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        let subdirs = bundle_subdirs_for(std::env::consts::OS, std::env::consts::ARCH);
        for subdir_rel in subdirs {
            let dir = bundle.join(subdir_rel);
            if let Ok(entries) = std::fs::read_dir(dir) {
                let mut files: Vec<PathBuf> = entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file())
                    .collect();
                files.sort();
                if let Some(found) = files.into_iter().next() {
                    return Some(found);
                }
            }
        }
    }
    let _ = bundle;
    None
}

/// CLAP 候选收集（与 VST3 同款递归/深度/防环；`*.clap` 只收顶层路径）。
fn collect_clap_candidates(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
    scope: &mut ScanScope,
) {
    if depth > MAX_SCAN_DEPTH {
        scope.depth_limited = true;
        return;
    }
    let canonical = match dir.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) => {
            scope.record_unreadable(dir, &error);
            return;
        }
    };
    if !seen.insert(canonical) {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            scope.record_unreadable(dir, &error);
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                scope.entry_errors += 1;
                eprintln!(
                    "PLUGIN-SCAN state=entry-error dir={} error={error}",
                    dir.display()
                );
                continue;
            }
        };
        let path = entry.path();
        if is_clap_path(&path) {
            out.push(path);
            continue;
        }
        if path.is_dir() {
            collect_clap_candidates(&path, depth + 1, seen, out, scope);
        }
    }
}

/// `.vst3` 扩展名判定（大小写不敏感，与 [`is_clap_path`] 同源）。
fn has_vst3_extension(path: &Path) -> bool {
    has_extension_ignore_case(path, "vst3")
}

/// 带 containment 的模块解析（ARA 会话等直接 `dlopen` 的入口用）：
pub(crate) fn resolve_module_path_in_roots(
    path: &Path,
    roots: &[PathBuf],
) -> Result<PathBuf, HostError> {
    let path_string = path.to_str().ok_or_else(|| {
        HostError::InvalidPluginPath(format!("插件路径不是有效 UTF-8: {}", path.display()))
    })?;
    Host::validate_plugin_path_in_roots(path_string, roots)?;
    resolve_candidate(path).ok_or_else(|| {
        HostError::InvalidPluginPath(format!(
            "插件路径非法或找不到可加载模块: {}",
            path.display()
        ))
    })
}

/// 扫描候选解析：`.vst3` 包 → 包内平台动态库；散动态库 → 自身；其余 → 无。
fn resolve_candidate(path: &Path) -> Option<PathBuf> {
    if has_vst3_extension(path) {
        return resolve_bundle_binary(path);
    }
    if path.is_file() && has_extension_ignore_case(path, DYLIB_EXTENSION) {
        return Some(path.to_path_buf());
    }
    None
}

/// 按 `(os, arch)` 返回 `.vst3` 包内平台二进制目录候选（Steinberg VST3 规范顺序）。
fn bundle_subdirs_for(os: &str, arch: &str) -> &'static [&'static str] {
    match (os, arch) {
        ("linux", "x86_64") => &["Contents/x86_64-linux"],
        ("linux", "aarch64") => &["Contents/aarch64-linux"],
        ("linux", "x86") => &["Contents/i386-linux"],
        ("macos", _) => &["Contents/MacOS"],
        ("windows", "x86_64") => &["Contents/x86_64-win"],
        ("windows", "aarch64") => &["Contents/arm64x-win", "Contents/arm64-win"],
        ("windows", "x86") => &["Contents/x86-win"],
        _ => &[],
    }
}

/// 在给定候选子目录顺序中解析 `.vst3` 包内平台动态库。
fn resolve_bundle_binary_in(bundle: &Path, subdirs: &[&str]) -> Option<PathBuf> {
    let canonical_bundle = bundle.canonicalize().ok()?;
    if canonical_bundle.is_file() {
        return Some(canonical_bundle);
    }
    for subdir_rel in subdirs {
        let entries = match std::fs::read_dir(bundle.join(subdir_rel)) {
            Ok(entries) => entries,
            // 该平台子目录不存在＝包是给别的平台打的，`unresolved_bundles` 会响亮计数；
            // 存在但读不进去（权限/IO）不得静默，逐条打 stderr。
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                eprintln!(
                    "PLUGIN-SCAN state=bundle-unreadable path={} error={error}",
                    bundle.join(subdir_rel).display()
                );
                continue;
            }
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file() && is_bundle_binary(path))
            .filter_map(|path| {
                let canonical = path.canonicalize().ok()?;
                canonical
                    .starts_with(&canonical_bundle)
                    .then_some(canonical)
            })
            .collect();
        files.sort();
        if let Some(found) = files.into_iter().next() {
            return Some(found);
        }
    }
    None
}

/// Resolve the platform dynamic library inside a `.vst3` bundle (Linux, macOS, Windows).
#[must_use]
pub fn resolve_bundle_binary(bundle: &Path) -> Option<PathBuf> {
    let subdirs = bundle_subdirs_for(std::env::consts::OS, std::env::consts::ARCH);
    resolve_bundle_binary_in(bundle, subdirs)
}

/// 包内动态库判定（Windows 要 `.vst3` 后缀；macOS 的 `Contents/MacOS/*`
fn is_bundle_binary(path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        path.extension().is_some_and(|ext| ext == "vst3")
    }
    #[cfg(target_os = "macos")]
    {
        path.extension().is_some_and(|ext| ext == "dylib") || path.extension().is_none()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        path.extension().is_some_and(|ext| ext == "so")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_path_key_unifies_windows_spellings() {
        // Windows 口径：分隔符、重复分隔符、尾部分隔符、\\?\ 前缀、大小写多写法同键。
        let key = plugin_path_key(r"C:\Program Files\VST3\Synth.vst3", true);
        for spelling in [
            "c:/program files/vst3/synth.vst3",
            r"C:\\Program Files\\VST3\\Synth.vst3\\",
            r"\\?\C:\Program Files\VST3\Synth.vst3",
            "C:/Program Files//VST3/Synth.vst3/",
        ] {
            assert_eq!(plugin_path_key(spelling, true), key, "{spelling}");
        }
        // UNC 与 verbatim UNC 同键，且不与本地同名路径误命中。
        assert_eq!(
            plugin_path_key(r"\\server\share\Synth.vst3", true),
            plugin_path_key(r"\\?\UNC\server\share\synth.vst3", true)
        );
        assert_ne!(
            plugin_path_key(r"\\server\share\Synth.vst3", true),
            plugin_path_key(r"C:\server\share\Synth.vst3", true)
        );
        // 不同路径不误命中。
        assert_ne!(
            plugin_path_key(r"C:\VST3\Other.vst3", true),
            plugin_path_key(r"C:\VST3\Synth.vst3", true)
        );
        // 大小写敏感平台不折大小写（异名文件不误命中），分隔符仍统一。
        assert_ne!(
            plugin_path_key("/opt/VST3/Synth.vst3", false),
            plugin_path_key("/opt/vst3/synth.vst3", false)
        );
        assert_eq!(
            plugin_path_key(r"\opt\VST3\Synth.vst3", false),
            plugin_path_key("/opt/VST3/Synth.vst3", false)
        );
        assert_eq!(plugin_path_key("", true), "");
    }

    #[test]
    fn path_list_trims_each_item_and_skips_empty_ones() {
        let raw = format!("alpha{PATH_LIST_SEP} beta {PATH_LIST_SEP}{PATH_LIST_SEP}gamma");
        assert_eq!(
            parse_path_list(&raw),
            vec![
                PathBuf::from("alpha"),
                PathBuf::from("beta"),
                PathBuf::from("gamma")
            ]
        );
    }

    #[test]
    fn vst3_gate_rejects_clap_root_and_accepts_vst3_root() {
        let base = std::env::temp_dir().join(format!("yeban-vst3-gate-{}", std::process::id()));
        let vst3_root = base.join("vst3-root");
        let clap_root = base.join("clap-root");
        std::fs::create_dir_all(&vst3_root).expect("create vst3 root");
        std::fs::create_dir_all(&clap_root).expect("create clap root");
        let in_vst3 = vst3_root.join("Good.vst3");
        let in_clap = clap_root.join("Sneaky.vst3");
        std::fs::write(&in_vst3, b"x").expect("write vst3 fixture");
        std::fs::write(&in_clap, b"x").expect("write clap fixture");
        // 生产根组装：VST3 根含额外目录，不含 CLAP 默认根。
        let roots = Host::vst3_search_paths(std::slice::from_ref(&vst3_root));
        for clap_default in Host::default_clap_search_paths() {
            assert!(
                !roots.contains(&clap_default),
                "VST3 roots must not contain CLAP root {clap_default:?}"
            );
        }
        assert!(
            Host::validate_plugin_path_in_roots(&in_vst3.to_string_lossy(), &roots).is_ok(),
            "vst3 under VST3 root must pass"
        );
        assert!(
            Host::validate_plugin_path_in_roots(&in_clap.to_string_lossy(), &roots).is_err(),
            "vst3 under CLAP-only root must be rejected"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn uppercase_plugin_extensions_pass_the_load_gate() {
        let base = std::env::temp_dir().join(format!("yeban-ext-case-{}", std::process::id()));
        std::fs::create_dir_all(&base).expect("create base");
        let roots = vec![base.clone()];
        for name in ["Foo.CLAP", "Bar.VST3", "Baz.Clap", "Qux.Vst3"] {
            let fixture = base.join(name);
            std::fs::write(&fixture, b"x").expect("write fixture");
            assert!(
                Host::validate_plugin_path_in_roots(&fixture.to_string_lossy(), &roots).is_ok(),
                "{name} must pass the extension gate case-insensitively"
            );
        }
        let dylib = base.join(format!("Loose.{}", DYLIB_EXTENSION.to_ascii_uppercase()));
        std::fs::write(&dylib, b"x").expect("write dylib fixture");
        assert!(
            Host::validate_plugin_path_in_roots(&dylib.to_string_lossy(), &roots).is_ok(),
            "uppercase platform dylib suffix must pass the extension gate"
        );
        let wrong = base.join("Nope.txt");
        std::fs::write(&wrong, b"x").expect("write wrong fixture");
        assert!(
            Host::validate_plugin_path_in_roots(&wrong.to_string_lossy(), &roots).is_err(),
            "unrelated extension must still be rejected"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn read_error_kind_splits_not_found_and_permission_denied() {
        let not_found = std::io::Error::from(std::io::ErrorKind::NotFound);
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let other = std::io::Error::from(std::io::ErrorKind::InvalidData);
        assert_eq!(ReadErrorKind::of(&not_found), ReadErrorKind::NotFound);
        assert_eq!(ReadErrorKind::of(&denied), ReadErrorKind::PermissionDenied);
        assert_eq!(ReadErrorKind::of(&other), ReadErrorKind::Other);
    }

    #[test]
    fn unreadable_scan_root_is_recorded_with_its_reason() {
        let base = std::env::temp_dir().join(format!(
            "yeban-19356-perm-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let denied = base.join("denied");
        std::fs::create_dir_all(&denied).expect("fixture dir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000))
                .expect("chmod 000");
            // Root (or CAP_DAC_OVERRIDE) can still read a mode-000 directory,
            // so the permission arm is only meaningful when the probe is
            // actually denied; the missing-root arm below always runs.
            if std::fs::read_dir(&denied).is_ok() {
                eprintln!("skipping permission arm: mode-000 dir is still readable (root?)");
            } else {
                let (_rows, scope) = Host::scan_with_scope(std::slice::from_ref(&denied));
                let entry = scope
                    .unreadable_dirs
                    .iter()
                    .find(|entry| entry.path == denied)
                    .expect("permission-denied root must be recorded, not dropped");
                assert_eq!(entry.kind, ReadErrorKind::PermissionDenied);
            }
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o755))
                .expect("restore mode");
        }
        let missing = base.join("missing");
        let (_rows, scope) = Host::scan_with_scope(std::slice::from_ref(&missing));
        let entry = scope
            .unreadable_dirs
            .iter()
            .find(|entry| entry.path == missing)
            .expect("missing root must be recorded");
        assert_eq!(entry.kind, ReadErrorKind::NotFound);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn path_list_preserves_internal_spaces() {
        #[cfg(windows)]
        let sample = r"C:\Program Files\VST3";
        #[cfg(not(windows))]
        let sample = "/Library/Audio/Plug-Ins/VST3/My Plugins";
        let raw = format!(" {sample} {PATH_LIST_SEP} ");
        assert_eq!(parse_path_list(&raw), vec![PathBuf::from(sample)]);
    }

    /// Windows 插件默认根：注入 env 的纯函数，覆盖「变量缺失回退」各分支。
    /// 这些用例在任意平台都跑（不 cfg 掉），回退口径才算真被测到。
    fn lookup_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key: &str| {
            owned
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn common_files_root_prefers_commonprogramfiles() {
        let get = lookup_of(&[("COMMONPROGRAMFILES", r"C:\Program Files\Common Files")]);
        assert_eq!(
            windows_common_files_root(&get),
            Some(PathBuf::from(r"C:\Program Files\Common Files"))
        );
    }

    #[test]
    fn common_files_root_falls_back_to_programfiles() {
        let get = lookup_of(&[("PROGRAMFILES", r"C:\Program Files")]);
        assert_eq!(
            windows_common_files_root(&get),
            Some(PathBuf::from(r"C:\Program Files").join("Common Files"))
        );
    }

    #[test]
    fn common_files_root_falls_back_to_programfiles_x86() {
        let get = lookup_of(&[("PROGRAMFILES(X86)", r"C:\Program Files (x86)")]);
        assert_eq!(
            windows_common_files_root(&get),
            Some(PathBuf::from(r"C:\Program Files (x86)").join("Common Files"))
        );
    }

    #[test]
    fn common_files_root_ignores_blank_values() {
        let get = lookup_of(&[
            ("COMMONPROGRAMFILES", "   "),
            ("PROGRAMFILES", "  C:\\Program Files  "),
        ]);
        assert_eq!(
            windows_common_files_root(&get),
            Some(PathBuf::from(r"C:\Program Files").join("Common Files"))
        );
    }

    #[test]
    fn common_files_root_none_when_all_missing() {
        let get = lookup_of(&[]);
        assert_eq!(windows_common_files_root(&get), None);
    }

    /// T-FIX-2019682 F1：探针中途不可用（`None`）降级为带 error 的描述符，不 panic。
    #[test]
    fn probe_unavailable_degrades_to_error_descriptor() {
        let descriptor = descriptor_from_probe("/plugins/Gone.vst3".to_owned(), None);
        assert_eq!(descriptor.path, "/plugins/Gone.vst3");
        assert!(descriptor.vendor.is_empty());
        assert!(descriptor.classes.is_empty());
        assert!(descriptor.ara.is_none());
        let error = descriptor.error.expect("降级描述符必须带 error");
        assert!(error.contains("探测子进程不可用"), "{error}");
    }
}
