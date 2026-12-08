//! 自动保存草稿与崩溃恢复的**纯逻辑层**（ARCH-SYS-001 / T-FIX-796）。
//!
//! ⭐ T-FIX-2003155：统一自动保存 —— 本模块的 60 s 草稿是**唯一**的自动保存；
//! 20 s `.recover` 旁挂写盘器已退役（`crate::recovery` 只剩旧文件的只读器）。
//! 指纹门、录音保护、保存/退出清理三条规则的纯判定与路径推导住在这里，
//! 定时器与弹窗接线在 `host`。
//!
//! 与 `dirty_guard.rs` 同纪律：本模块不依赖 Slint，只做路径/间隔/扫描/分类/
//! 隔离，真写盘复用 [`crate::save`] 的原子落盘原语，定时器与弹窗接线在 `host`。
//! 默认不能静默：坏间隔、残缺草稿、残留临时文件都返回可被宿主响亮上报的信息。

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
///
/// 保留它是因为用户已经把 `YEBAN_AUTOSAVE_INTERVAL` 写进启动脚本；只认一个名字
/// 会让“设了但没生效”重新变成静默失败。两个都设置且不一致时也会进告警。
pub const INTERVAL_ENV_ALIAS: &str = "YEBAN_AUTOSAVE_INTERVAL";
/// 草稿扩展名：与正式 `.yeban` 明确区分，绝不覆盖正式工程。
pub const DRAFT_EXT: &str = "yeban.autosave";
/// 隔离残缺草稿时追加的扩展名。
pub const CORRUPT_EXT: &str = "corrupt";

/// 一次间隔解析的结果：实际秒数 + 可供界面显示的拒绝/兼容告警。
///
/// `notice = None` 表示配置合法或未设置；`Some` 表示本次运行用的**不是**用户
/// 原样给的数值（钳位/回落/冲突），调用方必须把它写进可见区，而不是只写 stderr。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntervalSetting {
    /// 本次运行实际使用的间隔秒数。
    pub secs: u64,
    /// 面向用户的告警（已包含原始值、原因、实际生效值）。
    pub notice: Option<String>,
}

/// 读取自动保存间隔（秒）。
///
/// 未设置 ⇒ 60；越界 ⇒ 钳到 `[5, 3600]`；不可解析 ⇒ 响亮 `eprintln!` 后回落 60。
/// 非法值绝不静默吞掉。⚠️ 本函数只返回秒数；GUI 必须用 [`interval_setting`] 拿
/// 同一份告警并写进提示条/模块回执行，否则用户仍然只会在终端里看到原因。
#[must_use]
pub fn interval_secs() -> u64 {
    interval_setting().secs
}

/// 读取自动保存间隔，并保留“为什么不是配置值”的可见告警。
///
/// 这是宿主的正式入口：`notice` 非空时必须交给界面（提示条 + 模块回执行）。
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
    ///
    /// 修前两套自动保存的落点都在装配期固定：`.yeban.autosave` 永远写启动时的
    /// `project_path`，`.recover` 只跟随「另存为」的 `chosen`。同一窗口打开另一个工程
    /// 之后，定时器把**新工程内容写进旧工程的草稿**（A 下次启动的恢复候选其实是 B）。
    /// ⇒ 落点必须是一个**可更新**的共享状态，由「打开」「保存」「另存为」三处一起更新。
    ///
    /// `None` ＝ 当前会话没有磁盘落点（未命名工程 / 刚从草稿恢复出的会话）⇒ 两套自动
    /// 保存都**跳过**，并在界面上说清原因（⛔ 不写到一个猜出来的路径）。
    static CURRENT_TARGET: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// 更新当前工程落点（`None` ＝ 没有落点 ⇒ 自动保存暂停）。
///
/// 调用点（缺一个就会重新长出"串写旧工程"的缺口）：
/// 装配（`host::wire_autosave_and_recovery`）、打开工程成功
/// （`host::PortOpenProject::open_archive_runtime`）、保存/另存为成功
/// （`host::wire_save_with_engine` 的 `Saved` 臂）。
pub fn set_current_target(target: Option<PathBuf>) {
    CURRENT_TARGET.with(|slot| *slot.borrow_mut() = target);
}

/// 读当前工程落点。
#[must_use]
pub fn current_target() -> Option<PathBuf> {
    CURRENT_TARGET.with(|slot| slot.borrow().clone())
}

/// 当前工程的草稿落点（无落点 ⇒ `None`，调用方必须**跳过写入**而不是猜路径）。
#[must_use]
pub fn current_draft_path() -> Option<PathBuf> {
    current_target().map(|path| draft_path(&path))
}

/// 由正式工程路径推导草稿路径（同目录、不同扩展名）。
#[must_use]
pub fn draft_path(project_path: &Path) -> PathBuf {
    project_path.with_extension(DRAFT_EXT)
}

/// 草稿写出结果：真正写了，或因为恢复候选未决而整跳让路。
///
/// ⭐ T-FIX-2005335（重放 T-FIX-2005071）：恢复面板列出的候选就是
/// [`draft_path`] 本身。候选被用户 accept/discard 之前，定时器绝不能把当前
/// 工程写进同一条路径，否则恢复面板还在说「有 1 份可恢复草稿」而文件已经被
/// 覆盖。保存成功后的「已经存过」草稿由 [`save_generation`] 基线门挡住，
/// 本门只负责**未处置的旧候选**（两件事分开，不重复修）。
#[derive(Debug)]
pub enum DraftSaveOutcome {
    /// 已按原子保存原语写入。
    Written(crate::save::SaveReport),
    /// 该路径仍是未处置的恢复候选，本跳跳过（调用方必须响亮回执）。
    Deferred,
}

/// 写自动保存草稿，但**恢复候选未决时整跳跳过**。
///
/// `pending_recovery` 是恢复面板当前列出的候选（`host::RECOVERY_PATHS` 的
/// 快照）。只比较完整路径：同目录别的工程草稿不会被误当成当前工程的候选，
/// 当前工程的候选也不会因为改了内容或改了 dirty 状态而失去保护。
///
/// # Errors
/// 恢复未决 ⇒ `Ok(DraftSaveOutcome::Deferred)`，**不碰文件**（候选字节原样）；
/// 其余走 [`crate::save::save_archive_file`]，其 I/O / 校验错误原样返回。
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

/// 是否是自动保存草稿文件。
#[must_use]
pub fn is_draft(path: &Path) -> bool {
    // 扩展名是复合名（`yeban.autosave`），`Path::extension()` 只返回最后一段
    // （`autosave`）⇒ 必须按整个文件名后缀判定。
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.len() > DRAFT_EXT.len() && name.ends_with(&format!(".{DRAFT_EXT}"))
        })
}

/// 是否是保存写出残留的临时文件（**只判名字形态**）。
///
/// ⚠ 本函数只看「文件名里有没有 `{TEMP_INFIX}`」，**不知道**这个临时文件属于哪个工程
/// （T-FIX-2003153）。⛔ 不要用它做删除依据 —— 删除必须走
/// [`is_stale_temp_for`]（带工程前缀 ＋ id 形态 ＋ 年龄三重判定）。
#[must_use]
pub fn is_stale_temp(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains(crate::save::TEMP_INFIX))
}

/// 残留临时文件的最短年龄（秒）：比这**新**的只报告、不删除。
///
/// 为什么要有年龄：同一工程可能同时开着两个进程，另一个进程刚刚写出
/// `{工程文件名}.tmp-{id}` 准备原子改名 —— 那时它的临时文件**必须活着**。
/// 60 s 与 [`DEFAULT_INTERVAL_SECS`] 同量级：一次保存的原子窗口是毫秒级，
/// 60 s 之后仍未改名 ⇒ 那个进程已经不在了。
pub const STALE_TEMP_MIN_AGE_SECS: u64 = 60;

/// `id` 段的合法形态：`8..=40` 个 ASCII 字母数字或 `-`。
///
/// `save.rs` 用的是 `EntityId::new().to_canonical_string()`（26 个 Crockford
/// base32 字符）；这里放宽到「字母数字与连字符」并限长，**只用来排除
/// `notes.tmp-1.txt`、`song.yeban.tmp-backup` 这类同名前缀的无关文件**，
/// 不承担格式校验（格式漂移时结果是「不删、只报告」，⛔ 不会误删）。
fn temp_id_looks_plausible(id: &str) -> bool {
    (8..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `{当前工程文件名}{TEMP_INFIX}`；工程路径没有可用文件名时返回 `None`。
fn temp_prefix(project_path: &Path) -> Option<String> {
    let project_name = project_path.file_name()?.to_str()?;
    Some(format!("{project_name}{}", crate::save::TEMP_INFIX))
}

/// 是否是**本工程**保存写出残留的临时文件（`{工程文件名}{TEMP_INFIX}{id}`）。
///
/// 三条同时成立才算（T-FIX-2003153）：
/// 1. 文件名以 `{当前工程文件名}{TEMP_INFIX}` **开头**（⛔ 不是「包含 `.tmp-`」）；
/// 2. 余下 `id` 段形态可信（[`temp_id_looks_plausible`]）；
/// 3. `mtime` 距今 ≥ [`STALE_TEMP_MIN_AGE_SECS`]。
///
/// 任一不成立 ⇒ **不是**可确认的残留：前缀命中的归 [`SweepReport::pending_temps`]，
/// 别家的归 [`SweepReport::foreign`] —— 两者都只报告、⛔ 不删除（不能确认的东西不处置）。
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
        // `mtime` 在「现在」之后（时钟回拨/未来时间戳）⇒ 年龄不可信 ⇒ 不删。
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
    /// 主文件已更新（mtime ≥ 草稿）的过期草稿：不得再当可恢复，宿主清理并告警。
    pub stale_drafts: Vec<PathBuf>,
    /// 残留临时文件（**属于本工程**；显式告警并清理）。
    pub stale_temps: Vec<PathBuf>,
    /// **本工程**前缀命中、但**不能确认**是残留的临时文件（年龄不足/id 形态不认识）：
    /// 只报告，⛔ 不删除（可能另一个进程正在写，见 [`STALE_TEMP_MIN_AGE_SECS`]）。
    pub pending_temps: Vec<PathBuf>,
    /// 名字像 Yeban 产物但**不属于本工程**的文件（其它工程的草稿/临时文件、
    /// 或 id 形态不认识的前缀命中）：只报告，⛔ 不删除、⛔ 不进恢复候选
    /// （T-FIX-2003153：同目录多个 `.yeban` 工程时不许串）。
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

/// 草稿是否已被正式工程的一次更新覆盖：主文件存在且 mtime 不早于草稿。
fn is_shadowed_by_main(draft: &Path, project: &Path) -> bool {
    let main_meta = ok_or_return!(std::fs::metadata(project), false);
    let main_time = ok_or_return!(main_meta.modified(), false);
    let draft_time = ok_or_return!(
        std::fs::metadata(draft).and_then(|meta| meta.modified()),
        false
    );
    main_time >= draft_time
}

/// 删除自动保存草稿（精确路径）；文件不存在视为已清理。
///
/// # Errors
/// 删除失败时返回可被宿主写进 UI/回执的错误，不得只写 stderr。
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
///
/// # Errors
/// 同 [`discard`]。
pub fn discard_for_project(project_path: &Path) -> Result<(), String> {
    discard(&draft_path(project_path))
}

/// 扫描工程目录下的草稿与残留临时文件，并按「完整/残缺/过期/本工程/别家」分类。
///
/// 只读：不删除、不改名；处置由宿主写入回执后执行，保持默认不静默。
///
/// `project_path` 是**当前工程**的正式路径：本工程草稿＝[`draft_path`] 那一个名字，
/// 本工程临时文件＝`{工程文件名}{TEMP_INFIX}{id}`（[`is_stale_temp_for`]）。
/// 其余「名字像 Yeban 产物」的一律进 [`SweepReport::foreign`]：
/// ⛔ 不删、⛔ 不进恢复候选（T-FIX-2003153：同目录多个工程时不许串）。
#[must_use]
pub fn sweep(dir: &Path, project_path: &Path) -> SweepReport {
    let mut report = SweepReport::default();
    let entries = ok_or_return!(std::fs::read_dir(dir), report);
    let own_draft = draft_path(project_path);
    let prefix = temp_prefix(project_path);
    // ⭐ T-FIX-2005428：草稿与正式工程**字节一致** ⇒ 它只是保存后来不及删掉/
    // 被守卫误留的冗余副本，⛔ 不再作为恢复候选（否则重开就被恢复层挡在前面）。
    // 文件本身仍**只读不删**：sweep 的纪律不变，磁盘 I/O 失败时按“读不到主文件”
    // 处理 —— 宁可提示，⛔ 不把可能真有差异的草稿静默藏掉。主文件字节只在
    // **本工程草稿真存在时**才读，避免每次打开都把整包资产读进内存。
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path == own_draft {
            let bytes = std::fs::read(&path).unwrap_or_default();
            if !looks_like_container(&bytes) {
                report.corrupt_drafts.push(path);
            } else if std::fs::read(project_path).ok().as_deref() == Some(bytes.as_slice()) {
                // 字节完全等于已保存工程：跳过恢复清单（T-FIX-2005428）。
            } else if is_shadowed_by_main(&path, project_path) {
                report.stale_drafts.push(path);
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
            // 本工程前缀命中：能三重确认的是残留，否则只报告（⛔ 不删）。
            if is_stale_temp_for(&path, project_path) {
                report.stale_temps.push(path);
            } else {
                report.pending_temps.push(path);
            }
            continue;
        }
        if is_stale_temp(&path) || is_draft(&path) {
            // 名字像 Yeban 的产物，但不是本工程的那一份：交给宿主**报告**，
            // 由用户自己决定（⛔ 不在这里猜「它其实是本工程的旧名字」）。
            report.foreign.push(path);
        }
    }
    report
}

/// 保存成功 / 正常退出时删除当前工程的草稿（T-FIX-2003155：统一自动保存）。
///
/// 草稿是「未保存改动的磁盘副本」：工程一旦落盘成功，草稿即过期 —— 留着它，
/// 下次启动恢复面板会把一份旧内容当成可恢复草稿。不存在不算错；删除失败返回
/// 原因，由宿主响亮上报。
///
/// # Errors
///
/// 删除失败时返回给用户看的原因（调用方必须把它写进可见区，不能只 eprintln）。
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

/// 草稿这一跳要不要写（纯判定，T-FIX-2003155：统一自动保存）。
///
/// `last_written` 是上一次成功写草稿（或上一次成功保存）时看到的工程指纹
/// （`None` ＝ 还没写过）：指纹没变 ⇒ 磁盘上那份草稿已经是当前内容，再写一次
/// 只是磨损磁盘；变了 ⇒ 必须写。
#[must_use]
pub fn draft_needs_write(last_written: Option<&str>, current_fingerprint: &str) -> bool {
    last_written != Some(current_fingerprint)
}

thread_local! {
    /// 成功保存的代际。草稿定时器每跳比对它：变了 ⇒ 只重取基线，⛔ 不立刻再写。
    ///
    /// 为什么要代际而不是只看指纹：保存把**同一份内容**写进正式工程后，草稿
    /// 里的那份就过期了；若基线还停在「上次写草稿时」的旧指纹，下一跳会把刚存过
    /// 的内容再写一份草稿 —— 崩溃后恢复面板就会推荐一份"已经保存过"的旧内容。
    static SAVE_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// 当前保存代际（草稿定时器每跳比对）。
#[must_use]
pub fn save_generation() -> u64 {
    SAVE_GENERATION.with(std::cell::Cell::get)
}

/// 任何一次**成功保存**后调用：删草稿并抬代际（让定时器下一跳重取基线）。
///
/// # Errors
///
/// 删除失败时返回原因；宿主必须把它写进提示条，不能只 eprintln。
pub fn note_saved(project_path: &Path) -> Result<(), String> {
    SAVE_GENERATION.with(|generation| generation.set(generation.get() + 1));
    discard_draft(project_path)
}

/// 隔离残缺草稿：改名为 `<name>.corrupt.<n>`，不静默丢弃。
///
/// # Errors
/// 改名失败时原样返回 I/O 错误，由宿主响亮上报。
pub fn quarantine(path: &Path) -> std::io::Result<PathBuf> {
    let mut target = path.to_path_buf();
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("draft");
    target.set_file_name(format!("{stem}.{CORRUPT_EXT}"));
    let mut counter = 1u32;
    while target.exists() {
        target.set_file_name(format!("{stem}.{CORRUPT_EXT}.{counter}"));
        counter += 1;
    }
    std::fs::rename(path, &target)?;
    Ok(target)
}
