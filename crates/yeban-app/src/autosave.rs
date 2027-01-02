//! 自动保存草稿与崩溃恢复的**纯逻辑层**（ARCH-SYS-001 / T-FIX-796）。

use std::path::{Path, PathBuf};

/// 规范默认间隔（秒）：ARCH-SYS-001 的「每 60 秒」。
pub const DEFAULT_INTERVAL_SECS: u64 = 60;
/// 下限：避免误配成 0 造成忙循环。
pub const MIN_INTERVAL_SECS: u64 = 5;
/// 上限：避免误配成天文数字导致实质不保存。
pub const MAX_INTERVAL_SECS: u64 = 3600;
/// 间隔配置环境变量（显式覆盖，非法值响亮告警后回落默认）。
pub const INTERVAL_ENV: &str = "YEBAN_AUTOSAVE_INTERVAL_SECS";
/// 间隔配置的兼容名（早期文档/Issue 用名，不带 `_SECS`）。
pub const INTERVAL_ENV_ALIAS: &str = "YEBAN_AUTOSAVE_INTERVAL";
/// 草稿扩展名：与正式 `.yeban` 明确区分，绝不覆盖正式工程。
pub const DRAFT_EXT: &str = "yeban.autosave";
/// 隔离残缺草稿时追加的扩展名。
pub const CORRUPT_EXT: &str = "corrupt";
/// 用户主动放弃完整草稿时追加的扩展名（T-FIX-2019873：与残缺隔离分开，
/// 放弃不是损坏，不得借用 `.corrupt` 落点误导用户与后续扫描）。
pub const DISCARDED_EXT: &str = "discarded";

/// 损坏文件备份/隔离的重名避让（T-FIX-2019922 F2，单定义）：
/// `candidate(0)` 是首选名，`candidate(n)`（n ≥ 1）是第 n 个避让名；
/// 返回第一个未被占用的候选，试满 100 个仍全被占用则 `None`
/// （调用方响亮放弃，绝不覆写已有备份）。草稿隔离、设置损坏备份与
/// SFZ Doctor 损坏备份共用本函数，只保留各自的命名形态。
pub(crate) fn first_unused_backup_path(
    mut candidate: impl FnMut(u32) -> PathBuf,
) -> Option<PathBuf> {
    (0..100).map(&mut candidate).find(|path| !path.exists())
}

/// 主文件是否已更新到足以让救援副本过期（T-FIX-2019922 F4，单定义）：
/// 严格大于才算更新；mtime 相等无法证明主文件更新，同刻救援副本
/// 保留为恢复候选交用户决定，绝不静默清掉。草稿与旧版 `.recover`
/// 旁挂共用本判定。
pub(crate) fn main_shadows_rescue(
    main_time: std::time::SystemTime,
    rescue_time: std::time::SystemTime,
) -> bool {
    main_time > rescue_time
}

/// 一次间隔解析的结果：实际秒数 + 可供界面显示的拒绝/兼容告警。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntervalSetting {
    /// 本次运行实际使用的间隔秒数。
    pub secs: u64,
    /// 面向用户的告警（已包含原始值、原因、实际生效值）。
    pub notice: Option<String>,
}

/// 读取自动保存间隔（秒）。
#[must_use]
pub fn interval_secs() -> u64 {
    interval_setting().secs
}

/// 读取自动保存间隔，并保留“为什么不是配置值”的可见告警。
#[must_use]
pub fn interval_setting() -> IntervalSetting {
    let setting = interval_setting_from(|name| std::env::var(name).ok());
    if let Some(notice) = &setting.notice {
        eprintln!("[autosave] {notice}");
    }
    setting
}

/// 把“两个环境变量名 + 原始文本”解析成实际间隔和告警；不读写进程环境，便于判据。
fn interval_setting_from<F>(lookup: F) -> IntervalSetting
where
    F: Fn(&str) -> Option<String>,
{
    let primary = lookup(INTERVAL_ENV);
    let alias = lookup(INTERVAL_ENV_ALIAS);
    match (primary, alias) {
        (None, None) => IntervalSetting {
            secs: DEFAULT_INTERVAL_SECS,
            notice: None,
        },
        (Some(raw), None) => parse_interval(INTERVAL_ENV, &raw),
        (None, Some(raw)) => parse_interval(INTERVAL_ENV_ALIAS, &raw),
        (Some(primary), Some(alias)) if primary.trim() == alias.trim() => {
            parse_interval(INTERVAL_ENV, &primary)
        }
        (Some(primary), Some(alias)) => {
            let mut setting = parse_interval(INTERVAL_ENV, &primary);
            let conflict = format!(
                "{INTERVAL_ENV}={primary:?} 与 {INTERVAL_ENV_ALIAS}={alias:?} 同时设置且不一致，已采用 {INTERVAL_ENV}"
            );
            setting.notice = Some(match setting.notice.take() {
                Some(notice) => format!("{notice}；{conflict}"),
                None => conflict,
            });
            setting
        }
    }
}

fn parse_interval(source: &str, raw: &str) -> IntervalSetting {
    match raw.trim().parse::<u64>() {
        Ok(value) if (MIN_INTERVAL_SECS..=MAX_INTERVAL_SECS).contains(&value) => IntervalSetting {
            secs: value,
            notice: None,
        },
        Ok(value) => {
            let clamped = value.clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS);
            IntervalSetting {
                secs: clamped,
                notice: Some(format!(
                    "{source}={value} 超出 [{MIN_INTERVAL_SECS}, {MAX_INTERVAL_SECS}]，已钳到 {clamped} 秒；本次运行自动保存按 {clamped} 秒执行"
                )),
            }
        }
        Err(error) => IntervalSetting {
            secs: DEFAULT_INTERVAL_SECS,
            notice: Some(format!(
                "{source}={raw:?} 不是合法整数（{error}），已回落 {DEFAULT_INTERVAL_SECS} 秒；本次运行自动保存按 {DEFAULT_INTERVAL_SECS} 秒执行"
            )),
        },
    }
}

thread_local! {
    /// ⭐ T-FIX-2003156：**当前工程的磁盘落点**（唯一一份）。
    static CURRENT_TARGET: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// 落点代际（T-FIX-2019873）：落点**变化**即抬一格。后台写盘线程读它
/// 判断在途作业是否还属于当前会话——切换/恢复后旧工程名下的在途写
/// 必须整份丢弃，不得落盘成跨工程残留。全局原子量，跨线程可读。
static TARGET_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 当前落点代际（草稿作业提交时捕获，写盘前比对）。
#[must_use]
pub fn target_epoch() -> u64 {
    TARGET_EPOCH.load(std::sync::atomic::Ordering::SeqCst)
}

/// 更新当前工程落点（`None` ＝ 没有落点 ⇒ 自动保存暂停）。
/// 落点变化时抬 [`target_epoch`]，使旧落点的在途草稿写失效。
pub fn set_current_target(target: Option<PathBuf>) {
    CURRENT_TARGET.with(|slot| {
        let mut slot = slot.borrow_mut();
        if *slot != target {
            *slot = target;
            TARGET_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
}

/// 读当前工程落点。
#[must_use]
pub fn current_target() -> Option<PathBuf> {
    CURRENT_TARGET.with(|slot| slot.borrow().clone())
}

/// 当前工程的草稿落点（正式工程有落点时用其 `.autosave`；恢复会话保留
/// [`RECOVERED_DRAFT`] 作为草稿落点，确保恢复后的新编辑持续落盘不因二次强杀丢失）。
#[must_use]
pub fn current_draft_path() -> Option<PathBuf> {
    if let Some(path) = current_target() {
        return Some(draft_path(&path));
    }
    current_recovered_draft()
}

/// If `path` is a rotating backup file (`<project>.yeban.bak` or
/// `<project>.yeban.bak.<n>`), return the corresponding main `<project>.yeban` path.
#[must_use]
pub fn project_path_from_backup(path: &Path) -> Option<PathBuf> {
    let raw = path.as_os_str().to_str()?;
    if let Some(base) = raw.strip_suffix(".bak")
        && !base.is_empty()
    {
        return Some(PathBuf::from(base));
    }
    if let Some((base, generation)) = raw.rsplit_once(".bak.")
        && !base.is_empty()
        && !generation.is_empty()
        && generation.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(PathBuf::from(base));
    }
    None
}

/// Returns `true` if `path` is a rotating backup file (`.bak` or `.bak.<n>`).
#[must_use]
pub fn is_backup_path(path: &Path) -> bool {
    project_path_from_backup(path).is_some()
}

/// 由正式工程路径推导草稿路径（同目录、不同扩展名）。
#[must_use]
pub fn draft_path(project_path: &Path) -> PathBuf {
    project_path.with_extension(DRAFT_EXT)
}

/// 正式工程打不开时，同目录那份草稿是否完好到可以当救援副本点名
/// （T-FIX-2020117 F1）：草稿存在、是可解析的工程容器、且与正式工程
/// 不是逐字节同一份。**不看 mtime 先后**——主文件已损坏打不开时，
/// 「主文件更新所以草稿过期」的推断不成立，草稿就是唯一救援副本；
/// 过期判定只属于主文件完好时的启动扫描（`sweep`）。
#[must_use]
pub fn recoverable_draft_for(project_path: &Path) -> Option<PathBuf> {
    let draft = draft_path(project_path);
    if !has_zip_magic_and_min_len(&draft) {
        return None;
    }
    let bytes = std::fs::read(&draft).ok()?;
    if !looks_like_container(&bytes) || files_identical_streaming(&draft, project_path) {
        return None;
    }
    Some(draft)
}

/// 草稿写出结果：真正写了，或因为恢复候选未决而整跳让路。
#[derive(Debug)]
pub enum DraftSaveOutcome {
    /// 已按原子保存原语写入。
    Written(crate::save::SaveReport),
    /// 该路径仍是未处置的恢复候选，本跳跳过（调用方必须响亮回执）。
    Deferred,
}

/// 写自动保存草稿，但**恢复候选未决时整跳跳过**。
pub fn save_draft_unless_recovery_pending(
    archive: &yeban_model::container::ProjectArchive,
    draft_path: &Path,
    pending_recovery: &[PathBuf],
) -> Result<DraftSaveOutcome, crate::save::SaveError> {
    if pending_recovery
        .iter()
        .any(|candidate| candidate == draft_path)
    {
        return Ok(DraftSaveOutcome::Deferred);
    }
    crate::save::save_archive_file(archive, draft_path).map(DraftSaveOutcome::Written)
}

/// 零深拷贝借用资产写自动保存草稿，恢复候选未决时整跳跳过（P1-B）。
pub(crate) fn save_draft_parts_unless_recovery_pending<B: crate::save::AssetBytes>(
    project: &yeban_model::YebanProjectV1,
    history_dag: &[u8],
    assets: &[(yeban_model::ids::AssetHash, B)],
    proposals: Option<&[u8]>,
    draft_path: &Path,
    pending_recovery: &[PathBuf],
) -> Result<DraftSaveOutcome, crate::save::SaveError> {
    if pending_recovery
        .iter()
        .any(|candidate| candidate == draft_path)
    {
        return Ok(DraftSaveOutcome::Deferred);
    }
    crate::save::save_archive_parts_file(
        project,
        history_dag,
        assets,
        proposals,
        &[],
        draft_path,
        None,
    )
    .map(DraftSaveOutcome::Written)
}

/// 是否是自动保存草稿文件。
#[must_use]
pub fn is_draft(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.len() > DRAFT_EXT.len() && name.ends_with(&format!(".{DRAFT_EXT}"))
        })
}

/// 是否是保存写出残留的临时文件（**只判名字形态**）。
#[must_use]
pub fn is_stale_temp(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains(crate::save::TEMP_INFIX))
}

/// 是否是旧版 `.recover` 旁挂恢复文件（**只判名字形态**）。
#[must_use]
pub fn is_recover(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.len() > crate::recovery::RECOVERY_SUFFIX.len()
                && name.ends_with(crate::recovery::RECOVERY_SUFFIX)
        })
}

/// 恢复会话路径的**唯一判定**（T-FIX-2020073 F2）：草稿、残留临时文件、
/// 旧版 `.recover` 与轮转备份都不是正式落点——接受恢复后由
/// [`recovery_original_project_path`] 还原回原工程落点（T-FIX-2020264）；
/// 无法还原时才置空并走另存。落点、标题与自动保存三面共用本函数，
/// 不得再各写一份 `is_draft || is_stale_temp` 漏掉 `.recover`。
#[must_use]
pub fn is_recovery_session_path(path: &Path) -> bool {
    is_draft(path) || is_stale_temp(path) || is_recover(path) || is_backup_path(path)
}

/// 恢复会话路径可无歧义还原出的原工程路径（T-FIX-2020264）。
///
/// 草稿 `<stem>.yeban.autosave` → `<stem>.yeban`；旧版 `.recover` 旁挂去掉
/// 后缀；残留下载临时文件去掉 `.tmp-<id>`；轮转备份去掉 `.bak[.n]`。
/// 只有文件名形态无法还原（非 UTF-8、临时 id 不合法等）才返回 `None`，
/// 由调用方退回另存为并响亮提示，绝不把恢复文件自身登记为保存目标。
#[must_use]
pub fn recovery_original_project_path(path: &Path) -> Option<PathBuf> {
    if is_draft(path) || is_recover(path) {
        let original = path.with_extension("");
        return (!original.as_os_str().is_empty()).then_some(original);
    }
    if let Some(original) = project_path_from_backup(path) {
        return Some(original);
    }
    if is_stale_temp(path) {
        let name = path.file_name()?.to_str()?;
        let (stem, id) = name.rsplit_once(crate::save::TEMP_INFIX)?;
        let stem = stem.strip_prefix('.').unwrap_or(stem);
        if !stem.is_empty() && temp_id_looks_plausible(id) {
            let parent = path.parent().unwrap_or_else(|| Path::new(""));
            return Some(parent.join(stem));
        }
    }
    None
}

/// 残留临时文件的最短年龄（秒）：比这**新**的只报告、不删除。
pub const STALE_TEMP_MIN_AGE_SECS: u64 = 60;

/// `id` 段的合法形态：`8..=40` 个 ASCII 字母数字或 `-`。
fn temp_id_looks_plausible(id: &str) -> bool {
    (8..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `{当前工程文件名}{TEMP_INFIX}`；工程路径没有可用文件名时返回 `None`。
fn temp_prefix(project_path: &Path) -> Option<String> {
    let project_name = project_path.file_name()?.to_str()?;
    Some(format!("{project_name}{}", crate::save::TEMP_INFIX))
}

/// 是否是**本工程**保存写出残留的临时文件（`{工程文件名}{TEMP_INFIX}{id}`）。
#[must_use]
pub fn is_stale_temp_for(path: &Path, project_path: &Path) -> bool {
    is_stale_temp_for_at(path, project_path, std::time::SystemTime::now())
}

/// 同 [`is_stale_temp_for`]，但把「现在」显式传入 —— 判据用它避免 sleep。
#[must_use]
pub fn is_stale_temp_for_at(path: &Path, project_path: &Path, now: std::time::SystemTime) -> bool {
    let name = some_or_return!(path.file_name().and_then(|name| name.to_str()), false);
    let prefix = some_or_return!(temp_prefix(project_path), false);
    let id = some_or_return!(name.strip_prefix(prefix.as_str()), false);
    if !temp_id_looks_plausible(id) {
        return false;
    }
    let modified = ok_or_return!(
        std::fs::metadata(path).and_then(|meta| meta.modified()),
        false
    );
    match now.duration_since(modified) {
        Ok(age) => age.as_secs() >= STALE_TEMP_MIN_AGE_SECS,
        Err(_) => false,
    }
}

/// 启动期扫描结果。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    /// 可解析的草稿（给恢复入口）。
    pub complete_drafts: Vec<PathBuf>,
    /// 残缺草稿（显式告警并隔离）。
    pub corrupt_drafts: Vec<PathBuf>,
    /// 主文件已更新（mtime 严格晚于草稿；相等保留为候选）的过期草稿：不得再当可恢复，宿主清理并告警。
    pub stale_drafts: Vec<PathBuf>,
    /// 残留临时文件（**属于本工程**；显式告警并清理）。
    pub stale_temps: Vec<PathBuf>,
    /// **本工程**前缀命中、但**不能确认**是残留的临时文件（年龄不足/id 形态不认识）：
    pub pending_temps: Vec<PathBuf>,
    /// 名字像 Yeban 产物但**不属于本工程**的文件（其它工程的草稿/临时文件、
    pub foreign: Vec<PathBuf>,
}

impl SweepReport {
    /// 本次扫描是否发现任何需要处理的文件。
    #[must_use]
    pub fn has_findings(&self) -> bool {
        !(self.complete_drafts.is_empty()
            && self.corrupt_drafts.is_empty()
            && self.stale_drafts.is_empty()
            && self.stale_temps.is_empty()
            && self.pending_temps.is_empty()
            && self.foreign.is_empty())
    }
}

/// 快速检查文件大小与 4 字节 ZIP magic，避免对非容器文件做整包读盘。
fn has_zip_magic_and_min_len(path: &Path) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() <= 22 {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"PK\x03\x04"
}

/// 64 KiB 流式逐块比较两个文件字节是否完全一致（零整包堆分配，首处不同即提前返回）。
fn files_identical_streaming(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    if ma.len() != mb.len() {
        return false;
    }
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else {
        return false;
    };
    let mut buf_a = [0u8; 64 * 1024];
    let mut buf_b = [0u8; 64 * 1024];
    loop {
        let Ok(na) = fa.read(&mut buf_a) else {
            return false;
        };
        if na == 0 {
            return true;
        }
        let mut read_b = 0usize;
        while read_b < na {
            match fb.read(&mut buf_b[read_b..na]) {
                Ok(0) | Err(_) => return false,
                Ok(nb) => read_b += nb,
            }
        }
        if buf_a[..na] != buf_b[..na] {
            return false;
        }
    }
}

/// 完整草稿必须是可被模型层读取的工程容器，而不只是 ZIP magic。
fn looks_like_container(bytes: &[u8]) -> bool {
    bytes.len() > 22
        && bytes.starts_with(b"PK\x03\x04")
        && yeban_model::container::read_project_container(
            bytes,
            &yeban_model::container::ContainerLimits::default(),
        )
        .is_ok()
}

/// 草稿是否已被正式工程的一次更新覆盖：主文件存在且 mtime 严格晚于草稿
/// （相等不算覆盖，见 [`main_shadows_rescue`]）。
fn is_shadowed_by_main(draft: &Path, project: &Path) -> bool {
    let main_meta = ok_or_return!(std::fs::metadata(project), false);
    let main_time = ok_or_return!(main_meta.modified(), false);
    let draft_time = ok_or_return!(
        std::fs::metadata(draft).and_then(|meta| meta.modified()),
        false
    );
    main_shadows_rescue(main_time, draft_time)
}

/// 删除自动保存草稿（精确路径）；文件不存在视为已清理。
pub fn discard(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "无法删除自动保存草稿 {}（{error}）",
            path.display()
        )),
    }
}

/// 删除指定正式工程对应的自动保存草稿。
pub fn discard_for_project(project_path: &Path) -> Result<(), String> {
    discard(&draft_path(project_path))
}

/// 本次会话从草稿恢复出来的原始草稿路径（ISS-MXXDJ9VF）：保留到首次成功保存。
static RECOVERED_DRAFT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// 记录一份已载入内存但仍需保留到首次成功保存的恢复草稿。
pub fn remember_recovered_draft(path: &Path) {
    if let Ok(mut slot) = RECOVERED_DRAFT.lock() {
        *slot = Some(path.to_path_buf());
    }
}

/// Read the active recovered draft path if a recovery session is open.
#[must_use]
pub fn current_recovered_draft() -> Option<PathBuf> {
    RECOVERED_DRAFT.lock().ok().and_then(|slot| slot.clone())
}

/// 当前恢复草稿对应的原工程若等于 `project_path`，返回该草稿路径。
/// 供权威会话把 `active_path` 指向原工程后，心跳/状态刷新仍保持“恢复草稿待保存”口径。
#[must_use]
pub fn recovered_draft_for_project(project_path: &Path) -> Option<PathBuf> {
    let draft = current_recovered_draft()?;
    let original = recovery_original_project_path(&draft)?;
    (original == project_path
        || matches!(
            (std::fs::canonicalize(&original), std::fs::canonicalize(project_path)),
            (Ok(a), Ok(b)) if a == b
        ))
    .then_some(draft)
}

/// Clear the tracked recovered draft path without deleting the file (used when switching projects).
pub fn clear_recovered_draft_tracking() {
    if let Ok(mut slot) = RECOVERED_DRAFT.lock() {
        *slot = None;
    }
}

/// 首次成功保存后清理恢复草稿；没有恢复草稿时返回 `Ok(())`。
pub fn discard_recovered_draft() -> Result<(), String> {
    let Some(path) = RECOVERED_DRAFT.lock().ok().and_then(|mut slot| slot.take()) else {
        return Ok(());
    };
    discard(&path)
}

/// 扫描工程目录下的草稿与残留临时文件，并按「完整/残缺/过期/本工程/别家」分类。
#[must_use]
pub fn sweep(dir: &Path, project_path: &Path) -> SweepReport {
    let mut report = SweepReport::default();
    let entries = ok_or_return!(std::fs::read_dir(dir), report);
    let own_draft = draft_path(project_path);
    let prefix = temp_prefix(project_path);
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path == own_draft {
            if !has_zip_magic_and_min_len(&path) {
                report.corrupt_drafts.push(path);
                continue;
            }
            // 快速路径：若正式工程的 mtime 严格晚于草稿，免去把上百 MB 草稿整包读入内存做容器解析与逐字节比对。
            if is_shadowed_by_main(&path, project_path) {
                report.stale_drafts.push(path);
                continue;
            }
            if files_identical_streaming(&path, project_path) {
                // T-FIX-2019873：与正式工程逐字节相同的残留草稿没有恢复
                // 价值，归过期类由宿主清理并响亮登记；此前空分支静默留置，
                // 内容再变即成假阳性恢复提示。
                report.stale_drafts.push(path);
                continue;
            }
            let bytes = std::fs::read(&path).unwrap_or_default();
            if !looks_like_container(&bytes) {
                report.corrupt_drafts.push(path);
            } else {
                report.complete_drafts.push(path);
            }
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if prefix
            .as_deref()
            .is_some_and(|prefix| name.starts_with(prefix))
        {
            if is_stale_temp_for(&path, project_path) {
                report.stale_temps.push(path);
            } else {
                report.pending_temps.push(path);
            }
            continue;
        }
        if is_stale_temp(&path) || is_draft(&path) {
            report.foreign.push(path);
        }
    }
    report
}

/// 保存成功 / 正常退出时删除当前工程的草稿（T-FIX-2003155：统一自动保存）。
pub fn discard_draft(project_path: &Path) -> Result<(), String> {
    let draft = draft_path(project_path);
    match std::fs::remove_file(&draft) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "无法删除自动保存草稿 {}（{error}）",
            draft.display()
        )),
    }
}

/// 退出时是否应自动清理 `.autosave` / 恢复副本（ISS-MY5IYHTZ）：
/// 恢复提示对话框仍开着，或已恢复草稿尚未经显式保存/放弃时，绝不删除草稿。
#[must_use]
pub const fn should_cleanup_on_exit(recovery_prompt_open: bool, has_recovered_draft: bool) -> bool {
    !recovery_prompt_open && !has_recovered_draft
}

/// 正常退出清理（T-FIX-2017405）：先等在途草稿写完成，再删草稿与恢复副本各一次。
/// 等待超时则不删除（删后在途写会重建草稿），把失败响亮返回给调用方合并成单条消息。
pub fn cleanup_on_exit(project_path: &Path, wait: std::time::Duration) -> Vec<String> {
    if !crate::autosave_worker::wait_until_idle(wait) {
        return vec!["自动保存写盘仍在途，未删除草稿".to_owned()];
    }
    if current_recovered_draft().is_some() {
        return Vec::new();
    }
    let mut errors = Vec::new();
    if let Err(message) = discard_draft(project_path) {
        errors.push(message);
    }
    if let Err(message) = crate::recovery::discard(project_path) {
        errors.push(message);
    }
    errors
}

/// 草稿这一跳要不要写（纯判定，T-FIX-2003155：统一自动保存）。
#[must_use]
pub fn draft_needs_write(last_written: Option<&str>, current_fingerprint: &str) -> bool {
    last_written != Some(current_fingerprint)
}

/// 成功保存的跨线程代际。保存工作线程写盘成功后递增，UI 线程定时器与恢复扫描均能立即观测到。
static SAVE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 当前保存代际（草稿定时器与恢复扫描比对）。
#[must_use]
pub fn save_generation() -> u64 {
    SAVE_GENERATION.load(std::sync::atomic::Ordering::SeqCst)
}

/// 任何一次**成功保存**后调用：删草稿并抬代际（让定时器下一跳重取基线）。
pub fn note_saved(project_path: &Path) -> Result<(), String> {
    SAVE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    discard_draft(project_path)
}

/// 把草稿改名到同目录的 `<name>.<ext>[.<n>]`（重名依次编号），返回最终落点。
/// 残缺隔离与用户放弃共用这一份改名逻辑，只差扩展名语义；避让名试满时
/// 响亮报错并保留原位（T-FIX-2019922，不覆写已有隔离/放弃副本）。
fn rename_draft_with_ext(path: &Path, ext: &str) -> std::io::Result<PathBuf> {
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("draft")
        .to_owned();
    let target = first_unused_backup_path(|attempt| {
        let mut target = path.to_path_buf();
        if attempt == 0 {
            target.set_file_name(format!("{stem}.{ext}"));
        } else {
            target.set_file_name(format!("{stem}.{ext}.{attempt}"));
        }
        target
    })
    .ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("隔离名已试满，草稿保留原位：{}", path.display()),
        )
    })?;
    std::fs::rename(path, &target)?;
    Ok(target)
}

/// 隔离残缺草稿：改名为 `<name>.corrupt[.<n>]`，不静默丢弃。
pub fn quarantine(path: &Path) -> std::io::Result<PathBuf> {
    rename_draft_with_ext(path, CORRUPT_EXT)
}

/// 用户主动放弃完整草稿：改名为 `<name>.discarded[.<n>]`（T-FIX-2019873）。
/// 与残缺隔离落点分开，调用方必须把返回的最终落点写进状态回执。
pub fn rename_discarded_draft(path: &Path) -> std::io::Result<PathBuf> {
    rename_draft_with_ext(path, DISCARDED_EXT)
}

#[cfg(test)]
mod discard_target_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-autosave-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// T-FIX-2020073 F2：恢复会话唯一判定覆盖草稿、残留临时文件与旧版
    /// `.recover`；正式工程与形近名（裸后缀、无主名）不误判。
    #[test]
    fn recovery_session_path_covers_draft_temp_and_recover() {
        for name in [
            "song.yeban.autosave",
            "song.yeban.recover",
            "song.yeban.tmp-save-123",
        ] {
            assert!(
                is_recovery_session_path(Path::new(name)),
                "{name} 必须是恢复会话路径（无落点、自动保存暂停）"
            );
        }
        assert!(is_recover(Path::new("song.yeban.recover")));
        for name in ["song.yeban", ".recover", "recover", "song.recover.yeban"] {
            assert!(
                !is_recovery_session_path(Path::new(name)),
                "{name} 不得误判为恢复会话路径"
            );
        }
    }

    /// T-FIX-2019873 判据一：用户放弃与残缺隔离落点不同——放弃落
    /// `.discarded`（重名编号），残缺仍落 `.corrupt`，互不串名。
    #[test]
    fn user_discard_and_corrupt_quarantine_land_on_distinct_names() {
        let dir = temp_dir("discard-names");
        let draft = dir.join("song.yeban.autosave");
        std::fs::write(&draft, b"complete draft").expect("draft");
        let discarded = rename_discarded_draft(&draft).expect("rename discarded");
        assert_eq!(discarded, dir.join("song.yeban.autosave.discarded"));
        assert!(!draft.exists());
        // 重名时编号，且仍是 discarded 家族。
        std::fs::write(&draft, b"second draft").expect("draft2");
        let discarded2 = rename_discarded_draft(&draft).expect("rename discarded2");
        assert_eq!(discarded2, dir.join("song.yeban.autosave.discarded.1"));
        // 残缺隔离仍走 corrupt 家族。
        std::fs::write(&draft, b"broken").expect("draft3");
        let quarantined = quarantine(&draft).expect("quarantine");
        assert_eq!(quarantined, dir.join("song.yeban.autosave.corrupt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2019873 判据二（sweep 面）：与正式工程逐字节相同的残留草稿
    /// 归过期类待清理，不进恢复候选、也不静默留置。
    #[test]
    fn sweep_classifies_byte_identical_draft_as_stale_for_cleanup() {
        let dir = temp_dir("identical-sweep");
        let project = dir.join("song.yeban");
        // 最小可解析容器：借模型层写一份真归档，草稿与正式工程同字节。
        let archive = yeban_model::container::ProjectArchive {
            project: yeban_model::YebanProjectV1::default(),
            history_dag: Vec::new(),
            assets: Vec::new(),
            embedded_presets: Vec::new(),
            proposals: None,
            load_notes: Vec::new(),
        };
        crate::save::save_archive_file(&archive, &project).expect("save project");
        let draft = draft_path(&project);
        std::fs::copy(&project, &draft).expect("copy identical draft");
        let report = sweep(&dir, &project);
        assert_eq!(report.stale_drafts, vec![draft.clone()]);
        assert!(report.complete_drafts.is_empty());
        assert!(report.corrupt_drafts.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2019873 判据二（落点面）：落点变化抬代际、同值重设不抬——
    /// 在途作业据此判断自己是否还属于当前会话。
    #[test]
    fn target_epoch_bumps_only_when_target_changes() {
        let a = PathBuf::from("/tmp/yeban-epoch-a/song.yeban");
        let b = PathBuf::from("/tmp/yeban-epoch-b/other.yeban");
        set_current_target(Some(a.clone()));
        let epoch_a = target_epoch();
        set_current_target(Some(a));
        assert_eq!(target_epoch(), epoch_a, "same target must not bump");
        set_current_target(Some(b));
        assert!(target_epoch() > epoch_a, "switch must bump");
        let epoch_b = target_epoch();
        set_current_target(None);
        assert!(target_epoch() > epoch_b, "recovery (no target) must bump");
    }
}

#[cfg(test)]
mod backup_and_shadow_tests {
    use super::*;

    /// T-FIX-2019922 F4：mtime 相等不算主文件更新，同刻救援副本保留。
    #[test]
    fn equal_mtime_does_not_shadow_rescue_copy() {
        let base = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        assert!(!main_shadows_rescue(base, base), "相等不得判过期");
        assert!(
            main_shadows_rescue(base + std::time::Duration::from_secs(1), base),
            "严格晚于才判过期"
        );
        assert!(
            !main_shadows_rescue(base, base + std::time::Duration::from_secs(1)),
            "救援副本更新时不得判过期"
        );
    }

    /// T-FIX-2019922 F2：避让 helper 跳过已占用名，试满返回 None。
    #[test]
    fn first_unused_backup_path_skips_taken_names() {
        let dir = std::env::temp_dir().join(format!("yeban-backup-avoid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("x.corrupt-7"), b"old").expect("taken 0");
        std::fs::write(dir.join("x.corrupt-7-1"), b"old").expect("taken 1");
        let picked = first_unused_backup_path(|attempt| {
            if attempt == 0 {
                dir.join("x.corrupt-7")
            } else {
                dir.join(format!("x.corrupt-7-{attempt}"))
            }
        });
        assert_eq!(picked, Some(dir.join("x.corrupt-7-2")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod exit_cleanup_tests {
    use super::*;

    /// T-FIX-2017405: 退出清理等空闲后删草稿与恢复副本各一次，无失败。
    #[test]
    fn cleanup_on_exit_removes_draft_and_sidecar() {
        let dir = std::env::temp_dir().join(format!("yeban-exit-cleanup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let project = dir.join("song.yeban");
        let draft = draft_path(&project);
        let sidecar = crate::recovery::sidecar_path(&project);
        std::fs::write(&draft, b"draft").expect("draft");
        std::fs::write(&sidecar, b"sidecar").expect("sidecar");
        let errors = cleanup_on_exit(&project, std::time::Duration::from_secs(5));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!draft.exists(), "draft must be removed");
        assert!(!sidecar.exists(), "sidecar must be removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ISS-MY5IYHTZ: 恢复弹窗打开或存在已恢复草稿时，退出不得自动删除草稿。
    #[test]
    fn should_cleanup_on_exit_blocks_when_recovery_active() {
        assert!(should_cleanup_on_exit(false, false));
        assert!(!should_cleanup_on_exit(true, false));
        assert!(!should_cleanup_on_exit(false, true));
        assert!(!should_cleanup_on_exit(true, true));
    }

    /// T-FIX-2017405: 单条退出清理失败消息在八份词表各恰好一条且非空译。
    #[test]
    fn exit_cleanup_message_translated_in_all_catalogs() {
        const MSGID: &str =
            "退出清理失败：{}。下次启动恢复面板仍可能列出旧草稿；请手动删除它或检查目录权限。";
        for lang in [
            "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
        ] {
            let path = format!(
                "{}/translations/{lang}/LC_MESSAGES/yeban-app.po",
                env!("CARGO_MANIFEST_DIR")
            );
            let text = std::fs::read_to_string(&path).expect("catalog");
            assert_eq!(text.matches(MSGID).count(), 1, "{lang} msgid count");
        }
    }
}
