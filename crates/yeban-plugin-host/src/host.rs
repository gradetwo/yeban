//! 宿主入口：扫描、加载与类选择（格式无关层；VST3 细节在 `vst3.rs`）。
//!
//! 扫描口径（ADR-0069 D12，类比 Logic 的 auval 准入）：
//! - 发现候选：`.vst3` 包内平台动态库＋散动态库（扩展名按平台取，
//!   Linux `.so`、macOS `.dylib`、Windows `.dll`／`.vst3`）。
//! - 逐个尝试加载与枚举类：失败记原因、继续扫下一个，⛔ 不中断扫描；
//!   失败模块不进可用列表（`descriptor.usable()` 为假），但仍列出供诊断。
//! - 扫描结果按路径排序（确定性；模型层坚持 `BTreeMap` 的同款纪律）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::clap::ClapInstance;
use crate::error::{ClassKindObservation, HostError, InstantiationFailure};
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

/// 扫描递归的深度上限（只用于防病态目录树／符号链接环；标准
/// `VST3/Vendor/*.vst3` 只用到 1–2 层）。
const MAX_SCAN_DEPTH: usize = 16;

/// 一次扫描的**覆盖范围**（T-FIX-817）：与 [`Host::scan`] 的插件行分开返回，
/// 让 0 结果不再是一句无信息的“0/0/0”。
///
/// `roots` 是调用方给出的原始扫描根；`existing_roots` 是其中真实存在、
/// 确实被尝试遍历的根。`visited_dirs` 统计实际进入的目录数（不含 `.vst3`
/// 包内部）；`candidates` 是解析出的模块路径数；`unresolved_bundles`
/// 是发现了 `.vst3` 包但当前平台/架构下解析不出包内库的数量。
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
}

impl ScanScope {
    /// 0 候选时给用户的**响亮提示**：列出扫描根、实际遍历目录数、递归口径
    /// 与深度截断状态；非 0 时返回 `None`。
    ///
    /// 文案不承诺“机器上没有插件”：只说“这些范围内解析出 0 个候选”，
    /// 并给出扩大范围的入口（`YEBAN_VST3_PATHS` / `paths` 实参）。
    #[must_use]
    pub fn zero_result_hint(&self) -> Option<String> {
        if self.candidates != 0 {
            return None;
        }
        let roots = if self.roots.is_empty() {
            "（调用方未给出扫描根）".to_owned()
        } else {
            self.roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join("、")
        };
        let mut facts = vec![
            format!(
                "扫描根 {} 个，存在 {} 个",
                self.roots.len(),
                self.existing_roots.len()
            ),
            format!("实际遍历 {} 个目录", self.visited_dirs),
            format!("解析出 {} 个候选", self.candidates),
        ];
        if self.unresolved_bundles != 0 {
            facts.push(format!(
                "另有 {} 个 .vst3 包无当前平台/架构库",
                self.unresolved_bundles
            ));
        }
        if self.depth_limited {
            facts.push(format!(
                "递归已到深度上限 {}，更深目录未扫描",
                self.depth_limit
            ));
        }
        Some(format!(
            "VST3 扫描 0 个候选：{}。扫描范围: {roots}。\
             已递归标准根下的厂商子目录（不进入 .vst3 包内部）；\
             若插件在未覆盖的目录，请把该目录加入 YEBAN_VST3_PATHS 或用 paths 实参。",
            facts.join("，")
        ))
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
///
/// 这是 `load_kind` 的唯一错误出口（也供不依赖真实 VST3 的单元判据直接调用）。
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

impl Host {
    /// 环境变量 `YEBAN_VST3_PATHS` 列出的目录（空串项跳过）。
    #[must_use]
    pub fn env_search_paths() -> Vec<PathBuf> {
        std::env::var("YEBAN_VST3_PATHS")
            .unwrap_or_default()
            .split(PATH_LIST_SEP)
            .filter(|item| !item.is_empty())
            .map(PathBuf::from)
            .collect()
    }

    /// 平台标准 VST3 目录（Linux `~/.vst3`＋`/usr/lib/vst3`；
    /// macOS 用户＋系统 `Library/Audio/Plug-Ins/VST3`；
    /// Windows `%COMMONPROGRAMFILES%\VST3`）。
    ///
    /// Windows 上经 `LoadLibraryW`（UTF-16）打开动态库，支持含非 ASCII 字符的路径。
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
            if let Ok(common) = std::env::var("COMMONPROGRAMFILES") {
                out.push(PathBuf::from(common).join("VST3"));
            }
        }
        out
    }

    /// 环境变量 `YEBAN_CLAP_PATHS` 列出的目录（空串项跳过；CLAP 只接 GUI）。
    #[must_use]
    pub fn env_clap_search_paths() -> Vec<PathBuf> {
        std::env::var("YEBAN_CLAP_PATHS")
            .unwrap_or_default()
            .split(PATH_LIST_SEP)
            .filter(|item| !item.is_empty())
            .map(PathBuf::from)
            .collect()
    }

    /// CLAP 标准目录（Linux `~/.clap`＋`/usr/lib/clap`；
    /// macOS 用户＋系统 `Library/Audio/Plug-Ins/CLAP`；
    /// Windows `%COMMONPROGRAMFILES%\CLAP`）。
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
            if let Ok(common) = std::env::var("COMMONPROGRAMFILES") {
                out.push(PathBuf::from(common).join("CLAP"));
            }
        }
        out
    }

    /// 全部扫描根（环境变量在前，平台标准路径在后；调用方可再追加 `paths`）。
    #[must_use]
    pub fn all_search_paths(extra: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Self::env_search_paths();
        out.extend(Self::env_clap_search_paths());
        out.extend(Self::default_search_paths());
        out.extend(Self::default_clap_search_paths());
        out.extend(extra.iter().cloned());
        out
    }

    /// 插件路径校验（P0-5）：`dlopen` 之前的准入门。凡按外部实参指定路径
    /// 加载插件的入口（`yeban_load_plugin`、`yeban_ara_bind` 等）都必须先
    /// 过此门，未过门不得把路径交给 [`Self::load`]／`AraSession::open`。
    ///
    /// 三层校验，任一不过即 [`HostError::InvalidPluginPath`] 响亮拒绝：
    /// 1. **形态**：只接受 `.vst3` 包或平台动态库扩展名（与扫描候选同口径）；
    /// 2. **规范化**：`canonicalize()` 必须成功（路径真实存在）；校验与
    ///    containment 都在规范形态上做，符号链接逃逸无所遁形；
    /// 3. **来源 containment**：规范路径必须落在某个插件根内——插件根 =
    ///    [`Self::all_search_paths`]（`YEBAN_VST3_PATHS`＋平台标准根）。
    ///    操作者要加载根外插件，先把目录写进 `YEBAN_VST3_PATHS`：信任由
    ///    操作者显式授予，不由工具实参自带。
    ///
    /// `stub:` 桩不是文件路径（进程内夹具），原样放行，与 [`Self::load`]
    /// 的分流一致。返回规范化后的路径（`.vst3` 包返回包路径本身，包内
    /// 平台二进制的解析仍由加载层做）。
    ///
    /// # Errors
    ///
    /// 形态不对、路径不存在或不可达、不在任何插件根内 ⇒
    /// [`HostError::InvalidPluginPath`]（消息列出实参路径与允许根清单）。
    pub fn validate_plugin_path(path: &str) -> Result<PathBuf, HostError> {
        if path.starts_with(STUB_PREFIX) {
            return Ok(PathBuf::from(path));
        }
        Self::validate_plugin_path_in_roots(path, &Self::all_search_paths(&[]))
    }

    /// 规范根内包含判定（[`Self::validate_plugin_path`] 与
    /// [`Self::validate_scan_dir`] 共用）：任一根规范化后是 `canonical` 的
    /// 前缀 ⇒ 通过；否则返回规范根清单供报错（规范化失败的根不计入清单）。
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
    /// 生产走环境变量＋平台标准根）。
    pub(crate) fn validate_plugin_path_in_roots(
        path: &str,
        roots: &[PathBuf],
    ) -> Result<PathBuf, HostError> {
        let candidate = Path::new(path);
        let extension_ok = candidate
            .extension()
            .is_some_and(|ext| ext == "vst3" || ext == "clap" || ext == DYLIB_EXTENSION);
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
        // T-FIX-2005457：CLAP 只接 GUI，路径由用户在选择器里显式给出 ⇒ 不再套用
        // VST3 的搜索根白名单；扩展名 / 存在性 / 加载期验证三道门保持原样。
        if is_clap_path(candidate) {
            return Ok(canonical);
        }
        match Self::canonical_roots_containing(&canonical, roots) {
            Ok(()) => Ok(canonical),
            Err(canonical_roots) => Err(HostError::InvalidPluginPath(format!(
                "`{path}`（规范路径 {}）不在任何插件根内；允许根：{}。\
                 要加载根外插件，先把其目录加入环境变量 YEBAN_VST3_PATHS",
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
    ///
    /// 与 [`Self::validate_plugin_path`] 同一条 containment 口径
    /// （`canonicalize`＋规范根前缀），只是不做扩展名检查（目录不是插件文件）。
    /// 不存在的目录 ⇒ [`HostError::InvalidPluginPath`]；调用方
    /// （`yeban_scan_plugins`）按 [`Self::scan`] 的口径静默跳过不存在的目录，
    /// 只对真实存在的目录把关 —— 不存在的目录走不到 dlopen，没有风险。
    ///
    /// # Errors
    ///
    /// 目录不存在／不可达、不在任何插件根内 ⇒
    /// [`HostError::InvalidPluginPath`]（消息列出实参路径与允许根清单）。
    pub fn validate_scan_dir(path: &Path) -> Result<PathBuf, HostError> {
        Self::validate_scan_dir_in_roots(path, &Self::all_search_paths(&[]))
    }

    /// [`Self::validate_scan_dir`] 的可注入根版本（单测用；生产走
    /// 环境变量＋平台标准根）。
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
                 要扫描根外目录，先把其目录加入环境变量 YEBAN_VST3_PATHS",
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
    ///
    /// 默认**递归**进入标准根下的厂商子目录（`VST3/Vendor/*.vst3`、
    /// 乃至 `VST3/Vendor/Product/*.vst3`），但**不进入 `.vst3` 包内部**：
    /// 包内平台库只由 [`resolve_bundle_binary`] 按规范子目录解析一次。
    /// 递归有深度上限 [`MAX_SCAN_DEPTH`]，并用规范目录集合防符号链接环；
    /// 被截断时 [`Host::scan_with_scope`] 的 [`ScanScope::depth_limited`] 为真。
    ///
    /// 不存在的目录静默跳过（⛔ 不是失败：标准路径在很多机器上本来就不存在）；
    /// 0 结果的扫描范围提示由 [`Host::scan_with_scope`] 的 [`ScanScope`] 提供，
    /// GUI/MCP 层负责展示（⛔ 不在库层凭空打印）。
    /// 同一模块被多个根命中时各列一条（不去重：诊断时要看清是哪个路径的副本）。
    /// 每行另带 ARA 能力列（模块含 `ARA Main Factory Class` 时 `Some`；
    /// ARA 探针失败 ⇒ `None`，不阻塞扫描、不记入模块 `error`）。
    #[must_use]
    pub fn scan(dirs: &[PathBuf]) -> Vec<PluginDescriptor> {
        Self::scan_with_scope(dirs).0
    }

    /// [`Host::scan`] 的可诊断版本：同时返回扫描覆盖范围。
    ///
    /// 0 结果时调用方应展示 [`ScanScope::zero_result_hint`]；这比只回一个
    /// 空数组更响亮，也避免把“根不存在／没有厂商子目录／架构不符／深度截断”
    /// 混成一句无信息量的“0 可用”。
    #[must_use]
    pub fn scan_with_scope(dirs: &[PathBuf]) -> (Vec<PluginDescriptor>, ScanScope) {
        Self::scan_with_scope_skipping(dirs, &[])
    }

    /// 与 [`Host::scan_with_scope`] 相同，但按**模块路径**跳过已禁用插件
    /// （T-FIX-2002209）。
    ///
    /// `skip_paths` 里的路径在候选收集完成后、任何 `dlopen`/探针子进程启动前
    /// 被剔除：坏包（abort/SIGSEGV/加载失败）不会每次重扫都再触发一次崩溃，
    /// 也不会出现在返回的 descriptor 列表里。匹配按路径字符串逐字相等
    /// （调用方存的就是扫描器返回的 `PluginDescriptor::path`）。
    ///
    /// 类级禁用无法在探针前安全跳过（类的存在与元数据只有加载后才知道），
    /// 由 `yeban-app` 在结果行上过滤并用合成“已禁用”行保留入口。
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
        let skip: HashSet<&str> = skip_paths.iter().map(String::as_str).collect();
        let mut candidates: Vec<PathBuf> = Vec::new();
        for dir in dirs {
            if dir.is_dir() {
                scope.existing_roots.push(dir.clone());
            }
            let mut seen = HashSet::new();
            collect_scan_candidates(
                dir,
                0,
                &mut seen,
                &mut candidates,
                &mut scope.visited_dirs,
                &mut scope.unresolved_bundles,
                &mut scope.depth_limited,
            );
        }
        scope.candidates = candidates.len();
        candidates.sort();
        let mut out = Vec::new();
        // ⭐ T-FIX-339：探针二进制可用时，加载/枚举/验证全在**子进程**完成 —— 坏插件
        // abort()/SIGSEGV/挂起只杀子进程，本进程继续扫下一个候选。探针未部署时回退
        // 进程内原路径（旧部署兼容），缺口在回执/文档登记（⛔ 不把 phase 2 当已解决）。
        let isolated = crate::probe::probe_binary_path().is_some();
        for candidate in candidates {
            let path_string = candidate.to_string_lossy().into_owned();
            if skip.contains(path_string.as_str()) {
                continue;
            }
            if isolated {
                let result = crate::probe::spawn_scan(&candidate, crate::probe::probe_timeout())
                    .expect("isolated 已确认探针可用");
                out.push(PluginDescriptor {
                    path: path_string,
                    vendor: result.vendor,
                    classes: result.classes,
                    error: result.error,
                    ara: result.ara,
                });
                continue;
            }
            // 每个候选模块只加载一次，同时服务 ARA 探针与类枚举，避免重复 dlopen。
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
    ///
    /// - `stub:` 路径走进程内桩（`stub:sine`）。
    /// - `plugin_id` 指名：精确匹配类名，否则按 CID 十六进制匹配；
    ///   不指名时取首个乐器类；无乐器类 ⇒ `NotAnInstrument`。
    /// - 验证激活用 48 kHz／4096 帧：只证明整链可激活，渲染时由渲染源
    ///   按实际采样率重激活（`activate` 已激活时先停用再重建）。
    ///
    /// # Errors
    ///
    /// 路径非法、模块失败、类找不到、不是乐器、验证激活失败 ⇒ [`HostError`]。
    pub fn load(path: &str, plugin_id: Option<&str>) -> Result<Box<dyn PluginInstance>, HostError> {
        Self::load_kind(path, plugin_id, PluginKind::Instrument)
    }

    /// 加载一个效果器插件并做验证激活循环（激活 → 停用），返回未激活实例。
    ///
    /// 与 [`Self::load`] 同款流程，只把 kind 换成效果器：`stub:` 走 `stub:gain`；
    /// 不指名时取首个效果器类；无效果器类 ⇒ `NotAnEffect`；指名了乐器类 ⇒
    /// `NotAnEffect`（不是“不是乐器”的反向口径 —— 拒绝的理由就是 kind 不对）。
    ///
    /// # Errors
    ///
    /// 路径非法、模块失败、类找不到、不是效果器、验证激活失败 ⇒ [`HostError`]。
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
            // 与 VST3 同款验证激活循环。
            instance.activate(48_000.0, 4096)?;
            instance.deactivate();
            return Ok(Box::new(instance));
        }
        // `.vst3` 包路径先解析到包内平台动态库（与扫描侧同一口径；不解析则 `Is a directory`）。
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
        // 类选择：指名优先（类名精确，或 CID 十六进制）；不指名取首个目标 kind 类并直接复用探针实例。
        let (chosen_name, mut instance) = if let Some(want) = plugin_id {
            // ⭐ T-FIX-2005134：扫描行上报的是 `getClassInfo2`（v2）的类名，而这里按
            // `getClassInfo`（v1）的类名匹配；两者可以不同（TAL-NoiseMaker 的 v1 名是
            // `TAL-NoiseMaker`、v2 名是 `NoiseMaker`）⇒ 只看 v1 名会让扫描里"可用"的
            // 行一装就报"没有类叫 …"。v2 名按 **CID 对齐**当别名一起匹配；⛔ 不按序号
            // 猜、⛔ 不在界面侧另造一份类表（扫描与装载仍是同一份枚举）。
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
            // 不指名：逐个实例化探针，首个目标 kind 类胜出（探针失败的类跳过；
            // 控制器／兼容类不作组件探针，见 `is_non_component_class`）。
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
        // 验证激活循环：证明整链可激活，再停用交还（渲染时重激活）。
        instance.activate(48_000.0, 4096)?;
        instance.deactivate();
        Ok(Box::new(instance))
    }

    /// `stub:` 桩分发（`stub:sine` 乐器／`stub:gain` 效果器／`stub:latency`
    /// 自报 64 样本延迟的效果器／`stub:slow` 慢速乐器；kind 不对或未知桩 ⇒ 响亮失败）。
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
        for dir in dirs {
            collect_clap_candidates(dir, 0, &mut seen, &mut candidates);
        }
        candidates.sort();
        let mut out = Vec::new();
        for candidate in candidates {
            let path = candidate.to_string_lossy().into_owned();
            if skipped.contains(&path) {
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
///
/// `seen` 存规范化目录，专门防符号链接环；每棵树独立一份（不同扫描根之间
/// 仍按既有口径各自列一条，不互相去重）。深度上限见 [`MAX_SCAN_DEPTH`]。
fn collect_scan_candidates(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
    visited_dirs: &mut usize,
    unresolved_bundles: &mut usize,
    depth_limited: &mut bool,
) {
    if depth > MAX_SCAN_DEPTH {
        *depth_limited = true;
        return;
    }
    let Ok(canonical) = dir.canonicalize() else {
        return;
    };
    if !seen.insert(canonical) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    *visited_dirs += 1;
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(candidate) = resolve_candidate(&path) {
            out.push(candidate);
            continue;
        }
        if has_vst3_extension(&path) {
            // 包存在但当前平台/架构下解析不出库：计数器只用于 0 结果的
            // 诚实提示，⛔ 不把包内部当普通目录继续扫（那会重复/误报）。
            *unresolved_bundles += 1;
            continue;
        }
        // 普通目录（厂商目录／厂商下一级分类目录）继续递归；`.vst3` 包
        // 已在上面 `continue`，不会进入 `Contents/...`。
        if path.is_dir() {
            collect_scan_candidates(
                &path,
                depth + 1,
                seen,
                out,
                visited_dirs,
                unresolved_bundles,
                depth_limited,
            );
        }
    }
}

/// CLAP 后缀判定。
#[must_use]
fn is_clap_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("clap"))
}

/// CLAP 包内平台动态库解析：macOS `Contents/MacOS/*`；单文件直接用。
fn resolve_clap_binary(bundle: &Path) -> Option<PathBuf> {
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
    let _ = bundle;
    None
}

/// CLAP 候选收集（与 VST3 同款递归/深度/防环；`*.clap` 只收顶层路径）。
fn collect_clap_candidates(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(canonical) = dir.canonicalize() else {
        return;
    };
    if !seen.insert(canonical) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_clap_path(&path) {
            out.push(path);
            continue;
        }
        if path.is_dir() {
            collect_clap_candidates(&path, depth + 1, seen, out);
        }
    }
}

/// `.vst3` 扩展名判定（大小写不敏感；Windows 文件系统本身不区分大小写）。
fn has_vst3_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("vst3"))
}

/// 模块路径解析（`.vst3` 包路径或散动态库路径 → 实际动态库路径；
/// ARA 会话打开与 MCP 绑定共用此口径，不另造第二份解析规则）。
///
/// # Examples
///
/// ```ignore
/// // .vst3 包 → 包内平台动态库；散动态库 → 自身；其余 → None。
/// ```
#[must_use]
#[cfg(test)]
pub(crate) fn resolve_module_path(path: &Path) -> Option<PathBuf> {
    resolve_candidate(path)
}

/// 带 containment 的模块解析（ARA 会话等直接 `dlopen` 的入口用）：
/// 先按 [`Host::validate_plugin_path_in_roots`] 校验顶层路径（形态、存在、
/// 规范根），再解析包内平台二进制；包内链接的根内规范化由
/// [`resolve_bundle_binary_in`] 负责。任一步失败 ⇒ [`HostError::InvalidPluginPath`]。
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
    if path.is_file() && path.extension().is_some_and(|ext| ext == DYLIB_EXTENSION) {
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
///
/// T-FIX-1008：候选必须 canonicalize 后仍在 **canonical bundle** 内；包内
/// 符号链接指向包外（或经由符号链接子目录逃出）时不算候选，⛔ 不把包外
/// 文件交给 `dlopen`。正常包内二进制（含指向包内文件的链接）不受影响。
fn resolve_bundle_binary_in(bundle: &Path, subdirs: &[&str]) -> Option<PathBuf> {
    let canonical_bundle = bundle.canonicalize().ok()?;
    if canonical_bundle.is_file() {
        return Some(canonical_bundle);
    }
    for subdir_rel in subdirs {
        let Ok(entries) = std::fs::read_dir(bundle.join(subdir_rel)) else {
            continue;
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

/// `.vst3` 包内平台动态库解析（支持 Linux `x86_64`/`aarch64`/`i386`、
/// macOS `Contents/MacOS`、Windows `x86_64`/`arm64x`/`arm64`/`x86`）。
/// 包路径本身是文件时（Windows 单文件 `.vst3`）直接用它。
fn resolve_bundle_binary(bundle: &Path) -> Option<PathBuf> {
    let subdirs = bundle_subdirs_for(std::env::consts::OS, std::env::consts::ARCH);
    resolve_bundle_binary_in(bundle, subdirs)
}

/// 包内动态库判定（Windows 要 `.vst3` 后缀；macOS 的 `Contents/MacOS/*`
/// 常无扩展名，无扩展名的文件也算候选；Linux 要 `.so`）。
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

    /// P0-5 校验判据用的临时目录（pid＋纳秒，互不干扰）。
    fn p05_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-plughost-p05-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("建 P0-5 测试目录");
        dir
    }

    /// T-FIX-2002209：`scan_with_scope_skipping` 在候选进入探针前按路径剔除；
    /// 同一坏包在普通扫描里仍是失败行（红对照）。
    #[test]
    fn scan_skipping_known_bad_path_does_not_probe_or_return_it() {
        let root = p05_test_dir("skip-bad");
        let broken = root.join("Broken.vst3");
        std::fs::write(&broken, b"not a real vst3").expect("写假插件");
        let path = broken.display().to_string();
        let red = Host::scan_with_scope(std::slice::from_ref(&root));
        assert_eq!(red.0.len(), 1, "修复前同一坏包必须返回失败行");
        assert!(red.0[0].error.is_some(), "坏包必须带失败原因");
        let green = Host::scan_with_scope_skipping(std::slice::from_ref(&root), &[path]);
        assert!(green.0.is_empty(), "跳过路径不得出现在结果里");
        assert_eq!(green.1.candidates, 1, "候选仍统计，但未进入探针");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_plugin_path_accepts_in_root_module_and_bundle() {
        let root = p05_test_dir("accept");
        let module = root.join(format!("ok.{DYLIB_EXTENSION}"));
        std::fs::write(&module, b"stub").expect("写根内模块");
        let bundle = root.join("Bundle.vst3");
        std::fs::create_dir_all(&bundle).expect("建根内包");
        let roots = vec![root.clone()];
        assert_eq!(
            Host::validate_plugin_path_in_roots(module.to_str().unwrap(), &roots).ok(),
            module.canonicalize().ok(),
            "根内散动态库应放行并返回规范路径"
        );
        assert_eq!(
            Host::validate_plugin_path_in_roots(bundle.to_str().unwrap(), &roots).ok(),
            bundle.canonicalize().ok(),
            "根内 .vst3 包应放行并返回规范路径"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_plugin_path_rejects_outside_bad_shape_and_missing() {
        let root = p05_test_dir("root");
        let outside = p05_test_dir("outside");
        let stray = outside.join(format!("stray.{DYLIB_EXTENSION}"));
        std::fs::write(&stray, b"stub").expect("写根外模块");
        let roots = vec![root.clone()];
        // 根外：形态对、文件在，但不在任何插件根内 ⇒ 拒绝。
        assert!(
            matches!(
                Host::validate_plugin_path_in_roots(stray.to_str().unwrap(), &roots),
                Err(HostError::InvalidPluginPath(_))
            ),
            "根外路径必须被拒绝"
        );
        // 形态不对：根内 `.txt` ⇒ 拒绝（不许拿任意文件喂 dlopen）。
        let text = root.join("notes.txt");
        std::fs::write(&text, b"stub").expect("写根内文本文件");
        assert!(
            matches!(
                Host::validate_plugin_path_in_roots(text.to_str().unwrap(), &roots),
                Err(HostError::InvalidPluginPath(_))
            ),
            "非插件扩展名必须被拒绝"
        );
        // 不存在：根内缺席的 `.so` ⇒ canonicalize 失败，响亮拒绝。
        let missing = root.join(format!("missing.{DYLIB_EXTENSION}"));
        assert!(
            matches!(
                Host::validate_plugin_path_in_roots(missing.to_str().unwrap(), &roots),
                Err(HostError::InvalidPluginPath(_))
            ),
            "不存在的路径必须被拒绝"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn validate_plugin_path_rejects_symlink_escape() {
        let root = p05_test_dir("linkroot");
        let outside = p05_test_dir("linkoutside");
        let target = outside.join(format!("target.{DYLIB_EXTENSION}"));
        std::fs::write(&target, b"stub").expect("写根外目标");
        let link = root.join(format!("escape.{DYLIB_EXTENSION}"));
        std::os::unix::fs::symlink(&target, &link).expect("建逃逸符号链接");
        let roots = vec![root.clone()];
        assert!(
            matches!(
                Host::validate_plugin_path_in_roots(link.to_str().unwrap(), &roots),
                Err(HostError::InvalidPluginPath(_))
            ),
            "根内符号链接指向根外必须被拒绝（校验在规范形态上做）"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn validate_plugin_path_passes_stub_prefix() {
        assert_eq!(
            Host::validate_plugin_path("stub:sine").ok(),
            Some(PathBuf::from("stub:sine")),
            "stub: 桩不是文件路径，应原样放行"
        );
    }

    #[test]
    fn validate_scan_dir_accepts_in_root_dir_and_subdir() {
        let root = p05_test_dir("scan-accept");
        let sub = root.join("nested");
        std::fs::create_dir_all(&sub).expect("建根内子目录");
        let roots = vec![root.clone()];
        assert_eq!(
            Host::validate_scan_dir_in_roots(&root, &roots).ok(),
            root.canonicalize().ok(),
            "插件根自身应放行并返回规范路径"
        );
        assert_eq!(
            Host::validate_scan_dir_in_roots(&sub, &roots).ok(),
            sub.canonicalize().ok(),
            "根内子目录应放行并返回规范路径"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_scan_dir_rejects_outside_and_missing_dir() {
        let root = p05_test_dir("scan-root");
        let outside = p05_test_dir("scan-outside");
        let roots = vec![root.clone()];
        assert!(
            matches!(
                Host::validate_scan_dir_in_roots(&outside, &roots),
                Err(HostError::InvalidPluginPath(_))
            ),
            "根外目录必须被拒绝"
        );
        let missing = root.join("does-not-exist");
        assert!(
            matches!(
                Host::validate_scan_dir_in_roots(&missing, &roots),
                Err(HostError::InvalidPluginPath(_))
            ),
            "不存在的目录必须被拒绝（调用方按 scan 口径静默跳过，不把本错误当失败）"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn validate_scan_dir_rejects_symlink_escape() {
        let root = p05_test_dir("scan-linkroot");
        let outside = p05_test_dir("scan-linkoutside");
        let link = root.join("escape");
        std::os::unix::fs::symlink(&outside, &link).expect("建逃逸符号链接");
        let roots = vec![root.clone()];
        assert!(
            matches!(
                Host::validate_scan_dir_in_roots(&link, &roots),
                Err(HostError::InvalidPluginPath(_))
            ),
            "根内符号链接指向根外目录必须被拒绝（校验在规范形态上做）"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn bundle_subdirs_cover_all_supported_platforms() {
        assert_eq!(
            bundle_subdirs_for("linux", "x86_64"),
            &["Contents/x86_64-linux"]
        );
        assert_eq!(
            bundle_subdirs_for("linux", "aarch64"),
            &["Contents/aarch64-linux"]
        );
        assert_eq!(bundle_subdirs_for("linux", "x86"), &["Contents/i386-linux"]);
        assert_eq!(bundle_subdirs_for("macos", "x86_64"), &["Contents/MacOS"]);
        assert_eq!(bundle_subdirs_for("macos", "aarch64"), &["Contents/MacOS"]);
        assert_eq!(
            bundle_subdirs_for("windows", "x86_64"),
            &["Contents/x86_64-win"]
        );
        assert_eq!(
            bundle_subdirs_for("windows", "aarch64"),
            &["Contents/arm64x-win", "Contents/arm64-win"]
        );
        assert_eq!(bundle_subdirs_for("windows", "x86"), &["Contents/x86-win"]);
        assert!(bundle_subdirs_for("freebsd", "riscv64").is_empty());
    }

    #[test]
    fn resolve_bundle_binary_in_respects_subdir_precedence_and_sorting() {
        let root = std::env::temp_dir().join(format!(
            "yeban-bundle-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let bundle = root.join("Multi.vst3");
        let fallback_dir = bundle.join("Contents/fallback");
        let preferred_dir = bundle.join("Contents/preferred");
        std::fs::create_dir_all(&fallback_dir).expect("建回退目录");
        std::fs::create_dir_all(&preferred_dir).expect("建首选目录");

        #[cfg(target_os = "windows")]
        let (b_name, a_name) = ("b.vst3".to_string(), "a.vst3".to_string());
        #[cfg(not(target_os = "windows"))]
        let (b_name, a_name) = (
            format!("b.{DYLIB_EXTENSION}"),
            format!("a.{DYLIB_EXTENSION}"),
        );

        let fallback_file = fallback_dir.join(a_name.as_str());
        std::fs::write(&fallback_file, b"stub").expect("写回退文件");
        // 首选目录尚无文件时，应回退到第二候选目录。
        let found = resolve_bundle_binary_in(&bundle, &["Contents/preferred", "Contents/fallback"]);
        assert_eq!(found.as_deref(), Some(fallback_file.as_path()));

        // 首选目录出现多个文件时，按字典序取第一个并优先于回退目录。
        let pref_b = preferred_dir.join(b_name);
        let pref_a = preferred_dir.join(a_name);
        std::fs::write(&pref_b, b"stub").expect("写首选 b");
        std::fs::write(&pref_a, b"stub").expect("写首选 a");
        let found = resolve_bundle_binary_in(&bundle, &["Contents/preferred", "Contents/fallback"]);
        assert_eq!(found.as_deref(), Some(pref_a.as_path()));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// T-FIX-1008：`.vst3` 包内平台二进制目录里的符号链接指向包外时，
    /// 解析器不得把它当成可加载候选（`is_file()` 会跟随链接）。
    #[cfg(all(unix, target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn resolve_bundle_binary_in_rejects_symlink_escape() {
        let root = p05_test_dir("bundle-link-root");
        let outside = p05_test_dir("bundle-link-outside");
        let bundle = root.join("Escape.vst3");
        let binary_dir = bundle.join("Contents/x86_64-linux");
        std::fs::create_dir_all(&binary_dir).expect("建包内平台目录");

        let outside_binary = outside.join(format!("outside.{DYLIB_EXTENSION}"));
        std::fs::write(&outside_binary, b"stub").expect("写包外目标");
        let escaping = binary_dir.join(format!("escape.{DYLIB_EXTENSION}"));
        std::os::unix::fs::symlink(&outside_binary, &escaping).expect("建包内逃逸符号链接");

        assert!(
            resolve_bundle_binary_in(&bundle, &["Contents/x86_64-linux"]).is_none(),
            "包内符号链接指向包外时不得解析出可加载候选"
        );
        assert!(
            resolve_module_path(&bundle).is_none(),
            "`resolve_module_path` 不得把包外链接目标交给加载层"
        );

        // 正常包内二进制仍应可解析（不因 containment 收紧而误伤）。
        let good = binary_dir.join(format!("good.{DYLIB_EXTENSION}"));
        std::fs::write(&good, b"stub").expect("写包内正常二进制");
        let found = resolve_bundle_binary_in(&bundle, &["Contents/x86_64-linux"])
            .expect("包内正常二进制应可解析");
        assert!(
            found
                .canonicalize()
                .expect("规范包内二进制")
                .starts_with(bundle.canonicalize().expect("规范包目录")),
            "解析结果必须在规范包目录内: {}",
            found.display()
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// T-FIX-2003072：实例化失败必须挂根因（失败类＋tresult），不得退化成
    /// “模块没有乐器类”；错误类型是结构化 `InstantiationFailed`。
    #[test]
    fn instantiation_failure_keeps_root_cause_instead_of_no_instrument() {
        let cid = [0xAB_u8; 16];
        let source = HostError::CallFailed {
            method: "createInstance",
            code: -2_147_467_259,
        };
        let failure = instantiation_failure(&cid, "Dexed", "Audio Module Class", &source);
        assert_eq!(failure.class_name, "Dexed");
        assert_eq!(failure.tresult, Some(-2_147_467_259));
        let error = no_matching_kind_error(
            "Dexed.vst3",
            PluginKind::Instrument,
            1,
            vec![failure],
            Vec::new(),
            0,
        );
        match &error {
            HostError::InstantiationFailed {
                failures,
                total_classes,
                ..
            } => {
                assert_eq!(*total_classes, 1);
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].class_name, "Dexed");
                assert_eq!(failures[0].tresult, Some(-2_147_467_259));
            }
            other => panic!("实例化失败不得变成 {other:?}"),
        }
        let text = error.to_string();
        assert!(text.contains("实例化失败"), "实际 {text}");
        assert!(text.contains("Dexed"), "实际 {text}");
        assert!(text.contains("-2147467259"), "实际 {text}");
        assert!(!text.contains("没有乐器类"), "根因不得被吞掉: {text}");
    }

    /// 真无乐器类（没有实例化失败、没有可实例化类）仍报“没有乐器类”。
    #[test]
    fn true_no_instrument_still_reports_no_instrument() {
        let error = no_matching_kind_error(
            "Empty.vst3",
            PluginKind::Instrument,
            1,
            Vec::new(),
            Vec::new(),
            1,
        );
        match &error {
            HostError::NotAnInstrument(detail) => {
                assert!(detail.contains("没有乐器类"), "实际 {detail}");
                assert!(detail.contains("控制器／兼容类"), "实际 {detail}");
            }
            other => panic!("真无乐器类必须保持 NotAnInstrument，实际 {other:?}"),
        }
    }

    /// 成功实例化但 kind 不匹配必须与实例化失败分开：仍报“没有乐器类”，
    /// 但详情点名观察到的 kind。
    #[test]
    fn kind_mismatch_is_distinct_from_instantiation_failure() {
        let error = no_matching_kind_error(
            "Effect.vst3",
            PluginKind::Instrument,
            1,
            Vec::new(),
            vec![ClassKindObservation {
                class_name: "EffectOnly".to_owned(),
                class_id: "00000000000000000000000000000001".to_owned(),
                kind: PluginKind::Effect,
            }],
            0,
        );
        match &error {
            HostError::NotAnInstrument(detail) => {
                assert!(detail.contains("没有乐器类"), "实际 {detail}");
                assert!(detail.contains("kind 不匹配"), "实际 {detail}");
                assert!(detail.contains("EffectOnly"), "实际 {detail}");
            }
            HostError::InstantiationFailed { .. } => {
                panic!("kind 不匹配不得冒充实例化失败")
            }
            other => panic!("kind 不匹配归因错误: {other:?}"),
        }
    }
}
