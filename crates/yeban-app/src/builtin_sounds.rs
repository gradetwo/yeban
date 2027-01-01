//! ⭐ 内置音源清单（`assets/samples/manifest.json`）—— 音源管理里「内置音源」那一区

use std::path::{Path, PathBuf};

use crate::sound_library::{
    InstallProgress, InstalledLibrary, PACK_MARKER_FILE, SoundError, SoundRoots, format_size,
};

/// 登记表相对仓库根的路径。
pub const MANIFEST_RELATIVE: &str = "assets/samples/manifest.json";

/// 一条内置音源（登记表 `instruments[]` 的一行，只留界面与下载用得到的字段）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltinSound {
    /// 稳定 id，同时是安装后的目录名（登记表里就是合法目录名）。
    pub id: String,
    /// 显示名。
    pub name: String,
    /// 分类（World / Drums / Keys …），界面上的第二列。
    pub category: String,
    /// 许可（`CC0-1.0` / `CC-BY-3.0` …）。
    pub license: String,
    /// 作者 / 上游。
    pub author: String,
    /// 上游仓库（`owner/name`）。
    pub repo: String,
    /// 钉住的 commit（40 位十六进制）。
    pub pin: String,
    /// 上游 homepage。
    pub source_url: String,
    /// 全部文件的字节数（登记表的 `total_bytes`）。
    pub total_bytes: u64,
    /// 文件数。
    pub file_count: u64,
    /// 是否**已经**在仓库里（登记表 `bundled`）。当前全部为 `false`。
    pub bundled: bool,
    /// 主 SFZ 的相对路径（`Programs/xx.sfz`）。
    pub sfz: String,
    /// 下载地址覆盖（空 = 由 `repo` + `pin` 拼 GitHub commit 归档）。
    pub archive_override: String,
    /// 上游**发布包**直链（登记表 `provenance_form == "archive"` 且给的是 zip 才有）。
    pub release_zip: String,
    /// 发布包的 sha256（空 = 未登记 ⇒ 下载后只做结构校验）。
    pub release_sha256: String,
    /// 发布包的**压缩**字节数（0 = 未知）。
    pub release_bytes: u64,
}

/// Salamander Grand Piano V3 的上游主页（archive.org 条目页）。
const SALAMANDER_SOURCE_URL: &str = "https://archive.org/details/SalamanderGrandPianoV3";

/// Salamander Grand Piano 的 GitHub master 分支归档直链（无登记 pin，
/// 走 `archive_override` 下载）。
const SALAMANDER_ARCHIVE_URL: &str =
    "https://github.com/sfzinstruments/SalamanderGrandPiano/archive/refs/heads/master.zip";

/// ⭐ 几个**知名开源音源**（不在仓库登记表里，但用户会主动想要的那几件）。
#[must_use]
pub fn community_extras() -> Vec<BuiltinSound> {
    vec![BuiltinSound {
        id: "salamander-grand-piano".to_owned(),
        name: "Salamander Grand Piano V3".to_owned(),
        category: "Keys".to_owned(),
        license: "CC-BY-3.0 / Public Domain(2022)".to_owned(),
        author: "Alexander Holm".to_owned(),
        repo: "sfzinstruments/SalamanderGrandPiano".to_owned(),
        pin: String::new(),
        source_url: SALAMANDER_SOURCE_URL.to_owned(),
        total_bytes: 0,
        file_count: 0,
        bundled: false,
        sfz: String::new(),
        archive_override: SALAMANDER_ARCHIVE_URL.to_owned(),
        release_zip: String::new(),
        release_sha256: String::new(),
        release_bytes: 0,
    }]
}

impl BuiltinSound {
    /// 下载地址。**发布包优先**（布局与登记表的 `sfz` 一致，且有 sha256 可校验），
    #[must_use]
    pub fn archive_url(&self) -> Option<String> {
        if !self.release_zip.trim().is_empty() {
            return Some(self.release_zip.clone());
        }
        if !self.archive_override.trim().is_empty() {
            return Some(self.archive_override.clone());
        }
        if !is_repo_slug(&self.repo) || !is_commit_pin(&self.pin) {
            return None;
        }
        Some(format!(
            "https://github.com/{}/archive/{}.zip",
            self.repo, self.pin
        ))
    }

    /// 解压后是否需要**抹平**外层目录。
    #[must_use]
    pub fn needs_wrapper_flatten(&self) -> bool {
        self.release_zip.trim().is_empty()
    }

    /// 允许自动下载（有归档直链）。
    #[must_use]
    pub fn installable(&self) -> bool {
        self.archive_url().is_some()
    }

    /// 界面第二行的说明（许可 · 来源 · 文件数）—— 由宿主拼好再播给界面，
    #[must_use]
    pub fn detail(&self) -> String {
        let mut text = crate::trf!("{} · {} 个文件", self.license, self.file_count);
        if !self.author.is_empty() && self.author != self.id {
            text.push_str(" · ");
            text.push_str(&self.author);
        }
        if self.archive_url().is_none() {
            text.push_str(" · ");
            text.push_str(&crate::tr!("需手动下载"));
            if !self.source_url.is_empty() {
                text.push('：');
                text.push_str(&self.source_url);
            }
        }
        text
    }

    /// 供安装腿使用的下载说明（大小已知 ⇒ 下载后逐字节对账；哈希未知 ⇒ 空串）。
    #[must_use]
    pub fn download_note(&self) -> String {
        format!(
            "{} · {}（GitHub 归档，{}）",
            self.category,
            self.license,
            format_size(self.total_bytes)
        )
    }
}

/// `owner/name` 形态（只允许字母数字 `-` `_` `.` 与**一个**斜杠）。
fn is_repo_slug(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    [owner, name].iter().all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    })
}

/// 40 位十六进制 commit（GitHub 归档端点接受短 sha，但登记表钉的是全长）。
fn is_commit_pin(pin: &str) -> bool {
    pin.len() >= 7 && pin.len() <= 40 && pin.chars().all(|ch| ch.is_ascii_hexdigit())
}

/// 内置音源 ⇒ 音源管理目录行。无自动下载地址的包也必须在列（`url` 为空 =
/// 需手动下载，说明里带上游地址），不得静默漏掉（T-FIX-2016165）。
#[must_use]
pub fn catalog_pack(sound: &BuiltinSound) -> crate::sound_library::CatalogPack {
    crate::sound_library::CatalogPack {
        id: sound.id.clone(),
        name: sound.name.clone(),
        description: sound.detail(),
        version: sound.category.clone(),
        size_bytes: sound.total_bytes,
        file_count: Some(sound.file_count),
        sha256: String::new(),
        url: sound.archive_url().unwrap_or_default(),
    }
}

/// 登记表路径（生产口径 = 仓库根下）。
#[must_use]
pub fn manifest_path() -> PathBuf {
    crate::sfz_load::repo_root().join(MANIFEST_RELATIVE)
}

/// 读登记表并投影成 [`BuiltinSound`] 切片（按分类 + 名字排序，零克隆借用进程级缓存）。
pub fn builtin_sounds_cached() -> Result<&'static [BuiltinSound], String> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Result<Vec<BuiltinSound>, String>> = OnceLock::new();
    match CACHE.get_or_init(|| {
        let path = manifest_path();
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("读内置音源清单失败（{}）：{error}", path.display()))?;
        parse_manifest(&text)
    }) {
        Ok(list) => Ok(list.as_slice()),
        Err(err) => Err(err.clone()),
    }
}

/// 读登记表并投影成 [`BuiltinSound`] 列表（按分类 + 名字排序，界面顺序稳定）。
pub fn load_builtin_sounds() -> Result<Vec<BuiltinSound>, String> {
    builtin_sounds_cached().map(<[BuiltinSound]>::to_vec)
}

/// 只声明**用得上**的字段的清单结构：`serde` 会跳过全部 `items` / `excluded`
#[derive(serde::Deserialize)]
struct ManifestDoc {
    /// ⚠ `Option` 而不是 `#[serde(default)] Vec`：**缺 `instruments` 是错误**，
    #[serde(default)]
    instruments: Option<Vec<ManifestEntry>>,
}

#[derive(serde::Deserialize)]
struct ManifestEntry {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    pin: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    total_bytes: u64,
    #[serde(default)]
    file_count: u64,
    #[serde(default)]
    bundled: bool,
    #[serde(default)]
    sfz: Option<String>,
    /// 素材来历：`git`（按 commit 归档）或 `archive`（上游发布包 zip）。
    #[serde(default)]
    provenance_form: Option<String>,
    /// 上游发布包（仅 `archive` 条目有）。
    #[serde(default)]
    archive: Option<ManifestArchive>,
}

#[derive(serde::Deserialize)]
struct ManifestArchive {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    bytes: u64,
}

/// 解析登记表文本（判据与生产共用）。
pub fn parse_manifest(text: &str) -> Result<Vec<BuiltinSound>, String> {
    let doc: ManifestDoc =
        serde_json::from_str(text).map_err(|error| format!("内置音源清单解析失败：{error}"))?;
    let instruments = doc
        .instruments
        .ok_or_else(|| "内置音源清单缺少 instruments 数组".to_owned())?;
    let mut sounds = Vec::with_capacity(instruments.len());
    for (index, entry) in instruments.into_iter().enumerate() {
        let id = entry.id.unwrap_or_default();
        if id.is_empty() {
            return Err(format!("instruments[{index}] 缺少 id"));
        }
        let text = |value: Option<String>| value.unwrap_or_default();
        let archive = entry.archive;
        let provenance = text(entry.provenance_form);
        let release = match (&archive, provenance.as_str()) {
            (Some(a), "archive") => {
                let url = text(a.url.clone());
                if url.to_ascii_lowercase().ends_with(".zip") {
                    Some((url, text(a.sha256.clone()), a.bytes))
                } else {
                    None
                }
            }
            _ => None,
        };
        let (release_zip, release_sha256, release_bytes) =
            release.unwrap_or_else(|| (String::new(), String::new(), 0));
        sounds.push(BuiltinSound {
            name: {
                let name = text(entry.name);
                if name.is_empty() { id.clone() } else { name }
            },
            category: {
                let category = text(entry.category);
                if category.is_empty() {
                    "未分类".to_owned()
                } else {
                    category
                }
            },
            license: {
                let license = text(entry.license);
                if license.is_empty() {
                    "未登记".to_owned()
                } else {
                    license
                }
            },
            author: text(entry.author),
            repo: text(entry.repo),
            pin: text(entry.pin),
            source_url: text(entry.source_url),
            total_bytes: entry.total_bytes,
            file_count: entry.file_count,
            bundled: entry.bundled,
            sfz: text(entry.sfz),
            id,
            archive_override: String::new(),
            release_zip,
            release_sha256,
            release_bytes,
        });
    }
    sounds.extend(community_extras());
    sounds.sort_by(|a, b| {
        a.category.cmp(&b.category).then_with(|| {
            if a.name.is_ascii() && b.name.is_ascii() {
                a.name
                    .bytes()
                    .map(|byte| byte.to_ascii_lowercase())
                    .cmp(b.name.bytes().map(|byte| byte.to_ascii_lowercase()))
            } else {
                a.name.to_lowercase().cmp(&b.name.to_lowercase())
            }
        })
    });
    Ok(sounds)
}

/// 已安装判定用的目录名（安装落点 = 库根下 `<id>`）。
#[must_use]
pub fn installed_dir(roots: &SoundRoots, id: &str) -> PathBuf {
    roots.library_root.join(id)
}

/// 这一条是否**已经装进用户库**（目录存在且写了包标记）。
#[must_use]
pub fn is_installed(roots: &SoundRoots, id: &str) -> bool {
    let dir = installed_dir(roots, id);
    dir.is_dir() && dir.join(PACK_MARKER_FILE).is_file()
}

/// 下载并安装一条内置音源：归档落到既有安装腿，必要时**抹平外层目录**
pub fn download_builtin(
    sound: &BuiltinSound,
    roots: &SoundRoots,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<InstalledLibrary, SoundError> {
    let cancel = crate::demo_download::CancelFlag::new();
    download_builtin_cancellable(sound, roots, &cancel, progress)
}

/// 可取消的 [`download_builtin`]（`T-FIX-554`）：只在 `download_pack` 的传输腿检查取消，
pub fn download_builtin_cancellable(
    sound: &BuiltinSound,
    roots: &SoundRoots,
    cancel: &crate::demo_download::CancelFlag,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<InstalledLibrary, SoundError> {
    let pack = prepare_builtin_pack(sound, roots)?;
    let installed =
        crate::sound_library::download_pack_cancellable(&pack, roots, cancel, progress)?;
    finalize_builtin_install(sound, installed, &mut |_| {})
}

/// 支持暂停 / 取消 / 断点续传的 [`download_builtin`]（`T-FIX-106`）。
pub fn download_builtin_controlled(
    sound: &BuiltinSound,
    roots: &SoundRoots,
    control: &crate::sound_library::DownloadControl,
    notes: &mut crate::sound_library::DownloadNotes,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<InstalledLibrary, SoundError> {
    download_builtin_controlled_with(sound, roots, control, notes, progress, &mut |_| {})
}

/// [`download_builtin_controlled`] 的可观察版本（T-FIX-2015989）：下载后的解包 /
/// 落位 / 对账阶段也逐条报给界面。
pub fn download_builtin_controlled_with(
    sound: &BuiltinSound,
    roots: &SoundRoots,
    control: &crate::sound_library::DownloadControl,
    notes: &mut crate::sound_library::DownloadNotes,
    progress: &mut dyn FnMut(u64, Option<u64>),
    install_progress: &mut dyn FnMut(InstallProgress),
) -> Result<InstalledLibrary, SoundError> {
    let pack = prepare_builtin_pack(sound, roots)?;
    let installed = crate::sound_library::download_pack_controlled_with(
        &pack,
        roots,
        control,
        notes,
        progress,
        &mut *install_progress,
    )?;
    finalize_builtin_install(sound, installed, &mut *install_progress)
}

fn prepare_builtin_pack(
    sound: &BuiltinSound,
    roots: &SoundRoots,
) -> Result<crate::sound_library::CatalogPack, SoundError> {
    let url = some_or_return!(
        sound.archive_url(),
        Err(SoundError::BadArchive(format!(
            "{} 没有可用的下载地址（repo/pin 形态不对，或上游只提供非 zip 归档）",
            sound.name
        )))
    );
    if is_installed(roots, &sound.id) {
        return Err(SoundError::BadArchive(format!("{} 已经装过了", sound.name)));
    }
    Ok(catalog_pack_for(sound, url))
}

fn finalize_builtin_install(
    sound: &BuiltinSound,
    installed: InstalledLibrary,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<InstalledLibrary, SoundError> {
    if sound.needs_wrapper_flatten() {
        flatten_wrapper_dir(&installed.location, on_progress)?;
    }
    if let Err(error) = verify_extracted(sound, &installed.location, on_progress) {
        let _ = std::fs::remove_dir_all(&installed.location);
        return Err(error);
    }
    Ok(installed)
}

/// 把一条内置音源拼成安装腿认的目录包。
fn catalog_pack_for(sound: &BuiltinSound, url: String) -> crate::sound_library::CatalogPack {
    let size_bytes = if sound.release_zip.trim().is_empty() {
        0
    } else {
        sound.release_bytes
    };
    crate::sound_library::CatalogPack {
        id: sound.id.clone(),
        name: sound.name.clone(),
        description: sound.download_note(),
        version: if !sound.release_zip.trim().is_empty() {
            "发布包".to_owned()
        } else if sound.pin.is_empty() {
            "社区".to_owned()
        } else {
            sound.pin.chars().take(8).collect()
        },
        size_bytes,
        file_count: Some(sound.file_count),
        sha256: sound.release_sha256.clone(),
        url,
    }
}

/// 抹平"只有一个子目录"的落位结果（GitHub 归档的 `<repo>-<pin>/`）。
fn flatten_wrapper_dir(
    root: &Path,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<(), SoundError> {
    match flatten_wrapper_dir_inner(root, on_progress) {
        Ok(()) => Ok(()),
        Err(error) => match std::fs::remove_dir_all(root) {
            Ok(()) => Err(error),
            Err(cleanup_error) => Err(SoundError::Io(format!(
                "{error:?}；抹平失败后回滚删除 {} 也失败：{cleanup_error}",
                root.display()
            ))),
        },
    }
}

/// 测试注入点：第 N 件搬移（从 1 数）失败时返回错误；0 = 不注入。
#[cfg(test)]
static FLATTEN_RENAME_FAIL_AT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
static FLATTEN_RENAME_SEEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn flatten_wrapper_dir_inner(
    root: &Path,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<(), SoundError> {
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(root)
        .map_err(|error| SoundError::Io(format!("读 {} 失败：{error}", root.display())))?
    {
        let entry = entry.map_err(|error| {
            SoundError::Io(format!("读 {} 的目录条目失败：{error}", root.display()))
        })?;
        let path = entry.path();
        if path.file_name().and_then(|n| n.to_str()) != Some(PACK_MARKER_FILE) {
            entries.push(path);
        }
    }
    if entries.len() != 1 {
        return Ok(());
    }
    let wrapper = entries.remove(0);
    if !wrapper.is_dir() {
        return Ok(());
    }
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&wrapper)
        .map_err(|error| SoundError::Io(format!("读 {} 失败：{error}", wrapper.display())))?
    {
        let entry = entry.map_err(|error| {
            SoundError::Io(format!("读 {} 的目录条目失败：{error}", wrapper.display()))
        })?;
        children.push(entry.path());
    }
    let children_total = children.len();
    let mut entries_done: usize = 0;
    on_progress(InstallProgress::Finalizing {
        entries_done: 0,
        entries_total: children_total,
    });
    for child in children {
        #[cfg(test)]
        {
            let seen = FLATTEN_RENAME_SEEN.load(std::sync::atomic::Ordering::SeqCst) + 1;
            FLATTEN_RENAME_SEEN.store(seen, std::sync::atomic::Ordering::SeqCst);
            if FLATTEN_RENAME_FAIL_AT.load(std::sync::atomic::Ordering::SeqCst) == seen {
                return Err(SoundError::Io(format!(
                    "模拟第 {seen} 件搬移失败：{}",
                    child.display()
                )));
            }
        }
        let name = some_or_continue!(child.file_name());
        let dest = root.join(name);
        std::fs::rename(&child, &dest)
            .map_err(|error| SoundError::Io(format!("移到 {} 失败：{error}", dest.display())))?;
        entries_done += 1;
        on_progress(InstallProgress::Finalizing {
            entries_done,
            entries_total: children_total,
        });
    }
    std::fs::remove_dir(&wrapper)
        .map_err(|error| SoundError::Io(format!("删空壳 {} 失败：{error}", wrapper.display())))?;
    Ok(())
}

/// 落位后的粗对账：**至少有一个 SFZ**、**总字节不少于登记值**、**文件数不少于登记值**。
fn verify_extracted(
    sound: &BuiltinSound,
    installed_root: &Path,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<(), SoundError> {
    on_progress(InstallProgress::Verifying {
        files_done: 0,
        files_total: sound.file_count,
    });
    let (files, bytes) = count_files_and_bytes(installed_root, &mut |done| {
        on_progress(InstallProgress::Verifying {
            files_done: done.saturating_sub(1),
            files_total: sound.file_count,
        });
    })?;
    let files = files.saturating_sub(1);
    match scan_sfz(installed_root) {
        SfzScan::Found(_) => {}
        SfzScan::Absent { seen } => {
            return Err(SoundError::BadArchive(format!(
                "{} 装完已查 {seen} 条，里面没有任何 .sfz（这份归档不含 SFZ 乐器文件；\
                 同一件音源若另有 SFZ 分支，只有带 .sfz 的那个分支才是 SFZ 音色）",
                sound.name
            )));
        }
        SfzScan::Incomplete { seen } => {
            return Err(SoundError::BadArchive(format!(
                "{} 装完已查 {seen} 条未见 .sfz（未查完：条目超过 {SFZ_SCAN_LIMIT} 条上限，\
                 不能据此断言没有 .sfz）",
                sound.name
            )));
        }
    }
    if !sound.sfz.is_empty() && !installed_root.join(&sound.sfz).is_file() {
        return Err(SoundError::BadArchive(format!(
            "{} 装完在 {} 找不到登记的主 SFZ —— 包布局与登记表不一致",
            sound.name, sound.sfz
        )));
    }
    if sound.file_count > 0 && files < sound.file_count {
        return Err(SoundError::BadArchive(format!(
            "{} 装完对账不符：至少应有 {} 个文件，实际 {files}",
            sound.name, sound.file_count
        )));
    }
    if sound.total_bytes > 0 && bytes < sound.total_bytes {
        return Err(SoundError::BadArchive(format!(
            "{} 装完对账不符：至少应有 {}，实际 {}",
            sound.name,
            format_size(sound.total_bytes),
            format_size(bytes)
        )));
    }
    Ok(())
}

/// 扫描 `.sfz` 的结论。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SfzScan {
    /// 找到的字典序首个 `.sfz`（先本层文件、再子目录，层内按路径排序）。
    Found(PathBuf),
    /// 全部条目都看过，确实没有任何 `.sfz`（`seen` = 实际检查的条目数）。
    Absent { seen: usize },
    /// 条目数超过上限，**没查完**就停了（`seen` = 上限）。
    Incomplete { seen: usize },
}

/// 扫描条目上限（目录再深也不至于把安装线程卡死）。
const SFZ_SCAN_LIMIT: usize = 4096;

/// 递归找字典序首个 `.sfz`，最多看 [`SFZ_SCAN_LIMIT`] 个条目。
///
/// 本层 `.sfz` 按路径排序后取首个，再按排序后的子目录顺序深入；
/// `path.is_dir()` 跟随符号链接。超限返回 `Incomplete`，与真无 `.sfz`
/// 的 `Absent` 区分，调用方不得静默当成成功。
pub(crate) fn scan_sfz(root: &Path) -> SfzScan {
    let mut seen: usize = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = ok_or_continue!(std::fs::read_dir(&dir));
        let mut files = Vec::new();
        let mut children = Vec::new();
        for entry in entries.flatten() {
            seen += 1;
            if seen > SFZ_SCAN_LIMIT {
                return SfzScan::Incomplete {
                    seen: SFZ_SCAN_LIMIT,
                };
            }
            let path = entry.path();
            if path.is_dir() {
                children.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sfz"))
            {
                files.push(path);
            }
        }
        files.sort();
        if let Some(path) = files.into_iter().next() {
            return SfzScan::Found(path);
        }
        children.sort();
        stack.extend(children.into_iter().rev());
    }
    SfzScan::Absent { seen }
}

/// 递归数文件数与总字节（读不到的条目按 0 计，⛔ 不中断）。
fn count_files_and_bytes(
    root: &Path,
    on_file: &mut dyn FnMut(u64),
) -> Result<(u64, u64), SoundError> {
    let mut files: u64 = 0;
    let mut bytes: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = ok_or_continue!(std::fs::read_dir(&dir));
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            files += 1;
            bytes = bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            on_file(files);
        }
    }
    Ok((files, bytes))
}

#[cfg(test)]
mod install_progress_tests {
    use super::*;

    #[test]
    fn tar_xz_only_pack_stays_in_catalog_as_manual_download() {
        // T-FIX-2016165：FreePats 两款 Organ 只有 .tar.xz 归档，旧目录组装
        // 以 archive_url()? 静默丢弃，搜 organ 得 0 行。
        let manifest = r#"{"instruments":[
            {"id":"freepats-drawbar-organ","name":"FreePats Drawbar Organ Emulation",
             "category":"Organ","license":"GPL-2.0","author":"FreePats",
             "source_url":"https://freepats.zenvoid.org/Organ/electric-organ.html",
             "total_bytes":100,"file_count":2,"provenance_form":"archive",
             "archive":{"url":"https://example.invalid/DrawbarOrganEmulation-SFZ-20190712.tar.xz"}},
            {"id":"freepats-percussive-organ","name":"FreePats Percussive Organ Emulation",
             "category":"Organ","license":"GPL-2.0","author":"FreePats",
             "source_url":"https://freepats.zenvoid.org/Organ/electric-organ.html",
             "total_bytes":100,"file_count":2,"provenance_form":"archive",
             "archive":{"url":"https://example.invalid/PercussiveOrganEmulation-SFZ-20190715.tar.xz"}}
        ]}"#;
        let sounds = parse_manifest(manifest).expect("parse");
        let packs: Vec<_> = sounds.iter().map(catalog_pack).collect();
        let organ: Vec<_> = packs
            .iter()
            .filter(|pack| pack.name.to_lowercase().contains("organ"))
            .collect();
        assert_eq!(organ.len(), 2, "两款 Organ 必须都在目录里");
        for pack in organ {
            assert!(pack.is_manual_download(), "{} 应标手动下载", pack.id);
            assert_eq!(pack.archive_size_bytes(), None);
            assert!(
                pack.description.contains("需手动下载")
                    && pack.description.contains("freepats.zenvoid.org"),
                "说明须带手动下载指引与上游地址：{}",
                pack.description
            );
        }
    }

    #[test]
    fn scan_sfz_prefers_lexicographically_first_in_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let programs = temp.path().join("Programs");
        std::fs::create_dir_all(&programs).expect("mkdir");
        std::fs::write(temp.path().join("Zebra.sfz"), "// z\n").expect("write");
        std::fs::write(temp.path().join("Alpha.sfz"), "// a\n").expect("write");
        std::fs::write(programs.join("Piano.sfz"), "// p\n").expect("write");
        assert_eq!(
            scan_sfz(temp.path()),
            SfzScan::Found(temp.path().join("Alpha.sfz"))
        );
    }

    #[test]
    fn scan_sfz_visits_sibling_dirs_in_lexicographic_order() {
        let temp = tempfile::tempdir().expect("tempdir");
        for dir in ["Beta", "Alpha"] {
            let sub = temp.path().join(dir);
            std::fs::create_dir_all(&sub).expect("mkdir");
            std::fs::write(sub.join("Keys.sfz"), "// k\n").expect("write");
        }
        assert_eq!(
            scan_sfz(temp.path()),
            SfzScan::Found(temp.path().join("Alpha").join("Keys.sfz"))
        );
    }

    #[test]
    fn scan_sfz_without_sfz_is_absent_not_found() {
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::write(temp.path().join("readme.txt"), "x").expect("write");
        assert!(matches!(scan_sfz(temp.path()), SfzScan::Absent { .. }));
    }

    fn fixture_sound(files: u64, bytes: u64) -> BuiltinSound {
        BuiltinSound {
            id: "fixture".to_owned(),
            name: "Fixture".to_owned(),
            category: "Test".to_owned(),
            license: "CC0-1.0".to_owned(),
            author: "test".to_owned(),
            repo: "owner/name".to_owned(),
            pin: String::new(),
            source_url: String::new(),
            total_bytes: bytes,
            file_count: files,
            bundled: false,
            sfz: "instrument.sfz".to_owned(),
            archive_override: String::new(),
            release_zip: String::new(),
            release_sha256: String::new(),
            release_bytes: 0,
        }
    }

    #[test]
    fn finalize_reports_finalizing_and_verifying_without_going_silent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("fixture");
        let wrapper = root.join("wrapper");
        std::fs::create_dir_all(&wrapper).expect("wrapper");
        std::fs::write(root.join(PACK_MARKER_FILE), b"{}").expect("marker");
        std::fs::write(wrapper.join("instrument.sfz"), b"<sfz/>").expect("sfz");
        for index in 0..3 {
            std::fs::write(wrapper.join(format!("sample-{index}.wav")), [0u8; 8]).expect("sample");
        }
        let installed = InstalledLibrary {
            id: "user:fixture".to_owned(),
            name: "Fixture".to_owned(),
            location: root,
            size_bytes: 0,
            scan_errors: Vec::new(),
            deletable: true,
        };
        let sound = fixture_sound(4, 32);
        let mut phases = Vec::new();
        let result = finalize_builtin_install(&sound, installed, &mut |phase| {
            phases.push(phase);
        });
        result.expect("finalize");
        assert!(
            phases.iter().any(|phase| matches!(
                phase,
                InstallProgress::Finalizing {
                    entries_done: 0,
                    ..
                }
            )),
            "必须发落位阶段的起点：{phases:?}"
        );
        assert!(
            phases.iter().any(|phase| matches!(
                phase,
                InstallProgress::Finalizing {
                    entries_done: 4,
                    entries_total: 4,
                }
            )),
            "必须发落位阶段的终点：{phases:?}"
        );
        assert!(
            phases
                .iter()
                .any(|phase| matches!(phase, InstallProgress::Verifying { files_done: 0, .. })),
            "必须发对账阶段的起点：{phases:?}"
        );
        assert!(
            phases.iter().any(|phase| matches!(
                phase,
                InstallProgress::Verifying {
                    files_done: 4,
                    files_total: 4,
                }
            )),
            "必须发对账阶段的终点：{phases:?}"
        );
    }
}
