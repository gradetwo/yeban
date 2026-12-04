//! TUI 音源库管理面（T-FIX-1531）：列内置/已装/可下载音源、缺音源引导、
//! 在线安装（后台线程 + 进度）、确认后卸载。
//!
//! 本模块只做**状态与动作**，不画图；所有磁盘/下载动作都复用
//! `yeban_app::sound_library` 的既有实现（`scan_installed` / `fetch_catalog` /
//! `download_pack` / `install_pack_archive` / `delete_library`），缺音源识别复用
//! `yeban_app::missing_sounds::collect`。⛔ 不另造下载、解压、扫描或“音源缺不缺”
//! 的第二套判断。
//!
//! 安装走后台线程：`download_pack` 的进度回调把 `(已下, 总量)` 发回主线程，
//! [`SoundPanel::tick`] 每跳抽干，界面因此能持续显示“下什么/多大/进度”，
//! 而不是在阻塞调用里黑屏。失败由 `download_pack` 自己清理 `.part` / `.zip` /
//! 解包临时区；本模块只把错误原文写进 `status`，不静默吞掉。
//!
//! 卸载必须先 [`SoundPanel::request_delete`] 再 [`SoundPanel::confirm_delete`]
//! （对应界面里的 `y` 确认）；删除目标只认 `user:` 前缀，内置音源一律拒绝。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use yeban_app::missing_sounds::{self, MissingSound};
use yeban_app::sound_library::{
    self, CatalogPack, InstalledLibrary, SoundRoots, download_percent, format_download_readout,
    format_size,
};

/// 音源库面板的一行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoundRow {
    /// 缺音源工程里的一条轨（只在引导模式出现）。
    Missing(MissingSound),
    /// 已装/内置音源（来自 `scan_installed`）。
    Installed(InstalledLibrary),
    /// 在线目录里尚未安装的包。
    Catalog(CatalogPack),
}

impl SoundRow {
    /// 行类型的中文短名（状态行/判据共用）。
    #[must_use]
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Missing(_) => "缺音源",
            Self::Installed(library)
                if library.id.starts_with(sound_library::BUILTIN_ID_PREFIX) =>
            {
                "内置"
            }
            Self::Installed(_) => "已装",
            Self::Catalog(_) => "可下载",
        }
    }

    /// 稳定 id（缺音源行取包 id，否则轨道名只能作为显示名）。
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Missing(missing) => missing.pack_id.as_deref().unwrap_or(""),
            Self::Installed(library) => &library.id,
            Self::Catalog(pack) => &pack.id,
        }
    }

    /// 界面上的一行文本。
    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::Missing(missing) => {
                let pack = missing
                    .pack_name
                    .clone()
                    .or_else(|| missing.pack_id.clone())
                    .unwrap_or_else(|| "清单里没有".to_owned());
                let suggestions: Vec<&str> = missing
                    .suggestions
                    .iter()
                    .map(|suggestion| suggestion.name.as_str())
                    .collect();
                let hint = if suggestions.is_empty() {
                    String::new()
                } else {
                    format!(" · 建议 {}", suggestions.join(" / "))
                };
                format!(
                    "轨「{}」缺 {} · {} · {}",
                    missing.track_name,
                    missing.kind.label(),
                    pack,
                    missing.path
                ) + &hint
            }
            Self::Installed(library) => format!(
                "{} · {} · {}{}",
                library.name,
                library.id,
                format_size(library.size_bytes),
                if library.deletable {
                    " · y 确认删除"
                } else {
                    ""
                }
            ),
            Self::Catalog(pack) => format!(
                "{} · {} · v{} · {}{}",
                pack.name,
                pack.id,
                pack.version,
                if pack.size_bytes > 0 {
                    format_size(pack.size_bytes)
                } else {
                    "大小未登记".to_owned()
                },
                if pack.sha256.trim().is_empty() {
                    " · 未校验"
                } else {
                    ""
                }
            ),
        }
    }
}

/// 后台安装线程发回的事件。
enum SoundEvent {
    Progress { done: u64, total: Option<u64> },
    Finished(Result<InstalledLibrary, String>),
}

struct SoundJob {
    name: String,
    total: Option<u64>,
    done: u64,
    started: Instant,
    receiver: Receiver<SoundEvent>,
}

impl SoundJob {
    fn readout(&self) -> String {
        let percent = download_percent(self.done, self.total);
        format_download_readout(percent, self.done, self.total, None)
    }
}

/// 音源库面板状态（App 持有）。
pub struct SoundPanel {
    roots: SoundRoots,
    installed: Vec<InstalledLibrary>,
    catalog: Vec<CatalogPack>,
    catalog_error: Option<String>,
    missing: Vec<MissingSound>,
    selected: usize,
    guide: bool,
    status: String,
    pending_delete: Option<String>,
    job: Option<SoundJob>,
}

impl SoundPanel {
    /// 生产根（用户库 + 仓库内置根）。
    #[must_use]
    pub fn production() -> Self {
        Self::with_roots(SoundRoots::production())
    }

    /// 判据/嵌入用的显式根。
    #[must_use]
    pub fn with_roots(roots: SoundRoots) -> Self {
        Self {
            roots,
            installed: Vec::new(),
            catalog: Vec::new(),
            catalog_error: None,
            missing: Vec::new(),
            selected: 0,
            guide: false,
            status: "音源库：尚未扫描".to_owned(),
            pending_delete: None,
            job: None,
        }
    }

    /// 当前根（判据读回）。
    #[must_use]
    pub fn roots(&self) -> &SoundRoots {
        &self.roots
    }

    /// 判据 seam：注入一份目录（生产目录仍只从 `fetch_catalog` 来）。
    #[doc(hidden)]
    pub fn seed_catalog_for_test(&mut self, packs: Vec<CatalogPack>) {
        self.catalog = packs;
        self.catalog_error = None;
        self.clamp_selection();
    }

    /// 当前目录（判据读回）。
    #[must_use]
    pub fn catalog(&self) -> &[CatalogPack] {
        &self.catalog
    }

    /// 换根（只在构造/判据 seam 调用；生产不换）。
    pub fn set_roots(&mut self, roots: SoundRoots) {
        self.roots = roots;
    }

    /// 是否处于缺音源引导模式。
    #[must_use]
    pub fn guide(&self) -> bool {
        self.guide
    }

    /// 当前状态行（下载进度/成功/失败都在这里）。
    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    /// 当前待确认删除的 id。
    #[must_use]
    pub fn pending_delete(&self) -> Option<&str> {
        self.pending_delete.as_deref()
    }

    /// 是否正在后台安装。
    #[must_use]
    pub fn is_downloading(&self) -> bool {
        self.job.is_some()
    }

    /// 当前选中下标。
    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// 行清单：缺音源（若有）→ 已装/内置 → 未安装的目录包。
    ///
    /// 排序口径与 `scan_installed` 一致（内置/用户各自按目录名）；目录按
    /// `name` + `id` 排，防止上游目录顺序抖动导致界面行跳动。
    #[must_use]
    pub fn rows(&self) -> Vec<SoundRow> {
        let mut rows = Vec::new();
        for missing in &self.missing {
            rows.push(SoundRow::Missing(missing.clone()));
        }
        for library in &self.installed {
            rows.push(SoundRow::Installed(library.clone()));
        }
        let installed_user: Vec<&str> = self
            .installed
            .iter()
            .filter(|library| library.id.starts_with(sound_library::USER_ID_PREFIX))
            .map(|library| library.id.as_str())
            .collect();
        let mut catalog = self.catalog.clone();
        catalog.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        for pack in catalog {
            let user_id = format!("{}{}", sound_library::USER_ID_PREFIX, pack.id);
            if installed_user.contains(&user_id.as_str()) {
                continue;
            }
            rows.push(SoundRow::Catalog(pack));
        }
        rows
    }

    /// 重新扫描已装/内置列表（只读，不联网）。
    pub fn refresh_installed(&mut self) {
        self.installed = sound_library::scan_installed(&self.roots);
        self.clamp_selection();
    }

    /// 重新识别缺音源（走 `missing_sounds::collect`，与 GUI 同一入口）。
    pub fn refresh_missing(
        &mut self,
        project: &yeban_model::YebanProjectV1,
        project_dir: Option<&Path>,
    ) {
        self.missing = missing_sounds::collect(project, project_dir);
        self.clamp_selection();
    }

    /// 打开音源库：扫描已装 + 识别缺音源；`online` 为真时再拉在线目录。
    ///
    /// 在线目录失败不清空已装列表，而是把错误原文放进 `status`；这正是
    /// `CatalogError::message` 的显示口径，⛔ 不拿缓存或示例包充数。
    pub fn open(
        &mut self,
        project: &yeban_model::YebanProjectV1,
        project_dir: Option<&Path>,
        online: bool,
        guide: bool,
    ) {
        self.guide = guide;
        self.refresh_installed();
        self.refresh_missing(project, project_dir);
        self.selected = 0;
        self.pending_delete = None;
        if online {
            match sound_library::fetch_catalog() {
                Ok(catalog) => {
                    self.catalog = catalog.packs;
                    self.catalog_error = None;
                }
                Err(error) => {
                    self.catalog.clear();
                    self.catalog_error = Some(error.message());
                }
            }
        }
        self.status = self.summary();
    }

    /// 不联网的缺音源引导（打开工程时自动调用）。
    pub fn open_guidance(
        &mut self,
        project: &yeban_model::YebanProjectV1,
        project_dir: Option<&Path>,
    ) {
        self.open(project, project_dir, false, true);
    }

    fn summary(&self) -> String {
        let mut line = format!(
            "音源库：内置/已装 {} 件 · 可下载 {} 件 · 缺音源 {} 条",
            self.installed.len(),
            self.catalog.len(),
            self.missing.len()
        );
        if let Some(error) = &self.catalog_error {
            line.push_str(&format!(" · 在线目录不可用：{error}"));
        }
        line
    }

    fn clamp_selection(&mut self) {
        let len = self.rows().len();
        self.selected = if len == 0 {
            0
        } else {
            self.selected.min(len - 1)
        };
    }

    /// 面板内上下移动（`j/k` 与计数）。
    pub fn move_selection(&mut self, delta: i32) {
        let len = self.rows().len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected =
            usize::try_from((self.selected as i32 + delta).clamp(0, len as i32 - 1)).unwrap_or(0);
    }

    /// 面板内跳首/尾。
    pub fn select_edge(&mut self, last: bool) {
        let len = self.rows().len();
        self.selected = if last { len.saturating_sub(1) } else { 0 };
    }

    /// 当前行。
    #[must_use]
    pub fn selected_row(&self) -> Option<SoundRow> {
        self.rows().get(self.selected).cloned()
    }

    /// `Enter`：可下载包开始安装；用户库请求删除；缺音源行尝试安装匹配包。
    pub fn activate_selected(&mut self) {
        let Some(row) = self.selected_row() else {
            self.status = "音源库没有可操作的行".to_owned();
            return;
        };
        match row {
            SoundRow::Catalog(pack) => self.install_id(&pack.id),
            SoundRow::Installed(library) if library.deletable => self.request_delete(&library.id),
            SoundRow::Installed(_) => {
                self.status = "内置音源不可卸载（它随仓库分发）".to_owned();
            }
            SoundRow::Missing(missing) => {
                if let Some(pack_id) = missing.pack_id {
                    self.install_id(&pack_id);
                } else {
                    self.status = format!(
                        "轨「{}」的缺音源不在目录里；按乐器大类建议：{}",
                        missing.track_name,
                        missing
                            .suggestions
                            .iter()
                            .map(|suggestion| suggestion.name.as_str())
                            .collect::<Vec<_>>()
                            .join(" / ")
                    );
                }
            }
        }
    }

    /// `:sound install <id>`：从在线目录安装（后台线程）。
    pub fn install_id(&mut self, id: &str) {
        if self.job.is_some() {
            self.status = "已有安装任务在进行；等它结束再发起下一个".to_owned();
            return;
        }
        let Some(pack) = self.catalog.iter().find(|pack| pack.id == id).cloned() else {
            self.status = format!(
                "找不到可下载包 `{id}`；先 :sounds 拉目录，或检查在线目录错误：{}",
                self.catalog_error.as_deref().unwrap_or("（未拉取）")
            );
            return;
        };
        let total = (pack.size_bytes > 0).then_some(pack.size_bytes);
        let roots = self.roots.clone();
        let pack_name = pack.name.clone();
        let (sender, receiver) = mpsc::channel();
        let progress_sender = sender.clone();
        std::thread::spawn(move || {
            let mut progress = |done: u64, total: Option<u64>| {
                let _ = progress_sender.send(SoundEvent::Progress { done, total });
            };
            let result = sound_library::download_pack(&pack, &roots, &mut progress)
                .map_err(|error| error.message());
            let _ = sender.send(SoundEvent::Finished(result));
        });
        self.job = Some(SoundJob {
            name: pack_name.clone(),
            total,
            done: 0,
            started: Instant::now(),
            receiver,
        });
        self.status = format!(
            "下载中：{}（{}）{}",
            pack_name,
            self.job
                .as_ref()
                .map_or_else(String::new, |job| job.readout()),
            total.map_or_else(String::new, |bytes| format!(" · 共 {}", format_size(bytes)))
        );
    }

    /// `:sound install-file <id> <path>`：装一个已下载到本地的归档（离线/审计）。
    ///
    /// 与在线安装后半段**同一条** `install_pack_archive`（验证、解包、落位、标记），
    /// 因此失败同样由它清理临时区，不留半成品。
    pub fn install_archive(
        &mut self,
        id: &str,
        archive: &Path,
    ) -> Result<InstalledLibrary, String> {
        let Some(pack) = self.catalog.iter().find(|pack| pack.id == id).cloned() else {
            let message = format!("找不到目录包 `{id}`");
            self.status = message.clone();
            return Err(message);
        };
        match sound_library::install_pack_archive(&pack, archive, &self.roots) {
            Ok(installed) => {
                self.refresh_installed();
                self.status = format!(
                    "已安装：{} · {} · {}",
                    installed.name,
                    installed.id,
                    format_size(installed.size_bytes)
                );
                Ok(installed)
            }
            Err(error) => {
                let message = error.message();
                self.status = message.clone();
                Err(message)
            }
        }
    }

    /// `:sound delete <id>` / 面板里选中用户库：只登记待确认，不立刻删。
    pub fn request_delete(&mut self, id: &str) {
        if id.starts_with(sound_library::BUILTIN_ID_PREFIX) {
            self.status = "内置音源不可卸载（它随仓库分发）".to_owned();
            return;
        }
        if !self
            .installed
            .iter()
            .any(|library| library.id == id && library.deletable)
        {
            self.status = format!("找不到可卸载的用户音源：{id}");
            return;
        }
        self.pending_delete = Some(id.to_owned());
        self.status = format!("确认卸载 {id}？再按 y 确认，n/Esc 取消");
    }

    /// 确认删除（`y`）。删除成功后立即重扫，列表随之少一行。
    pub fn confirm_delete(&mut self) -> Result<(), String> {
        let Some(id) = self.pending_delete.clone() else {
            self.status = "没有待确认的卸载".to_owned();
            return Err(self.status.clone());
        };
        match sound_library::delete_library(&self.roots, &id) {
            Ok(()) => {
                self.pending_delete = None;
                self.refresh_installed();
                self.status = format!("已卸载：{id}");
                Ok(())
            }
            Err(error) => {
                let message = error.message();
                self.status = message.clone();
                self.pending_delete = None;
                Err(message)
            }
        }
    }

    /// 取消待确认删除。
    pub fn cancel_delete(&mut self) {
        self.pending_delete = None;
        self.status = "已取消卸载".to_owned();
    }

    /// 每跳抽干后台安装进度；返回要写进日志的事件行（成功/失败/阶段完成）。
    pub fn tick(&mut self) -> Vec<String> {
        let mut messages = Vec::new();
        let Some(job) = &mut self.job else {
            return messages;
        };
        loop {
            match job.receiver.try_recv() {
                Ok(SoundEvent::Progress { done, total }) => {
                    job.done = done;
                    job.total = total.or(job.total);
                    self.status = format!(
                        "下载中：{}（{}）· {}",
                        job.name,
                        format_size(job.done),
                        job.readout()
                    );
                }
                Ok(SoundEvent::Finished(result)) => {
                    let name = job.name.clone();
                    let elapsed = job.started.elapsed();
                    self.job = None;
                    match result {
                        Ok(installed) => {
                            self.refresh_installed();
                            self.status = format!(
                                "安装成功：{} · {} · 用时 {:.1}s",
                                installed.name,
                                installed.id,
                                elapsed.as_secs_f64()
                            );
                            messages.push(self.status.clone());
                        }
                        Err(error) => {
                            self.status = format!("安装失败：{name}：{error}");
                            messages.push(self.status.clone());
                        }
                    }
                    return messages;
                }
                Err(TryRecvError::Empty) => return messages,
                Err(TryRecvError::Disconnected) => {
                    self.job = None;
                    self.status = "安装任务异常结束（线程断开），未落任何半成品".to_owned();
                    messages.push(self.status.clone());
                    return messages;
                }
            }
        }
    }

    /// 测试 seam：阻塞等待后台安装结束（生产用 [`Self::tick`]）。
    #[doc(hidden)]
    pub fn wait_for_job(&mut self, timeout: Duration) -> Vec<String> {
        let deadline = Instant::now() + timeout;
        let mut messages = Vec::new();
        while self.job.is_some() && Instant::now() < deadline {
            messages.extend(self.tick());
            std::thread::sleep(Duration::from_millis(10));
        }
        messages
    }

    /// 已装列表（判据读回）。
    #[must_use]
    pub fn installed(&self) -> &[InstalledLibrary] {
        &self.installed
    }

    /// 缺音源列表（判据读回）。
    #[must_use]
    pub fn missing(&self) -> &[MissingSound] {
        &self.missing
    }

    /// 兼容旧调用：根目录里的临时区（判据检查“无半成品”时直接用常量拼）。
    #[must_use]
    pub fn staging_root(&self) -> PathBuf {
        self.roots
            .library_root
            .join(sound_library::STAGING_DIR_NAME)
    }
}
