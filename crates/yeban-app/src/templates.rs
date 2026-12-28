//! 工程模板机制 —— 照 Logic Pro 的做法（Wang 2026-11-17 定案）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use yeban_model::AssetHash;
use yeban_model::container::{ContainerLimits, read_project_document_header_from_reader};
use yeban_model::project::ClipContent;

/// 模板文件的后缀（与工程文件相同 —— 模板就是工程文件）。
pub const TEMPLATE_FILE_EXTENSION: &str = "yeban";

/// 选择器行族在 [`crate::elements`] 注册表里登记的**代表窗口**（`template-row-{0..N}`）。
pub const TEMPLATE_CHOOSER_MAX_ROWS: usize = 64;

/// 一份模板清单的两个根目录。生产装配用 [`TemplateRoots::production`]；
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateRoots {
    /// 工厂模板根（随应用分发，只读语义：本模块从不往这里写）。
    pub factory: PathBuf,
    /// 用户模板根（「另存为模板」的唯一落点）。
    pub user: PathBuf,
}

impl TemplateRoots {
    /// 生产装配的两个根：工厂 = 仓根 `assets/templates`，用户 = 与预制库
    pub fn production() -> Result<Self, String> {
        Ok(Self {
            factory: factory_template_root(),
            user: user_template_root()?,
        })
    }
}

/// 工厂模板目录：安装资源根下的 `assets/templates`。
#[must_use]
pub fn factory_template_root() -> PathBuf {
    assets_root().join("templates")
}

/// 安装资源根（`.../assets`）：与 [`factory_template_root`] 同一套解析顺序，
#[must_use]
pub(crate) fn assets_root() -> PathBuf {
    match std::env::current_exe() {
        Ok(exe) => bundled_assets_root_for_exe(&exe).unwrap_or_else(source_tree_assets_root),
        Err(_) => source_tree_assets_root(),
    }
}

/// 从可执行文件位置推断安装资源根（`.../assets`）；源码树返回 `None`。
fn bundled_assets_root_for_exe(exe: &Path) -> Option<PathBuf> {
    let exe_dir = exe.parent()?;

    if let Some(contents) = exe_dir.parent() {
        let mac_assets = contents.join("Resources").join("assets");
        if mac_assets.is_dir() {
            return Some(mac_assets);
        }
    }

    let local_assets = exe_dir.join("assets");
    if local_assets.is_dir() {
        return Some(local_assets);
    }

    if let Some(prefix) = exe_dir.parent().and_then(Path::parent) {
        let shared_assets = prefix.join("share").join("yeban").join("assets");
        if shared_assets.is_dir() {
            return Some(shared_assets);
        }
    }

    None
}

/// 源码树回退根：仓根 `assets`（唯一解析仍是 [`crate::sfz_load::repo_root`]）。
fn source_tree_assets_root() -> PathBuf {
    crate::sfz_load::repo_root().join("assets")
}

/// 用户模板目录：[`yeban_model::preset::user_template_library_dir`] 的转发
pub fn user_template_root() -> Result<PathBuf, String> {
    yeban_model::preset::user_template_library_dir()
}

/// 路径的物理落点：最近存在祖先 canonicalize（解 junction/符号链接）
/// 再拼回剩余段（`.` 跳过、`..` 上溯），不存在的尾段不预创建。
fn canonical_physical_path(path: &Path) -> Result<PathBuf, String> {
    let mut ancestor = path;
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if ancestor.symlink_metadata().is_ok() {
            break;
        }
        match (ancestor.parent(), ancestor.file_name()) {
            (Some(parent), Some(name)) => {
                remainder.push(name.to_owned());
                ancestor = parent;
            }
            _ => {
                return Err(crate::trf!(
                    "路径 `{}` 没有可访问的已存在祖先目录，拒绝使用",
                    path.display()
                ));
            }
        }
    }
    let mut physical = std::fs::canonicalize(ancestor)
        .map_err(|error| crate::trf!("路径 `{}` 不可访问：{}", ancestor.display(), error))?;
    for segment in remainder.iter().rev() {
        if segment == ".." {
            physical.pop();
        } else if segment != "." {
            physical.push(segment);
        }
    }
    Ok(physical)
}

/// canonical 边界（保存与删除/改名共用同一条）：`target` 的物理落点必须位于
/// `boundary` 的物理落点之下；越界响亮拒绝并报实际物理目标，绝不尝试写入。
fn ensure_within_canonical_boundary(
    boundary: &Path,
    target: &Path,
    what: &str,
) -> Result<PathBuf, String> {
    let boundary_physical = canonical_physical_path(boundary)?;
    let target_physical = canonical_physical_path(target)?;
    if !target_physical.starts_with(&boundary_physical) {
        return Err(crate::trf!(
            "{}的实际物理目标 `{}` 不在边界 `{}` 之下（路径中可能有 junction/符号链接指向根外），拒绝操作",
            what,
            target_physical.display(),
            boundary_physical.display()
        ));
    }
    Ok(target_physical)
}

/// 物理落点不得落入只读工厂根（工厂根不存在时无从落入，放行）。
fn ensure_outside_factory_root(target: &Path, what: &str) -> Result<(), String> {
    let factory = factory_template_root();
    if factory.symlink_metadata().is_err() {
        return Ok(());
    }
    let factory_physical = canonical_physical_path(&factory)?;
    let target_physical = canonical_physical_path(target)?;
    if target_physical.starts_with(&factory_physical) {
        return Err(crate::trf!(
            "{}的实际物理目标 `{}` 位于只读工厂模板根 `{}` 之内（路径中可能有 junction/符号链接），拒绝写入",
            what,
            target_physical.display(),
            factory_physical.display()
        ));
    }
    Ok(())
}

/// 用户模板根必须是绝对路径，且词法与物理落点都位于用户主目录下。
fn validate_user_template_root(root: &Path) -> Result<(), String> {
    if !root.is_absolute() {
        return Err(crate::trf!(
            "用户模板根必须是绝对路径，实际 `{}`；拒绝退化为当前工作目录",
            root.display()
        ));
    }
    let home = yeban_model::preset::user_home_dir()?;
    if !root.starts_with(&home) {
        return Err(crate::trf!(
            "用户模板根必须位于用户主目录 `{}` 下，实际 `{}`",
            home.display(),
            root.display()
        ));
    }
    ensure_within_canonical_boundary(&home, root, &crate::tr!("用户模板根"))?;
    ensure_outside_factory_root(root, &crate::tr!("用户模板根"))
}

/// 确保用户模板根存在（不存在则连同父目录一并创建）。
pub fn ensure_user_template_root(root: &Path) -> Result<(), String> {
    validate_user_template_root(root)?;
    std::fs::create_dir_all(root)
        .map_err(|error| crate::trf!("创建用户模板目录 `{}` 失败: {}", root.display(), error))?;
    validate_user_template_root(root)
}

/// 模板来自哪个根目录。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TemplateSource {
    /// 工厂模板（随应用分发）。
    Factory,
    /// 我的模板（用户目录，「另存为模板」写在这里）。
    User,
}

impl TemplateSource {
    /// 选择器里的分组标题（源语言 zh-CN 原文）。
    #[must_use]
    pub fn group_label(self) -> &'static str {
        match self {
            TemplateSource::Factory => "工厂模板",
            TemplateSource::User => "我的模板",
        }
    }

    /// 选择器里的分组标题（当前界面语言下的显示名，九语闭集）。
    #[must_use]
    pub fn group_label_for(self, lang: crate::cli::Language) -> &'static str {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match (self, lang) {
            (_, ZhCn) => self.group_label(),
            (TemplateSource::Factory, EnUs) => "Factory Templates",
            (TemplateSource::User, EnUs) => "My Templates",
            (TemplateSource::Factory, FrFr) => "Modèles d'usine",
            (TemplateSource::User, FrFr) => "Mes modèles",
            (TemplateSource::Factory, EsEs) => "Plantillas de fábrica",
            (TemplateSource::User, EsEs) => "Mis plantillas",
            (TemplateSource::Factory, PtBr) => "Modelos de fábrica",
            (TemplateSource::User, PtBr) => "Meus modelos",
            (TemplateSource::Factory, JaJp) => "ファクトリーテンプレート",
            (TemplateSource::User, JaJp) => "マイテンプレート",
            (TemplateSource::Factory, KoKr) => "팩토리 템플릿",
            (TemplateSource::User, KoKr) => "내 템플릿",
            (TemplateSource::Factory, RuRu) => "Заводские шаблоны",
            (TemplateSource::User, RuRu) => "Мои шаблоны",
            (TemplateSource::Factory, DeDe) => "Werksvorlagen",
            (TemplateSource::User, DeDe) => "Meine Vorlagen",
        }
    }
}

/// 一条模板 = 三级分类 + 落盘路径。`name` 是**不带后缀**的模板名
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateEntry {
    /// 来自哪个根目录。
    pub source: TemplateSource,
    /// 一级：曲风。
    pub style: String,
    /// 二级：子曲风。
    pub substyle: String,
    /// 三级：模板名（无后缀；工厂模板的中文原文名，也是落盘文件名）。
    pub name: String,
    /// 工厂模板的九语显示名（`assets/templates/manifest.json` 的 `name_i18n`）。
    /// 用户模板恒为空；缺失当前语言时回退 [`TemplateEntry::name`]。
    pub name_i18n: BTreeMap<String, String>,
    /// 工程文件本体的完整路径。
    pub path: PathBuf,
    /// 这份 `.yeban` 是否通过了容器头部预检（T-FIX-296）。
    pub valid: bool,
    /// 预检失败的用户可读原因（`valid == true` 时恒为 `None`）。
    pub invalid_reason: Option<String>,
}

/// 九语闭集里 `name_i18n` 用的语言键（与 [`crate::cli::Language::ALL`] 同序）。
#[must_use]
pub const fn name_i18n_key(lang: crate::cli::Language) -> &'static str {
    lang.pick(["zh", "en", "fr", "es", "pt-BR", "ja", "ko", "ru", "de"])
}

impl TemplateEntry {
    /// 当前界面语言下的显示名：工厂模板取 `name_i18n`，缺键/用户模板回退原文名。
    #[must_use]
    pub fn localized_name(&self, lang: crate::cli::Language) -> &str {
        self.name_i18n
            .get(name_i18n_key(lang))
            .map_or(self.name.as_str(), String::as_str)
    }
}

/// 读工厂模板清单的 `name_i18n`：键是相对工厂模板根的 `.yeban` 路径。
///
/// 清单缺失、解析失败、缺语言键、条目形态不合或指向不存在文件（悬空）都在
/// [`TemplateListing::diagnostics`] 里响亮记账并点名条目 id / 路径，显示侧据此
/// 回退中文原文名（默认不能静默，T-FIX-2019842 F4）。前缀内非 `.yeban` 且文件
/// 存在的条目是正常资产条目（如 `README.md`），跳过不报。
fn load_factory_name_i18n(
    root: &Path,
    diagnostics: &mut Vec<String>,
) -> BTreeMap<String, BTreeMap<String, String>> {
    const PREFIX: &str = "assets/templates/";
    let manifest = root.join("manifest.json");
    let text = match std::fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(error) => {
            diagnostics.push(crate::trf!(
                "工厂模板清单 `{}` 不可读: {}；模板名回退中文原文",
                manifest.display(),
                error
            ));
            return BTreeMap::new();
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            diagnostics.push(crate::trf!(
                "工厂模板清单 `{}` 解析失败: {}；模板名回退中文原文",
                manifest.display(),
                error
            ));
            return BTreeMap::new();
        }
    };
    let mut names = BTreeMap::new();
    for item in value
        .get("items")
        .and_then(|items| items.as_array())
        .into_iter()
        .flatten()
    {
        let missing_id = crate::tr!("<无 id>");
        let entry_id = item
            .get("id")
            .and_then(|id| id.as_str())
            .unwrap_or(&missing_id);
        let Some(relative_path) = item.get("relative_path").and_then(|path| path.as_str()) else {
            diagnostics.push(crate::trf!(
                "工厂模板清单条目 `{}` 缺 relative_path 字符串，已跳过",
                entry_id
            ));
            continue;
        };
        let Some(relative) = relative_path.strip_prefix(PREFIX) else {
            diagnostics.push(crate::trf!(
                "工厂模板清单条目 `{}` 的 relative_path `{}` 不在工厂模板根下，已跳过",
                entry_id,
                relative_path
            ));
            continue;
        };
        if !relative.ends_with(&format!(".{TEMPLATE_FILE_EXTENSION}")) {
            // 非模板资产条目（如 README.md）：文件在即正常跳过，不存在即悬空。
            if !root.join(relative).is_file() {
                diagnostics.push(crate::trf!(
                    "工厂模板清单条目 `{}` 指向不存在的文件 `{}`，已跳过",
                    entry_id,
                    relative_path
                ));
            }
            continue;
        }
        if !root.join(relative).is_file() {
            diagnostics.push(crate::trf!(
                "工厂模板清单条目 `{}` 指向不存在的模板文件 `{}`，已跳过",
                entry_id,
                relative_path
            ));
            continue;
        }
        let source_name = item
            .get("name")
            .and_then(|name| name.as_str())
            .unwrap_or(relative);
        let mut translations = BTreeMap::new();
        if let Some(table) = item.get("name_i18n").and_then(|table| table.as_object()) {
            for (key, name) in table {
                match name.as_str() {
                    Some(name) => {
                        translations.insert(key.clone(), name.to_owned());
                    }
                    None => diagnostics.push(crate::trf!(
                        "工厂模板 `{}` 的 name_i18n[{}] 不是字符串，已忽略",
                        relative,
                        key
                    )),
                }
            }
        }
        if translations.is_empty() {
            diagnostics.push(crate::trf!(
                "工厂模板 `{}`（`{}`）没有 name_i18n 条目，九语显示中文原文名",
                relative,
                source_name
            ));
        } else {
            let missing: Vec<&str> = crate::cli::Language::ALL
                .iter()
                .map(|language| name_i18n_key(*language))
                .filter(|key| !translations.contains_key(*key))
                .collect();
            if !missing.is_empty() {
                diagnostics.push(crate::trf!(
                    "工厂模板 `{}`（`{}`）缺 {} 条 name_i18n 译文：{}；缺语言的界面回退中文原文名",
                    relative,
                    source_name,
                    missing.len(),
                    missing.join("/")
                ));
            }
        }
        names.insert(relative.to_owned(), translations);
    }
    names
}

/// 扫描两个根目录，返回全部模板。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TemplateListing {
    /// 成功识别的模板条目（顺序确定，同 [`list_templates`]）。
    pub entries: Vec<TemplateEntry>,
    /// 扫描时被跳过、无法安全进入清单的路径 / 原因（T-FIX-811）。
    pub diagnostics: Vec<String>,
}

impl std::ops::Deref for TemplateListing {
    type Target = [TemplateEntry];

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

/// 对单个 `.yeban` 做预检：走容器的 EOCD / 中央目录 / 条目结构校验并解出
fn inspect_template_container(path: &Path) -> Result<(), String> {
    type CacheKey = (PathBuf, u64, Option<std::time::SystemTime>);
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<CacheKey, Result<(), String>>>,
    > = std::sync::OnceLock::new();
    let cache_key = std::fs::metadata(path)
        .ok()
        .map(|meta| (path.to_path_buf(), meta.len(), meta.modified().ok()));
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
    if let Some(ref key) = cache_key
        && let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(key)
    {
        return hit.clone();
    }
    let file =
        std::fs::File::open(path).map_err(|error| crate::trf!("读取工程容器失败：{}", error))?;
    let mut reader = std::io::BufReader::new(file);
    let outcome =
        read_project_document_header_from_reader(&mut reader, &ContainerLimits::default())
            .map(|_header| ())
            .map_err(|error| crate::trf!("不是可读的工程容器：{}", error));
    if let Some(key) = cache_key
        && let Ok(mut guard) = cache.lock()
    {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(key, outcome.clone());
    }
    outcome
}

/// 把模板扫描丢到后台线程，完成后用 `deliver` 回传结果。
pub fn spawn_template_scan(
    roots: TemplateRoots,
    deliver: impl FnOnce(TemplateListing) + Send + 'static,
) {
    spawn_template_scan_with(deliver, list_templates, roots);
}

/// [`spawn_template_scan`] 的注入版：`scan` 由判据替换成计数/闸门扫描器，
pub fn spawn_template_scan_with<F, G>(deliver: G, scan: F, roots: TemplateRoots)
where
    F: FnOnce(&TemplateRoots) -> TemplateListing + Send + 'static,
    G: FnOnce(TemplateListing) + Send + 'static,
{
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scan(&roots)))
            .unwrap_or_else(|_| {
                let listing = TemplateListing {
                    entries: Vec::new(),
                    diagnostics: vec![crate::trf!(
                        "模板扫描线程崩溃（已隔离，界面未改）：`{}`",
                        roots.user.display()
                    )],
                };
                // `list_templates` 正常返回时已在扫描内部 emit；崩溃路径绕过它，
                // 这里补一次，保证 `--log-file` 不会漏掉这条诊断（F-07 同族）。
                emit_template_diagnostics(&listing.diagnostics);
                listing
            });
        deliver(result);
    });
}

/// Built-in programmatic starter template definitions used when the on-disk
/// factory template root is missing (diagnostic is still emitted).
const BUILTIN_FALLBACK_TEMPLATES: &[(&str, &str, &str, &str, f64)] = &[
    (
        "builtin://pop-120.yeban",
        "流行",
        "通用",
        "流行起步 120 BPM",
        120.0,
    ),
    (
        "builtin://lofi-85.yeban",
        "嘻哈",
        "Lo-Fi",
        "Lo-Fi 起步 85 BPM",
        85.0,
    ),
    (
        "builtin://edm-128.yeban",
        "电子",
        "House",
        "电子舞曲起步 128 BPM",
        128.0,
    ),
];

/// Returns 3 embedded starter templates for installations missing `roots.factory`.
#[must_use]
pub fn builtin_fallback_entries() -> Vec<TemplateEntry> {
    BUILTIN_FALLBACK_TEMPLATES
        .iter()
        .map(|&(uri, style, substyle, name, _bpm)| TemplateEntry {
            source: TemplateSource::Factory,
            style: style.to_owned(),
            substyle: substyle.to_owned(),
            name: name.to_owned(),
            name_i18n: BTreeMap::new(),
            path: PathBuf::from(uri),
            valid: true,
            invalid_reason: None,
        })
        .collect()
}

/// Builds a valid in-memory [`yeban_model::container::ProjectArchive`] for a
/// `builtin://` fallback starter template path.
#[must_use]
pub fn builtin_template_archive(path: &Path) -> Option<yeban_model::container::ProjectArchive> {
    let key = path.to_str()?;
    let &(_, _, _, title, bpm) = BUILTIN_FALLBACK_TEMPLATES
        .iter()
        .find(|&&(uri, _, _, _, _)| uri == key)?;
    let mut project = yeban_model::samples::default_project();
    project.title = title.to_owned();
    project.bpm = bpm;
    let master_id = project.master_bus_track_id;
    let track_id = yeban_model::EntityId::new();
    let clip_id = yeban_model::EntityId::new();
    let mut notes = BTreeMap::new();
    for (i, pitch) in [60u8, 64, 67, 72].into_iter().enumerate() {
        let nid = yeban_model::EntityId::new();
        notes.insert(
            nid,
            yeban_model::MidiNote {
                id: nid,
                start_tick: (i as u64) * yeban_model::PPQ,
                duration_ticks: yeban_model::PPQ,
                pitch,
                velocity: 96,
                ..yeban_model::MidiNote::default()
            },
        );
    }
    project.clip_pool.insert(
        clip_id,
        yeban_model::ClipPoolEntry {
            id: clip_id,
            name: "Starter Motif".to_owned(),
            content: yeban_model::ClipContent::Midi { notes },
        },
    );
    let mut track = yeban_model::TrackV3 {
        id: track_id,
        name: "Track 1".to_owned(),
        kind: yeban_model::TrackKind::Midi,
        volume_db: -6.0,
        ..yeban_model::TrackV3::default()
    };
    let placement_id = yeban_model::EntityId::new();
    track.clips.insert(
        placement_id,
        yeban_model::ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: yeban_model::PPQ * 4,
            ..yeban_model::ClipPlacement::default()
        },
    );
    project.tracks.insert(track_id, track);
    let edge_id = yeban_model::EntityId::new();
    project.routing_graph.nodes.push(track_id);
    project.routing_graph.edges.insert(
        edge_id,
        yeban_model::RoutingEdge {
            id: edge_id,
            source_node: track_id,
            destination_node: master_id,
            kind: yeban_model::RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    Some(yeban_model::container::ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    })
}

/// 扫描两个根目录，返回全部模板**和被跳过的诊断**。
pub fn list_templates(roots: &TemplateRoots) -> TemplateListing {
    let mut listing = TemplateListing::default();
    let factory_names = if roots.factory.exists() {
        load_factory_name_i18n(&roots.factory, &mut listing.diagnostics)
    } else {
        BTreeMap::new()
    };
    list_templates_in(
        &roots.factory,
        TemplateSource::Factory,
        &factory_names,
        &mut listing.entries,
        &mut listing.diagnostics,
    );
    if !roots.factory.exists() {
        listing.entries.extend(builtin_fallback_entries());
    }
    list_templates_in(
        &roots.user,
        TemplateSource::User,
        &BTreeMap::new(),
        &mut listing.entries,
        &mut listing.diagnostics,
    );
    emit_template_diagnostics(&listing.diagnostics);
    listing
}

/// 把模板扫描诊断编成稳定的调试行（纯函数，单测钉住格式）。
///
/// 首行给总数，后续每条形如 `[debug] 模板扫描: …`；诊断本身已经带路径与
/// 原因，不再改写成第二套文案，避免 UI 与日志各说各话。
fn template_diagnostic_lines(diagnostics: &[String]) -> Vec<String> {
    if diagnostics.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(diagnostics.len() + 1);
    lines.push(format!("[debug] 模板扫描诊断 {} 条", diagnostics.len()));
    lines.extend(
        diagnostics
            .iter()
            .map(|diagnostic| format!("[debug] 模板扫描: {diagnostic}")),
    );
    lines
}

/// 把模板诊断**同步**送进调试汇点：`--log-file` 因此收到与界面同一批诊断。
///
/// ⛔ 不能只写 UI / `module_trace`：后者要 `YEBAN_UI_MODULE_TRACE=1` 才写
/// stderr，默认启动时 `--log-file` 里没有模板扫描警告（裁决 1823 F-07）。
fn emit_template_diagnostics(diagnostics: &[String]) {
    let lines = template_diagnostic_lines(diagnostics);
    if !lines.is_empty() {
        crate::debug_out::emit(&lines);
    }
}

fn list_templates_in(
    root: &Path,
    source: TemplateSource,
    name_i18n: &BTreeMap<String, BTreeMap<String, String>>,
    out: &mut Vec<TemplateEntry>,
    diagnostics: &mut Vec<String>,
) {
    let styles = match std::fs::read_dir(root) {
        Ok(styles) => styles,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // T-FIX-2019842 F3：诊断按来源区分并点名根路径——工厂根缺失是安装
            // 问题，不能误报成「还没有自定义模板」；用户根缺失是首启常态，
            // 保留人话文案（T-FIX-2019582 F4）并附根路径。诊断经
            // `emit_template_diagnostics` 同步进调试日志，不再另发一行。
            diagnostics.push(match source {
                TemplateSource::Factory => crate::trf!(
                    "工厂模板根 `{}` 不存在，工厂模板不可用（安装不完整）",
                    root.display()
                ),
                TemplateSource::User => {
                    crate::trf!("还没有自定义模板（用户模板根 `{}` 不存在）", root.display())
                }
            });
            return;
        }
        Err(error) => {
            diagnostics.push(crate::trf!(
                "无法读取模板目录 `{}`: {}",
                root.display(),
                error
            ));
            return;
        }
    };
    let mut style_names: Vec<String> = Vec::new();
    for entry in styles {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                diagnostics.push(crate::trf!(
                    "读取模板目录 `{}` 的条目失败: {}",
                    root.display(),
                    error
                ));
                continue;
            }
        };
        let path = entry.path();
        let is_dir = match entry.file_type() {
            Ok(file_type) => file_type.is_dir(),
            Err(error) => {
                diagnostics.push(crate::trf!(
                    "无法检查模板路径 `{}`: {}",
                    path.display(),
                    error
                ));
                continue;
            }
        };
        if !is_dir {
            continue;
        }
        match entry.file_name().into_string() {
            Ok(name) => style_names.push(name),
            Err(name) => diagnostics.push(crate::trf!(
                "模板目录名不是 UTF-8，已跳过: `{}`",
                Path::new(&name).display()
            )),
        }
    }
    style_names.sort();
    for style in style_names {
        let substyles = match std::fs::read_dir(root.join(&style)) {
            Ok(substyles) => substyles,
            Err(error) => {
                diagnostics.push(crate::trf!(
                    "无法读取模板目录 `{}`: {}",
                    root.join(&style).display(),
                    error
                ));
                continue;
            }
        };
        let mut substyle_names: Vec<String> = Vec::new();
        for entry in substyles {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    diagnostics.push(crate::trf!(
                        "读取模板目录 `{}` 的条目失败: {}",
                        root.join(&style).display(),
                        error
                    ));
                    continue;
                }
            };
            let path = entry.path();
            let is_dir = match entry.file_type() {
                Ok(file_type) => file_type.is_dir(),
                Err(error) => {
                    diagnostics.push(crate::trf!(
                        "无法检查模板路径 `{}`: {}",
                        path.display(),
                        error
                    ));
                    continue;
                }
            };
            if !is_dir {
                continue;
            }
            match entry.file_name().into_string() {
                Ok(name) => substyle_names.push(name),
                Err(name) => diagnostics.push(crate::trf!(
                    "模板目录名不是 UTF-8，已跳过: `{}`",
                    Path::new(&name).display()
                )),
            }
        }
        substyle_names.sort();
        for substyle in substyle_names {
            let dir = root.join(&style).join(&substyle);
            let files = match std::fs::read_dir(&dir) {
                Ok(files) => files,
                Err(error) => {
                    diagnostics.push(crate::trf!(
                        "无法读取模板目录 `{}`: {}",
                        dir.display(),
                        error
                    ));
                    continue;
                }
            };
            let mut names: Vec<String> = Vec::new();
            for entry in files {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        diagnostics.push(crate::trf!(
                            "读取模板目录 `{}` 的条目失败: {}",
                            dir.display(),
                            error
                        ));
                        continue;
                    }
                };
                let path = entry.path();
                let is_file = match entry.file_type() {
                    Ok(file_type) => file_type.is_file(),
                    Err(error) => {
                        diagnostics.push(crate::trf!(
                            "无法检查模板文件 `{}`: {}",
                            path.display(),
                            error
                        ));
                        continue;
                    }
                };
                if !is_file {
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some(TEMPLATE_FILE_EXTENSION) {
                    continue;
                }
                match path.file_stem().and_then(|stem| stem.to_str()) {
                    Some(name) => names.push(name.to_owned()),
                    None => diagnostics.push(crate::trf!(
                        "模板文件名不是 UTF-8，已跳过: `{}`",
                        path.display()
                    )),
                }
            }
            names.sort();
            for name in names {
                let path = dir.join(format!("{name}.{TEMPLATE_FILE_EXTENSION}"));
                let (valid, invalid_reason) = match inspect_template_container(&path) {
                    Ok(()) => (true, None),
                    Err(reason) => (false, Some(reason)),
                };
                let relative = path
                    .strip_prefix(root)
                    .map(|relative| relative.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                let localized = name_i18n.get(&relative).cloned().unwrap_or_default();
                if source == TemplateSource::Factory && localized.is_empty() {
                    diagnostics.push(crate::trf!(
                        "工厂模板 `{}` 未在 manifest 登记 name_i18n，九语显示中文原文名",
                        relative
                    ));
                }
                out.push(TemplateEntry {
                    source,
                    style: style.clone(),
                    substyle: substyle.clone(),
                    path,
                    name_i18n: localized,
                    name,
                    valid,
                    invalid_reason,
                });
            }
        }
    }
}

/// 选择器行模型的行种类。`code()` 是它在 `.slint` 侧的整数编码
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChooserRowKind {
    /// 来源分组标题（工厂模板 / 我的模板）。
    Source,
    /// 一级分组标题（曲风）。
    Style,
    /// 二级分组标题（子曲风）。
    Substyle,
    /// 模板条目行（可点，`entry_index` 有效）。
    Entry,
}

impl ChooserRowKind {
    /// `.slint` 侧的整数编码。
    #[must_use]
    pub fn code(self) -> i32 {
        match self {
            ChooserRowKind::Source => 0,
            ChooserRowKind::Style => 1,
            ChooserRowKind::Substyle => 2,
            ChooserRowKind::Entry => 3,
        }
    }
}

/// 选择器的一行（分组列表形态：标题行与条目行同列，靠缩进与字重分级）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChooserRow {
    /// 行种类。
    pub kind: ChooserRowKind,
    /// 这一行显示的文字（标题行 = 分类名，条目行 = 模板名）。
    pub label: String,
    /// 条目行指向 [`TemplateListing::entries`] 的下标；标题行为 `None`。
    pub entry_index: Option<usize>,
    /// 这一行是否可点。标题行恒为 `false`；无效模板行也是 `false`
    pub enabled: bool,
    /// 不可点原因（`enabled == false` 且是模板条目行时非空；标题行为空）。
    pub invalid_reason: String,
    /// 这一行是否可在选择器里管理（改名 / 删除）。只有**用户模板**条目为 `true`：
    pub manageable: bool,
}

/// 把模板清单摊平成选择器的**分组列表**行模型。
#[must_use]
pub fn build_chooser_rows(
    entries: &[TemplateEntry],
    lang: crate::cli::Language,
) -> Vec<ChooserRow> {
    build_chooser_rows_matching(entries, lang, "")
}

fn entry_matches_lower(
    entry: &TemplateEntry,
    lang: crate::cli::Language,
    needle_lower: &str,
) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let group_label = entry.source.group_label_for(lang);
    if crate::bridge::contains_case_insensitive(group_label, needle_lower)
        || crate::bridge::contains_case_insensitive(&entry.style, needle_lower)
        || crate::bridge::contains_case_insensitive(&entry.substyle, needle_lower)
        || crate::bridge::contains_case_insensitive(&entry.name, needle_lower)
        || crate::bridge::contains_case_insensitive(entry.localized_name(lang), needle_lower)
    {
        return true;
    }
    if needle_lower.contains(' ') {
        let haystack = format!(
            "{} {} {} {}",
            group_label, entry.style, entry.substyle, entry.name
        );
        return crate::bridge::contains_case_insensitive(&haystack, needle_lower);
    }
    false
}

/// 一条模板是否命中搜索串（T-FIX-293：选择器按来源 / 曲风 / 子曲风 / 模板名过滤）。
#[must_use]
pub fn entry_matches_query(entry: &TemplateEntry, lang: crate::cli::Language, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    entry_matches_lower(entry, lang, &needle)
}

/// 把模板清单摊平成选择器的分组列表行模型（带搜索过滤；T-FIX-293）。
#[must_use]
pub fn build_chooser_rows_matching(
    entries: &[TemplateEntry],
    lang: crate::cli::Language,
    query: &str,
) -> Vec<ChooserRow> {
    let needle = query.trim().to_lowercase();
    let mut rows = Vec::new();
    let mut current_source: Option<TemplateSource> = None;
    let mut current_style: Option<(TemplateSource, &str)> = None;
    let mut current_substyle: Option<(TemplateSource, &str, &str)> = None;
    for (index, entry) in entries.iter().enumerate() {
        if !entry_matches_lower(entry, lang, &needle) {
            continue;
        }
        if current_source != Some(entry.source) {
            rows.push(ChooserRow {
                kind: ChooserRowKind::Source,
                label: entry.source.group_label_for(lang).to_owned(),
                entry_index: None,
                enabled: false,
                invalid_reason: String::new(),
                manageable: false,
            });
            current_source = Some(entry.source);
            current_style = None;
            current_substyle = None;
        }
        if current_style != Some((entry.source, entry.style.as_str())) {
            rows.push(ChooserRow {
                kind: ChooserRowKind::Style,
                label: entry.style.clone(),
                entry_index: None,
                enabled: false,
                invalid_reason: String::new(),
                manageable: false,
            });
            current_style = Some((entry.source, entry.style.as_str()));
            current_substyle = None;
        }
        if current_substyle != Some((entry.source, entry.style.as_str(), entry.substyle.as_str())) {
            rows.push(ChooserRow {
                kind: ChooserRowKind::Substyle,
                label: entry.substyle.clone(),
                entry_index: None,
                enabled: false,
                invalid_reason: String::new(),
                manageable: false,
            });
            current_substyle = Some((entry.source, entry.style.as_str(), entry.substyle.as_str()));
        }
        rows.push(ChooserRow {
            kind: ChooserRowKind::Entry,
            label: entry.localized_name(lang).to_owned(),
            entry_index: Some(index),
            enabled: entry.valid,
            invalid_reason: entry.invalid_reason.clone().unwrap_or_default(),
            manageable: entry.source == TemplateSource::User,
        });
    }
    rows
}

/// 把一条**用户模板**条目解析成可安全改动的绝对路径。
fn resolve_user_template_path(user_root: &Path, entry: &TemplateEntry) -> Result<PathBuf, String> {
    if entry.source != TemplateSource::User {
        return Err(crate::trf!(
            "模板 `{}` 来自工厂根，工厂模板只读，不能删除或改名",
            entry.name
        ));
    }
    if user_root.symlink_metadata().is_err() {
        return Err(crate::trf!(
            "用户模板根 `{}` 不可访问：不存在",
            user_root.display()
        ));
    }
    if entry.path.symlink_metadata().is_err() {
        return Err(crate::trf!(
            "用户模板 `{}` 不可访问：不存在",
            entry.path.display()
        ));
    }
    let path = ensure_within_canonical_boundary(user_root, &entry.path, &crate::tr!("用户模板"))?;
    ensure_outside_factory_root(&path, &crate::tr!("用户模板"))?;
    if path.extension().and_then(std::ffi::OsStr::to_str) != Some("yeban") {
        return Err(crate::trf!(
            "用户模板 `{}` 不是 `.yeban` 文件，拒绝改动",
            entry.path.display()
        ));
    }
    Ok(path)
}

/// 删除一份**用户模板**（审计 198 F3）。
pub fn delete_user_template(user_root: &Path, entry: &TemplateEntry) -> Result<(), String> {
    let path = resolve_user_template_path(user_root, entry)?;
    std::fs::remove_file(&path)
        .map_err(|error| crate::trf!("删除用户模板 `{}` 失败：{}", path.display(), error))
}

/// 把一份**用户模板**改名（同一「曲风 / 子曲风」目录内换文件名，审计 198 F3）。
pub fn rename_user_template(
    user_root: &Path,
    entry: &TemplateEntry,
    new_name: &str,
) -> Result<PathBuf, String> {
    let path = resolve_user_template_path(user_root, entry)?;
    let name = validate_template_name(new_name)?;
    let target = path.with_file_name(format!("{name}.yeban"));
    if target == path {
        return Ok(path);
    }
    if target.exists() {
        return Err(crate::trf!(
            "目标模板 `{}` 已存在，改名不会覆盖；请换一个名字",
            target.display()
        ));
    }
    std::fs::rename(&path, &target)
        .map_err(|error| crate::trf!("用户模板 `{}` 改名失败：{}", path.display(), error))?;
    Ok(target)
}

/// 「另存为模板」对话框的分类提示：用户模板里已有的「曲风 / 子曲风」组合
#[must_use]
pub fn user_category_hint(entries: &[TemplateEntry]) -> Vec<String> {
    let mut pairs: Vec<String> = entries
        .iter()
        .filter(|entry| entry.source == TemplateSource::User)
        .map(|entry| format!("{} / {}", entry.style, entry.substyle))
        .collect();
    pairs.sort();
    pairs.dedup();
    pairs
}

/// 校验一级名字段（曲风 / 子曲风 / 模板名共用同一条规则）：它将成为路径的
pub fn validate_template_segment(field: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(crate::trf!("{}不能为空", field));
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(crate::trf!(
            "{}不能包含路径分隔符（/ 或 \\）：`{}`",
            field,
            trimmed
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.starts_with('.') {
        return Err(crate::trf!(
            "{}不能是点段或以 `.` 开头：`{}`",
            field,
            trimmed
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(crate::trf!("{}不能包含控制字符", field));
    }
    crate::save_path::validate_windows_reserved_and_trailing(trimmed)
        .map_err(|error| crate::trf!("{}不合法：{}", field, error))?;
    Ok(trimmed.to_owned())
}

/// 模板名校验：在 [`validate_template_segment`] 之上剥掉一个尾随 `.yeban`。
pub fn validate_template_name(raw: &str) -> Result<String, String> {
    let name = validate_template_segment(&crate::tr!("模板名"), raw)?;
    let stripped = name
        .strip_suffix(&format!(".{TEMPLATE_FILE_EXTENSION}"))
        .unwrap_or(&name);
    if stripped.is_empty() {
        return Err(crate::tr!("模板名不能为空"));
    }
    Ok(stripped.to_owned())
}

/// 三级路径 ⇒ 模板文件本体路径（**不**创建任何目录）。
#[must_use]
pub fn template_target_path(user_root: &Path, style: &str, substyle: &str, name: &str) -> PathBuf {
    user_root
        .join(style)
        .join(substyle)
        .join(format!("{name}.{TEMPLATE_FILE_EXTENSION}"))
}

/// [`save_template_archive`] 的失败分类：宿主对「已存在」的处置（留在对话框
#[derive(Debug)]
pub enum SaveTemplateError {
    /// 三级路径上已有同名模板且调用方没说覆盖。载荷是那个已有文件的路径。
    Exists(PathBuf),
    /// 字段校验失败（消息给用户看）。
    Invalid(String),
    /// 落盘失败（消息给用户看）。
    Io(String),
    /// 模板快照要保留的 `user:` 预制缺副本 / 损坏 / 超限（T-FIX-809）。
    Preset(String),
}

impl std::fmt::Display for SaveTemplateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveTemplateError::Exists(path) => {
                write!(
                    formatter,
                    "{}",
                    crate::trf!("同名模板已存在：`{}`", path.display())
                )
            }
            SaveTemplateError::Invalid(message)
            | SaveTemplateError::Io(message)
            | SaveTemplateError::Preset(message) => {
                write!(formatter, "{message}")
            }
        }
    }
}

impl std::error::Error for SaveTemplateError {}

/// 一次成功「另存为模板」的读数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateSaveReport {
    /// 模板落盘的三级路径。
    pub path: PathBuf,
    /// 写出的 `.yeban` 容器字节数。
    pub bytes: usize,
    /// 模板内保留的资产字节条目数（只含当前工程引用到的资产）。
    pub assets: usize,
    /// 模板内撤销历史条目数（模板快照恒为 0）。
    pub undo_entries: usize,
    /// 模板内保留的 `user:` 预制条目数（自包含副本）。
    pub presets: usize,
}

/// 把一份**当前工程归档**收敛成模板快照。
pub fn template_snapshot(
    archive: &yeban_model::container::ProjectArchive,
) -> Result<yeban_model::container::ProjectArchive, SaveTemplateError> {
    let mut referenced: BTreeSet<AssetHash> = BTreeSet::new();
    for clip in archive.project.clip_pool.values() {
        if let ClipContent::Audio { asset, .. } = &clip.content {
            referenced.insert(asset.clone());
        }
    }
    for hash in archive.project.embedded_samples.values() {
        if let Ok(hash) = AssetHash::parse(hash.clone()) {
            referenced.insert(hash);
        }
    }

    let mut project = archive.project.clone();
    project
        .assets
        .retain(|hash, _metadata| referenced.contains(hash));

    let embedded_presets =
        referenced_embedded_presets(&archive.project, &archive.embedded_presets)?;
    Ok(yeban_model::container::ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: archive
            .assets
            .iter()
            .filter(|(hash, _bytes)| referenced.contains(hash))
            .cloned()
            .collect(),
        embedded_presets,
        load_notes: Vec::new(),
    })
}

/// 模板快照要保留的 `user:` 预制条目（T-FIX-809）。
fn referenced_user_preset_ids(project: &yeban_model::YebanProjectV1) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for track in project.tracks.values() {
        if let Some(state) = track.preset.as_ref()
            && let Some(id) = state.preset_id.as_ref()
            && id.starts_with("user:")
            && !ids.contains(id)
        {
            ids.push(id.clone());
        }
    }
    ids
}

#[cfg(feature = "in-process-mcp")]
fn referenced_embedded_presets(
    project: &yeban_model::YebanProjectV1,
    embedded_presets: &[(String, Vec<u8>)],
) -> Result<Vec<(String, Vec<u8>)>, SaveTemplateError> {
    use yeban_mcp::domain::error::Fault;
    fn message(fault: Fault) -> String {
        match fault {
            Fault::Domain { message, .. } => message,
            Fault::Impl { error } => error.message,
        }
    }
    let ids = referenced_user_preset_ids(project);
    let entries: Vec<(String, Vec<u8>)> = embedded_presets
        .iter()
        .filter(|(entry_name, _)| {
            yeban_model::preset::preset_id_from_embedded_entry(entry_name)
                .is_some_and(|id| ids.contains(&id))
        })
        .cloned()
        .collect();
    let embedded = if entries.is_empty() {
        BTreeMap::new()
    } else {
        yeban_mcp::domain::preset::parse_embedded_presets(&entries)
            .map_err(|fault| SaveTemplateError::Preset(message(fault)))?
    };
    yeban_mcp::domain::preset::collect_embedded_presets(&embedded, project, true)
        .map_err(|fault| SaveTemplateError::Preset(message(fault)))
}

/// `--no-default-features` 的同义本地实现（没有 `yeban-mcp` 依赖边）。
#[cfg(not(feature = "in-process-mcp"))]
fn referenced_embedded_presets(
    project: &yeban_model::YebanProjectV1,
    embedded_presets: &[(String, Vec<u8>)],
) -> Result<Vec<(String, Vec<u8>)>, SaveTemplateError> {
    use yeban_model::preset::{
        PRESET_MAX_BYTES, Preset, embedded_entry_name, is_factory_preset,
        preset_id_from_embedded_entry, user_preset_library_dir,
    };
    const USER_PRESET_READ_MAX_BYTES: u64 = 16 * 1024 * 1024;
    let ids = referenced_user_preset_ids(project);
    let mut embedded: BTreeMap<String, Preset> = BTreeMap::new();
    for (entry_name, bytes) in embedded_presets {
        let id = some_or_continue!(preset_id_from_embedded_entry(entry_name));
        if !ids.contains(&id) {
            continue;
        }
        let preset = Preset::parse(bytes).map_err(|error| {
            SaveTemplateError::Preset(crate::trf!("内嵌预制 `{}` 解析失败：{}", id, error))
        })?;
        if preset.id != id {
            return Err(SaveTemplateError::Preset(crate::trf!(
                "内嵌预制条目 `{}` 里的标识是 `{}`，与条目名不符",
                entry_name,
                preset.id
            )));
        }
        embedded.insert(id, preset);
    }
    for id in &ids {
        if embedded.contains_key(id) || is_factory_preset(id) {
            continue;
        }
        let file = id.strip_prefix("user:").unwrap_or(id);
        let path = user_preset_library_dir()
            .map(|dir| dir.join(format!("{file}.json")))
            .map_err(SaveTemplateError::Preset)?;
        let too_large =
            std::fs::metadata(&path).is_ok_and(|meta| meta.len() > USER_PRESET_READ_MAX_BYTES);
        if too_large {
            return Err(SaveTemplateError::Preset(crate::trf!(
                "用户预制 `{}` 超过读取上限 {} 字节",
                id,
                USER_PRESET_READ_MAX_BYTES
            )));
        }
        let bytes = std::fs::read(&path).map_err(|_| {
            SaveTemplateError::Preset(crate::trf!(
                "缺用户预制 `{}`（用户库里没有 {}），拒绝写出悬空引用",
                id,
                path.display()
            ))
        })?;
        let preset = Preset::parse(&bytes).map_err(|error| {
            SaveTemplateError::Preset(crate::trf!("用户预制 `{}` 损坏：{}", id, error))
        })?;
        embedded.insert(id.to_owned(), preset);
    }
    let mut out = Vec::new();
    for id in &ids {
        let preset = embedded
            .get(id)
            .ok_or_else(|| SaveTemplateError::Preset(crate::trf!("缺用户预制 `{}`", id)))?;
        let bytes = serde_json::to_vec(preset).map_err(|error| {
            SaveTemplateError::Preset(crate::trf!("内嵌预制 `{}` 序列化失败：{}", id, error))
        })?;
        if bytes.len() > PRESET_MAX_BYTES {
            return Err(SaveTemplateError::Preset(crate::trf!(
                "内嵌预制 `{}` 超过 64 KiB 上限（{} 字节）",
                id,
                bytes.len()
            )));
        }
        let entry = embedded_entry_name(id).ok_or_else(|| {
            SaveTemplateError::Preset(crate::trf!("用户预制标识 `{}` 无法映射成包内条目名", id))
        })?;
        out.push((entry, bytes));
    }
    out.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(out)
}

/// 保存落点准备（归档/部件两条保存链共用）：校验根与三段、canonical 边界
/// 判定（建目录前与建目录后各一次）、已存在判定、建分类目录。
fn prepare_template_target(
    user_root: &Path,
    style: &str,
    substyle: &str,
    name: &str,
    overwrite: bool,
) -> Result<PathBuf, SaveTemplateError> {
    validate_user_template_root(user_root).map_err(SaveTemplateError::Invalid)?;
    let style = validate_template_segment(&crate::tr!("曲风"), style)
        .map_err(SaveTemplateError::Invalid)?;
    let substyle = validate_template_segment(&crate::tr!("子曲风"), substyle)
        .map_err(SaveTemplateError::Invalid)?;
    let name = validate_template_name(name).map_err(SaveTemplateError::Invalid)?;
    let target = template_target_path(user_root, &style, &substyle, &name);
    let check_boundary = |target: &Path| -> Result<(), SaveTemplateError> {
        ensure_within_canonical_boundary(user_root, target, &crate::tr!("模板保存目标"))
            .map_err(SaveTemplateError::Invalid)?;
        ensure_outside_factory_root(target, &crate::tr!("模板保存目标"))
            .map_err(SaveTemplateError::Invalid)
    };
    check_boundary(&target)?;
    if target.exists() && !overwrite {
        return Err(SaveTemplateError::Exists(target));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            SaveTemplateError::Io(crate::trf!(
                "创建模板分类目录 `{}` 失败: {}",
                parent.display(),
                error
            ))
        })?;
    }
    check_boundary(&target)?;
    Ok(target)
}

/// 把一份归档存成用户模板（三级路径自动建目录）。
pub fn save_template_archive(
    user_root: &Path,
    style: &str,
    substyle: &str,
    name: &str,
    archive: &yeban_model::container::ProjectArchive,
    overwrite: bool,
) -> Result<TemplateSaveReport, SaveTemplateError> {
    let target = prepare_template_target(user_root, style, substyle, name, overwrite)?;
    let snapshot = template_snapshot(archive)?;
    let report = if overwrite {
        crate::save::save_archive_file(&snapshot, &target)
            .map_err(|error| SaveTemplateError::Io(crate::trf!("模板落盘失败: {}", error)))
    } else {
        crate::save::save_new_archive_file(&snapshot, &target).map_err(|error| match error {
            crate::save::SaveError::TargetExists { .. } | crate::save::SaveError::Locked(_) => {
                SaveTemplateError::Exists(target.clone())
            }
            error => SaveTemplateError::Io(crate::trf!("模板落盘失败: {}", error)),
        })
    }?;
    Ok(TemplateSaveReport {
        path: target,
        bytes: report.bytes,
        assets: snapshot.assets.len(),
        undo_entries: 0,
        presets: snapshot.embedded_presets.len(),
    })
}

/// 零深拷贝借用资产把活会话保存为用户模板（P1-B）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn save_template_parts<B: crate::save::AssetBytes>(
    user_root: &Path,
    style: &str,
    substyle: &str,
    name: &str,
    source_project: &yeban_model::YebanProjectV1,
    source_assets: &[(AssetHash, B)],
    source_embedded_presets: &[(String, Vec<u8>)],
    overwrite: bool,
) -> Result<TemplateSaveReport, SaveTemplateError> {
    let target = prepare_template_target(user_root, style, substyle, name, overwrite)?;
    let mut referenced: BTreeSet<AssetHash> = BTreeSet::new();
    for clip in source_project.clip_pool.values() {
        if let ClipContent::Audio { asset, .. } = &clip.content {
            referenced.insert(asset.clone());
        }
    }
    for hash in source_project.embedded_samples.values() {
        if let Ok(hash) = AssetHash::parse(hash.clone()) {
            referenced.insert(hash);
        }
    }
    let mut project = source_project.clone();
    project
        .assets
        .retain(|hash, _metadata| referenced.contains(hash));
    let embedded_presets = referenced_embedded_presets(source_project, source_embedded_presets)?;
    let borrowed_assets: Vec<(AssetHash, &B)> = source_assets
        .iter()
        .filter(|(hash, _bytes)| referenced.contains(hash))
        .map(|(hash, bytes)| (hash.clone(), bytes))
        .collect();
    let report = if overwrite {
        crate::save::save_archive_parts_file(
            &project,
            &[],
            &borrowed_assets,
            None,
            &embedded_presets,
            &target,
            None,
        )
        .map_err(|error| SaveTemplateError::Io(crate::trf!("模板落盘失败: {}", error)))
    } else {
        crate::save::save_new_archive_parts_file(
            &project,
            &[],
            &borrowed_assets,
            None,
            &embedded_presets,
            &target,
            None,
        )
        .map_err(|error| match error {
            crate::save::SaveError::TargetExists { .. } | crate::save::SaveError::Locked(_) => {
                SaveTemplateError::Exists(target.clone())
            }
            error => SaveTemplateError::Io(crate::trf!("模板落盘失败: {}", error)),
        })
    }?;
    Ok(TemplateSaveReport {
        path: target,
        bytes: report.bytes,
        assets: borrowed_assets.len(),
        undo_entries: 0,
        presets: embedded_presets.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_diagnostics_become_stable_debug_lines() {
        let lines = template_diagnostic_lines(&[
            "模板根不存在 `C:\\factory`".to_owned(),
            "无法读取模板目录 `C:\\user`: denied".to_owned(),
        ]);
        assert_eq!(
            lines,
            vec![
                "[debug] 模板扫描诊断 2 条".to_owned(),
                "[debug] 模板扫描: 模板根不存在 `C:\\factory`".to_owned(),
                "[debug] 模板扫描: 无法读取模板目录 `C:\\user`: denied".to_owned(),
            ]
        );
        assert!(template_diagnostic_lines(&[]).is_empty());
    }

    /// 造一棵最小工厂模板树：manifest + 两个 `.yeban` 占位文件。
    fn factory_fixture(tag: &str, translations: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("yeban-tpl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (style, substyle, name) in [
            ("入门", "键盘", "单轨键盘入门"),
            ("入门", "鼓机", "鼓机入门"),
        ] {
            let dir = root.join(style).join(substyle);
            std::fs::create_dir_all(&dir).expect("mkdir");
            std::fs::write(
                dir.join(format!("{name}.{TEMPLATE_FILE_EXTENSION}")),
                b"stub",
            )
            .expect("write template");
        }
        let manifest = format!(
            r#"{{"category":"templates","version":"1.0.0","items":[
  {{"id":"factory-keyboard-single-track","name":"单轨键盘入门",
    "relative_path":"assets/templates/入门/键盘/单轨键盘入门.yeban","name_i18n":{translations}}},
  {{"id":"factory-drum-machine-starter","name":"鼓机入门",
    "relative_path":"assets/templates/入门/鼓机/鼓机入门.yeban","name_i18n":{translations}}}
]}}"#
        );
        std::fs::write(root.join("manifest.json"), manifest).expect("write manifest");
        root
    }

    fn row_labels(listing: &TemplateListing, lang: crate::cli::Language) -> Vec<String> {
        build_chooser_rows_matching(&listing.entries, lang, "")
            .into_iter()
            .filter(|row| row.kind == ChooserRowKind::Entry)
            .map(|row| row.label)
            .collect()
    }

    #[test]
    fn name_i18n_key_covers_nine_languages() {
        use crate::cli::Language;
        let keys: Vec<&str> = Language::ALL
            .iter()
            .map(|lang| name_i18n_key(*lang))
            .collect();
        assert_eq!(
            keys,
            vec!["zh", "en", "fr", "es", "pt-BR", "ja", "ko", "ru", "de"]
        );
    }

    #[test]
    fn factory_names_follow_interface_language() {
        use crate::cli::Language;
        let translations = r#"{"zh":"单轨键盘入门","en":"Single-Track Keyboard Starter","de":"Einspuriger Keyboard-Einstieg","fr":"Initiation au clavier sur une piste","es":"Iniciación al teclado de una pista","pt-BR":"Introdução ao teclado de uma faixa","ja":"シングルトラック・キーボード入門","ko":"단일 트랙 키보드 입문","ru":"Введение: клавиатура на одной дорожке"}"#;
        let factory = factory_fixture("full", translations);
        let user = factory.join("_user_missing");
        let listing = list_templates(&TemplateRoots {
            factory: factory.clone(),
            user,
        });
        assert_eq!(listing.entries.len(), 2, "{:?}", listing.diagnostics);
        assert!(
            listing
                .diagnostics
                .iter()
                .all(|line| !line.contains("name_i18n")),
            "{:?}",
            listing.diagnostics
        );
        assert_eq!(row_labels(&listing, Language::ZhCn)[0], "单轨键盘入门");
        assert_eq!(
            row_labels(&listing, Language::EnUs)[0],
            "Single-Track Keyboard Starter"
        );
        assert_eq!(
            row_labels(&listing, Language::DeDe)[0],
            "Einspuriger Keyboard-Einstieg"
        );
        assert_eq!(
            row_labels(&listing, Language::FrFr)[0],
            "Initiation au clavier sur une piste"
        );
        assert_eq!(
            row_labels(&listing, Language::EsEs)[0],
            "Iniciación al teclado de una pista"
        );
        assert_eq!(
            row_labels(&listing, Language::PtBr)[0],
            "Introdução ao teclado de uma faixa"
        );
        assert_eq!(
            row_labels(&listing, Language::JaJp)[0],
            "シングルトラック・キーボード入門"
        );
        assert_eq!(
            row_labels(&listing, Language::KoKr)[0],
            "단일 트랙 키보드 입문"
        );
        assert_eq!(
            row_labels(&listing, Language::RuRu)[0],
            "Введение: клавиатура на одной дорожке"
        );
        let _ = std::fs::remove_dir_all(&factory);
    }

    /// 真清单探针：仓库 `assets/templates/manifest.json` 的两条工厂模板在九语下
    /// 都取到非中文显示名，且与清单 `name_i18n` 逐键一致（登记缺失/漏译即红）。
    #[test]
    fn repo_factory_manifest_localizes_all_nine_languages() {
        use crate::cli::Language;
        let factory = factory_template_root();
        let listing = list_templates(&TemplateRoots {
            factory: factory.clone(),
            user: factory.join("_user_missing"),
        });
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(factory.join("manifest.json")).expect("read manifest"),
        )
        .expect("parse manifest");
        let tables: Vec<&serde_json::Map<String, serde_json::Value>> = manifest["items"]
            .as_array()
            .expect("items")
            .iter()
            .filter_map(|item| item.get("name_i18n").and_then(|table| table.as_object()))
            .collect();
        assert_eq!(tables.len(), 7, "七条工厂模板都要登记 name_i18n");
        for lang in Language::ALL {
            let labels = row_labels(&listing, lang);
            assert_eq!(labels.len(), 7, "{lang:?}: {labels:?}");
            for (label, table) in labels.iter().zip(&tables) {
                let key = name_i18n_key(lang);
                assert_eq!(label, table[key].as_str().expect("translation"), "{lang:?}");
                if lang != Language::ZhCn {
                    assert!(
                        !label.contains('单') && !label.contains('鼓') && !label.contains('骨'),
                        "{lang:?}: {label}"
                    );
                }
                println!("[probe] {key:5} {label}");
            }
        }
    }

    #[test]
    fn missing_translation_falls_back_to_chinese_name_loudly() {
        use crate::cli::Language;
        let factory = factory_fixture("partial", r#"{"en":"Drum Machine Starter"}"#);
        let user = factory.join("_user_missing");
        let listing = list_templates(&TemplateRoots {
            factory: factory.clone(),
            user,
        });
        assert_eq!(
            row_labels(&listing, Language::EnUs)[0],
            "Drum Machine Starter"
        );
        assert_eq!(row_labels(&listing, Language::DeDe)[0], "单轨键盘入门");
        assert!(
            listing
                .diagnostics
                .iter()
                .any(|line| line.contains("name_i18n") && line.contains("缺")),
            "缺译文必须进诊断：{:?}",
            listing.diagnostics
        );
        let _ = std::fs::remove_dir_all(&factory);
    }

    /// T-FIX-2019842 F3：两根同缺时诊断按来源区分、各自点名根路径，
    /// 工厂根缺失不得误报成「还没有自定义模板」。
    #[test]
    fn missing_roots_diagnostics_distinguish_factory_and_user() {
        let base =
            std::env::temp_dir().join(format!("yeban-tpl-missing-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let factory = base.join("factory-missing");
        let user = base.join("user-missing");
        let listing = list_templates(&TemplateRoots {
            factory: factory.clone(),
            user: user.clone(),
        });
        assert_eq!(listing.diagnostics.len(), 2, "{:?}", listing.diagnostics);
        assert!(
            listing.diagnostics[0].contains("工厂模板根")
                && listing.diagnostics[0].contains("安装不完整")
                && listing.diagnostics[0].contains(&factory.display().to_string()),
            "工厂根诊断须点名根路径并指出安装问题：{:?}",
            listing.diagnostics
        );
        assert!(
            listing.diagnostics[1].contains("还没有自定义模板")
                && listing.diagnostics[1].contains(&user.display().to_string()),
            "用户根诊断须保留人话文案并点名根路径：{:?}",
            listing.diagnostics
        );
        assert_ne!(listing.diagnostics[0], listing.diagnostics[1]);
    }

    /// T-FIX-2019842 F4：清单悬空/形态不合条目逐条进诊断并点名 id/路径；
    /// 正常模板与存在的非模板资产条目（README）不误报。
    #[test]
    fn dangling_and_malformed_manifest_entries_are_diagnosed() {
        let root = std::env::temp_dir().join(format!("yeban-tpl-dangling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("入门").join("键盘");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join(format!("单轨键盘入门.{TEMPLATE_FILE_EXTENSION}")),
            b"stub",
        )
        .expect("write template");
        std::fs::write(root.join("README.md"), b"readme").expect("write readme");
        let translations = r#"{"zh":"单轨键盘入门","en":"Starter","de":"Einstieg","fr":"Initiation","es":"Iniciación","pt-BR":"Introdução","ja":"入門","ko":"입문","ru":"Введение"}"#;
        let manifest = format!(
            r#"{{"category":"templates","version":"1.0.0","items":[
  {{"id":"template-directory-readme","name":"模板目录说明","relative_path":"assets/templates/README.md"}},
  {{"id":"factory-keyboard-single-track","name":"单轨键盘入门","relative_path":"assets/templates/入门/键盘/单轨键盘入门.yeban","name_i18n":{translations}}},
  {{"id":"factory-gone","name":"已删除模板","relative_path":"assets/templates/入门/键盘/已删除模板.yeban"}},
  {{"id":"factory-outside","name":"根外条目","relative_path":"assets/presets/根外.yeban"}},
  {{"id":"factory-no-path","name":"无路径条目"}},
  {{"id":"factory-gone-asset","name":"悬空资产","relative_path":"assets/templates/缺失说明.md"}}
]}}"#
        );
        std::fs::write(root.join("manifest.json"), manifest).expect("write manifest");
        let listing = list_templates(&TemplateRoots {
            factory: root.clone(),
            user: root.join("_user_missing"),
        });
        assert_eq!(listing.entries.len(), 1, "{:?}", listing.diagnostics);
        let joined = listing.diagnostics.join("\n");
        for needle in [
            "factory-gone",
            "已删除模板.yeban",
            "factory-outside",
            "assets/presets/根外.yeban",
            "factory-no-path",
            "factory-gone-asset",
            "缺失说明.md",
        ] {
            assert!(joined.contains(needle), "诊断须点名 `{needle}`：{joined}");
        }
        assert!(
            !joined.contains("template-directory-readme"),
            "存在的非模板资产条目不得误报：{joined}"
        );
        assert!(
            !joined.contains("factory-keyboard-single-track"),
            "正常模板条目不得误报：{joined}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn empty_archive() -> yeban_model::container::ProjectArchive {
        yeban_model::container::ProjectArchive {
            project: yeban_model::samples::default_project(),
            history_dag: Vec::new(),
            proposals: None,
            assets: Vec::new(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        }
    }

    /// 家目录内唯一夹具根（用户模板根校验要求位于主目录下）。
    fn home_fixture(tag: &str) -> PathBuf {
        let home = yeban_model::preset::user_home_dir().expect("home");
        let root = home.join(format!(".yeban-tpl-boundary-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir fixture");
        root
    }

    fn link_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            // 目录符号链接与 junction 同走 canonical 判定；无权限建链接时跳过。
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn save_rejects_user_root_link_pointing_outside_home() {
        let fixture = home_fixture("root-link");
        let outside =
            std::env::temp_dir().join(format!("yeban-tpl-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        // 前提核查：目标必须真在家外。Windows 的 temp_dir 在主目录内
        // (AppData\Local\Temp)，链接指向它仍在家边界内、合法放行，
        // 该平台改由 style-link 用例覆盖根外拒绝。
        let home = yeban_model::preset::user_home_dir().expect("home");
        let outside_physical = std::fs::canonicalize(&outside).expect("canonical outside");
        let home_physical = std::fs::canonicalize(&home).expect("canonical home");
        if outside_physical.starts_with(&home_physical) {
            let _ = std::fs::remove_dir_all(&fixture);
            let _ = std::fs::remove_dir_all(&outside);
            return;
        }
        let root = fixture.join("templates");
        if link_dir(&outside, &root) {
            let result =
                save_template_archive(&root, "曲风甲", "子风甲", "模板甲", &empty_archive(), false);
            assert!(result.is_err(), "根链接指向家外必须拒绝：{result:?}");
            assert!(
                std::fs::read_dir(&outside)
                    .expect("read outside")
                    .next()
                    .is_none(),
                "目标目录不得有新文件"
            );
        }
        let _ = std::fs::remove_dir_all(&fixture);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn save_rejects_style_link_pointing_outside_root_and_factory_link() {
        let fixture = home_fixture("style-link");
        let outside =
            std::env::temp_dir().join(format!("yeban-tpl-outside-style-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        let root = fixture.join("templates");
        std::fs::create_dir_all(&root).expect("mkdir root");
        if link_dir(&outside, &root.join("曲风乙")) {
            let result =
                save_template_archive(&root, "曲风乙", "子风乙", "模板乙", &empty_archive(), false);
            assert!(result.is_err(), "子目录链接指向根外必须拒绝：{result:?}");
            assert!(
                std::fs::read_dir(&outside)
                    .expect("read outside")
                    .next()
                    .is_none(),
                "目标目录不得有新文件"
            );
        }
        // 用户根链接直指只读工厂根：同样拒绝，工厂根不得出现新分类目录。
        let factory = factory_template_root();
        let factory_link = fixture.join("factory-link");
        if factory.is_dir() && link_dir(&factory, &factory_link) {
            let style = format!("边界探针{}", std::process::id());
            let result = save_template_archive(
                &factory_link,
                &style,
                "子风丙",
                "模板丙",
                &empty_archive(),
                false,
            );
            assert!(result.is_err(), "根链接指向工厂根必须拒绝：{result:?}");
            assert!(!factory.join(&style).exists(), "工厂根不得被写入");
        }
        let _ = std::fs::remove_dir_all(&fixture);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn save_normal_layout_still_succeeds() {
        let fixture = home_fixture("normal");
        let root = fixture.join("templates");
        let report =
            save_template_archive(&root, "曲风丁", "子风丁", "模板丁", &empty_archive(), false)
                .expect("正常保存应成功");
        assert!(report.path.is_file());
        assert!(report.path.starts_with(&root));
        let _ = std::fs::remove_dir_all(&fixture);
    }

    #[test]
    fn template_segments_reject_reserved_names_and_trailing_dot() {
        for raw in ["CON", "nul", "COM1", "lpt9.txt", "曲风.", "曲风. "] {
            assert!(
                validate_template_segment("曲风", raw).is_err(),
                "段 `{raw}` 必须拒绝"
            );
        }
        assert!(validate_template_name("CON").is_err());
        assert!(validate_template_name("con.yeban").is_err());
        assert!(validate_template_name("模板.").is_err());
        assert_eq!(
            validate_template_segment("曲风", "流行").expect("正常段"),
            "流行"
        );
    }
}
