//! 模块动作、WAV/ALS/MIDI 导出对话、人性化、预设/音色库、鼓组生成与缩放。

#[allow(unused_imports)]
use super::*;

/// 离线渲染/导出重活线程：模态物理建模声部在默认 2 MiB 线程栈上构造会栈溢出，
/// 预检与导出 worker 统一给足 64 MiB 栈（同一口径只定义一次）。
fn spawn_render_worker(
    name: &str,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .stack_size(64 * 1024 * 1024)
        .spawn(work)
}

/// **六个模块入口的接线**：`.slint` 的按钮 → 已经存在的模块实现。
pub fn wire_module_actions(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) -> MidiInState {
    wire_module_actions_with(ui, port, ModulePaths::from_env(), picker)
}

/// 与 [`wire_module_actions`] 相同，但 `export_wav` 的缺省取工程目录
pub fn wire_module_actions_for_project(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    project_dir: Option<&std::path::Path>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) -> MidiInState {
    wire_module_actions_for_project_shared(ui, port, module_paths_for_project(project_dir), picker)
}

/// 生产换工程可复用的模块路径状态（T-FIX-371）。
#[must_use]
pub fn module_paths_for_project(project_dir: Option<&std::path::Path>) -> Rc<RefCell<ModulePaths>> {
    Rc::new(RefCell::new(ModulePaths::from_env_for_project(project_dir)))
}

/// 换工程后原地更新模块路径（T-FIX-371）。
pub fn set_module_project_dir(
    paths: &Rc<RefCell<ModulePaths>>,
    project_dir: Option<&std::path::Path>,
) {
    *paths.borrow_mut() = ModulePaths::from_env_for_project(project_dir);
}

/// 启动清扫：后台线程扫描默认导出目录，清理上次强杀残留的自家导出临时文件；
/// 有清理或删除失败时通过模块提示/错误 toast 响亮披露（删除失败附路径与字节数）。
pub fn spawn_startup_stale_export_temp_sweep(ui: &MainWindow, dir: std::path::PathBuf) {
    let weak = ui.as_weak();
    let lang = current_language();
    let _ = std::thread::Builder::new()
        .name("yeban-stale-export-temp-sweep".to_owned())
        .spawn(move || {
            let sweep = crate::export_wav::sweep_stale_export_temps_in_dir(&dir);
            let lines = crate::export_wav::stale_export_temp_warning_lines(&sweep, lang);
            if lines.is_empty() {
                return;
            }
            let failed = !sweep.failed.is_empty();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                report_notice(&ui, &lines.join(" "), failed);
            });
        });
}

/// **beat 文件导入入口**（T-FIX-2019680）：文件对话框 → 工具面 `yeban_import_beats`
/// → 待审提案（用户再用提案抽屉的「采纳 / 放弃」处置）。
///
/// ⛔ 成功也不写速度图（写的是提案）；坏文件只回一句话（MCP 侧 `message` + `hint`），
/// 规划阶段零写入 ⇒ **工程一位不动**。
pub fn wire_beat_import(
    ui: &MainWindow,
    source: crate::proposals::ProposalSource,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) {
    let weak = ui.as_weak();
    ui.on_import_beats(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let request = crate::file_picker::PickerRequest::open(
            crate::file_picker::PickerTitle::BeatFile.text(),
        )
        .with_extensions(["csv", "json"]);
        let Some(path) = picker.choose_open(&request) else {
            return;
        };
        match source.import_beats(&path) {
            Ok(summary) => crate::host::report_notice(&ui, &summary, false),
            Err(message) => crate::host::report_notice(&ui, &message, true),
        }
    });
}

/// 与 [`wire_module_actions_for_project`] 相同，但复用调用方持有的可变路径状态。
pub fn wire_module_actions_for_project_shared(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    paths: Rc<RefCell<ModulePaths>>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) -> MidiInState {
    wire_module_actions_with_shared(ui, port, paths, None, picker)
}

/// ⭐ T-FIX-469：导出 WAV 工作线程的句柄（`wait_for_pending_export` 用它在判据里做
pub(super) static PENDING_EXPORT_WORKER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(None);

/// ⭐ T-FIX-1163：WAV 导出**在途**标志。与 `PENDING_EXPORT_WORKER`（判据 join 用）分开：
pub(super) static WAV_EXPORT_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// T-FIX-2021014：取消收尾窗口内用户再次点击导出 ⇒ 记为排队，旧 worker
/// 终局后在对话框仍打开时自动重开一次导出，绝不静默吞掉点击。
static WAV_EXPORT_RESTART_QUEUED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 当前 WAV 导出 worker 的取消令牌。与 `WAV_EXPORT_IN_FLIGHT` 同生共死：
pub(super) static WAV_EXPORT_CANCEL: std::sync::Mutex<
    Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
> = std::sync::Mutex::new(None);

/// Generation counter and cancellation token for async export-dialog preflight.
static EXPORT_PREFLIGHT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static EXPORT_PREFLIGHT_CANCEL: std::sync::Mutex<
    Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
> = std::sync::Mutex::new(None);

fn cancel_export_preflight() {
    EXPORT_PREFLIGHT_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut slot) = EXPORT_PREFLIGHT_CANCEL.lock()
        && let Some(token) = slot.take()
    {
        token.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

fn begin_export_preflight() -> (u64, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    cancel_export_preflight();
    let generation = EXPORT_PREFLIGHT_GEN.load(std::sync::atomic::Ordering::SeqCst);
    let token = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Ok(mut slot) = EXPORT_PREFLIGHT_CANCEL.lock() {
        *slot = Some(std::sync::Arc::clone(&token));
    }
    (generation, token)
}

fn export_preflight_is_current(generation: u64) -> bool {
    EXPORT_PREFLIGHT_GEN.load(std::sync::atomic::Ordering::SeqCst) == generation
}

/// T-FIX-2003920：MIDI 导出的**在途**标志（与 `WAV_EXPORT_IN_FLIGHT` 同款口径）。
pub(super) static MIDI_EXPORT_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// MIDI 导出是否正在进行（判据用：终局后必须是 `false`）。
#[must_use]
pub fn midi_export_in_flight() -> bool {
    MIDI_EXPORT_IN_FLIGHT.load(std::sync::atomic::Ordering::SeqCst)
}

/// 判据专用：把 MIDI 在途标志复位（同一进程内多条判据互不影响）。
pub fn reset_midi_export_in_flight_for_test() {
    MIDI_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// 判据专用：模拟一个仍在收手的 WAV 导出 worker（只影响 UI 确认时延判据）。
/// 不启动渲染线程，也不读盘；终局由 `reset_wav_export_in_flight_for_test` 清场。
pub fn arm_wav_export_cancel_for_test() {
    WAV_EXPORT_IN_FLIGHT.store(true, std::sync::atomic::Ordering::SeqCst);
    WAV_EXPORT_RESTART_QUEUED.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut slot) = WAV_EXPORT_CANCEL.lock() {
        *slot = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )));
    }
}

/// 判据专用：清掉 WAV 在途标志、排队重导出标志与取消令牌，避免同进程后续判据受影响。
pub fn reset_wav_export_in_flight_for_test() {
    WAV_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    WAV_EXPORT_RESTART_QUEUED.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut slot) = WAV_EXPORT_CANCEL.lock() {
        *slot = None;
    }
}

/// 取消在途 WAV 导出；返回 `true` = 确实有一个在途 worker 已收到取消。
pub fn cancel_wav_export() -> bool {
    let slot = ok_or_return!(WAV_EXPORT_CANCEL.lock(), false);
    let cancel = some_or_return!(slot.as_ref(), false);
    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    true
}

/// 退出前取消并**等待** WAV worker 收手（join 返回后它不会再写盘）。
pub fn cancel_and_wait_wav_export() {
    let _ = cancel_wav_export();
    let _ = wait_for_pending_export();
}
/// ⭐ T-FIX-2003176：分轨导出**在途**标志（单飞）。
pub(super) static STEMS_EXPORT_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// T-FIX-2020651：最近一次分轨进度快照（worker 写、UI 线程读）。
/// 取消受理 / 终局文案要的 `done/total/current/track_percent` 从这里读；
/// 另带轨内帧计数，UI 线程排空时据此折算整批百分比。
/// 只在离线导出 worker 线程写、UI 事件循环读，⛔ 不在实时音频回调里用。
#[derive(Clone, Debug)]
pub struct StemsProgressSnapshot {
    /// 已完成并落盘的分轨数。
    pub done: usize,
    /// 本批计划导出的分轨总数。
    pub total: usize,
    /// 当前正在渲染的轨名（未进入逐轨渲染时为 `None`）。
    pub current: Option<String>,
    /// 轨内千分比 0..=1000；无轨内采样时为 -1。
    pub track_percent: i32,
    /// 当前轨已完成帧数（未进入逐轨渲染时为 0）。
    pub track_done: u64,
    /// 当前轨需渲染的总帧数（未进入逐轨渲染时为 0）。
    pub track_total: u64,
    /// T-FIX-2021013：本批启动时捕获的未合并提案数（在途状态行披露用）。
    pub pending_proposals: usize,
}

impl StemsProgressSnapshot {
    /// 尚无进度采样时的空快照（0/0、无当前轨、轨内百分比 -1）。
    #[must_use]
    pub fn empty() -> Self {
        Self {
            done: 0,
            total: 0,
            current: None,
            track_percent: -1,
            track_done: 0,
            track_total: 0,
            pending_proposals: 0,
        }
    }
}

pub(super) static LAST_STEMS_PROGRESS: std::sync::Mutex<Option<StemsProgressSnapshot>> =
    std::sync::Mutex::new(None);

/// T-FIX-2020660：本批分轨导出起始时刻（已用/ETA 读数来源）。
pub(super) static STEMS_EXPORT_STARTED: std::sync::Mutex<Option<std::time::Instant>> =
    std::sync::Mutex::new(None);

/// T-FIX-2020651：分轨导出代际。每受理一批导出 +1；worker 投递到 UI 的
/// 进度 tick 与终局都带代际，旧批次的迟到投递在 UI 线程被丢弃。
pub(super) static STEMS_EXPORT_GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// T-FIX-2020651：进度 tick 的合并闸门。渲染每 128 帧就回调一次进度
/// （65s 工程 4 次渲染 ≈ 9.7 万次），worker 逐次投递 `upgrade_in_event_loop`
/// 会把 UI 事件队列灌满：UI 线程淹在过期进度里，终局投递排在数万条之后永远
/// 轮不到（底栏永久停在在途百分比）。改为：同一时刻最多一个进度投递在途，
/// 其它采样只覆盖最新快照；在途投递被排空时读最新快照，一次刷新到位。
pub(super) static STEMS_PROGRESS_TICK_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// T-FIX-2020651：worker 向 UI 投递进度 tick 的累计次数（判据/观测）。
/// 合并闸门生效时，长工程（近十万次渲染块回调）也只在每个 UI 排空周期投一条；
/// 旧实现逐块投递，65s 工程单批约 9.7 万条。
pub(super) static STEMS_PROGRESS_TICK_POSTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// T-FIX-2020651：分轨导出终局载荷（worker 写、UI 线程排空）。
pub(super) struct StemsExportOutcome {
    pub(super) generation: u64,
    pub(super) lang: crate::cli::Language,
    pub(super) result:
        Result<crate::export_stems::ExportStemsReport, crate::export_stems::ExportStemsError>,
    pub(super) out_dir: std::path::PathBuf,
    pub(super) started: std::time::Instant,
    pub(super) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub(super) static STEMS_EXPORT_OUTCOME: std::sync::Mutex<Option<StemsExportOutcome>> =
    std::sync::Mutex::new(None);

/// ⭐ T-FIX-2003176：在途分轨导出的取消令牌。与在途标志分开：
pub(super) static STEMS_EXPORT_CANCEL: std::sync::Mutex<
    Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
> = std::sync::Mutex::new(None);

/// ⭐ T-FIX-2003176：分轨导出专用 worker 句柄。⛔ 不与 WAV 共用一个槽：
/// T-FIX-2016192：覆盖确认只对“确切目录＋确切文件集”单次有效。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StemsOverwriteAuth {
    pub(super) dir: std::path::PathBuf,
    pub(super) files: Vec<std::path::PathBuf>,
}

#[derive(Default)]
pub(super) struct StemsOverwriteGate {
    pub(super) pending: Option<StemsOverwriteAuth>,
    pub(super) authorized: Option<StemsOverwriteAuth>,
}

impl StemsOverwriteGate {
    pub(super) const fn new() -> Self {
        Self {
            pending: None,
            authorized: None,
        }
    }

    /// 目录或文件集变化 ⇒ 旧确认自动失效并重新挂起待确认。
    /// 返回 `Ok(())` 表示可写；`Err(files)` 表示必须先确认这批文件。
    pub(super) fn request(
        &mut self,
        dir: &std::path::Path,
        files: Vec<std::path::PathBuf>,
    ) -> Result<(), Vec<std::path::PathBuf>> {
        if files.is_empty() {
            self.authorized = None;
            self.pending = None;
            return Ok(());
        }
        let matches = self
            .authorized
            .as_ref()
            .is_some_and(|auth| auth.dir == dir && auth.files == files);
        if matches {
            self.authorized = None;
            self.pending = None;
            return Ok(());
        }
        self.authorized = None;
        self.pending = Some(StemsOverwriteAuth {
            dir: dir.to_path_buf(),
            files: files.clone(),
        });
        Err(files)
    }

    pub(super) fn confirm(&mut self) {
        self.authorized = self.pending.take();
    }

    /// 已确认的目录：确认后凭此直接续跑，不再弹目录 picker。
    pub(super) fn authorized_dir(&self) -> Option<std::path::PathBuf> {
        self.authorized.as_ref().map(|auth| auth.dir.clone())
    }

    pub(super) fn cancel(&mut self) {
        self.pending = None;
        self.authorized = None;
    }
}

pub(super) static STEMS_OVERWRITE_GATE: std::sync::Mutex<StemsOverwriteGate> =
    std::sync::Mutex::new(StemsOverwriteGate::new());

pub(super) static STEMS_EXPORT_WORKER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(None);

/// T-FIX-2005079：最近一次分轨落点冲突的输出目录（「打开分轨输出目录」的读点）。
pub(super) static STEMS_CONFLICT_DIR: std::sync::Mutex<Option<std::path::PathBuf>> =
    std::sync::Mutex::new(None);

/// WAV 导出是否正在进行（判据用：终局后必须是 `false`，否则第二次点击会被拒绝）。
#[must_use]
pub fn wav_export_in_flight() -> bool {
    WAV_EXPORT_IN_FLIGHT.load(std::sync::atomic::Ordering::SeqCst)
}

/// join 最近一次 `export-wav` 的工作线程；返回 `true` = 这一次确实等到一个刚结束的导出。
pub fn wait_for_pending_export() -> bool {
    let wav = PENDING_EXPORT_WORKER
        .lock()
        .ok()
        .and_then(|mut worker| worker.take());
    let stems = STEMS_EXPORT_WORKER
        .lock()
        .ok()
        .and_then(|mut worker| worker.take());
    let mut joined = false;
    if let Some(handle) = wav {
        joined = handle.join().is_ok();
    }
    if let Some(handle) = stems {
        joined = handle.join().is_ok() || joined;
    }
    joined
}

/// T-FIX-2003176：分轨导出是否在途（判据 / 单飞检查）。
#[must_use]
pub fn stems_export_in_flight() -> bool {
    STEMS_EXPORT_IN_FLIGHT.load(std::sync::atomic::Ordering::SeqCst)
}

/// 同步刷新顶栏分轨按钮的"导出中"态（STOP / 取消）。
pub(super) fn set_export_stems_exporting(ui: &MainWindow, exporting: bool) {
    ui.set_export_stems_exporting(exporting);
}

/// T-FIX-2016184：同步刷新两个取消按钮的"取消受理中"置灰态。
pub(super) fn set_export_stems_cancelling(ui: &MainWindow, cancelling: bool) {
    ui.set_export_stems_cancelling(cancelling);
}

/// T-FIX-2016184：读最近一次分轨进度快照（无快照时 0/0/无当前轨）。
pub(super) fn last_stems_progress() -> StemsProgressSnapshot {
    LAST_STEMS_PROGRESS
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or_else(StemsProgressSnapshot::empty)
}

/// 判据/观测：读最近一次分轨进度快照（没有快照时为 0/0/无当前轨）。
#[must_use]
pub fn stems_progress_snapshot() -> StemsProgressSnapshot {
    last_stems_progress()
}

/// 判据/观测：worker 向 UI 投递分轨进度 tick 的累计次数（本批）。
#[must_use]
pub fn stems_progress_tick_posts() -> usize {
    STEMS_PROGRESS_TICK_POSTS.load(std::sync::atomic::Ordering::SeqCst)
}

/// T-FIX-2020651：开始一批分轨导出。推进代际，清掉上一批的进度快照、合并闸门
/// 与未排空终局，返回本批代际号。调用方已拿到单飞标志之后才可调用。
pub(super) fn begin_stems_export_generation() -> u64 {
    let generation = STEMS_EXPORT_GENERATION
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        .wrapping_add(1);
    STEMS_PROGRESS_TICK_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    STEMS_PROGRESS_TICK_POSTS.store(0, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut slot) = LAST_STEMS_PROGRESS.lock() {
        *slot = None;
    }
    if let Ok(mut slot) = STEMS_EXPORT_OUTCOME.lock() {
        *slot = None;
    }
    if let Ok(mut slot) = STEMS_EXPORT_STARTED.lock() {
        *slot = Some(std::time::Instant::now());
    }
    generation
}

/// T-FIX-2020651：把合并后的最新进度快照刷到常驻状态行（只在 UI 线程调用）。
/// 取消已受理（`export-stems-cancelling`）或导出已收口（`export-stems-exporting=false`）
/// 时**不写**——已排队 / 迟到的进度 tick 不得把「正在取消…」或终局回执回退成在途进度。
/// 返回 `true` = 本次确实刷新了进度文本。
pub fn apply_pending_stems_progress(ui: &MainWindow) -> bool {
    if !ui.get_export_stems_exporting() || ui.get_export_stems_cancelling() {
        return false;
    }
    let snapshot = some_or_return!(last_stems_progress_opt(), false);
    let lang = current_language();
    let text = crate::open::append_export_pending_warning(
        &stems_progress_text_with_track(
            lang,
            snapshot.done,
            snapshot.total,
            snapshot.current.as_deref(),
        ),
        snapshot.pending_proposals,
        lang,
    );
    let elapsed = STEMS_EXPORT_STARTED
        .lock()
        .ok()
        .and_then(|slot| *slot)
        .map(|started| started.elapsed());
    report_stems_progress_with_track(
        ui,
        &text,
        snapshot.done,
        snapshot.total,
        snapshot.track_done,
        snapshot.track_total,
        snapshot.current.is_some(),
        elapsed,
    );
    true
}

fn last_stems_progress_opt() -> Option<StemsProgressSnapshot> {
    LAST_STEMS_PROGRESS
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
}

/// T-FIX-2020651：在 UI 线程排空最近一次分轨导出终局（成功 / 取消 / 失败）：
/// 落回执、toast 与按钮状态，释放单飞标志与取消令牌。幂等：没有待排空终局、
/// 或旧批次的迟到终局（代际不符）返回 `false` 且不动界面。
pub fn apply_stems_export_outcome(ui: &MainWindow) -> bool {
    let Some(outcome) = STEMS_EXPORT_OUTCOME
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    else {
        return false;
    };
    if outcome.generation != STEMS_EXPORT_GENERATION.load(std::sync::atomic::Ordering::SeqCst) {
        // 旧批次的迟到终局：单飞标志与界面已被新批次接管，⛔ 不许收口新批次。
        return false;
    }
    let StemsExportOutcome {
        lang,
        result,
        out_dir: out_for_msg,
        started,
        cancel: cancel_cleanup,
        ..
    } = outcome;
    match result {
        Ok(report) => {
            let fields = stems_export_receipt_fields(&report, &out_for_msg);
            let receipt = module_receipt("export-stems", &fields);
            apply_module_receipt(ui, &receipt, true);
            module_trace("export-stems", started, &receipt);
            if report.cancelled {
                let cancelled_line = stems_cancelled_message(
                    lang,
                    report.stems.len(),
                    report.missing_tracks.len(),
                    &out_for_msg,
                );
                // T-FIX-2016751：取消终局必须能区分“渲染已开始、到第几轨”与
                // “尚未开始渲染”，空目录不再两义。
                let progress = last_stems_progress();
                let cancelled_line = if progress.current.is_some() {
                    let reached = progress.done.saturating_add(1).min(progress.total);
                    let track = progress
                        .current
                        .as_deref()
                        .map(|name| format!(" · {name}"))
                        .unwrap_or_default();
                    format!(
                        "{cancelled_line} · 已到第 {reached}/{} 轨{track}",
                        progress.total
                    )
                } else {
                    format!("{cancelled_line} · 尚未开始渲染，未生成文件")
                };
                let pending_count = report
                    .pending_disclosure
                    .as_ref()
                    .map_or(0, |pending| pending.count);
                let cancelled_line = crate::open::append_export_pending_warning(
                    &cancelled_line,
                    pending_count,
                    lang,
                );
                crate::toast::notify(ui, cancelled_line.clone(), false);
                // T-FIX-2015912：取消后常驻状态行也要明写“已取消”，否则仍保留
                // 最后一条在途进度文本。
                ui.set_module_status_text(cancelled_line.into());
            } else {
                report_stems_export_success(ui, lang, &report, &out_for_msg);
            }
            ui.set_module_receipt_open_folder_visible(!report.cancelled);
        }
        Err(err) => {
            ui.set_module_receipt_open_folder_visible(false);
            if let Some(details) = err.conflict_details() {
                let first = details.paths.first().map_or("", String::as_str).to_owned();
                let human = stems_conflict_message(lang, &first, details.count, &out_for_msg);
                let human_with_paths = if details.count > 1 {
                    format!("{human}\n{}", details.paths.join("\n"))
                } else {
                    human.clone()
                };
                let fields =
                    stems_conflict_receipt_fields(&details, &out_for_msg, err.code(), &human);
                let receipt = module_receipt("export-stems", &fields);
                apply_module_receipt(ui, &receipt, false);
                ui.set_module_status_text(human_with_paths.into());
                crate::toast::notify(ui, human.clone(), true);
                ui.set_show_floating_toast(true);
                ui.set_toast_action_visible(true);
                ui.set_toast_action_label(stems_open_dir_action_label(lang).into());
                ui.set_toast_action_opens_stems_dir(true);
                if let Ok(mut slot) = STEMS_CONFLICT_DIR.lock() {
                    *slot = Some(out_for_msg.clone());
                }
                eprintln!("[yeban-app] {receipt}\n  {human}");
            } else {
                ui.set_toast_action_opens_stems_dir(false);
                let human = stems_failure_message(lang, &err.reason());
                report_module_failure(
                    ui,
                    "export-stems",
                    "stems-render-failed",
                    &human,
                    Some(&err.to_string()),
                );
            }
        }
    }
    set_export_stems_exporting(ui, false);
    // T-FIX-2016184：终局（成功/取消/失败）一律清掉取消受理态。
    set_export_stems_cancelling(ui, false);
    // T-FIX-2015912：终局（成功/取消/失败）一律藏起分轨进度条。
    ui.set_module_status_progress(-1);
    STEMS_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut slot) = STEMS_EXPORT_CANCEL.lock()
        && slot
            .as_ref()
            .is_some_and(|token| std::sync::Arc::ptr_eq(token, &cancel_cleanup))
    {
        *slot = None;
    }
    // T-FIX-2020617：分轨导出终局后，若有等待中的关闭请求按最新状态续跑。
    notify_close_busy_finished(ui);
    true
}

/// 只置取消令牌，不 join；返回 `true` = 当前确有在途批次受理了取消。
pub fn cancel_stems_export() -> bool {
    if !stems_export_in_flight() {
        return false;
    }
    if let Ok(slot) = STEMS_EXPORT_CANCEL.lock()
        && let Some(token) = slot.as_ref()
    {
        token.store(true, std::sync::atomic::Ordering::SeqCst);
        // T-FIX-2016184：受理即置灰——重复点击由 Slint 侧拦截，不再重复发指令。
        return true;
    }
    false
}

/// 退出 / 取消入口：置令牌后 join 本批 worker，并兜底清在途标志与令牌。
pub fn cancel_and_wait_stems_export() -> bool {
    let cancelled = cancel_stems_export();
    let handle = STEMS_EXPORT_WORKER
        .lock()
        .ok()
        .and_then(|mut worker| worker.take());
    let joined = handle.is_some_and(|handle| handle.join().is_ok());
    STEMS_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    // T-FIX-2016184：终局清掉取消受理态（下一次导出重新开始）。
    if let Ok(mut slot) = STEMS_EXPORT_CANCEL.lock() {
        *slot = None;
    }
    cancelled || joined
}

/// ⭐ T-FIX-2004540：后台 `load-sfz` 工作线程的跨线程结果载荷。
pub(super) struct LoadSfzResult {
    pub(super) started: std::time::Instant,
    pub(super) loaded: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        std::path::PathBuf,
    )>,
    pub(super) receipt: String,
    pub(super) ok: bool,
    pub(super) sample_warning: Option<String>,
    /// ⭐ T-FIX-2016177：用户取消而非失败——排空时不绑定、不报失败。
    pub(super) cancelled: bool,
}

/// SFZ 装载的终态口径：回执 `outcome=` 字段的**唯一**来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SfzLoadOutcome {
    /// 装载进行中（回执 `outcome=pending`，人话「装载音源 加载中…」）。
    Pending,
    /// 装载完成且乐器已落槽（回执 `outcome=ok`）。
    Ok,
    /// 装载失败（回执 `outcome=error`，原因见回执 `message=`）。
    Error,
}

impl SfzLoadOutcome {
    /// 回执里的 token（`pending` / `ok` / `error`）。
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ok => "ok",
            Self::Error => "error",
        }
    }
}

/// SFZ 装载的状态机快照（可查询、可断言；[`SfzLoadSlot`] 的只读视图）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SfzLoadState {
    /// 没有装载在途，也没有待排空的结果。
    Idle,
    /// 工作线程正在解析的 SFZ。
    Loading {
        /// 正在解析的 SFZ 文件路径。
        path: std::path::PathBuf,
    },
    /// 工作线程已完成，结果在槽里等 UI 线程排空。
    Ready {
        /// 工作线程的终态。
        outcome: SfzLoadOutcome,
    },
}

/// SFZ 装载的唯一共享槽：状态机 ＋ 待排空结果 ＋ 工作线程句柄。
pub(super) struct SfzLoadSlot {
    pub(super) state: SfzLoadState,
    pub(super) result: Option<LoadSfzResult>,
    pub(super) worker: Option<std::thread::JoinHandle<()>>,
    /// 音色菜单发起装载时要绑定的轨（发起时聚焦轨，装载期间切轨不改）。
    /// 只在装载成功排空时消费；失败/取消/缺文件时清掉，绝不串到下一次装载。
    pub(super) pending_bind_track: Option<yeban_model::EntityId>,
    /// ⭐ T-FIX-2016177：代际计数器——`try_begin` 与 `request_cancel`
    /// 都推进它；工作线程持有的代际过期即停。
    pub(super) cancel_counter: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// 本次装载的代际期望值（`try_begin` 时记下计数器新值）。
    pub(super) generation: u64,
    /// ⭐ T-FIX-2016177：最新进度快照（工作线程写、UI 线程读）。
    pub(super) progress: std::sync::Arc<std::sync::Mutex<crate::sfz_load::SfzLoadProgress>>,
}

impl SfzLoadSlot {
    /// 空槽（`Idle`，无结果、无句柄）。
    #[must_use]
    pub(super) fn new() -> Self {
        Self {
            state: SfzLoadState::Idle,
            result: None,
            worker: None,
            pending_bind_track: None,
            cancel_counter: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            generation: 0,
            progress: std::sync::Arc::new(std::sync::Mutex::new(
                crate::sfz_load::SfzLoadProgress::default(),
            )),
        }
    }

    /// 当前状态的快照。
    #[must_use]
    pub(super) fn snapshot(&self) -> SfzLoadState {
        self.state.clone()
    }

    /// 是否在途：`Loading` 或 `Ready` 都算在途。
    #[must_use]
    pub(super) fn in_flight(&self) -> bool {
        !matches!(self.state, SfzLoadState::Idle)
    }

    /// 是否有已完成待排空的结果。
    #[must_use]
    pub(super) fn has_result(&self) -> bool {
        self.result.is_some()
    }

    /// 尝试开始一次装载：只有 `Idle` 能进 `Loading`；在途或待排空时
    pub(super) fn try_begin(&mut self, path: std::path::PathBuf) -> bool {
        if !matches!(self.state, SfzLoadState::Idle) {
            return false;
        }
        // ⭐ T-FIX-2016177：新代际（旧代际的工作线程若还在跑，下一份样本
        // 前即停）；进度清零，上一轮的份数不得串进来。
        self.generation = self
            .cancel_counter
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .wrapping_add(1);
        if let Ok(mut progress) = self.progress.lock() {
            *progress = crate::sfz_load::SfzLoadProgress::default();
        }
        self.state = SfzLoadState::Loading { path };
        true
    }

    /// 本次装载的代际令牌（工作线程持有；`request_cancel` 推进计数器即
    /// 作废它）。只在 `Loading` 时有效，调用方须在 `try_begin` 成功后取。
    #[must_use]
    pub(super) fn generation(&self) -> crate::sfz_load::SfzLoadGeneration {
        crate::sfz_load::SfzLoadGeneration::new(
            std::sync::Arc::clone(&self.cancel_counter),
            self.generation,
        )
    }

    /// 用户点了「取消装载」：推进代际计数器，工作线程在下一份样本前停下；
    /// 不在 `Loading` 时静默无操作（按钮只在装载中可见，本分支防误触）。
    pub(super) fn request_cancel(&self) {
        if matches!(self.state, SfzLoadState::Loading { .. }) {
            self.cancel_counter
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// 写一格进度（工作线程调；UI 线程读快照）。
    pub(super) fn set_progress(&self, progress: crate::sfz_load::SfzLoadProgress) {
        if let Ok(mut slot) = self.progress.lock() {
            *slot = progress;
        }
    }

    /// 当前进度快照（UI 线程读；锁坏时返回空快照，不谎报数字）。
    #[must_use]
    pub(super) fn progress_snapshot(&self) -> crate::sfz_load::SfzLoadProgress {
        self.progress
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    /// 工作线程完成时存入结果，状态 → `Ready`（终态由结果的 `ok` 决定）。
    pub(super) fn finish(&mut self, result: LoadSfzResult) {
        let outcome = if result.ok {
            SfzLoadOutcome::Ok
        } else {
            SfzLoadOutcome::Error
        };
        self.result = Some(result);
        self.state = SfzLoadState::Ready { outcome };
    }

    /// UI 线程取走待排空结果；取走后状态 → `Idle`。
    pub(super) fn take_result(&mut self) -> Option<LoadSfzResult> {
        let taken = self.result.take();
        if taken.is_some() {
            self.state = SfzLoadState::Idle;
        }
        taken
    }

    /// 取走工作线程句柄（供确定性 join）；不改变状态。
    pub(super) fn take_worker(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.worker.take()
    }

    /// 登记工作线程句柄。
    pub(super) fn store_worker(&mut self, handle: std::thread::JoinHandle<()>) {
        self.worker = Some(handle);
    }

    /// 登记「装载成功后绑定到此轨」。只有 `Idle` 能登记：在途装载的绑定目标
    /// 不许被后来者覆盖（后来者会收到 busy 响亮拒绝，本次登记返回 `false`）。
    pub(super) fn request_bind_on_load(&mut self, track: yeban_model::EntityId) -> bool {
        if !matches!(self.state, SfzLoadState::Idle) {
            return false;
        }
        self.pending_bind_track = Some(track);
        true
    }

    /// 取走待绑定轨（排空时调用，无论成败都取走，失败不留残账）。
    pub(super) fn take_pending_bind_track(&mut self) -> Option<yeban_model::EntityId> {
        self.pending_bind_track.take()
    }

    /// 清掉待绑定轨（缺文件等装载根本没开始时调用）。
    /// 只在 `Idle` 时清：在途装载期间源文件消失再 invoke，不得清掉在途目标，
    /// 否则装载成功后静默不绑。
    pub(super) fn clear_pending_bind_track(&mut self) {
        if matches!(self.state, SfzLoadState::Idle) {
            self.pending_bind_track = None;
        }
    }
}

/// ⭐ T-FIX-2016177：工作线程向 UI 线程投递装载进度的最小间隔（100ms；
/// 解码本身不被节流，只节流跨线程投递，6000 样本也不至于刷爆事件循环）。
pub(super) const PROGRESS_PUSH_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(100);

/// ⭐ T-FIX-2016177：用户取消装载的回执（`outcome=cancelled`；
/// `humanize_module_receipt` 渲染为「装载音源 已取消（未做改动）」，
/// 排空时不绑定、不改原音色、不报失败）。
pub(super) fn cancelled_load_sfz_receipt(source: &std::path::Path) -> String {
    module_receipt(
        "load-sfz",
        &[
            "outcome=cancelled".to_owned(),
            format!("path={}", source.display()),
            "error=cancelled".to_owned(),
            "message=\"用户取消了 SFZ 装载\"".to_owned(),
        ],
    )
}

/// ⭐ T-FIX-2016177：把槽里的 SFZ 装载进度写到模块回执横幅（工作线程节流后
/// 经 `load-sfz-progress-requested` 投递；harness 里可直接 invoke）。
/// 用户已收起提示（`module-status-text` 为空）时不重现横幅——收起是明确
/// 手势；完成／取消排空时回执仍会正常出现。
pub(super) fn apply_sfz_load_progress(ui: &MainWindow) {
    if !matches!(sfz_load_state(), SfzLoadState::Loading { .. }) {
        return;
    }
    let progress = sfz_load_progress();
    if progress.total == 0 {
        return;
    }
    if ui.get_module_status_text().is_empty() {
        return;
    }
    let lang = current_language();
    let text = crate::l9!(lang;
        format!("装载音源 {}/{}（{}%）· 当前：{}", progress.decoded, progress.total, progress.percent(), progress.current_file);
        format!("Loading sound source {}/{} ({}%) · Now: {}", progress.decoded, progress.total, progress.percent(), progress.current_file);
        format!("Chargement de la source sonore {}/{} ({} %) · En cours : {}", progress.decoded, progress.total, progress.percent(), progress.current_file);
        format!("Cargando fuente de sonido {}/{} ({} %) · Ahora: {}", progress.decoded, progress.total, progress.percent(), progress.current_file);
        format!("Carregando fonte sonora {}/{} ({} %) · Agora: {}", progress.decoded, progress.total, progress.percent(), progress.current_file);
        format!("音源を読み込み中 {}/{}（{}%）· 現在：{}", progress.decoded, progress.total, progress.percent(), progress.current_file);
        format!("음원 로딩 중 {}/{} ({}%) · 현재: {}", progress.decoded, progress.total, progress.percent(), progress.current_file);
        format!("Загрузка источника звука {}/{} ({} %) · Сейчас: {}", progress.decoded, progress.total, progress.percent(), progress.current_file);
        format!("Klangquelle wird geladen {}/{} ({} %) · Aktuell: {}", progress.decoded, progress.total, progress.percent(), progress.current_file)
    );
    ui.set_module_status_text(text.into());
    ui.set_module_status_progress(i32::try_from(progress.percent()).unwrap_or(100));
}

/// 排空裁决（纯函数，可判据）：只有装载成功且乐器落槽时才绑定发起轨；
/// 失败/取消一律不绑（原绑定保持不变）。
pub(super) fn sfz_bind_on_drain(
    pending: Option<yeban_model::EntityId>,
    ok: bool,
    loaded_path: Option<&std::path::Path>,
) -> Option<(yeban_model::EntityId, std::path::PathBuf)> {
    match (pending, ok, loaded_path) {
        (Some(track), true, Some(path)) => Some((track, path.to_path_buf())),
        _ => None,
    }
}

#[cfg(test)]
mod sfz_bind_on_load_tests {
    use super::{LoadSfzResult, SfzLoadSlot, sfz_bind_on_drain};
    use std::path::Path;

    /// 红→绿判据（T-FIX-2016178）：音色菜单装载成功才绑定发起轨，
    /// 失败不绑、无登记不绑；登记不许覆盖在途装载的目标。
    #[test]
    fn menu_load_binds_initiating_track_only_on_success() {
        let track = yeban_model::EntityId::new();
        let path = Path::new("/tmp/menu.sfz");
        assert_eq!(
            sfz_bind_on_drain(Some(track), true, Some(path)),
            Some((track, path.to_path_buf())),
            "装载成功须绑定发起轨"
        );
        assert_eq!(
            sfz_bind_on_drain(Some(track), false, Some(path)),
            None,
            "装载失败不许绑定，原绑定保持不变"
        );
        assert_eq!(
            sfz_bind_on_drain(Some(track), true, None),
            None,
            "乐器未落槽不许绑定"
        );
        assert_eq!(
            sfz_bind_on_drain(None, true, Some(path)),
            None,
            "非音色菜单发起的装载不许擅自绑定"
        );
    }

    #[test]
    fn pending_bind_track_lifecycle() {
        let track = yeban_model::EntityId::new();
        let other = yeban_model::EntityId::new();
        let mut slot = SfzLoadSlot::new();
        assert!(slot.request_bind_on_load(track), "空闲时登记应成功");
        assert!(slot.try_begin("/tmp/menu.sfz".into()), "登记后装载应能开始");
        assert!(
            !slot.request_bind_on_load(other),
            "在途装载的绑定目标不许被覆盖"
        );
        assert_eq!(
            slot.take_pending_bind_track(),
            Some(track),
            "排空取走的须是发起轨，不是后来者"
        );
        assert_eq!(slot.take_pending_bind_track(), None, "取走后不留残账");
        // 缺文件清 pending 只许在 Idle：在途时清不得抹掉在途目标。
        let mut busy = SfzLoadSlot::new();
        assert!(busy.request_bind_on_load(track));
        assert!(busy.try_begin("/tmp/menu.sfz".into()));
        busy.clear_pending_bind_track();
        assert_eq!(
            busy.take_pending_bind_track(),
            Some(track),
            "在途装载的目标不许被缺文件分支清掉"
        );
        let mut idle = SfzLoadSlot::new();
        assert!(idle.request_bind_on_load(track));
        idle.clear_pending_bind_track();
        assert_eq!(
            idle.take_pending_bind_track(),
            None,
            "Idle 时缺文件须清掉待绑定轨"
        );
    }

    #[test]
    fn cancel_generation_invalidates_in_flight_load() {
        let mut slot = SfzLoadSlot::new();
        assert!(slot.try_begin("/tmp/menu.sfz".into()), "空闲时装载应能开始");
        let generation = slot.generation();
        assert!(!generation.is_cancelled(), "刚开始的代际不得已取消");
        slot.request_cancel();
        assert!(
            generation.is_cancelled(),
            "取消后在途代际须过期，工作线程下一份样本前须停"
        );
        assert!(
            !slot.try_begin("/tmp/other.sfz".into()),
            "在途装载未排空前不得再开始（busy 口径不变）"
        );
        // 排空后新代际干净：取消不得串到下一次装载。
        slot.finish(LoadSfzResult {
            started: std::time::Instant::now(),
            loaded: None,
            receipt: String::new(),
            ok: false,
            sample_warning: None,
            cancelled: true,
        });
        let _ = slot.take_result();
        assert!(slot.try_begin("/tmp/other.sfz".into()), "排空后应能再装载");
        assert!(
            !slot.generation().is_cancelled(),
            "新装载的代际不得继承上一轮的取消"
        );
    }

    #[test]
    fn cancel_is_noop_when_idle() {
        let slot = SfzLoadSlot::new();
        slot.request_cancel();
        assert!(
            !slot.generation().is_cancelled(),
            "Idle 时取消不得污染下一轮的代际"
        );
    }

    #[test]
    fn progress_snapshot_roundtrip() {
        let slot = SfzLoadSlot::new();
        assert_eq!(
            slot.progress_snapshot(),
            crate::sfz_load::SfzLoadProgress::default(),
            "开始前进度须为空快照"
        );
        slot.set_progress(crate::sfz_load::SfzLoadProgress {
            decoded: 12,
            total: 6000,
            current_file: "s0012.wav".to_owned(),
        });
        let snapshot = slot.progress_snapshot();
        assert_eq!((snapshot.decoded, snapshot.total), (12, 6000));
        assert_eq!(snapshot.current_file, "s0012.wav");
        assert_eq!(snapshot.percent(), 0, "12/6000 不足 1%，向下取整为 0");
    }
}

/// 登记「下一次 SFZ 装载成功后绑定到此轨」（音色菜单入口用）。
/// 返回 `false` 表示已有装载在途，本次不登记（装载入口会响亮报 busy）。
pub(super) fn request_sfz_bind_on_load(track: yeban_model::EntityId) -> bool {
    SFZ_LOAD_SLOT
        .lock()
        .map(|mut slot| slot.request_bind_on_load(track))
        .unwrap_or(false)
}

impl Default for SfzLoadSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// 后台 `load-sfz` 的唯一共享槽（见 [`SfzLoadSlot`]）。
/// ⭐ T-FIX-2016177：槽内含 `Arc`，不再是 `const` 可构造，改走 `LazyLock`。
pub(super) static SFZ_LOAD_SLOT: std::sync::LazyLock<std::sync::Mutex<SfzLoadSlot>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(SfzLoadSlot::new()));

/// `load-sfz` 后台装载是否正在进行（在途或等待 UI 排空）。
#[must_use]
pub fn load_sfz_in_flight() -> bool {
    SFZ_LOAD_SLOT
        .lock()
        .map(|slot| slot.in_flight())
        .unwrap_or(false)
}

/// 当前 SFZ 装载状态的快照（`Idle` / `Loading` / `Ready`）。
#[must_use]
pub fn sfz_load_state() -> SfzLoadState {
    SFZ_LOAD_SLOT
        .lock()
        .map(|slot| slot.snapshot())
        .unwrap_or(SfzLoadState::Idle)
}

/// ⭐ T-FIX-2016177：请求取消正在进行的 SFZ 装载（「取消装载」按钮用；
/// 无在途装载时静默无操作——按钮只在装载中可见）。
pub fn request_sfz_load_cancel() {
    if let Ok(slot) = SFZ_LOAD_SLOT.lock() {
        slot.request_cancel();
    }
}

/// ⭐ T-FIX-2016177：当前 SFZ 装载的进度快照（UI 线程读；锁坏时返回空快照）。
#[must_use]
pub fn sfz_load_progress() -> crate::sfz_load::SfzLoadProgress {
    SFZ_LOAD_SLOT
        .lock()
        .map(|slot| slot.progress_snapshot())
        .unwrap_or_default()
}

/// ⭐ T-FIX-2016177：写一格 SFZ 装载进度（工作线程调；UI 线程读快照）。
pub(super) fn set_sfz_load_progress(progress: crate::sfz_load::SfzLoadProgress) {
    if let Ok(slot) = SFZ_LOAD_SLOT.lock() {
        slot.set_progress(progress);
    }
}

/// 确定性等待最近一次后台 `load-sfz` 工作线程完成；返回 `true` 表示确实 join 到一个工作线程。
pub fn wait_for_pending_load_sfz() -> bool {
    let handle = SFZ_LOAD_SLOT
        .lock()
        .ok()
        .and_then(|mut slot| slot.take_worker());
    handle.is_some_and(|handle| handle.join().is_ok())
}

/// 在 UI 线程上确定性排空最近一次已完成的后台 `load-sfz` 结果。
pub fn drain_pending_load_sfz(ui: &MainWindow) -> bool {
    let has_result = SFZ_LOAD_SLOT
        .lock()
        .ok()
        .is_some_and(|slot| slot.has_result());
    if !has_result {
        return false;
    }
    ui.invoke_load_sfz_drain_requested();
    true
}

/// 与 [`wire_module_actions`] 相同，但路径／参数由调用方**显式**给出（判据用）。
pub fn wire_module_actions_with(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    paths: ModulePaths,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) -> MidiInState {
    wire_module_actions_with_capture(ui, port, paths, None, picker)
}

/// 人性化 / 量化对话框的文本解析（与 MCP `humanizeClip` / `quantizeClip` 同一口径）。
pub(super) fn parse_humanize_u64(text: &str, label: &str) -> Result<u64, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(format!("{label}不能为空"));
    }
    trimmed
        .parse::<u64>()
        .map_err(|_| format!("{label}不是有效的非负整数：{trimmed}"))
}

/// 卷帘音符选区 → 两只 op 构造器的选区参数（T-FIX-206）。
pub(super) fn selected_note_ids_for_ops(
    ui: &MainWindow,
) -> Option<std::collections::BTreeSet<EntityId>> {
    use std::collections::BTreeSet;
    let ids: BTreeSet<EntityId> = ui
        .get_selected_ulids()
        .iter()
        .filter_map(|raw| raw.parse::<EntityId>().ok())
        .collect();
    if ids.is_empty() { None } else { Some(ids) }
}

/// 一批 op 实际改动的音符数（T-FIX-1128：成功回执的颗数）。
pub(super) fn affected_note_count(ops: &[yeban_model::ops::Op]) -> usize {
    use std::collections::BTreeSet;
    use yeban_model::ops::Op;
    let mut ids = BTreeSet::new();
    for op in ops {
        let (note_id, changed) = match op {
            Op::SetNoteTiming {
                note_id,
                old_start_tick,
                old_duration_ticks,
                new_start_tick,
                new_duration_ticks,
                ..
            } => (
                *note_id,
                old_start_tick != new_start_tick || old_duration_ticks != new_duration_ticks,
            ),
            Op::SetNoteExpression {
                note_id,
                old_probability,
                old_ratchet,
                old_micro_timing_ticks,
                new_probability,
                new_ratchet,
                new_micro_timing_ticks,
                ..
            } => (
                *note_id,
                old_probability != new_probability
                    || old_ratchet != new_ratchet
                    || old_micro_timing_ticks != new_micro_timing_ticks,
            ),
            Op::ModifyNoteVelocity {
                note_id,
                old_vel,
                new_vel,
                ..
            } => (*note_id, old_vel != new_vel),
            _ => continue,
        };
        if changed {
            ids.insert(note_id);
        }
    }
    ids.len()
}

/// 作用范围内的音符数（T-FIX-1128：量化空展开时区分「剪辑里没有音符」与
pub(super) fn scope_note_count(
    project: &yeban_model::YebanProjectV1,
    selected_clip_ulid: &str,
    selected_note_ids: Option<&std::collections::BTreeSet<yeban_model::EntityId>>,
) -> usize {
    let groups = ok_or_return!(scope_note_groups(project, selected_clip_ulid), 0);
    groups
        .iter()
        .map(|(_, _, notes)| {
            notes
                .iter()
                .filter(|(note_id, _)| match selected_note_ids {
                    None => true,
                    Some(ids) => ids.is_empty() || ids.contains(note_id),
                })
                .count()
        })
        .sum()
}

/// 应用进行中的防重复提交守卫（T-FIX-1128）。
pub(super) struct ApplyingGuard<'a> {
    pub(super) ui: &'a MainWindow,
}

impl<'a> ApplyingGuard<'a> {
    pub(super) fn new(ui: &'a MainWindow) -> Self {
        ui.set_humanize_applying(true);
        Self { ui }
    }
}

impl Drop for ApplyingGuard<'_> {
    fn drop(&mut self) {
        self.ui.set_humanize_applying(false);
    }
}

/// 钢琴卷帘右键菜单的人性化 / 量化对话框（`ui/dialogs/humanize_dialog.slint`）的接线。
pub fn wire_humanize_dialog(ui: &MainWindow, port: Option<Rc<UndoPort>>) {
    fn seed_humanize_fields(ui: &MainWindow, port: Option<&Rc<UndoPort>>) {
        let loaded = crate::settings::load();
        if ui.get_humanize_time_jitter().trim().is_empty() {
            ui.set_humanize_time_jitter("10".into());
        }
        if ui.get_humanize_velocity_jitter().trim().is_empty() {
            ui.set_humanize_velocity_jitter("10".into());
        }
        if ui.get_humanize_seed().trim().is_empty()
            && let Some(seed) = port.and_then(|p| p.with_project(|project| project.rng_seed))
        {
            ui.set_humanize_seed(seed.to_string().into());
        }
        if ui.get_quantize_swing().trim().is_empty() {
            let swing = loaded.quantize_swing.as_deref().unwrap_or("0");
            ui.set_quantize_swing(swing.into());
        }
        if ui.get_humanize_strength().trim().is_empty() {
            let strength = loaded.humanize_strength.as_deref().unwrap_or("100");
            ui.set_humanize_strength(strength.into());
        }
    }
    {
        let weak = ui.as_weak();
        let port_for_seed = port.clone();
        ui.on_open_humanize(move || {
            let ui = upgrade_ui!(weak);
            seed_humanize_fields(&ui, port_for_seed.as_ref());
            ui.set_humanize_error("".into());
            ui.set_humanize_focus_section(0);
            ui.set_humanize_scope_count(ui.get_selected_note_count());
            ui.set_humanize_open(true);
            ui.invoke_focus_humanize_dialog();
        });
    }
    {
        let weak = ui.as_weak();
        let port_for_seed = port.clone();
        ui.on_open_quantize(move || {
            let ui = upgrade_ui!(weak);
            seed_humanize_fields(&ui, port_for_seed.as_ref());
            ui.set_humanize_error("".into());
            ui.set_humanize_focus_section(1);
            ui.set_humanize_scope_count(ui.get_selected_note_count());
            ui.set_humanize_open(true);
            ui.invoke_focus_humanize_dialog();
        });
    }
    on_ui!(ui, on_close_humanize, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        let was_open = ui.get_humanize_open();
        ui.set_humanize_open(false);
        if was_open {
            ui.invoke_focus_shortcut_layer();
        }
    });
    {
        let weak = ui.as_weak();
        let port = port.clone();
        ui.on_apply_humanize(move || {
            let ui = upgrade_ui!(weak);
            if ui.get_humanize_applying() {
                return;
            }
            let _applying = ApplyingGuard::new(&ui);
            let Some(port) = port.as_ref() else {
                ui.set_humanize_error("没有撤销会话，无法应用".into());
                return;
            };
            let seed_text = ui.get_humanize_seed();
            let seed = match parse_humanize_u64(seed_text.as_str(), "基础种子") {
                Ok(v) => v,
                Err(msg) => {
                    ui.set_humanize_error(msg.into());
                    return;
                }
            };
            let time_text = ui.get_humanize_time_jitter();
            let time_jitter = match parse_humanize_u64(time_text.as_str(), "时值抖动量") {
                Ok(v) => v,
                Err(msg) => {
                    ui.set_humanize_error(msg.into());
                    return;
                }
            };
            let velocity_text = ui.get_humanize_velocity_jitter();
            let velocity_jitter = match parse_humanize_u64(velocity_text.as_str(), "力度抖动量")
            {
                Ok(v) if v <= 127 => v as u8,
                Ok(_) => {
                    ui.set_humanize_error("力度抖动量必须在 0..=127 之间".into());
                    return;
                }
                Err(msg) => {
                    ui.set_humanize_error(msg.into());
                    return;
                }
            };
            let selected_clip = ui.get_selected_clip_ulid();
            let selected_note_ids = selected_note_ids_for_ops(&ui);
            let Some(ops_res) = port.with_project(|project| {
                humanize_clip_ops_for(
                    project,
                    selected_clip.as_str(),
                    seed,
                    time_jitter,
                    velocity_jitter,
                    selected_note_ids.as_ref(),
                )
            }) else {
                ui.set_humanize_error("没有活跃工程".into());
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(msg) => {
                    ui.set_humanize_error(msg.into());
                    return;
                }
            };
            if ops.is_empty() {
                ui.set_humanize_error("选中的片段里没有音符".into());
                return;
            }
            let affected = affected_note_count(&ops);
            if affected == 0 {
                ui.set_humanize_error("".into());
                if time_jitter == 0 && velocity_jitter == 0 {
                    report_notice(&ui, "人性化未改动：抖动量为 0", false);
                } else {
                    report_notice(&ui, "人性化未改动任何音符", false);
                }
                return;
            }
            if port.commit_ops(now_ms(), "humanize clip", ops).is_err() {
                ui.set_humanize_error("模型拒绝了这次应用（音符已不存在或结果越界）".into());
                return;
            }
            ui.set_humanize_error("".into());
            report_notice(&ui, &format!("已对 {affected} 颗音符应用人性化"), false);
            ui.invoke_close_humanize();
            refresh_undo_window(&ui, port, true);
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            reproject_roll(&ui, port, width, ui.get_roll_scroll_x());
        });
    }
    {
        let weak = ui.as_weak();
        let port = port.clone();
        ui.on_apply_quantize(move || {
            let ui = upgrade_ui!(weak);
            if ui.get_humanize_applying() {
                return;
            }
            let _applying = ApplyingGuard::new(&ui);
            let Some(port) = port.as_ref() else {
                ui.set_humanize_error("没有撤销会话，无法应用".into());
                return;
            };
            let grid = roll_grid_ticks_from_ui(&ui);
            let swing_text = ui.get_quantize_swing();
            let swing_permille = match parse_humanize_u64(swing_text.as_str(), "摇摆") {
                Ok(v) if v <= 100 => (v * 10) as u16,
                Ok(_) => {
                    ui.set_humanize_error("摇摆必须在 0..=100 之间".into());
                    return;
                }
                Err(msg) => {
                    ui.set_humanize_error(msg.into());
                    return;
                }
            };
            let strength_text = ui.get_humanize_strength();
            let strength_permille = match parse_humanize_u64(strength_text.as_str(), "强度") {
                Ok(v) if v <= 100 => (v * 10) as u16,
                Ok(_) => {
                    ui.set_humanize_error("强度必须在 0..=100 之间".into());
                    return;
                }
                Err(msg) => {
                    ui.set_humanize_error(msg.into());
                    return;
                }
            };
            let _ = crate::settings::update(|settings| {
                settings.quantize_swing = Some(swing_text.to_string());
                settings.humanize_strength = Some(strength_text.to_string());
            });
            let selected_clip = ui.get_selected_clip_ulid();
            let selected_note_ids = selected_note_ids_for_ops(&ui);
            let Some(ops_res) = port.with_project(|project| {
                quantize_clip_ops_for_with_swing(
                    project,
                    selected_clip.as_str(),
                    grid,
                    strength_permille,
                    swing_permille,
                    selected_note_ids.as_ref(),
                )
            }) else {
                ui.set_humanize_error("没有活跃工程".into());
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(msg) => {
                    ui.set_humanize_error(msg.into());
                    return;
                }
            };
            if ops.is_empty() {
                if port
                    .with_project(|project| {
                        scope_note_count(
                            project,
                            selected_clip.as_str(),
                            selected_note_ids.as_ref(),
                        )
                    })
                    .unwrap_or(0)
                    == 0
                {
                    ui.set_humanize_error("选中的片段里没有音符".into());
                } else if strength_permille == 0 {
                    ui.set_humanize_error("".into());
                    report_notice(&ui, "量化未改动：强度为 0", false);
                } else {
                    ui.set_humanize_error("".into());
                    report_notice(&ui, "量化完成：已对齐，无变化", false);
                }
                return;
            }
            let affected = affected_note_count(&ops);
            if port.commit_ops(now_ms(), "quantize clip", ops).is_err() {
                ui.set_humanize_error("模型拒绝了这次应用（音符已不存在或结果越界）".into());
                return;
            }
            ui.set_humanize_error("".into());
            report_notice(&ui, &format!("已量化 {affected} 颗音符"), false);
            ui.invoke_close_humanize();
            refresh_undo_window(&ui, port, true);
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            reproject_roll(&ui, port, width, ui.get_roll_scroll_x());
        });
    }
    {
        let weak = ui.as_weak();
        let port = port.clone();
        ui.on_apply_clear_micro(move || {
            let ui = upgrade_ui!(weak);
            let Some(port) = port.as_ref() else {
                ui.set_humanize_error("没有撤销会话，无法应用".into());
                return;
            };
            let selected_clip = ui.get_selected_clip_ulid();
            let selected_note_ids = selected_note_ids_for_ops(&ui);
            let Some(ops_res) = port.with_project(|project| {
                clear_micro_timing_ops_for(
                    project,
                    selected_clip.as_str(),
                    selected_note_ids.as_ref(),
                )
            }) else {
                ui.set_humanize_error("没有活跃工程".into());
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(msg) => {
                    ui.set_humanize_error(msg.into());
                    return;
                }
            };
            if ops.is_empty() {
                ui.set_humanize_error("作用范围内没有带微时值的音符".into());
                return;
            }
            if port
                .commit_ops(now_ms(), "clear micro timing", ops)
                .is_err()
            {
                ui.set_humanize_error("模型拒绝了这次应用（音符已不存在或结果越界）".into());
                return;
            }
            ui.set_humanize_error("".into());
            ui.invoke_close_humanize();
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            reproject_roll(&ui, port, width, ui.get_roll_scroll_x());
            refresh_undo_window(&ui, port, true);
        });
    }
}

/// 一次已安装库扫描的完整结果（工作线程算好，UI 线程只写属性）。
#[doc(hidden)]
#[derive(Clone, Debug, Default)]
pub struct SoundInstalledSnapshot {
    /// 每行的稳定 id（`builtin:<目录>` / `user:<目录>`）。
    pub ids: Vec<String>,
    /// 每行的显示名。
    pub names: Vec<String>,
    /// 每行的**显示**位置（已去掉 Windows `\\?\` 前缀）。
    pub locations: Vec<String>,
    /// 每行的真实磁盘位置（供体检 / 删除按 id 找回，不参与显示）。
    pub paths: Vec<std::path::PathBuf>,
    /// 每行的人话大小（`12.3 MiB`）。
    pub sizes: Vec<String>,
    /// 每行是否有包内条目读失败（大小不可信，列表显示"未知/扫描失败"）。
    pub scan_failed: Vec<bool>,
    /// 每行是否可删。
    pub deletable: Vec<bool>,
    /// 每行是否仍提示体检（`Needed | Corrupt`）。
    pub doctor_needed: Vec<bool>,
    /// 每行 SFZ Doctor 的**持久结果**文案（`Done` → 已检查 / `Declined` → 已跳过；
    pub doctor_result: Vec<String>,
    /// 坏记录且隔离备份成功的库名（用于"已备份"提示）。
    pub corrupt_names: Vec<String>,
    /// 坏记录但隔离失败的库名（必须走红色状态，⛔ 不静默）。
    pub quarantine_failed: Vec<String>,
}

/// ⭐ `T-FIX-626`：一次扫描的**取消令牌**（跨线程；`AtomicBool`，工作线程每件库查一次）。
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct SoundInstalledScanRun {
    pub(super) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SoundInstalledScanRun {
    /// 用户是否已经按下「取消扫描」。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 置取消（状态槽与工作线程共用同一个 `Arc`）。
    pub fn cancel(&self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

/// ⭐ `T-FIX-626`：判据注入的**目录来源**接缝（默认 [`builtin_catalog`]）。
#[doc(hidden)]
pub type SoundCatalogHook = std::sync::Arc<
    dyn Fn() -> Result<crate::sound_library::Catalog, crate::sound_library::CatalogError>
        + Send
        + Sync,
>;

/// 判据注入的已安装扫描接缝：输入根 ＋ 取消令牌 ＋ 按库进度回调；
#[doc(hidden)]
pub type SoundInstalledScanHook = std::sync::Arc<
    dyn Fn(
            &crate::sound_library::SoundRoots,
            &SoundInstalledScanRun,
            &mut dyn FnMut(crate::sound_library::InstalledScanProgress<'_>),
        ) -> Result<Option<SoundInstalledSnapshot>, String>
        + Send
        + Sync,
>;

/// ⭐ **音源管理**的跨线程槽（line/sound-library-manager）。
#[derive(Clone, Default)]
pub(super) struct SoundLibraryAsyncState {
    pub(super) slot: std::sync::Arc<std::sync::Mutex<SoundLibraryAsyncSlot>>,
}

/// 单包 / 一键下载的结局（`T-FIX-554` / `T-FIX-106`）：暂停、取消与真失败必须分开，界面文案与重试入口都不同。
pub(super) enum SoundDownloadFailure {
    Paused(String),
    Cancelled(String),
    Failed(String),
}

#[derive(Default)]
pub(super) struct SoundLibraryAsyncSlot {
    pub(super) catalog_in_flight: bool,
    pub(super) download_in_flight: bool,
    pub(super) catalog_outcome:
        Option<Result<crate::sound_library::Catalog, crate::sound_library::CatalogError>>,
    /// 最近一次进度读数（百分比 ＋ 一行人话读数）。
    pub(super) progress: Option<DownloadTick>,
    /// 最近一次读数**不清空**的副本：暂停收尾时用它把「已暂停 · 已下 X」重新播一次。
    pub(super) last_tick: Option<DownloadTick>,
    /// 当前这次下载/整批是否停在暂停态（T-FIX-106 / E）。
    pub(super) paused: bool,
    /// 暂停 / 取消的下行通道（界面写、下载线程读）。
    pub(super) control: crate::sound_library::DownloadControl,
    /// 下载结局 `(包 id, 状态行文本)`；`Err(Failed)` 的文本进红色状态行。
    pub(super) download_outcome: Option<(String, Result<String, SoundDownloadFailure>)>,
    pub(super) doctor_in_flight: bool,
    /// SFZ Doctor 结局 `(库 id, 状态行文本)`；读数在工人线程里由
    pub(super) doctor_outcome: Option<(String, Result<String, String>)>,
    /// 最近一次体检进度读数（T-FIX-628：阶段 + 计数 + 当前文件）。
    pub(super) doctor_progress: Option<DoctorTick>,
    /// 本次体检的取消标志（T-FIX-628：UI 线程置位、工作线程在检查点读；
    pub(super) doctor_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// 已安装扫描的**最新请求代号**。关闭 / 重开 / 安装 / 删除都推进它。
    pub(super) installed_epoch: u64,
    /// 当前是否还有效的已安装列表请求（关闭面板时置 false）。
    pub(super) installed_requested: bool,
    /// 是否已有扫描在工作线程里跑。
    pub(super) installed_in_flight: bool,
    /// 在飞行期间又来了新请求 ⇒ 旧结果作废，完成后再起一次。
    pub(super) installed_pending: bool,
    /// ⭐ `T-FIX-626`：当前这次扫描的取消令牌（工作线程每件库查一次）。
    pub(super) installed_cancel: SoundInstalledScanRun,
    /// ⭐ `T-FIX-626`：最近一次**按库进度**（已处理 / 总数 / 当前库），由 UI 排空。
    pub(super) installed_progress: Option<crate::sound_library::InstalledScanProgressOwned>,
    /// 最近一次**当前代号**的扫描结局（δ 结果），由 UI 线程排空；
    pub(super) installed_outcome: Option<(u64, Result<Option<SoundInstalledSnapshot>, String>)>,
    /// ⭐ `T-FIX-2019609`：后台「可用内置包」算完，排空时重播目录标记。
    pub(super) usable_packs_dirty: bool,
}

/// 一次 SFZ Doctor 体检进度采样（T-FIX-628：跨线程槽里的体检进度载体 ——
#[derive(Clone, Debug, Default)]
pub(super) struct DoctorTick {
    /// 一行人话读数（`探针回路 2/5 · inst1.sfz`）。
    pub(super) readout: String,
}

/// 一次下载进度采样（跨线程槽里的唯一进度载体）。
#[derive(Clone, Debug, Default)]
pub(super) struct DownloadTick {
    /// 包 id（界面用它把进度条挂在对应那一行）。
    pub(super) pack_id: String,
    /// 百分比；`-1` = 总量未知（服务器没给长度）。
    pub(super) percent: i32,
    /// 一行人话读数（`第 1 / 3 个 · emilyguitar · 42% · 已下 12.1 / 67.1 MiB · 3.2 MiB/s`）。
    pub(super) readout: String,
    /// 本件已下字节（行状态「已暂停 · 已下 X / Y」要用原值，⛔ 不从读数文本反解析）。
    pub(super) downloaded: u64,
    /// 本件总量（未知 ⇒ `None`，读数写「总量未知」）。
    pub(super) total: Option<u64>,
}

impl SoundLibraryAsyncState {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, SoundLibraryAsyncSlot> {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn begin_catalog(&self) -> bool {
        let mut slot = self.lock();
        if slot.catalog_in_flight {
            return false;
        }
        slot.catalog_in_flight = true;
        true
    }

    pub(super) fn finish_catalog(
        &self,
        outcome: Result<crate::sound_library::Catalog, crate::sound_library::CatalogError>,
    ) {
        let mut slot = self.lock();
        slot.catalog_in_flight = false;
        slot.catalog_outcome = Some(outcome);
    }

    pub(super) fn begin_download(&self) -> Option<crate::sound_library::DownloadControl> {
        let mut slot = self.lock();
        if slot.download_in_flight {
            return None;
        }
        slot.download_in_flight = true;
        slot.control.resume();
        slot.paused = false;
        slot.last_tick = None;
        Some(slot.control.clone())
    }

    /// 暂停当前下载（界面侧）。返回 `false` 表示当前没有在跑的东西。
    pub(super) fn request_pause(&self) -> bool {
        let mut slot = self.lock();
        if !slot.download_in_flight {
            return false;
        }
        slot.paused = true;
        slot.control.pause();
        true
    }

    /// 请求取消当前下载（界面侧）；返回是否确有在飞下载。
    pub(super) fn request_cancel(&self) -> bool {
        let slot = self.lock();
        if !slot.download_in_flight {
            return false;
        }
        slot.control.cancel();
        true
    }

    pub(super) fn set_progress(&self, tick: DownloadTick) {
        let mut slot = self.lock();
        slot.progress = Some(tick.clone());
        slot.last_tick = Some(tick);
    }

    /// 收尾。`paused` 为真时**保留**读数与暂停态（行显示「已暂停 · 已下 X」），
    pub(super) fn finish_download(
        &self,
        pack_id: &str,
        paused: bool,
        outcome: Result<String, SoundDownloadFailure>,
    ) {
        let mut slot = self.lock();
        slot.download_in_flight = false;
        slot.paused = paused;
        if paused {
            slot.progress = slot.last_tick.clone();
        } else {
            slot.progress = None;
            slot.last_tick = None;
        }
        slot.download_outcome = Some((pack_id.to_owned(), outcome));
    }

    pub(super) fn begin_doctor(&self) -> bool {
        let mut slot = self.lock();
        if slot.doctor_in_flight {
            return false;
        }
        slot.doctor_in_flight = true;
        slot.doctor_cancel = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )));
        slot.doctor_progress = None;
        true
    }

    /// 本次体检的取消标志句柄（工作线程传给 `sfz_doctor::run_with`）。
    pub(super) fn doctor_cancel_flag(
        &self,
    ) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.lock().doctor_cancel.clone()
    }

    /// 用户点了取消（T-FIX-628：只置标志 —— 工作线程在下一个检查点停下，
    pub(super) fn request_doctor_cancel(&self) -> bool {
        let slot = self.lock();
        match &slot.doctor_cancel {
            Some(flag) => !flag.swap(true, std::sync::atomic::Ordering::SeqCst),
            None => false,
        }
    }

    /// 写一格体检进度（**工作线程**调）：阶段百分比 + 一行人话读数。
    pub(super) fn set_doctor_progress(&self, tick: DoctorTick) {
        self.lock().doctor_progress = Some(tick);
    }

    pub(super) fn finish_doctor(&self, library_id: &str, outcome: Result<String, String>) {
        let mut slot = self.lock();
        slot.doctor_in_flight = false;
        slot.doctor_progress = None;
        slot.doctor_cancel = None;
        slot.doctor_outcome = Some((library_id.to_owned(), outcome));
    }

    /// 请求一次已安装扫描；返回 `Some(generation)` ⇒ 调用方立刻起工作线程。
    pub(super) fn request_installed(&self) -> Option<u64> {
        let mut slot = self.lock();
        slot.installed_epoch += 1;
        slot.installed_requested = true;
        slot.installed_cancel = SoundInstalledScanRun::default();
        slot.installed_progress = None;
        if slot.installed_in_flight {
            slot.installed_pending = true;
            None
        } else {
            slot.installed_in_flight = true;
            Some(slot.installed_epoch)
        }
    }

    /// 关闭面板 / 换工程：作废在飞结果，且**不再**自动补扫。
    pub(super) fn cancel_installed(&self) {
        let mut slot = self.lock();
        slot.installed_epoch += 1;
        slot.installed_requested = false;
        slot.installed_pending = false;
        slot.installed_cancel.cancel();
    }

    /// ⭐ `T-FIX-626`：用户按下「取消扫描」——只置令牌（工作线程在**下一件库**
    pub(super) fn cancel_installed_scan(&self) -> bool {
        let slot = self.lock();
        if !slot.installed_in_flight {
            return false;
        }
        slot.installed_cancel.cancel();
        true
    }

    /// ⭐ `T-FIX-626`：工作线程报一件库的进度（并让 UI 线程排空）。
    pub(super) fn set_installed_progress(
        &self,
        progress: crate::sound_library::InstalledScanProgressOwned,
    ) {
        self.lock().installed_progress = Some(progress);
    }

    /// 当前扫描的取消令牌（工作线程持有同一份 `Arc`）。
    pub(super) fn installed_scan_run(&self) -> SoundInstalledScanRun {
        self.lock().installed_cancel.clone()
    }

    /// 工作线程完成一次扫描：只有代号仍是当前请求才收结果；若期间有新请求，
    pub(super) fn finish_installed(
        &self,
        generation: u64,
        outcome: Result<Option<SoundInstalledSnapshot>, String>,
    ) -> Option<u64> {
        let mut slot = self.lock();
        slot.installed_in_flight = false;
        slot.installed_progress = None;
        let current = generation == slot.installed_epoch && slot.installed_requested;
        if current {
            slot.installed_outcome = Some((generation, outcome));
        } else if slot.installed_requested && slot.installed_pending {
            slot.installed_pending = false;
            slot.installed_in_flight = true;
            return Some(slot.installed_epoch);
        } else {
            return None;
        }
        if slot.installed_pending {
            slot.installed_pending = false;
            slot.installed_in_flight = true;
            Some(slot.installed_epoch)
        } else {
            None
        }
    }

    pub(super) fn current_installed_generation(&self) -> u64 {
        self.lock().installed_epoch
    }
}

/// 工作线程上的已安装扫描：`scan_installed`（含 `dir_size_report` 递归）＋逐包体检＋坏记录隔离。
pub(super) fn scan_sound_installed_snapshot(
    roots: &crate::sound_library::SoundRoots,
    run: &SoundInstalledScanRun,
    on_progress: &mut dyn FnMut(crate::sound_library::InstalledScanProgress<'_>),
) -> Result<Option<SoundInstalledSnapshot>, String> {
    for root in [&roots.library_root, &roots.builtin_root] {
        match std::fs::read_dir(root) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("音源目录不可读：{}（{error}）", root.display()));
            }
        }
    }
    let installed = some_or_return!(
        crate::sound_library::scan_installed_cancellable(roots, on_progress, || run.is_cancelled()),
        Ok(None)
    );
    let mut snapshot = SoundInstalledSnapshot::default();
    for library in &installed {
        snapshot.ids.push(library.id.clone());
        snapshot.names.push(library.name.clone());
        snapshot.paths.push(library.location.clone());
        let state = crate::sfz_doctor::doctor_state(library);
        snapshot.doctor_needed.push(matches!(
            state,
            crate::sfz_doctor::DoctorState::Needed | crate::sfz_doctor::DoctorState::Corrupt
        ));
        snapshot
            .doctor_result
            .push(crate::sfz_doctor::doctor_result_label_in(state, current_language()).to_owned());
        if state == crate::sfz_doctor::DoctorState::Corrupt {
            if crate::sfz_doctor::quarantine_corrupt_record(&library.location).is_some() {
                snapshot.corrupt_names.push(library.name.clone());
            } else {
                snapshot.quarantine_failed.push(library.name.clone());
            }
        }
        let shown = library
            .location
            .to_string_lossy()
            .into_owned()
            .trim_start_matches(r"\\?\")
            .to_owned();
        snapshot.locations.push(shown);
        snapshot
            .sizes
            .push(crate::sound_library::format_size(library.size_bytes));
        snapshot.scan_failed.push(!library.scan_errors.is_empty());
        snapshot.deletable.push(library.deletable);
    }
    Ok(Some(snapshot))
}

/// 把一份已算好的快照写进界面（唯一写 `sound-installed-*` 的地方）。
pub(super) fn publish_sound_installed_snapshot(ui: &MainWindow, snapshot: &SoundInstalledSnapshot) {
    ui.set_sound_installed_ids(strings(&snapshot.ids));
    ui.set_sound_installed_names(strings(&snapshot.names));
    ui.set_sound_installed_locations(strings(&snapshot.locations));
    ui.set_sound_installed_sizes(strings(&snapshot.sizes));
    ui.set_sound_installed_scan_failed(booleans(&snapshot.scan_failed));
    ui.set_sound_installed_deletable(booleans(&snapshot.deletable));
    ui.set_sound_installed_doctor_needed(booleans(&snapshot.doctor_needed));
    ui.set_sound_installed_doctor_result(strings(&snapshot.doctor_result));
}

/// 从缓存快照里摘掉一行（T-FIX-1046）。所有与 `ids` 平行的数组必须同步摘除，
pub(super) fn remove_sound_installed_row(
    snapshot: &mut SoundInstalledSnapshot,
    library_id: &str,
) -> bool {
    let index = some_or_return!(snapshot.ids.iter().position(|id| id == library_id), false);
    snapshot.ids.remove(index);
    snapshot.names.remove(index);
    snapshot.locations.remove(index);
    snapshot.paths.remove(index);
    snapshot.sizes.remove(index);
    snapshot.deletable.remove(index);
    snapshot.doctor_needed.remove(index);
    snapshot.doctor_result.remove(index);
    true
}

/// SFZ Doctor 体检流程的状态行文案闭集（T-FIX-454，形态同
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DoctorRunStatus {
    /// 按已发布快照找不到这件库。
    LibraryNotFound,
    /// 已有另一件音源在检查中。
    AlreadyChecking,
    /// 正在检查这件库。
    Checking,
    /// 用户点了取消、正在等下一个检查点停下（T-FIX-628：取消不是失败，
    Cancelling,
    /// 执行层守卫拒绝：官方 / 已检查 / 已跳过（T-FIX-618）。
    Refused(crate::sfz_doctor::DoctorRefusal),
}

impl DoctorRunStatus {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, library_name: &str, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::LibraryNotFound => match lang {
                ZhCn => "找不到这个音源库（列表可能已刷新，请重试）".to_string(),
                EnUs => {
                    "Cannot find this sound library (the list may have refreshed; please retry)"
                        .to_string()
                }
                FrFr => {
                    "Bibliothèque introuvable (la liste a peut-être été actualisée ; veuillez réessayer)"
                        .to_string()
                }
                EsEs => {
                    "No se encuentra esta biblioteca de sonidos (es posible que la lista se haya actualizado; inténtelo de nuevo)"
                        .to_string()
                }
                PtBr => {
                    "Não foi possível encontrar esta biblioteca de sons (a lista pode ter sido atualizada; tente novamente)"
                        .to_string()
                }
                JaJp => {
                    "この音源ライブラリが見つかりません（リストが更新された可能性があります。もう一度お試しください）"
                        .to_string()
                }
                KoKr => {
                    "이 사운드 라이브러리를 찾을 수 없습니다(목록이 새로고침되었을 수 있습니다. 다시 시도해 주세요)"
                        .to_string()
                }
                RuRu => {
                    "Эта звуковая библиотека не найдена (список мог обновиться; попробуйте ещё раз)"
                        .to_string()
                }
                DeDe => {
                    "Diese Sound-Bibliothek wurde nicht gefunden (die Liste wurde möglicherweise aktualisiert; bitte erneut versuchen)"
                        .to_string()
                }
            },
            Self::AlreadyChecking => crate::l9!(lang; "已有音源在检查中".to_string(); "A sound library check is already in progress".to_string(); "Une vérification de bibliothèque est déjà en cours".to_string(); "Ya hay una verificación de biblioteca en curso".to_string(); "Já há uma verificação de biblioteca em andamento".to_string(); "すでに音源のチェック中です".to_string(); "이미 사운드 라이브러리 검사가 진행 중입니다".to_string(); "Проверка библиотеки уже выполняется".to_string(); "Eine Bibliotheksprüfung läuft bereits".to_string()),
            Self::Checking => crate::l9!(lang; format!("SFZ Doctor 正在检查《{library_name}》…"); format!("SFZ Doctor is checking “{library_name}”…"); format!("SFZ Doctor vérifie « {library_name} »…"); format!("SFZ Doctor está revisando «{library_name}»…"); format!("O SFZ Doctor está verificando «{library_name}»…"); format!("SFZ Doctor が《{library_name}》をチェック中…"); format!("SFZ Doctor가 “{library_name}”을(를) 검사하고 있습니다…"); format!("SFZ Doctor проверяет «{library_name}»…"); format!("SFZ Doctor prüft „{library_name}“…")),
            Self::Cancelling => crate::l9!(lang; format!("SFZ Doctor 正在取消《{library_name}》的检查…"); format!("Cancelling the SFZ Doctor check for “{library_name}”…"); format!("Annulation de la vérification SFZ Doctor de « {library_name} »…"); format!("Cancelando la revisión de SFZ Doctor de «{library_name}»…"); format!("Cancelando a verificação do SFZ Doctor de «{library_name}»…"); format!("SFZ Doctor の《{library_name}》のチェックをキャンセル中…"); format!("“{library_name}”의 SFZ Doctor 검사를 취소하는 중…"); format!("Отмена проверки SFZ Doctor для «{library_name}»…"); format!("SFZ-Doctor-Prüfung für „{library_name}“ wird abgebrochen…")),
            Self::Refused(refusal) => {
                use crate::sfz_doctor::DoctorState::{Declined, Done, Official};
                match (refusal.state(), lang) {
                    (Official, ZhCn) => format!(
                        "SFZ Doctor 拒绝检查《{library_name}》：官方音源库永不进修复"
                    ),
                    (Official, EnUs) => format!(
                        "SFZ Doctor refused to check “{library_name}”: official libraries are never repaired"
                    ),
                    (Official, FrFr) => format!(
                        "SFZ Doctor refuse de vérifier « {library_name} » : les bibliothèques officielles ne sont jamais réparées"
                    ),
                    (Official, EsEs) => format!(
                        "SFZ Doctor rechazó revisar «{library_name}»: las bibliotecas oficiales nunca se reparan"
                    ),
                    (Official, PtBr) => format!(
                        "O SFZ Doctor recusou verificar «{library_name}»: bibliotecas oficiais nunca são reparadas"
                    ),
                    (Official, JaJp) => format!(
                        "SFZ Doctor は《{library_name}》のチェックを拒否しました：公式ライブラリは決して修復されません"
                    ),
                    (Official, KoKr) => format!(
                        "SFZ Doctor가 “{library_name}” 검사를 거부했습니다: 공식 라이브러리는 절대 복구되지 않습니다"
                    ),
                    (Official, RuRu) => format!(
                        "SFZ Doctor отказался проверять «{library_name}»: официальные библиотеки никогда не исправляются"
                    ),
                    (Official, DeDe) => format!(
                        "SFZ Doctor hat die Prüfung von „{library_name}“ abgelehnt: offizielle Bibliotheken werden niemals repariert"
                    ),
                    (Done, ZhCn) => format!(
                        "SFZ Doctor 拒绝重复检查《{library_name}》：该库已检查过"
                    ),
                    (Done, EnUs) => format!(
                        "SFZ Doctor refused to check “{library_name}” again: this library has already been checked"
                    ),
                    (Done, FrFr) => format!(
                        "SFZ Doctor refuse de vérifier « {library_name} » à nouveau : cette bibliothèque a déjà été vérifiée"
                    ),
                    (Done, EsEs) => format!(
                        "SFZ Doctor rechazó revisar «{library_name}» de nuevo: esta biblioteca ya se revisó"
                    ),
                    (Done, PtBr) => format!(
                        "O SFZ Doctor recusou verificar «{library_name}» novamente: esta biblioteca já foi verificada"
                    ),
                    (Done, JaJp) => format!(
                        "SFZ Doctor は《{library_name}》の再チェックを拒否しました：このライブラリはチェック済みです"
                    ),
                    (Done, KoKr) => format!(
                        "SFZ Doctor가 “{library_name}” 재검사를 거부했습니다: 이 라이브러리는 이미 검사되었습니다"
                    ),
                    (Done, RuRu) => format!(
                        "SFZ Doctor отказался повторно проверять «{library_name}»: эта библиотека уже проверена"
                    ),
                    (Done, DeDe) => format!(
                        "SFZ Doctor hat die erneute Prüfung von „{library_name}“ abgelehnt: diese Bibliothek wurde bereits geprüft"
                    ),
                    (Declined, ZhCn) => format!(
                        "SFZ Doctor 拒绝检查《{library_name}》：你已选择不检查该库"
                    ),
                    (Declined, EnUs) => format!(
                        "SFZ Doctor refused to check “{library_name}”: you chose not to check this library"
                    ),
                    (Declined, FrFr) => format!(
                        "SFZ Doctor refuse de vérifier « {library_name} » : vous avez choisi de ne pas vérifier cette bibliothèque"
                    ),
                    (Declined, EsEs) => format!(
                        "SFZ Doctor rechazó revisar «{library_name}»: elegiste no revisar esta biblioteca"
                    ),
                    (Declined, PtBr) => format!(
                        "O SFZ Doctor recusou verificar «{library_name}»: você optou por não verificar esta biblioteca"
                    ),
                    (Declined, JaJp) => format!(
                        "SFZ Doctor は《{library_name}》のチェックを拒否しました：このライブラリをチェックしないことを選択済みです"
                    ),
                    (Declined, KoKr) => format!(
                        "SFZ Doctor가 “{library_name}” 검사를 거부했습니다: 이 라이브러리를 검사하지 않기로 선택했습니다"
                    ),
                    (Declined, RuRu) => format!(
                        "SFZ Doctor отказался проверять «{library_name}»: вы выбрали не проверять эту библиотеку"
                    ),
                    (Declined, DeDe) => format!(
                        "SFZ Doctor hat die Prüfung von „{library_name}“ abgelehnt: Sie haben diese Bibliothek nicht prüfen lassen"
                    ),
                    (_, ZhCn) => format!("SFZ Doctor 拒绝检查《{library_name}》"),
                    (_, EnUs) => format!("SFZ Doctor refused to check “{library_name}”"),
                    (_, FrFr) => format!("SFZ Doctor refuse de vérifier « {library_name} »"),
                    (_, EsEs) => format!("SFZ Doctor rechazó revisar «{library_name}»"),
                    (_, PtBr) => format!("O SFZ Doctor recusou verificar «{library_name}»"),
                    (_, JaJp) => format!("SFZ Doctor は《{library_name}》のチェックを拒否しました"),
                    (_, KoKr) => format!("SFZ Doctor가 “{library_name}” 검사를 거부했습니다"),
                    (_, RuRu) => format!("SFZ Doctor отказался проверять «{library_name}»"),
                    (_, DeDe) => format!("SFZ Doctor hat die Prüfung von „{library_name}“ abgelehnt"),
                }
            }
        }
    }
}

/// SFZ Doctor 拒绝体检的状态行文案闭集（T-FIX-455，形态同
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DoctorDeclineStatus {
    /// 跳过记录已落盘：不再提示。
    Declined,
    /// 跳过记录落盘失败：错误原文原样进占位，不译。
    DeclineSaveFailed(String),
}

impl DoctorDeclineStatus {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, library_name: &str, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::Declined => match lang {
                ZhCn => format!("已跳过《{library_name}》的 SFZ Doctor 检查（不再提示）"),
                EnUs => format!(
                    "Skipped the SFZ Doctor check for “{library_name}” (will not ask again)"
                ),
                FrFr => format!(
                    "Vérification SFZ Doctor de « {library_name} » ignorée (ne sera plus proposée)"
                ),
                EsEs => format!(
                    "Se omitió la verificación de SFZ Doctor de «{library_name}» (no se volverá a preguntar)"
                ),
                PtBr => format!(
                    "Verificação do SFZ Doctor de «{library_name}» ignorada (não será perguntado novamente)"
                ),
                JaJp => format!(
                    "《{library_name}》の SFZ Doctor チェックをスキップしました（今後表示しません）"
                ),
                KoKr => {
                    format!("“{library_name}”의 SFZ Doctor 검사를 건너뛰었습니다(다시 묻지 않음)")
                }
                RuRu => format!(
                    "Проверка SFZ Doctor для «{library_name}» пропущена (больше не будет предлагаться)"
                ),
                DeDe => format!(
                    "SFZ-Doctor-Prüfung für „{library_name}“ übersprungen (wird nicht erneut vorgeschlagen)"
                ),
            },
            Self::DeclineSaveFailed(err) => match lang {
                ZhCn => {
                    format!("无法保存《{library_name}》的跳过状态（{err}），下次仍会提示")
                }
                EnUs => format!(
                    "Could not save the skip state for “{library_name}” ({err}); you will be asked again next time"
                ),
                FrFr => format!(
                    "Impossible d’enregistrer l’état d’ignorance pour « {library_name} » ({err}) ; il vous sera de nouveau proposé la prochaine fois"
                ),
                EsEs => format!(
                    "No se pudo guardar el estado de omisión de «{library_name}» ({err}); se volverá a preguntar la próxima vez"
                ),
                PtBr => format!(
                    "Não foi possível salvar o estado de ignorar de «{library_name}» ({err}); será perguntado novamente da próxima vez"
                ),
                JaJp => format!(
                    "《{library_name}》のスキップ状態を保存できませんでした（{err}）。次回も表示されます"
                ),
                KoKr => format!(
                    "“{library_name}”의 건너뛰기 상태를 저장할 수 없습니다({err}). 다음에도 다시 묻습니다"
                ),
                RuRu => format!(
                    "Не удалось сохранить состояние пропуска для «{library_name}» ({err}); в следующий раз будет предложено снова"
                ),
                DeDe => format!(
                    "Der Überspringen-Status für „{library_name}“ konnte nicht gespeichert werden ({err}); beim nächsten Mal wird erneut gefragt"
                ),
            },
        }
    }
}

/// 一次**新鲜扫描**里的坏记录提示文案闭集（T-FIX-455，形态同
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SoundInstalledWarning {
    /// 记录损坏且隔离备份失败：列表里的记录不可信。
    QuarantineFailed,
    /// 记录已损坏、已备份：下次打开仍会提示体检。
    CorruptBackedUp,
}

impl SoundInstalledWarning {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, names: &[String], lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        let separator = match lang {
            ZhCn | JaJp => "、",
            _ => ", ",
        };
        let joined = names.join(separator);
        match self {
            Self::QuarantineFailed => match lang {
                ZhCn => {
                    format!("《{joined}》的 SFZ Doctor 记录损坏且隔离备份失败，列表里的记录不可信")
                }
                EnUs => format!(
                    "The SFZ Doctor records for “{joined}” are corrupt and the quarantine backup failed; the records in the list cannot be trusted"
                ),
                FrFr => format!(
                    "Les enregistrements SFZ Doctor de « {joined} » sont corrompus et la sauvegarde de quarantaine a échoué ; les enregistrements de la liste ne sont pas fiables"
                ),
                EsEs => format!(
                    "Los registros de SFZ Doctor de «{joined}» están dañados y la copia de seguridad de cuarentena falló; no se puede confiar en los registros de la lista"
                ),
                PtBr => format!(
                    "Os registros do SFZ Doctor de «{joined}» estão corrompidos e o backup de quarentena falhou; não se pode confiar nos registros da lista"
                ),
                JaJp => format!(
                    "《{joined}》の SFZ Doctor 記録が破損し、隔離バックアップに失敗しました。リスト内の記録は信頼できません"
                ),
                KoKr => format!(
                    "“{joined}”의 SFZ Doctor 기록이 손상되었고 격리 백업에 실패했습니다. 목록의 기록을 신뢰할 수 없습니다"
                ),
                RuRu => format!(
                    "Записи SFZ Doctor для «{joined}» повреждены, а резервное копирование в карантин не удалось; записям в списке нельзя доверять"
                ),
                DeDe => format!(
                    "Die SFZ-Doctor-Einträge für „{joined}“ sind beschädigt und die Quarantäne-Sicherung ist fehlgeschlagen; den Einträgen in der Liste kann nicht vertraut werden"
                ),
            },
            Self::CorruptBackedUp => match lang {
                ZhCn => {
                    format!("《{joined}》的 SFZ Doctor 记录已损坏，已备份，下次打开仍会提示体检")
                }
                EnUs => format!(
                    "The SFZ Doctor records for “{joined}” are corrupt and have been backed up; the check will be offered again next time you open this"
                ),
                FrFr => format!(
                    "Les enregistrements SFZ Doctor de « {joined} » sont corrompus et ont été sauvegardés ; la vérification sera proposée à nouveau à la prochaine ouverture"
                ),
                EsEs => format!(
                    "Los registros de SFZ Doctor de «{joined}» están dañados y se han respaldado; la verificación se ofrecerá de nuevo la próxima vez que se abra"
                ),
                PtBr => format!(
                    "Os registros do SFZ Doctor de «{joined}» estão corrompidos e foram copiados; a verificação será oferecida novamente na próxima abertura"
                ),
                JaJp => format!(
                    "《{joined}》の SFZ Doctor 記録が破損しました。バックアップ済みです。次回開いたときに再度チェックを提示します"
                ),
                KoKr => format!(
                    "“{joined}”의 SFZ Doctor 기록이 손상되어 백업되었습니다. 다음에 열 때 다시 검사를 안내합니다"
                ),
                RuRu => format!(
                    "Записи SFZ Doctor для «{joined}» повреждены и сохранены в резервной копии; при следующем открытии проверка будет предложена снова"
                ),
                DeDe => format!(
                    "Die SFZ-Doctor-Einträge für „{joined}“ sind beschädigt und wurden gesichert; die Prüfung wird beim nächsten Öffnen erneut angeboten"
                ),
            },
        }
    }
}

/// 音源库下载回调的状态行文案闭集（T-FIX-458，形态同
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SoundLibraryDownloadStatus {
    /// 按目录找不到这件包。
    PackNotFound,
    /// 已有另一件音源包在下载中。
    AlreadyDownloading,
    /// 目录还在加载。
    CatalogLoading,
    /// 清单里的音源都已安装。
    AllInstalled,
    /// 开始一键下载全部：共约字节数大于 0 才带「共约」一节。
    Started { total: usize, total_bytes: u64 },
    /// `T-FIX-554`：已受理取消请求，等工作线程在下一块前退出。
    Cancelling,
}

impl SoundLibraryDownloadStatus {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::PackNotFound => match lang {
                ZhCn => "找不到这个音源包（目录可能已刷新，请重试）".to_string(),
                EnUs => {
                    "Cannot find this sound pack (the catalog may have refreshed; please retry)"
                        .to_string()
                }
                FrFr => {
                    "Pack introuvable (le catalogue a peut-être été actualisé ; veuillez réessayer)"
                        .to_string()
                }
                EsEs => {
                    "No se encuentra este paquete de sonidos (es posible que el catálogo se haya actualizado; inténtelo de nuevo)"
                        .to_string()
                }
                PtBr => {
                    "Não foi possível encontrar este pacote de sons (o catálogo pode ter sido atualizado; tente novamente)"
                        .to_string()
                }
                JaJp => {
                    "この音源パックが見つかりません（カタログが更新された可能性があります。もう一度お試しください）"
                        .to_string()
                }
                KoKr => {
                    "이 사운드 팩을 찾을 수 없습니다(카탈로그가 새로고침되었을 수 있습니다. 다시 시도해 주세요)"
                        .to_string()
                }
                RuRu => {
                    "Этот звуковой пакет не найден (каталог мог обновиться; попробуйте ещё раз)"
                        .to_string()
                }
                DeDe => {
                    "Dieses Sound-Paket wurde nicht gefunden (der Katalog wurde möglicherweise aktualisiert; bitte erneut versuchen)"
                        .to_string()
                }
            },
            Self::AlreadyDownloading => crate::l9!(lang; "已有音源包在下载中".to_string(); "A sound pack download is already in progress".to_string(); "Un téléchargement de pack est déjà en cours".to_string(); "Ya hay una descarga de paquete en curso".to_string(); "Já há um download de pacote em andamento".to_string(); "すでに音源パックをダウンロード中です".to_string(); "이미 사운드 팩을 다운로드하고 있습니다".to_string(); "Загрузка звукового пакета уже выполняется".to_string(); "Ein Sound-Paket wird bereits heruntergeladen".to_string()),
            Self::CatalogLoading => match lang {
                ZhCn => "音源清单还在加载，请稍候再试".to_string(),
                EnUs => "The sound catalog is still loading; please try again shortly"
                    .to_string(),
                FrFr => {
                    "Le catalogue de sons est encore en cours de chargement ; veuillez réessayer dans un instant"
                        .to_string()
                }
                EsEs => {
                    "El catálogo de sonidos aún se está cargando; inténtelo de nuevo en un momento"
                        .to_string()
                }
                PtBr => {
                    "O catálogo de sons ainda está carregando; tente novamente em instantes"
                        .to_string()
                }
                JaJp => {
                    "音源カタログはまだ読み込み中です。しばらくしてからもう一度お試しください".to_string()
                }
                KoKr => {
                    "음원 카탈로그를 아직 불러오고 있습니다. 잠시 후 다시 시도해 주세요".to_string()
                }
                RuRu => {
                    "Каталог звуков всё ещё загружается; попробуйте ещё раз чуть позже".to_string()
                }
                DeDe => {
                    "Der Sound-Katalog wird noch geladen; bitte versuchen Sie es gleich erneut"
                        .to_string()
                }
            },
            Self::AllInstalled => crate::l9!(lang; "清单里的音源都已安装".to_string(); "All sounds in the catalog are already installed".to_string(); "Tous les sons du catalogue sont déjà installés".to_string(); "Todos los sonidos del catálogo ya están instalados".to_string(); "Todos os sons do catálogo já estão instalados".to_string(); "カタログ内の音源はすべてインストール済みです".to_string(); "카탈로그의 음원이 모두 설치되어 있습니다".to_string(); "Все звуки из каталога уже установлены".to_string(); "Alle Sounds aus dem Katalog sind bereits installiert".to_string()),
            Self::Cancelling => crate::l9!(lang; "正在取消下载…".to_string(); "Cancelling the download…".to_string(); "Annulation du téléchargement…".to_string(); "Cancelando la descarga…".to_string(); "Cancelando o download…".to_string(); "ダウンロードをキャンセルしています…".to_string(); "다운로드를 취소하는 중…".to_string(); "Отмена загрузки…".to_string(); "Download wird abgebrochen…".to_string()),
            Self::Started { total, total_bytes } => {
                let size = crate::sound_library::format_size(total_bytes);
                match lang {
                    ZhCn => {
                        if total_bytes > 0 {
                            format!("开始下载 {total} 个音源（共约 {size}，按顺序进行，可继续用界面）")
                        } else {
                            format!("开始下载 {total} 个音源（按顺序进行，可继续用界面）")
                        }
                    }
                    EnUs => {
                        if total_bytes > 0 {
                            format!("Starting download — Sounds: {total} (about {size} in total, in order; you can keep using the UI)")
                        } else {
                            format!("Starting download — Sounds: {total} (in order; you can keep using the UI)")
                        }
                    }
                    FrFr => {
                        if total_bytes > 0 {
                            format!("Téléchargement en cours — Sons : {total} (environ {size} au total, dans l’ordre ; vous pouvez continuer à utiliser l’interface)")
                        } else {
                            format!("Téléchargement en cours — Sons : {total} (dans l’ordre ; vous pouvez continuer à utiliser l’interface)")
                        }
                    }
                    EsEs => {
                        if total_bytes > 0 {
                            format!("Iniciando la descarga — Sonidos: {total} (unos {size} en total, en orden; puedes seguir usando la interfaz)")
                        } else {
                            format!("Iniciando la descarga — Sonidos: {total} (en orden; puedes seguir usando la interfaz)")
                        }
                    }
                    PtBr => {
                        if total_bytes > 0 {
                            format!("Iniciando o download — Sons: {total} (cerca de {size} no total, em ordem; você pode continuar usando a interface)")
                        } else {
                            format!("Iniciando o download — Sons: {total} (em ordem; você pode continuar usando a interface)")
                        }
                    }
                    JaJp => {
                        if total_bytes > 0 {
                            format!("ダウンロード開始：{total} 件の音源（合計約 {size}、順番に進めます。操作は続けられます）")
                        } else {
                            format!("ダウンロード開始：{total} 件の音源（順番に進めます。操作は続けられます）")
                        }
                    }
                    KoKr => {
                        if total_bytes > 0 {
                            format!("다운로드 시작: 음원 {total}개(총 약 {size}, 순서대로 진행됩니다. 계속 사용할 수 있습니다)")
                        } else {
                            format!("다운로드 시작: 음원 {total}개(순서대로 진행됩니다. 계속 사용할 수 있습니다)")
                        }
                    }
                    RuRu => {
                        if total_bytes > 0 {
                            format!("Начало загрузки — Звуков: {total} (всего около {size}, по порядку; интерфейсом можно продолжать пользоваться)")
                        } else {
                            format!("Начало загрузки — Звуков: {total} (по порядку; интерфейсом можно продолжать пользоваться)")
                        }
                    }
                    DeDe => {
                        if total_bytes > 0 {
                            format!("Download wird gestartet — Sounds: {total} (insgesamt ca. {size}, der Reihe nach; die Oberfläche kann weiter benutzt werden)")
                        } else {
                            format!("Download wird gestartet — Sounds: {total} (der Reihe nach; die Oberfläche kann weiter benutzt werden)")
                        }
                    }
                }
            }
        }
    }
}

/// 下载工人线程里拼出的结局与进度读数文案闭集（T-FIX-458，形态同
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SoundLibraryDownloadOutcome {
    /// 单包下载成功。
    Installed { name: String },
    /// 一键下载全部：全部成功。
    AllDone { done: usize },
    /// 一键下载全部：有失败（失败件逐条点名，最多列三件，其余写「另有 N 件」；
    Partial {
        done: usize,
        total: usize,
        failures: Vec<String>,
    },
    /// 一键下载的进度 tick 读数（`index` 从 1 计）。
    #[allow(dead_code)]
    Progress {
        index: usize,
        total: usize,
        pack_name: String,
    },
    /// `T-FIX-554`：用户取消；`done` 是取消前已装好的数量（单包腿恒 0）。
    Cancelled { done: usize, total: usize },
}

impl SoundLibraryDownloadOutcome {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::Installed { name } => {
                crate::l9!(lang; format!("已安装：{name}"); format!("Installed: {name}"); format!("Installé : {name}"); format!("Instalado: {name}"); format!("Instalado: {name}"); format!("インストールしました：{name}"); format!("설치했습니다: {name}"); format!("Установлено: {name}"); format!("Installiert: {name}"))
            }
            Self::AllDone { done } => {
                crate::l9!(lang; format!("全部安装完成：{done} 个音源"); format!("All installed — Sounds: {done}"); format!("Tout est installé — Sons : {done}"); format!("Todo instalado — Sonidos: {done}"); format!("Tudo instalado — Sons: {done}"); format!("すべてインストール完了：{done} 件の音源"); format!("모두 설치 완료: 음원 {done}개"); format!("Всё установлено — Звуков: {done}"); format!("Alles installiert — Sounds: {done}"))
            }
            Self::Partial {
                done,
                total,
                failures,
            } => {
                let separator = match lang {
                    ZhCn | JaJp => "；",
                    _ => "; ",
                };
                let mut named = failures
                    .iter()
                    .take(3)
                    .map(String::as_str)
                    .collect::<Vec<&str>>()
                    .join(separator);
                if failures.len() > 3 {
                    let rest = failures.len() - 3;
                    named.push_str(separator);
                    named.push_str(&crate::l9!(lang; format!("另有 {rest} 件失败"); format!("{rest} more failed"); format!("{rest} autres échecs"); format!("{rest} fallos más"); format!("mais {rest} falhas"); format!("他 {rest} 件失敗"); format!("그 외 {rest}건 실패"); format!("ещё {rest} не удалось"); format!("{rest} weitere fehlgeschlagen")));
                }
                let failed = failures.len();
                let (head, tail) = crate::l9!(lang; (format!("完成 {done} / {total}；失败 {failed} 个"), " —— "); (format!("Done: {done} / {total}; Failed: {failed}"), " — "); ( format!("Terminé : {done} / {total} ; Échecs : {failed}"), " — ", ); ( format!("Completado: {done} / {total}; Fallidos: {failed}"), " — ", ); ( format!("Concluído: {done} / {total}; Falhas: {failed}"), " — ", ); (format!("完了：{done} / {total}；失敗 {failed} 件"), " —— "); (format!("완료: {done} / {total}; 실패 {failed}개"), " — "); ( format!("Готово: {done} / {total}; Не удалось: {failed}"), " — ", ); ( format!("Fertig: {done} / {total}; Fehlgeschlagen: {failed}"), " — ", ));
                if named.is_empty() {
                    head
                } else {
                    format!("{head}{tail}{named}")
                }
            }
            Self::Cancelled { done, total } => match lang {
                ZhCn => format!("已取消：本次未安装（完成 {done} / {total}）"),
                EnUs => format!("Cancelled — nothing installed this run (Done: {done} / {total})"),
                FrFr => format!(
                    "Annulé — rien n'a été installé cette fois (Terminé : {done} / {total})"
                ),
                EsEs => format!(
                    "Cancelado: no se instaló nada en esta ejecución (Completado: {done} / {total})"
                ),
                PtBr => format!(
                    "Cancelado: nada foi instalado nesta execução (Concluído: {done} / {total})"
                ),
                JaJp => format!(
                    "キャンセルしました：今回はインストールしていません（完了 {done} / {total}）"
                ),
                KoKr => {
                    format!("취소했습니다: 이번에는 설치하지 않았습니다(완료 {done} / {total})")
                }
                RuRu => {
                    format!("Отменено: в этот раз ничего не установлено (Готово: {done} / {total})")
                }
                DeDe => format!(
                    "Abgebrochen: Diesmal wurde nichts installiert (Fertig: {done} / {total})"
                ),
            },
            Self::Progress {
                index,
                total,
                pack_name,
            } => {
                crate::l9!(lang; format!("第 {index} / {total} 个 · {pack_name}"); format!("Item {index} / {total} · {pack_name}"); format!("Élément {index} / {total} · {pack_name}"); format!("Elemento {index} / {total} · {pack_name}"); format!("Item {index} / {total} · {pack_name}"); format!("{index} / {total} 個目 · {pack_name}"); format!("{index} / {total}번째 · {pack_name}"); format!("Позиция {index} / {total} · {pack_name}"); format!("Eintrag {index} / {total} · {pack_name}"))
            }
        }
    }
}

/// 删除用户库回调的状态行文案闭集（T-FIX-458，形态同
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SoundLibraryDeleteStatus {
    /// 删库成功，被删的库没有轨在用。
    Deleted { name: String },
    /// 删了正在用的库：哪些轨会没声。
    DeletedInUse { name: String, tracks: Vec<String> },
}

impl SoundLibraryDeleteStatus {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{JaJp, ZhCn};
        match self {
            Self::Deleted { name } => {
                crate::l9!(lang; format!("已删除：{name}"); format!("Deleted: {name}"); format!("Supprimé : {name}"); format!("Eliminado: {name}"); format!("Excluído: {name}"); format!("削除しました：{name}"); format!("삭제했습니다: {name}"); format!("Удалено: {name}"); format!("Gelöscht: {name}"))
            }
            Self::DeletedInUse { name, tracks } => {
                let separator = match lang {
                    ZhCn | JaJp => "、",
                    _ => ", ",
                };
                let listed: Vec<&String> = tracks.iter().take(3).collect();
                let listed = listed
                    .iter()
                    .map(|track| track.as_str())
                    .collect::<Vec<&str>>()
                    .join(separator);
                let extra = tracks.len().saturating_sub(3);
                let rest = if extra > 0 {
                    crate::l9!(lang; format!(" 等共 {extra} 条"); format!(" (+{extra} more)"); format!(" (+{extra} de plus)"); format!(" (+{extra} más)"); format!(" (+{extra} a mais)"); format!(" 他 {extra} 件"); format!(" 외 {extra}개"); format!(" (+ещё {extra})"); format!(" (+{extra} weitere)"))
                } else {
                    String::new()
                };
                let count = tracks.len();
                crate::l9!(lang; format!( "已删除「{name}」，但有 {count} 条轨正在用它，现在会没声：{listed}{rest}。下面已筛出这件音源的下载项——点「下载」装回来，或在这些轨上换别的音源。" ); format!( "Deleted “{name}”. Tracks using it: {count} — {listed}{rest}. They will now be silent. The download items for this sound have been filtered below — click “Download” to reinstall it, or switch these tracks to another sound." ); format!( "« {name} » supprimé. Pistes qui l’utilisent : {count} — {listed}{rest}. Elles seront désormais muettes. Les éléments téléchargeables pour ce son ont été filtrés ci-dessous — cliquez sur « Télécharger » pour le réinstaller, ou remplacez-le sur ces pistes." ); format!( "Se eliminó «{name}». Pistas que lo usan: {count} — {listed}{rest}. Ahora quedarán en silencio. Los elementos descargables de este sonido se han filtrado abajo: haz clic en «Descargar» para reinstalarlo, o cambia el sonido de estas pistas por otro." ); format!( "«{name}» excluído. Faixas que o utilizam: {count} — {listed}{rest}. Elas ficarão em silêncio agora. Os itens para download deste som foram filtrados abaixo: clique em «Baixar» para reinstalá-lo ou troque o som destas faixas por outro." ); format!( "「{name}」を削除しました。ただし {count} 本のトラックが使用中のため音が出なくなります：{listed}{rest}。この音源のダウンロード項目は下に絞り込んであります。「ダウンロード」を押して戻すか、これらのトラックで別の音源に替えてください。" ); format!( "“{name}”을(를) 삭제했습니다. 하지만 {count}개 트랙이 사용 중이라 이제 소리가 나지 않습니다: {listed}{rest}. 이 음원의 다운로드 항목은 아래에 걸러져 있습니다. “다운로드”를 눌러 다시 설치하거나, 해당 트랙에서 다른 음원으로 바꾸세요." ); format!( "«{name}» удалено. Треков, использующих его: {count} — {listed}{rest}. Теперь они будут без звука. Элементы для загрузки этого звука отфильтрованы ниже — нажмите «Скачать», чтобы установить его заново, или замените звук на этих треках." ); format!( "„{name}“ gelöscht. Spuren, die ihn verwenden: {count} — {listed}{rest}. Sie werden jetzt stumm sein. Die Download-Einträge für diesen Sound sind unten gefiltert — klicken Sie auf „Herunterladen“, um ihn wieder zu installieren, oder wechseln Sie auf diesen Spuren zu einem anderen Sound." ))
            }
        }
    }
}

/// 「用到当前轨」回调的状态行文案闭集（T-FIX-458，形态同
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SoundLibraryUsePackStatus {
    /// 这个装配没有撤销会话。
    NoUndoSession,
    /// 混音台还没有可用的轨。
    NoTrack,
    /// 包里没找到能直接用的 .sfz。
    Incomplete { pack_name: String },
    /// ⭐ T-FIX-2019207：点下就同步置位的中间态（首反馈不等工作线程与事件循环）。
    Switching { pack_name: String },
    /// 已用到某条轨。
    Applied {
        pack_name: String,
        track_name: String,
    },
    /// 包里的 SFZ 不可用或缺引用样本：拒绝绑定并如实披露原因（保留原音源）。
    Rejected {
        pack_name: String,
        track_name: String,
        reason: String,
    },
}

impl SoundLibraryUsePackStatus {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::NoUndoSession => match lang {
                ZhCn => "这个装配没有撤销会话，用不了「用到当前轨」。".to_string(),
                EnUs => {
                    "This setup has no undo session, so “Use on current track” is unavailable."
                        .to_string()
                }
                FrFr => {
                    "Cette configuration n’a pas de session d’annulation : « Utiliser sur la piste active » est indisponible."
                        .to_string()
                }
                EsEs => {
                    "Esta configuración no tiene sesión de deshacer, por lo que «Usar en la pista actual» no está disponible."
                        .to_string()
                }
                PtBr => {
                    "Esta configuração não tem sessão de desfazer, então «Usar na faixa atual» está indisponível."
                        .to_string()
                }
                JaJp => {
                    "このセットアップには取り消しセッションがないため、「現在のトラックで使う」は利用できません。"
                        .to_string()
                }
                KoKr => {
                    "이 설정에는 실행 취소 세션이 없어 “현재 트랙에 사용”을 이용할 수 없습니다."
                        .to_string()
                }
                RuRu => {
                    "У этой конфигурации нет сеанса отмены, поэтому «Использовать на текущем треке» недоступно."
                        .to_string()
                }
                DeDe => {
                    "Diese Konfiguration hat keine Rückgängig-Sitzung, daher ist „Auf aktuellem Track verwenden“ nicht verfügbar."
                        .to_string()
                }
            },
            Self::NoTrack => match lang {
                ZhCn => "混音台还没有可用的轨：先在混音台选一条轨，再回来点这里。".to_string(),
                EnUs => {
                    "The mixer has no usable track yet: pick a track in the mixer first, then come back here."
                        .to_string()
                }
                FrFr => {
                    "La table de mixage n’a pas encore de piste utilisable : choisissez d’abord une piste dans la table de mixage, puis revenez ici."
                        .to_string()
                }
                EsEs => {
                    "La mesa de mezclas aún no tiene ninguna pista utilizable: elige primero una pista en la mesa de mezclas y vuelve aquí."
                        .to_string()
                }
                PtBr => {
                    "O mixer ainda não tem nenhuma faixa utilizável: escolha primeiro uma faixa no mixer e volte aqui."
                        .to_string()
                }
                JaJp => {
                    "ミキサーにはまだ利用できるトラックがありません。まずミキサーでトラックを選んでから、ここに戻ってください。"
                        .to_string()
                }
                KoKr => {
                    "믹서에 아직 사용할 수 있는 트랙이 없습니다. 먼저 믹서에서 트랙을 선택한 뒤 여기로 돌아오세요."
                        .to_string()
                }
                RuRu => {
                    "В микшере пока нет доступных треков: сначала выберите трек в микшере, а затем вернитесь сюда."
                        .to_string()
                }
                DeDe => {
                    "Das Mischpult hat noch keine verwendbare Spur: Wählen Sie zuerst eine Spur im Mischpult und kommen Sie dann hierher zurück."
                        .to_string()
                }
            },
            Self::Incomplete { pack_name } => crate::l9!(lang; format!( "「{pack_name}」装得不完整：包里没找到能直接用的 .sfz。请在混音台手动指定文件。" ); format!( "“{pack_name}” is incompletely installed: no directly usable .sfz was found in the pack. Please specify the file manually in the mixer." ); format!( "« {pack_name} » est installé de façon incomplète : aucun .sfz directement utilisable n’a été trouvé dans le pack. Veuillez indiquer le fichier manuellement dans la table de mixage." ); format!( "«{pack_name}» está instalado de forma incompleta: no se encontró ningún .sfz directamente utilizable en el paquete. Especifica el archivo manualmente en la mesa de mezclas." ); format!( "«{pack_name}» está instalado de forma incompleta: nenhum .sfz diretamente utilizável foi encontrado no pacote. Especifique o arquivo manualmente no mixer." ); format!( "「{pack_name}」のインストールが不完全です。パック内に直接使える .sfz が見つかりませんでした。ミキサーでファイルを手動で指定してください。" ); format!( "“{pack_name}” 설치가 불완전합니다. 팩에서 바로 사용할 수 있는 .sfz를 찾지 못했습니다. 믹서에서 파일을 직접 지정해 주세요." ); format!( "«{pack_name}» установлен не полностью: в пакете не найден .sfz, который можно использовать напрямую. Укажите файл вручную в микшере." ); format!( "„{pack_name}“ ist unvollständig installiert: Im Paket wurde keine direkt verwendbare .sfz gefunden. Bitte geben Sie die Datei manuell im Mischpult an." )),
            Self::Switching { pack_name } => crate::l9!(lang; format!("正在把「{pack_name}」换到选中轨…"); format!( "Switching “{pack_name}” onto the selected track…" ); format!( "Remplacement par « {pack_name} » sur la piste sélectionnée…" ); format!( "Cambiando a «{pack_name}» en la pista seleccionada…" ); format!( "Trocando para «{pack_name}» na faixa selecionada…" ); format!( "「{pack_name}」を選択中のトラックに切り替えています…" ); format!( "“{pack_name}”(으)로 선택한 트랙을 바꾸는 중…" ); format!( "Переключаю на «{pack_name}» на выбранной дорожке…" ); format!( "„{pack_name}“ wird auf die ausgewählte Spur umgestellt…" )),
            Self::Applied {
                pack_name,
                track_name,
            } => crate::l9!(lang; format!("已把「{pack_name}」用到「{track_name}」。回到工程按播放就有声音。"); format!( "“{pack_name}” is now used on “{track_name}”. Go back to the project and press play to hear it." ); format!( "« {pack_name} » est désormais utilisé sur « {track_name} ». Retournez au projet et lancez la lecture pour l’entendre." ); format!( "«{pack_name}» ya se usa en «{track_name}». Vuelve al proyecto y pulsa reproducir para escucharlo." ); format!( "«{pack_name}» agora está sendo usado em «{track_name}». Volte ao projeto e pressione reproduzir para ouvi-lo." ); format!( "「{pack_name}」を「{track_name}」で使うようにしました。プロジェクトに戻って再生すると音が聞こえます。" ); format!( "“{pack_name}”을(를) “{track_name}”에서 사용하도록 했습니다. 프로젝트로 돌아가 재생을 누르면 소리가 납니다." ); format!( "«{pack_name}» теперь используется на «{track_name}». Вернитесь к проекту и нажмите воспроизведение, чтобы услышать звук." ); format!( "„{pack_name}“ wird jetzt auf „{track_name}“ verwendet. Gehen Sie zurück zum Projekt und drücken Sie Wiedergabe, um es zu hören." )),
            Self::Rejected {
                pack_name,
                track_name,
                reason,
            } => crate::l9!(lang; format!("无法把「{pack_name}」用到「{track_name}」：{reason}。当前音源保持不变。"); format!( "Can't use “{pack_name}” on “{track_name}”: {reason}. The current sound is unchanged." ); format!( "Impossible d'utiliser « {pack_name} » sur « {track_name} » : {reason}. Le son actuel reste inchangé." ); format!( "No se puede usar «{pack_name}» en «{track_name}»: {reason}. El sonido actual no cambia." ); format!( "Não é possível usar «{pack_name}» em «{track_name}»: {reason}. O som atual foi mantido." ); format!( "「{pack_name}」を「{track_name}」で使えません：{reason}。現在の音源はそのままです。" ); format!( "“{pack_name}”을(를) “{track_name}”에서 사용할 수 없습니다: {reason}. 현재 음원은 그대로 유지됩니다." ); format!( "Не удаётся использовать «{pack_name}» на «{track_name}»: {reason}. Текущий звук сохранён." ); format!( "„{pack_name}“ kann nicht auf „{track_name}“ verwendet werden: {reason}. Der aktuelle Sound bleibt unverändert." )),
        }
    }
}

/// 音源库扫描的状态行文案闭集（T-FIX-458，形态同
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SoundLibraryScanStatus {
    /// 正在扫描已安装音源库。
    Scanning,
    /// ⭐ `T-FIX-626`：按库进度（已处理 / 总数 / 当前库目录名；库名不译，原样进占位）。
    ScanningAt {
        done: usize,
        total: usize,
        library_name: String,
    },
    /// ⭐ `T-FIX-626`：取消已受理，等当前这件库收尾。
    Cancelling,
    /// ⭐ `T-FIX-626`：已取消，列表仍是上一次完整快照（⛔ 不留半份列表）。
    Cancelled,
    /// 安装快照扫描整体失败（错误原文原样进占位，不译）。
    ScanFailed { error: String },
}

impl SoundLibraryScanStatus {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::Scanning => {
                crate::l9!(lang; "正在扫描音源库…".to_string(); "Scanning the sound library…".to_string(); "Analyse de la bibliothèque de sons…".to_string(); "Escaneando la biblioteca de sonidos…".to_string(); "Verificando a biblioteca de sons…".to_string(); "音源ライブラリをスキャン中…".to_string(); "사운드 라이브러리를 검사하고 있습니다…".to_string(); "Сканирование библиотеки звуков…".to_string(); "Sound-Bibliothek wird gescannt…".to_string())
            }
            Self::ScanningAt {
                done,
                total,
                library_name,
            } => match lang {
                ZhCn => format!("正在扫描音源库…（{done}/{total}：{library_name}）"),
                EnUs => format!("Scanning the sound library… ({done}/{total}: {library_name})"),
                FrFr => {
                    format!("Analyse de la bibliothèque de sons… ({done}/{total} : {library_name})")
                }
                EsEs => {
                    format!("Escaneando la biblioteca de sonidos… ({done}/{total}: {library_name})")
                }
                PtBr => {
                    format!("Verificando a biblioteca de sons… ({done}/{total}: {library_name})")
                }
                JaJp => format!("音源ライブラリをスキャン中…（{done}/{total}：{library_name}）"),
                KoKr => format!(
                    "사운드 라이브러리를 검사하고 있습니다…({done}/{total}: {library_name})"
                ),
                RuRu => format!("Сканирование библиотеки звуков… ({done}/{total}: {library_name})"),
                DeDe => format!("Sound-Bibliothek wird gescannt… ({done}/{total}: {library_name})"),
            },
            Self::Cancelling => match lang {
                ZhCn => "正在取消扫描（列表仍是上次完整快照）…".to_string(),
                EnUs => "Cancelling the scan (the list is still the last complete snapshot)…"
                    .to_string(),
                FrFr => "Annulation de l’analyse (la liste reste la dernière copie complète)…"
                    .to_string(),
                EsEs => "Cancelando el escaneo (la lista sigue siendo la última copia completa)…"
                    .to_string(),
                PtBr => {
                    "Cancelando a verificação (a lista continua sendo a última cópia completa)…"
                        .to_string()
                }
                JaJp => {
                    "スキャンをキャンセルしています（リストは前回の完全なスナップショットのまま）…"
                        .to_string()
                }
                KoKr => {
                    "검사를 취소하는 중입니다(목록은 마지막 전체 스냅샷 그대로입니다)…".to_string()
                }
                RuRu => {
                    "Отмена сканирования (список остаётся последней полной копией)…".to_string()
                }
                DeDe => "Scan wird abgebrochen (die Liste bleibt der letzte vollständige Stand)…"
                    .to_string(),
            },
            Self::Cancelled => match lang {
                ZhCn => "扫描已取消（列表仍是上次完整快照）".to_string(),
                EnUs => "Scan cancelled (the list is still the last complete snapshot)".to_string(),
                FrFr => "Analyse annulée (la liste reste la dernière copie complète)".to_string(),
                EsEs => {
                    "Escaneo cancelado (la lista sigue siendo la última copia completa)".to_string()
                }
                PtBr => "Verificação cancelada (a lista continua sendo a última cópia completa)"
                    .to_string(),
                JaJp => {
                    "スキャンはキャンセルされました（リストは前回の完全なスナップショットのまま）"
                        .to_string()
                }
                KoKr => "검사가 취소되었습니다(목록은 마지막 전체 스냅샷 그대로입니다)".to_string(),
                RuRu => {
                    "Сканирование отменено (список остаётся последней полной копией)".to_string()
                }
                DeDe => {
                    "Scan abgebrochen (die Liste bleibt der letzte vollständige Stand)".to_string()
                }
            },
            Self::ScanFailed { error } => {
                crate::l9!(lang; format!("音源库扫描失败：{error}"); format!("Sound library scan failed: {error}"); format!("Échec de l’analyse de la bibliothèque de sons : {error}"); format!("Error al escanear la biblioteca de sonidos: {error}"); format!("Falha ao verificar a biblioteca de sons: {error}"); format!("音源ライブラリのスキャンに失敗しました：{error}"); format!("사운드 라이브러리 검사에 실패했습니다: {error}"); format!("Не удалось просканировать библиотеку звуков: {error}"); format!("Scan der Sound-Bibliothek fehlgeschlagen: {error}"))
            }
        }
    }

    /// ⭐ `T-FIX-626`：这条状态行是否仍是"扫描中"（`Scanning` 或任一语的
    pub(super) fn is_scan_in_progress_text(text: &str) -> bool {
        crate::cli::Language::ALL.iter().any(|lang| {
            let scanning = Self::Scanning.text_in(*lang);
            if text == scanning.as_str() {
                return true;
            }
            let sample = Self::ScanningAt {
                done: 0,
                total: 0,
                library_name: String::new(),
            }
            .text_in(*lang);
            let prefix = sample
                .split("（")
                .next()
                .or_else(|| sample.split('(').next());
            prefix.is_some_and(|prefix| prefix.len() > 4 && text.starts_with(prefix.trim_end()))
        })
    }
}

/// 缺声救援面板的状态行文案闭集（T-FIX-463，形态同
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MissingSoundsOpenStatus {
    /// 这件包还没下载：点「下载」，装好后自动换到某条轨上。
    PackNotDownloaded {
        pack_name: String,
        track_name: String,
    },
    /// 工程原本用的那件包：点「下载」，装好后自动换回某条轨上。
    OriginalPack { name: String, track_name: String },
}

impl MissingSoundsOpenStatus {
    /// 在 `lang` 下的完整状态行文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, lang: crate::cli::Language) -> String {
        match self {
            Self::PackNotDownloaded {
                pack_name,
                track_name,
            } => {
                crate::l9!(lang; format!( "「{pack_name}」还没下载。点右边的「下载」，装好之后我会自动把它换到「{track_name}」上。" ); format!( "“{pack_name}” isn't downloaded yet. Tap “Download” on the right; once it's installed I'll swap it onto “{track_name}” automatically." ); format!( "« {pack_name} » n'est pas encore téléchargé. Appuyez sur « Télécharger » à droite ; une fois installé, je le mettrai automatiquement sur « {track_name} »." ); format!( "«{pack_name}» aún no está descargado. Pulsa «Descargar» a la derecha; una vez instalado, lo pondré automáticamente en «{track_name}»." ); format!( "«{pack_name}» ainda não foi baixado. Toque em «Baixar» à direita; depois de instalado, vou colocá-lo automaticamente em «{track_name}»." ); format!( "「{pack_name}」はまだダウンロードされていません。右の「ダウンロード」を押してください。インストールが終わったら、自動で「{track_name}」に差し替えます。" ); format!( "“{pack_name}”이(가) 아직 다운로드되지 않았습니다. 오른쪽의 “다운로드”를 누르세요. 설치가 끝나면 자동으로 “{track_name}”에 바꿔 놓겠습니다." ); format!( "«{pack_name}» ещё не загружен. Нажмите «Скачать» справа; после установки я автоматически поставлю его на «{track_name}»." ); format!( "„{pack_name}“ ist noch nicht heruntergeladen. Tippen Sie rechts auf „Herunterladen“; sobald es installiert ist, setze ich es automatisch auf „{track_name}“ ein." ))
            }
            Self::OriginalPack { name, track_name } => {
                crate::l9!(lang; format!( "这是工程原本用的「{name}」。点右边的「下载」，装好之后我会自动把它换回「{track_name}」。" ); format!( "This is the original “{name}” the project used. Tap “Download” on the right; once it's installed I'll swap it back onto “{track_name}” automatically." ); format!( "C'est le « {name} » d'origine utilisé par le projet. Appuyez sur « Télécharger » à droite ; une fois installé, je le remettrai automatiquement sur « {track_name} »." ); format!( "Este es el «{name}» original que usaba el proyecto. Pulsa «Descargar» a la derecha; una vez instalado, lo volveré a poner automáticamente en «{track_name}»." ); format!( "Este é o «{name}» original usado pelo projeto. Toque em «Baixar» à direita; depois de instalado, vou colocá-lo de volta automaticamente em «{track_name}»." ); format!( "これはプロジェクトがもともと使っていた「{name}」です。右の「ダウンロード」を押してください。インストールが終わったら、自動で「{track_name}」に戻します。" ); format!( "이것은 프로젝트가 원래 사용하던 “{name}”입니다. 오른쪽의 “다운로드”를 누르세요. 설치가 끝나면 자동으로 “{track_name}”에 다시 바꿔 놓겠습니다." ); format!( "Это исходный «{name}», который использовал проект. Нажмите «Скачать» справа; после установки я автоматически верну его на «{track_name}»." ); format!( "Das ist das ursprüngliche „{name}“, das das Projekt verwendet hat. Tippen Sie rechts auf „Herunterladen“; sobald es installiert ist, setze ich es automatisch wieder auf „{track_name}“ ein." ))
            }
        }
    }
}

/// 缺声救援面板的通知文案闭集（T-FIX-463，形态同
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MissingSoundsNotice {
    /// 这件音源不在内置清单里，没法一键下载。
    NotInCatalog,
    /// 音源都换好了。
    AllSwapped,
    /// 包里没找到能直接用的 .sfz：换不上，提示手动指定。
    NoUsableSfz { name: String },
    /// 已自动换上多件（「名（轨名）」清单）。
    Swapped { swapped: Vec<String> },
    /// 已换上一件。
    SwappedOne { name: String },
    /// 救援行「复制原因」成功：条数即缺样本条数（不是笼统 1 条）。
    ReasonsCopied { count: usize },
    /// 救援行「复制原因」失败：把平台/剪贴板错误原文交给用户（⛔ 不静默）。
    ReasonsCopyFailed { reason: String },
    /// 用户点了「忽略，不再提醒」：已记住这个工程（T-FIX-2015929）。
    IgnoredForProject,
    /// 内置样本/未落盘工程没有可持久化的路径：忽略只对本次会话生效。
    IgnoredForSessionOnly,
    /// T-FIX-2016042：点了「重试」后这条轨的音源找到了，已从缺失列表里去掉。
    RetryResolved { track_name: String },
    /// T-FIX-2016042：点了「重试」后这条轨的音源还是没找到。
    RetryStillMissing { track_name: String },
    /// T-FIX-2016042：点了「选择本地 SFZ」，选中的文件与当前绑定的是同一条路径。
    LocalPickSamePath { name: String },
    /// T-FIX-2021006：选中的本地 SFZ 不能发声/缺样本，绑定保持不变。
    LocalPickInvalid { name: String, reason: String },
}

impl MissingSoundsNotice {
    /// 在 `lang` 下的完整通知文案。中文态与旧实现逐字相同（单测钉死）。
    #[must_use]
    pub(super) fn text_in(self, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::NotInCatalog => match lang {
                ZhCn => {
                    "这件音源不在内置清单里，没法一键下载。你可以换成同类音源，或自己把 .sfz 装好后在混音台指定。"
                        .to_string()
                }
                EnUs => {
                    "This sound isn't in the built-in catalog, so it can't be downloaded in one tap. You can swap in a similar sound, or install the .sfz yourself and point to it in the mixer."
                        .to_string()
                }
                FrFr => {
                    "Ce son ne figure pas dans le catalogue intégré ; impossible de le télécharger en un geste. Vous pouvez le remplacer par un son similaire, ou installer le .sfz vous-même puis le désigner dans la console de mixage."
                        .to_string()
                }
                EsEs => {
                    "Este sonido no está en el catálogo integrado, así que no se puede descargar con un toque. Puedes cambiarlo por un sonido similar, o instalar el .sfz tú mismo y asignarlo en la mesa de mezclas."
                        .to_string()
                }
                PtBr => {
                    "Este som não está no catálogo integrado, então não pode ser baixado com um toque. Você pode trocá-lo por um som semelhante, ou instalar o .sfz e apontá-lo no mixer."
                        .to_string()
                }
                JaJp => {
                    "この音源は内蔵カタログにないため、ワンタップでダウンロードできません。同類の音源に換えるか、.sfz を自分でインストールしてミキサーで指定してください。"
                        .to_string()
                }
                KoKr => {
                    "이 음원은 내장 목록에 없어 한 번의 탭으로 다운로드할 수 없습니다. 비슷한 음원으로 바꾸거나, .sfz를 직접 설치한 뒤 믹서에서 지정하세요."
                        .to_string()
                }
                RuRu => {
                    "Этого звука нет во встроенном каталоге, поэтому скачать его одним нажатием нельзя. Можно заменить его похожим звуком или установить .sfz самостоятельно и указать его в микшере."
                        .to_string()
                }
                DeDe => {
                    "Dieser Sound steht nicht im integrierten Katalog und kann nicht per Fingertipp geladen werden. Sie können einen ähnlichen Sound einsetzen oder die .sfz selbst installieren und im Mischpult zuweisen."
                        .to_string()
                }
            },
            Self::AllSwapped => match lang {
                ZhCn => "音源都换好了，现在按播放就有声音。".to_string(),
                EnUs => {
                    "All sounds have been swapped; press play and you'll hear them now."
                        .to_string()
                }
                FrFr => {
                    "Tous les sons ont été remplacés ; appuyez sur lecture et vous les entendrez."
                        .to_string()
                }
                EsEs => {
                    "Todos los sonidos ya están cambiados; pulsa reproducir y ya se oirán."
                        .to_string()
                }
                PtBr => {
                    "Todos os sons já foram trocados; pressione reproduzir e você já os ouvirá."
                        .to_string()
                }
                JaJp => "音源はすべて差し替え済みです。今すぐ再生すれば音が鳴ります。".to_string(),
                KoKr => "음원이 모두 교체되었습니다. 지금 재생하면 소리가 납니다。".to_string(),
                RuRu => "Все звуки заменены; нажмите воспроизведение — звук уже будет.".to_string(),
                DeDe => {
                    "Alle Sounds sind ausgetauscht; drücken Sie Wiedergabe und Sie hören sie jetzt."
                        .to_string()
                }
            },
            Self::NoUsableSfz { name } => crate::l9!(lang; format!( "「{name}」装好了，但这个音源包里没找到能直接用的 .sfz。请在混音台给这条轨手动指定音源。" ); format!( "“{name}” is installed, but no directly usable .sfz was found in this sound pack. Please assign a sound to this track manually in the mixer." ); format!( "« {name} » est installé, mais aucun .sfz directement utilisable n'a été trouvé dans ce pack. Veuillez assigner manuellement un son à cette piste dans la console de mixage." ); format!( "«{name}» está instalado, pero no se encontró ningún .sfz utilizable directamente en este paquete. Asigna manualmente un sonido a esta pista en la mesa de mezclas." ); format!( "«{name}» está instalado, mas nenhum .sfz utilizável diretamente foi encontrado neste pacote. Atribua manualmente um som a esta faixa no mixer." ); format!( "「{name}」はインストール済みですが、この音源パック内に直接使える .sfz が見つかりませんでした。ミキサーでこのトラックに音源を手動で指定してください。" ); format!( "“{name}”이(가) 설치되었지만, 이 사운드 팩에서 바로 사용할 수 있는 .sfz를 찾지 못했습니다. 믹서에서 이 트랙에 음원을 직접 지정해 주세요." ); format!( "«{name}» установлен, но в этом звуковом пакете не нашлось напрямую пригодного .sfz. Назначьте звук этой дорожке вручную в микшере." ); format!( "„{name}“ ist installiert, aber in diesem Sound-Paket wurde keine direkt verwendbare .sfz gefunden. Bitte weisen Sie dieser Spur manuell einen Sound im Mischpult zu." )),
            Self::Swapped { swapped } => {
                let separator = match lang {
                    ZhCn | JaJp => "、",
                    _ => ", ",
                };
                let joined = swapped.join(separator);
                crate::l9!(lang; format!("装好了，已自动换上：{joined}。按播放就有声音了。"); format!( "Installed and swapped in automatically: {joined}. Press play and you'll hear them." ); format!( "Installé et remplacé automatiquement : {joined}. Appuyez sur lecture et vous les entendrez." ); format!( "Instalado y cambiado automáticamente: {joined}. Pulsa reproducir y ya se oirán." ); format!( "Instalado e trocado automaticamente: {joined}. Pressione reproduzir e você já os ouvirá." ); format!("インストール済み、自動で差し替えました：{joined}。再生すれば音が鳴ります。"); format!("설치되어 자동으로 교체되었습니다: {joined}. 재생하면 소리가 납니다."); format!( "Установлено и автоматически заменено: {joined}. Нажмите воспроизведение — звук уже будет." ); format!( "Installiert und automatisch ausgetauscht: {joined}. Drücken Sie Wiedergabe und Sie hören sie." ))
            }
            Self::SwappedOne { name } => crate::l9!(lang; format!("已换上「{name}」，这条轨现在按播放就有声音了。"); format!("“{name}” is now on this track; press play and you'll hear it."); format!( "« {name} » est maintenant sur cette piste ; appuyez sur lecture et vous l'entendrez." ); format!("«{name}» ya está en esta pista; pulsa reproducir y ya se oirá."); format!("«{name}» já está nesta faixa; pressione reproduzir e você já o ouvirá."); format!("「{name}」に差し替えました。このトラックは今すぐ再生すれば音が鳴ります。"); format!("“{name}”으로 교체되었습니다. 이 트랙은 지금 재생하면 소리가 납니다."); format!("«{name}» поставлен на эту дорожку; нажмите воспроизведение — звук уже будет."); format!("„{name}“ ist jetzt auf dieser Spur; drücken Sie Wiedergabe und Sie hören ihn.")),
            Self::ReasonsCopied { count } => crate::l9!(lang; format!("已复制 {count} 条缺样本原因（含路径、理由和读取器原文）。"); format!("Copied {count} missing-sample reason(s), including path, reason and reader detail."); format!("{count} raison(s) de sample manquant copiée(s), avec chemin, raison et détail du lecteur."); format!("Se copiaron {count} motivo(s) de muestra faltante, con ruta, motivo y detalle del lector."); format!("{count} motivo(s) de sample ausente copiado(s), com caminho, motivo e detalhe do leitor."); format!("欠落サンプルの理由 {count} 件をコピーしました（パス・理由・リーダー原文を含む）。"); format!("누락 샘플 이유 {count}건을 복사했습니다(경로·이유·리더 원문 포함)."); format!("Скопировано причин отсутствующих сэмплов: {count} (путь, причина и текст читателя)."); format!("{count} Begründung(en) für fehlende Samples kopiert (Pfad, Grund und Reader-Text).")),
            Self::ReasonsCopyFailed { reason } => crate::l9!(lang; format!("复制原因失败：{reason}。可重试，或手动选中行内文本复制。"); format!("Couldn't copy the reasons: {reason}. Try again, or select the row text and copy it manually."); format!("Échec de la copie des raisons : {reason}. Réessayez ou sélectionnez le texte de la ligne pour le copier."); format!("No se pudieron copiar los motivos: {reason}. Reintenta o selecciona el texto de la fila para copiarlo."); format!("Falha ao copiar os motivos: {reason}. Tente de novo ou selecione o texto da linha para copiar."); format!("理由のコピーに失敗しました：{reason}。再試行するか、行内のテキストを選択してコピーしてください。"); format!("이유 복사 실패: {reason}. 다시 시도하거나 행의 텍스트를 선택해 복사하세요."); format!("Не удалось скопировать причины: {reason}. Повторите попытку или выделите текст строки и скопируйте вручную."); format!("Begründungen konnten nicht kopiert werden: {reason}. Erneut versuchen oder den Zeilentext markieren und manuell kopieren.")),
            Self::IgnoredForProject => crate::l9!(lang; "已忽略这个工程的缺音源提醒；轨道与检查器里的标记、下载入口还在。".to_string(); "Missing-sound reminders are off for this project; the track and inspector markers and download entry are still there.".to_string(); "Les rappels de sons manquants sont désactivés pour ce projet ; les marqueurs dans les pistes et l'inspecteur, ainsi que l'entrée de téléchargement, restent visibles.".to_string(); "Los avisos de sonidos faltantes están desactivados para este proyecto; los marcadores en las pistas y el inspector, y la entrada de descarga, siguen ahí.".to_string(); "Os avisos de sons ausentes estão desativados para este projeto; os marcadores nas faixas e no inspetor, e a entrada de download, continuam lá.".to_string(); "このプロジェクトでは音源欠落の通知を表示しません。トラックとインスペクターの表示、ダウンロード入口は残っています。".to_string(); "이 프로젝트에서는 음원 누락 알림을 표시하지 않습니다. 트랙과 인스펙터의 표시 및 다운로드 입구는 그대로 남아 있습니다.".to_string(); "Напоминания об отсутствующих звуках для этого проекта отключены; маркеры на дорожках и в инспекторе и вход для загрузки остались.".to_string(); "Die Erinnerung an fehlende Sounds ist für dieses Projekt aus; die Markierungen in Spur und Inspektor sowie der Download-Einstieg bleiben sichtbar.".to_string()),
            Self::IgnoredForSessionOnly => crate::l9!(lang; "这是内置样本，没有工程文件；忽略只对本次会话有效。".to_string(); "This is a built-in sample with no project file; the ignore applies to this session only.".to_string(); "Il s'agit d'un exemple intégré sans fichier de projet ; l'ignorance ne vaut que pour cette session.".to_string(); "Es una muestra integrada sin archivo de proyecto; la omisión solo se aplica a esta sesión.".to_string(); "Esta é uma amostra integrada sem arquivo de projeto; a omissão vale apenas para esta sessão.".to_string(); "これは内蔵サンプルでプロジェクトファイルがありません。無視は今回のセッションだけ有効です。".to_string(); "내장 샘플이라 프로젝트 파일이 없습니다. 무시는 이번 세션에만 적용됩니다.".to_string(); "Это встроенный образец без файла проекта; игнорирование действует только в этом сеансе.".to_string(); "Dies ist ein integriertes Beispiel ohne Projektdatei; das Ignorieren gilt nur für diese Sitzung.".to_string()),
            Self::RetryResolved { track_name } => crate::l9!(lang; format!("重试后「{track_name}」的音源找到了，已从缺失列表里去掉，按播放就有声音。"); format!("Retrying found the sound for “{track_name}”; it's off the missing list now, so press play and you'll hear it."); format!("Après un nouvel essai, le son de « {track_name} » a été trouvé ; il n'est plus dans la liste des sons manquants, appuyez sur lecture et vous l'entendrez."); format!("Al reintentarlo se encontró el sonido de «{track_name}»; ya no está en la lista de faltantes, pulsa reproducir y ya se oirá."); format!("Ao tentar novamente, o som de «{track_name}» foi encontrado; ele saiu da lista de ausentes, então pressione reproduzir e você já o ouvirá."); format!("再試行で「{track_name}」の音源が見つかり、欠落リストから外れました。再生すれば音が鳴ります。"); format!("다시 시도해서 “{track_name}” 음원을 찾았습니다. 누락 목록에서 빠졌으니 재생하면 소리가 납니다."); format!("Повторная попытка нашла звук для «{track_name}»; он убран из списка отсутствующих — нажмите воспроизведение, и звук будет."); format!("Ein erneuter Versuch hat den Sound für „{track_name}“ gefunden; er steht nicht mehr auf der Liste der fehlenden Sounds — drücken Sie Wiedergabe und Sie hören ihn.")),
            Self::RetryStillMissing { track_name } => crate::l9!(lang; format!("「{track_name}」的音源还是没找到。可以先选本地 SFZ，或去音源管理装好后再重试。"); format!("The sound for “{track_name}” is still missing. Pick a local SFZ first, or install it in the Sound Library and retry."); format!("Le son de « {track_name} » est toujours manquant. Choisissez d'abord un SFZ local, ou installez-le dans la bibliothèque de sons puis réessayez."); format!("El sonido de «{track_name}» sigue faltando. Elige primero un SFZ local, o instálalo en la biblioteca de sonidos y reintenta."); format!("O som de «{track_name}» continua ausente. Escolha primeiro um SFZ local, ou instale-o na biblioteca de sons e tente novamente."); format!("「{track_name}」の音源はまだ見つかりません。まずローカル SFZ を選ぶか、音源ライブラリにインストールしてから再試行してください。"); format!("“{track_name}” 음원을 아직 찾지 못했습니다. 먼저 로컬 SFZ를 선택하거나 음원 라이브러리에 설치한 뒤 다시 시도하세요."); format!("Звук для «{track_name}» по-прежнему не найден. Сначала выберите локальный SFZ или установите его в библиотеке и повторите попытку."); format!("Der Sound für „{track_name}“ fehlt weiterhin. Wählen Sie zuerst eine lokale SFZ, oder installieren Sie ihn in der Soundbibliothek und versuchen Sie es erneut.")),
            Self::LocalPickSamePath { name } => crate::l9!(lang; format!("选的就是原来那条路径「{name}」，仍未找到音源。请换一件本地 SFZ，或先下载/装好再回来。"); format!("That's the same path as before (“{name}”), and the sound is still missing. Pick a different local SFZ, or download and install it first."); format!("C'est le même chemin qu'avant (« {name} »), et le son est toujours manquant. Choisissez un autre SFZ local, ou téléchargez-le et installez-le d'abord."); format!("Es la misma ruta que antes («{name}»), y el sonido sigue faltando. Elige otro SFZ local, o descárgalo e instálalo primero."); format!("É o mesmo caminho de antes («{name}»), e o som continua ausente. Escolha outro SFZ local, ou baixe e instale-o primeiro."); format!("選んだのは元のパス「{name}」と同じで、音源はまだ見つかりません。別のローカル SFZ を選ぶか、まずダウンロードしてインストールしてください。"); format!("선택한 경로는 이전과 같은 “{name}”이며 음원을 아직 찾지 못했습니다. 다른 로컬 SFZ를 선택하거나 먼저 다운로드해 설치하세요."); format!("Это тот же путь, что и раньше («{name}»), а звук по-прежнему не найден. Выберите другой локальный SFZ или сначала скачайте и установите его."); format!("Das ist derselbe Pfad wie zuvor („{name}“), und der Sound fehlt weiterhin. Wählen Sie eine andere lokale SFZ, oder laden Sie ihn zuerst herunter und installieren Sie ihn.")),
            Self::LocalPickInvalid { name, reason } => crate::l9!(lang; format!("无法使用「{name}」：{reason}。已保留当前音源，请选择包含可发声 <region> 且样本齐全的 SFZ。"); format!("Can't use “{name}”: {reason}. The current sound is unchanged; pick an SFZ with playable <region>s and all referenced samples present."); format!("Impossible d'utiliser « {name} » : {reason}. Le son actuel est conservé ; choisissez un SFZ avec des <region> jouables et tous les échantillons référencés présents."); format!("No se puede usar «{name}»: {reason}. El sonido actual no cambia; elige un SFZ con <region> reproducibles y todas las muestras referenciadas presentes."); format!("Não é possível usar «{name}»: {reason}. O som atual foi mantido; escolha um SFZ com <region> tocáveis e todas as amostras referenciadas presentes."); format!("「{name}」は使用できません：{reason}。現在の音源はそのままです。再生可能な <region> と参照サンプルが揃った SFZ を選んでください。"); format!("“{name}”을(를) 사용할 수 없습니다: {reason}. 현재 음원은 그대로 유지됩니다. 재생 가능한 <region>과 참조 샘플이 모두 있는 SFZ를 선택하세요."); format!("Не удаётся использовать «{name}»: {reason}. Текущий звук сохранён; выберите SFZ с воспроизводимыми <region> и всеми указанными сэмплами."); format!("„{name}“ kann nicht verwendet werden: {reason}. Der aktuelle Sound bleibt unverändert; wählen Sie eine SFZ mit spielbaren <region>s und allen referenzierten Samples.")),
        }
    }
}

/// 一次**新鲜扫描**里的坏记录提示（T-FIX-306）。
pub(super) fn announce_sound_installed_warnings(
    ui: &MainWindow,
    snapshot: &SoundInstalledSnapshot,
) {
    if !snapshot.quarantine_failed.is_empty() {
        ui.set_sound_library_status(
            SoundInstalledWarning::QuarantineFailed
                .text_in(&snapshot.quarantine_failed, current_language())
                .into(),
        );
        ui.set_sound_library_status_is_error(true);
    } else if !snapshot.corrupt_names.is_empty() && ui.get_sound_library_status().is_empty() {
        ui.set_sound_library_status(
            SoundInstalledWarning::CorruptBackedUp
                .text_in(&snapshot.corrupt_names, current_language())
                .into(),
        );
        ui.set_sound_library_status_is_error(false);
    }
}

/// 从最近一份已安装快照里按 id 找回真实位置（体检 / 跳过不再重扫全库）。
pub(super) fn cached_installed_library(
    last_installed: &std::rc::Rc<std::cell::RefCell<Option<SoundInstalledSnapshot>>>,
    library_id: &str,
) -> Option<(String, std::path::PathBuf)> {
    let cache = last_installed.borrow();
    let snapshot = cache.as_ref()?;
    let index = snapshot.ids.iter().position(|id| id == library_id)?;
    Some((
        snapshot.names.get(index).cloned().unwrap_or_default(),
        snapshot.paths.get(index).cloned()?,
    ))
}

/// 起一条已安装扫描工作线程；完成后回事件循环，并在一份新请求到来时再起一条。
pub(super) fn spawn_installed_scan(
    weak: slint::Weak<MainWindow>,
    state: SoundLibraryAsyncState,
    scanner: SoundInstalledScanHook,
    generation: u64,
) {
    std::thread::spawn(move || {
        let run = state.installed_scan_run();
        let progress_state = state.clone();
        let progress_weak = weak.clone();
        let mut on_progress = |progress: crate::sound_library::InstalledScanProgress<'_>| {
            progress_state.set_installed_progress(
                crate::sound_library::InstalledScanProgressOwned {
                    done: progress.done,
                    total: progress.total,
                    current: progress.current.to_owned(),
                },
            );
            let _ = progress_weak.upgrade_in_event_loop(|ui| {
                ui.invoke_sound_library_drain_requested();
            });
        };
        let outcome = scanner(
            &crate::sound_library::SoundRoots::production(),
            &run,
            &mut on_progress,
        );
        let restart = state.finish_installed(generation, outcome);
        if let Some(next) = restart {
            spawn_installed_scan(weak.clone(), state.clone(), scanner.clone(), next);
        }
        let _ = weak.upgrade_in_event_loop(|ui| {
            ui.invoke_sound_library_drain_requested();
        });
    });
}

/// UI 线程入口：推进代号，必要时起工作线程。已有扫描在飞时只登记 pending。
pub(super) fn request_installed_refresh(
    ui: &MainWindow,
    state: &SoundLibraryAsyncState,
    scanner: &SoundInstalledScanHook,
) {
    if let Some(generation) = state.request_installed() {
        ui.set_sound_library_scanning(true);
        spawn_installed_scan(ui.as_weak(), state.clone(), scanner.clone(), generation);
    } else {
        debug_assert!(state.current_installed_generation() >= 1);
    }
}

/// 界面上**当前这份**已安装 id 快照（包对账按 `user:<包 id>` 比）。
pub(super) fn ui_sound_installed_library_ids(ui: &MainWindow) -> Vec<String> {
    ui.get_sound_installed_ids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

/// 这件内置音源**此刻能不能直接用**（复用短 TTL 批量索引缓存，O(1) 查表）。
pub(super) fn builtin_pack_usable(pack_id: &str) -> bool {
    crate::missing_sounds::is_builtin_pack_usable(pack_id)
}

/// 大小写不敏感子串匹配（ASCII 路径零堆分配，非 ASCII 回退 `to_lowercase`）。
pub(super) fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    crate::bridge::contains_case_insensitive(haystack, needle_lower)
}

/// 把一份目录写进界面（唯一写 `sound-pack-*` 的地方），并把目录态
pub(super) fn publish_sound_row_states(
    ui: &MainWindow,
    active_pack_id: &str,
    paused: bool,
    percent: i32,
    downloaded: u64,
    total: Option<u64>,
) {
    let ids: Vec<String> = ui
        .get_sound_pack_ids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    if ids.is_empty() {
        return;
    }
    // 无下载活动且现有模型已是全空闲态：跳过逐键的暂存区扫描与三组模型重建。
    if active_pack_id.is_empty() && !paused && percent < 0 && downloaded == 0 && total.is_none() {
        let kinds = ui.get_sound_pack_row_kinds();
        let labels = ui.get_sound_pack_row_labels();
        let percents = ui.get_sound_pack_row_percents();
        if kinds.row_count() == ids.len()
            && kinds.iter().all(|kind| kind == 0)
            && labels.iter().all(|label| label.is_empty())
            && percents.iter().all(|percent| percent == -1)
        {
            return;
        }
    }
    let roots = crate::sound_library::SoundRoots::production();
    let staged_map = crate::sound_library::staged_part_lens(&roots);
    let mut labels = Vec::with_capacity(ids.len());
    let mut percents = Vec::with_capacity(ids.len());
    let mut kinds = Vec::with_capacity(ids.len());
    for id in &ids {
        let staged = staged_map.get(id.as_str()).copied().unwrap_or(0);
        match crate::sound_library::project_row_state(
            id,
            active_pack_id,
            paused,
            percent,
            downloaded,
            total,
            staged,
        ) {
            Some(state) => {
                labels.push(state.label);
                percents.push(state.percent);
                kinds.push(match state.kind {
                    crate::sound_library::SoundRowKind::Downloading => 1,
                    crate::sound_library::SoundRowKind::Paused => 2,
                    crate::sound_library::SoundRowKind::Resumable => 3,
                });
            }
            None => {
                labels.push(String::new());
                percents.push(-1);
                kinds.push(0);
            }
        }
    }
    write_strings_if_changed(ui.get_sound_pack_row_labels(), &labels, |model| {
        ui.set_sound_pack_row_labels(model);
    });
    write_slice_if_changed(ui.get_sound_pack_row_percents(), &percents, |model| {
        ui.set_sound_pack_row_percents(model);
    });
    write_slice_if_changed(ui.get_sound_pack_row_kinds(), &kinds, |model| {
        ui.set_sound_pack_row_kinds(model);
    });
}

/// 一位不动（否则清空搜索框就"丢包"了）。
pub(super) fn publish_sound_catalog(
    ui: &MainWindow,
    catalog: &crate::sound_library::Catalog,
    filter: &str,
) {
    let needle = filter.trim().to_lowercase();
    let installed_ids = ui_sound_installed_library_ids(ui);
    let installed_user_ids: std::collections::HashSet<&str> = installed_ids
        .iter()
        .filter_map(|id| id.strip_prefix("user:"))
        .collect();
    let usable_builtin = crate::missing_sounds::usable_builtin_pack_ids_nonblocking();
    let mut display: Vec<(&crate::sound_library::CatalogPack, bool)> =
        Vec::with_capacity(catalog.packs.len());
    for pack in &catalog.packs {
        if !needle.is_empty()
            && !contains_case_insensitive(&pack.id, &needle)
            && !contains_case_insensitive(&pack.name, &needle)
            && !contains_case_insensitive(&pack.version, &needle)
            && !contains_case_insensitive(&pack.description, &needle)
        {
            continue;
        }
        let installed = usable_builtin.contains(pack.id.as_str())
            || installed_user_ids.contains(pack.id.as_str());
        display.push((pack, installed));
    }
    display.sort_by_key(|(_, installed)| *installed);
    let ids: Vec<String> = display.iter().map(|(pack, _)| pack.id.clone()).collect();
    let installed_flags: Vec<bool> = display.iter().map(|(_, installed)| *installed).collect();
    let manual_flags: Vec<bool> = display
        .iter()
        .map(|(pack, _)| pack.is_manual_download())
        .collect();
    let blocked_flags: Vec<bool> = display
        .iter()
        .map(|(pack, _)| pack.download_blocked_reason().is_some())
        .collect();
    // 结果集与标记都未变（例如 pian → piano）：只更新输入文本，不再重建 7 组模型。
    let unchanged = ui.get_sound_catalog_state() == 1
        && ui.get_sound_pack_ids().row_count() == ids.len()
        && ui
            .get_sound_pack_ids()
            .iter()
            .zip(ids.iter())
            .all(|(current, next)| current.as_str() == next.as_str())
        && ui
            .get_sound_pack_installed()
            .iter()
            .zip(installed_flags.iter())
            .all(|(current, next)| current == *next)
        && ui
            .get_sound_pack_manual()
            .iter()
            .zip(manual_flags.iter())
            .all(|(current, next)| current == *next)
        && ui
            .get_sound_pack_blocked()
            .iter()
            .zip(blocked_flags.iter())
            .all(|(current, next)| current == *next);
    if unchanged {
        return;
    }
    let mut names = Vec::with_capacity(display.len());
    let mut versions = Vec::with_capacity(display.len());
    let mut sizes = Vec::with_capacity(display.len());
    let mut descriptions = Vec::with_capacity(display.len());
    let mut blocked_reasons = Vec::with_capacity(display.len());
    for (pack, _) in &display {
        names.push(pack.name.clone());
        versions.push(pack.version.clone());
        let unpacked_total = pack.is_unpacked_total();
        sizes.push(crate::sound_library::format_pack_size(
            pack.size_bytes,
            unpacked_total,
        ));
        descriptions.push(pack.description.clone());
        blocked_reasons.push(pack.download_blocked_reason().unwrap_or("").to_owned());
    }
    write_strings_if_changed(ui.get_sound_pack_ids(), &ids, |model| {
        ui.set_sound_pack_ids(model);
    });
    write_strings_if_changed(ui.get_sound_pack_names(), &names, |model| {
        ui.set_sound_pack_names(model);
    });
    write_strings_if_changed(ui.get_sound_pack_versions(), &versions, |model| {
        ui.set_sound_pack_versions(model);
    });
    write_strings_if_changed(ui.get_sound_pack_sizes(), &sizes, |model| {
        ui.set_sound_pack_sizes(model);
    });
    write_strings_if_changed(ui.get_sound_pack_descriptions(), &descriptions, |model| {
        ui.set_sound_pack_descriptions(model);
    });
    write_slice_if_changed(ui.get_sound_pack_installed(), &installed_flags, |model| {
        ui.set_sound_pack_installed(model);
    });
    write_slice_if_changed(ui.get_sound_pack_manual(), &manual_flags, |model| {
        ui.set_sound_pack_manual(model);
    });
    write_slice_if_changed(ui.get_sound_pack_blocked(), &blocked_flags, |model| {
        ui.set_sound_pack_blocked(model);
    });
    write_strings_if_changed(
        ui.get_sound_pack_block_reasons(),
        &blocked_reasons,
        |model| {
            ui.set_sound_pack_block_reasons(model);
        },
    );
    set_val_if_changed(ui.get_sound_catalog_state(), 1, |v| {
        ui.set_sound_catalog_state(v);
    });
    publish_sound_row_states(ui, "", false, -1, 0, None);
}

/// ⭐ **内置音源清单 ⇒ 目录形状**（音源管理「可下载」区的唯一数据源）。
pub(super) fn builtin_catalog()
-> Result<crate::sound_library::Catalog, crate::sound_library::CatalogError> {
    let sounds = crate::builtin_sounds::load_builtin_sounds()
        .map_err(crate::sound_library::CatalogError::Unavailable)?;
    let packs = sounds
        .iter()
        .map(crate::builtin_sounds::catalog_pack)
        .collect();
    Ok(crate::sound_library::Catalog { packs })
}

/// 只重算可下载列表的「已安装」标记（安装 / 删除后调用；目录本身
pub(super) fn refresh_sound_pack_installed_flags(ui: &MainWindow) {
    // T-FIX-2019609：不在这里失效缓存——失效后同步重算正是打开冻结的来源。
    // 改盘的下载结局 / 删除完成显式失效；这里只做非阻塞读数，冷读数
    // 后台算完经唤醒重播。
    let ids: Vec<String> = ui
        .get_sound_pack_ids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    if ids.is_empty() {
        return;
    }
    let installed_ids = ui_sound_installed_library_ids(ui);
    let installed_user_ids: std::collections::HashSet<&str> = installed_ids
        .iter()
        .filter_map(|id| id.strip_prefix("user:"))
        .collect();
    let usable_builtin = crate::missing_sounds::usable_builtin_pack_ids_nonblocking();
    let flags: Vec<bool> = ids
        .iter()
        .map(|id| usable_builtin.contains(id.as_str()) || installed_user_ids.contains(id.as_str()))
        .collect();
    write_slice_if_changed(ui.get_sound_pack_installed(), &flags, |model| {
        ui.set_sound_pack_installed(model);
    });
}

/// `--no-default-features` 下没有 `yeban-mcp` 依赖边，预制库的领域函数不可用；
#[cfg(not(feature = "in-process-mcp"))]
pub fn wire_preset_library(ui: &MainWindow, _port: Option<Rc<UndoPort>>) {
    report_notice(
        ui,
        "预设库需要 in-process-mcp feature（本次构建未启用，面板不可用）",
        true,
    );
}

/// T-FIX-2005458：按轨的**实际内容**选预制作用域。效果器链（devices）必须进
#[must_use]
pub fn preset_scope_for_track(
    track: &yeban_model::project::TrackV3,
) -> yeban_model::preset::PresetScope {
    use yeban_model::preset::PresetScope;
    if !track.devices.is_empty() || track.sampler.is_none() {
        PresetScope::Track
    } else {
        PresetScope::Instrument
    }
}

/// 预制清单的测试接缝（T-FIX-2005388）：生产为 `None`；判据可按住清单线程，
#[cfg(feature = "in-process-mcp")]
pub type PresetListHook = std::sync::Arc<dyn Fn() + Send + Sync>;

#[cfg(feature = "in-process-mcp")]
pub(super) static PRESET_LIST_HOOK: std::sync::Mutex<Option<PresetListHook>> =
    std::sync::Mutex::new(None);

/// 锁毒化恢复（与 T-FIX-2019653 同款）：持锁线程 panic 后毒化锁仍可取回
/// 内部值继续用，不把一次 panic 放大成后续每次访问都 panic（T-FIX-2019682 F3）。
#[cfg(feature = "in-process-mcp")]
fn lock_recovering<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 安装/清除清单线程接缝（测试用；⛔ 生产路径不调用）。
#[cfg(feature = "in-process-mcp")]
pub fn set_preset_list_hook(hook: Option<PresetListHook>) {
    *lock_recovering(&PRESET_LIST_HOOK) = hook;
}

#[cfg(feature = "in-process-mcp")]
pub(super) fn preset_list_hook() -> Option<PresetListHook> {
    lock_recovering(&PRESET_LIST_HOOK).clone()
}

/// 原生预设库空态理由（T-FIX-2021405）：有条目但搜索无匹配时点名关键词
/// 与总数并引导清空，**不得**误报采样库未安装；真空库才按未安装与
/// 用户库为空区分。口径与左栏浏览器 [`crate::bridge::sidebar_no_match_reason`] 一致。
#[must_use]
pub fn preset_library_empty_reason(query: &str, total: usize, sample_missing: bool) -> String {
    let query = query.trim();
    if total > 0 && !query.is_empty() {
        crate::bridge::sidebar_no_match_reason(query, total)
    } else if sample_missing {
        "采样库未安装；下载后工厂乐器预制会出现在这里。".to_owned()
    } else {
        "用户库里还没有预设；先在当前轨上点「另存当前轨为预设」。".to_owned()
    }
}

/// 预设库搜索过滤（T-FIX-2021405）：空查询恢复全量，非空按
/// 名称、乐器、详情、类型与 id 大小写不敏感子串匹配。
#[must_use]
pub fn filter_preset_rows(
    rows: &[crate::ui::PresetRowData],
    query: &str,
) -> Vec<crate::ui::PresetRowData> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .filter(|row| {
            [
                row.name.as_str(),
                row.instrument.as_str(),
                row.detail.as_str(),
                row.kind.as_str(),
                row.id.as_str(),
            ]
            .iter()
            .any(|field| field.to_lowercase().contains(&needle))
        })
        .cloned()
        .collect()
}

/// **原生预设库的 GUI 接线（T-FIX-77）**。
#[cfg(feature = "in-process-mcp")]
pub fn wire_preset_library(ui: &MainWindow, port: Option<Rc<UndoPort>>) {
    use std::collections::BTreeMap;
    use yeban_mcp::domain::preset;

    fn fault_text(error: &yeban_mcp::domain::error::Fault) -> String {
        match error {
            yeban_mcp::domain::error::Fault::Domain { message, .. } => message.clone(),
            yeban_mcp::domain::error::Fault::Impl { error } => error.message.clone(),
        }
    }

    fn with_project_and_track<T>(
        ui: &MainWindow,
        port: Option<&Rc<UndoPort>>,
        f: impl FnOnce(&YebanProjectV1, EntityId) -> Result<T, String>,
    ) -> Result<T, String> {
        let port = port.ok_or_else(|| "当前没有打开的工程".to_owned())?;
        port.with_project(|project| {
            let track =
                display_track(ui, project).ok_or_else(|| "当前工程没有可操作的音轨".to_owned())?;
            f(project, track.id)
        })
        .ok_or_else(|| "当前没有打开的工程".to_owned())?
    }

    fn embedded_table(
        port: Option<&Rc<UndoPort>>,
    ) -> Result<BTreeMap<String, yeban_model::Preset>, String> {
        let port = some_or_return!(port, Ok(BTreeMap::new()));
        let entries = port.embedded_presets();
        if entries.is_empty() {
            return Ok(BTreeMap::new());
        }
        preset::parse_embedded_presets(&entries).map_err(|error| fault_text(&error))
    }

    fn skipped_notice(listing: &serde_json::Value) -> Option<String> {
        let skipped = listing
            .get("skipped")
            .and_then(serde_json::Value::as_array)?;
        if skipped.is_empty() {
            return None;
        }
        let names: Vec<&str> = skipped
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        Some(format!(
            "跳过 {} 个无法读取的用户预设：{}",
            names.len(),
            names.join("、")
        ))
    }

    type RowsResult = (Vec<crate::ui::PresetRowData>, Option<String>, bool, String);

    /// 纯数据：不碰 Slint、不碰 `UndoPort`，可在工作线程上跑（T-FIX-2005388）。
    fn rows_for(embedded: BTreeMap<String, yeban_model::Preset>) -> Result<RowsResult, String> {
        let listing = preset::list_presets_json("all", None);
        let skipped = skipped_notice(&listing);
        let (sample_library_missing, sample_library_message) =
            match listing.get("sampleLibraryMissing") {
                Some(state) if state.is_object() => (
                    true,
                    state
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .filter(|message| !message.trim().is_empty())
                        .unwrap_or(
                            "采样库未安装：SFZ 预设需要下载 10.3 GiB 采样库，下载完成后这里会列出全部 SFZ 工厂预设（内置合成器与物理建模预设无需下载，可直接使用）。",
                        )
                        .to_owned(),
                ),
                _ => (false, String::new()),
            };
        let presets = some_or_return!(
            listing.get("presets").and_then(serde_json::Value::as_array),
            Ok((
                Vec::new(),
                skipped,
                sample_library_missing,
                sample_library_message,
            ))
        );
        let mut rows: Vec<crate::ui::PresetRowData> = presets
            .iter()
            .filter_map(|row| {
                let id = row.get("id")?.as_str()?;
                let name = row.get("name")?.as_str()?;
                let kind = row.get("kind")?.as_str()?;
                let instrument = row.get("instrument")?.as_str()?;
                let macros = row
                    .get("macros")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, Vec::len);
                let sends = row
                    .get("sends")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, Vec::len);
                let draft = row
                    .get("draft")
                    .and_then(serde_json::Value::as_bool)
                    .is_some_and(|draft| draft);
                let detail = format!(
                    "{instrument} · {} 个宏 · {} 条发送{}",
                    macros,
                    sends,
                    if draft { " · 草稿" } else { "" }
                );
                Some(crate::ui::PresetRowData {
                    id: id.into(),
                    name: name.into(),
                    detail: detail.into(),
                    kind: kind.into(),
                    instrument: instrument.into(),
                })
            })
            .collect();
        rows.retain(|row| !embedded.contains_key(row.id.as_str()));
        for (id, preset) in &embedded {
            rows.push(crate::ui::PresetRowData {
                id: id.as_str().into(),
                name: preset.name.as_str().into(),
                detail: format!(
                    "{} · {} 个宏 · {} 条发送{}",
                    preset.instrument,
                    preset.macros.len(),
                    preset.sends.len(),
                    if preset.draft { " · 草稿" } else { "" }
                )
                .into(),
                kind: "user".into(),
                instrument: preset.instrument.as_str().into(),
            });
        }
        Ok((
            rows,
            skipped,
            sample_library_missing,
            sample_library_message,
        ))
    }

    fn publish_rows(
        ui: &MainWindow,
        rows: Vec<crate::ui::PresetRowData>,
        total: usize,
        query: &str,
    ) {
        ui.set_preset_empty_reason(
            preset_library_empty_reason(query, total, ui.get_preset_sample_library_missing())
                .into(),
        );
        if !update_model_in_place(&ui.get_preset_rows(), &rows, |c, v| c == v, Clone::clone) {
            ui.set_preset_rows(ModelRc::new(VecModel::from(rows)));
        }
    }

    fn refresh_current_track(ui: &MainWindow, port: Option<&Rc<UndoPort>>) {
        let Some(track_info) = port.and_then(|port| {
            port.with_project(|project| {
                let track = display_track(ui, project)?;
                let state = track.preset.as_deref();
                Some((
                    track.name.clone(),
                    state
                        .and_then(|state| state.preset_id.as_deref())
                        .unwrap_or("未应用预设")
                        .to_owned(),
                    state.is_some(),
                    state.is_some_and(|state| state.bypassed),
                    track.sampler.is_some(),
                ))
            })
        }) else {
            ui.set_preset_current_track("当前轨：没有打开的工程".into());
            ui.set_preset_has_current(false);
            ui.set_preset_current_bypassed(false);
            return;
        };
        let Some((track_name, preset_label, has_current, bypassed, has_sampler)) = track_info
        else {
            ui.set_preset_current_track("当前轨：未选中（先点一条轨）".into());
            ui.set_preset_has_current(false);
            ui.set_preset_current_bypassed(false);
            return;
        };
        ui.set_preset_current_track(format!("当前轨：{track_name} · {preset_label}").into());
        ui.set_preset_has_current(has_current);
        ui.set_preset_current_bypassed(bypassed);
        ui.set_preset_save_scope(if has_sampler {
            "instrument".into()
        } else {
            "track".into()
        });
    }

    /// 行清单在**工作线程**上构建（T-FIX-2005388）。
    fn refresh_rows_async(
        ui: &MainWindow,
        port: Option<&Rc<UndoPort>>,
        generation: &std::sync::Arc<std::sync::atomic::AtomicU64>,
        all_rows: &std::sync::Arc<std::sync::Mutex<Vec<crate::ui::PresetRowData>>>,
        search_query: &std::sync::Arc<std::sync::Mutex<String>>,
    ) {
        let embedded = match embedded_table(port) {
            Ok(table) => table,
            Err(message) => return fail(ui, message),
        };
        let generation_now = generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let generation_for_worker = std::sync::Arc::clone(generation);
        let all_rows_worker = std::sync::Arc::clone(all_rows);
        let query_worker = std::sync::Arc::clone(search_query);
        let weak = ui.as_weak();
        let spawn = std::thread::Builder::new()
            .name("preset-library-list".to_owned())
            .spawn(move || {
                if let Some(hook) = preset_list_hook() {
                    hook();
                }
                let result = rows_for(embedded);
                let _ = slint::invoke_from_event_loop(move || {
                    if generation_for_worker.load(std::sync::atomic::Ordering::SeqCst)
                        != generation_now
                    {
                        return;
                    }
                    let ui = try_upgrade_ui!(weak);
                    match result {
                        Ok((rows, skipped, missing, message)) => {
                            if let Some(message) = skipped {
                                ui.set_preset_error(message.clone().into());
                                crate::toast::notify(&ui, format!("[预设] {message}"), false);
                            }
                            ui.set_preset_sample_library_missing(missing);
                            ui.set_preset_sample_library_message(message.into());
                            *all_rows_worker.lock().unwrap_or_else(|e| e.into_inner()) =
                                rows.clone();
                            let query = query_worker
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone();
                            publish_rows(
                                &ui,
                                filter_preset_rows(&rows, &query),
                                rows.len(),
                                &query,
                            );
                        }
                        Err(message) => {
                            ui.set_preset_error(message.clone().into());
                            crate::toast::notify(&ui, format!("[预设] {message}"), false);
                            all_rows_worker
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clear();
                            ui.set_preset_empty_reason("".into());
                            ui.set_preset_rows(ModelRc::new(VecModel::from(Vec::new())));
                        }
                    }
                });
            });
        if let Err(error) = spawn {
            fail(ui, format!("预设库清单工作线程启动失败：{error}"));
        }
    }

    fn refresh(
        ui: &MainWindow,
        port: Option<&Rc<UndoPort>>,
        generation: &std::sync::Arc<std::sync::atomic::AtomicU64>,
        all_rows: &std::sync::Arc<std::sync::Mutex<Vec<crate::ui::PresetRowData>>>,
        search_query: &std::sync::Arc<std::sync::Mutex<String>>,
    ) {
        refresh_current_track(ui, port);
        refresh_rows_async(ui, port, generation, all_rows, search_query);
    }

    fn fail(ui: &MainWindow, message: String) {
        ui.set_preset_error(message.clone().into());
        crate::toast::notify(ui, format!("[预设] {message}"), false);
    }

    fn succeed(ui: &MainWindow, message: &str) {
        ui.set_preset_error("".into());
        crate::toast::notify(ui, format!("[预设] {message}"), false);
    }

    let generation = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let all_rows: std::sync::Arc<std::sync::Mutex<Vec<crate::ui::PresetRowData>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let search_query: std::sync::Arc<std::sync::Mutex<String>> =
        std::sync::Arc::new(std::sync::Mutex::new(String::new()));

    {
        let weak = ui.as_weak();
        let port_open = port.clone();
        let generation = std::sync::Arc::clone(&generation);
        let all_rows = std::sync::Arc::clone(&all_rows);
        let search_query = std::sync::Arc::clone(&search_query);
        ui.on_open_preset_library(move || {
            let ui = upgrade_ui!(weak);
            ui.set_preset_error("".into());
            refresh(
                &ui,
                port_open.as_ref(),
                &generation,
                &all_rows,
                &search_query,
            );
            ui.set_preset_library_open(true);
            ui.invoke_focus_preset_library_dialog();
        });
    }

    {
        let weak = ui.as_weak();
        let all_rows = std::sync::Arc::clone(&all_rows);
        let search_query = std::sync::Arc::clone(&search_query);
        ui.on_preset_search_changed(move |query| {
            let ui = upgrade_ui!(weak);
            *search_query.lock().unwrap_or_else(|e| e.into_inner()) = query.to_string();
            let rows = all_rows.lock().unwrap_or_else(|e| e.into_inner()).clone();
            publish_rows(
                &ui,
                filter_preset_rows(&rows, query.as_str()),
                rows.len(),
                query.as_str(),
            );
        });
    }

    thread_local! {
        static PENDING_PRESET_PORTS: std::cell::RefCell<
            std::collections::HashMap<u64, Rc<UndoPort>>,
        > = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    static NEXT_PRESET_JOB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    {
        let weak = ui.as_weak();
        let port_apply = port.clone();
        let generation = std::sync::Arc::clone(&generation);
        let all_rows_apply = std::sync::Arc::clone(&all_rows);
        let search_apply = std::sync::Arc::clone(&search_query);
        ui.on_preset_apply(move |preset_id| {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = port_apply.as_ref() else {
                fail(&ui, "当前没有可提交的工程会话".to_owned());
                return;
            };
            let raw_embedded = port.embedded_presets();
            let preset_id_str = preset_id.to_string();
            let job_id = NEXT_PRESET_JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            PENDING_PRESET_PORTS.with(|map| {
                map.borrow_mut().insert(job_id, Rc::clone(port));
            });
            let weak_bg = weak.clone();
            let generation_bg = std::sync::Arc::clone(&generation);
            let all_rows_bg = std::sync::Arc::clone(&all_rows_apply);
            let search_bg = std::sync::Arc::clone(&search_apply);
            let _ = std::thread::Builder::new()
                .name("yeban-preset-apply".to_owned())
                .spawn(move || {
                    let loaded = (|| -> Result<_, String> {
                        let embedded = if raw_embedded.is_empty() {
                            BTreeMap::new()
                        } else {
                            preset::parse_embedded_presets(&raw_embedded)
                                .map_err(|error| fault_text(&error))?
                        };
                        let resolved = preset::resolve_preset(&embedded, &preset_id_str)
                            .map_err(|error| fault_text(&error))?;
                        if !resolved.instrument_sfz.trim().is_empty() {
                            let status = preset::sample_status(&resolved.instrument_sfz);
                            let declared = status["declaredSampleCount"].as_u64().unwrap_or(0);
                            let present = status["presentSampleCount"].as_u64().unwrap_or(0);
                            let parse_error = !status["parseError"].is_null();
                            if parse_error || (declared > 0 && present == 0) {
                                return Err(format!(
                                    "preset `{}` samples are missing (present={present}, declared={declared}); download the sample pack from Sound Library first",
                                    resolved.name
                                ));
                            }
                        }
                        let categories =
                            preset::parse_categories(None, yeban_mcp::locale::Locale::default())
                                .map_err(|error| fault_text(&error))?;
                        Ok((resolved, categories))
                    })();
                    let _ = weak_bg.upgrade_in_event_loop(move |ui| {
                        let Some(port) =
                            PENDING_PRESET_PORTS.with(|map| map.borrow_mut().remove(&job_id))
                        else {
                            return;
                        };
                        let (resolved, categories) = match loaded {
                            Ok(pair) => pair,
                            Err(message) => return fail(&ui, message),
                        };
                        let (track_id, plan) =
                            match with_project_and_track(&ui, Some(&port), |project, tid| {
                                preset::build_apply_ops(project, &tid, &resolved, &categories)
                                    .map(|plan| (tid, plan))
                                    .map_err(|error| fault_text(&error))
                            }) {
                                Ok(pair) => pair,
                                Err(message) => return fail(&ui, message),
                            };
                        let sends_skipped = plan.sends_skipped;
                        let fader_changed = plan.fader_changed;
                        let pan_changed = plan.pan_changed;
                        let kept_user_devices = plan.kept_user_devices;
                        let appended_preset_devices = plan.appended_preset_devices;
                        if let Err(refusal) = port.commit_ops(
                            now_ms(),
                            &format!("apply preset {} to {track_id}", resolved.name),
                            plan.ops,
                        ) {
                            return fail(&ui, format!("提交被拒：{refusal}"));
                        }
                        // T-FIX-2020553：应用后必须刷新主投影（设备栈/轨道头/
                        // 宏计数），否则界面停留在应用前状态误导用户。
                        refresh_undo_window(&ui, &port, true);
                        {
                            let all_rows = std::sync::Arc::clone(&all_rows_bg);
                            let search_query = std::sync::Arc::clone(&search_bg);
                            refresh(
                                &ui,
                                Some(&port),
                                &generation_bg,
                                &all_rows,
                                &search_query,
                            );
                        }
                        let mut message = crate::trf!("已应用「{}」到 {}", resolved.name, track_id);
                        if kept_user_devices > 0 && appended_preset_devices > 0 {
                            message.push_str(&format!(
                                " (kept {kept_user_devices} existing device(s), appended {appended_preset_devices}; total {})",
                                kept_user_devices + appended_preset_devices
                            ));
                        }
                        if !sends_skipped.is_empty() {
                            message
                                .push_str(&crate::trf!("；跳过发送：{}", sends_skipped.join(", ")));
                        }
                        if let Some((old_db, new_db)) = fader_changed {
                            message.push_str(&crate::trf!(
                                "；推子 {} → {} dB",
                                format!("{old_db:.1}"),
                                format!("{new_db:.1}")
                            ));
                        }
                        if let Some((old_pan, new_pan)) = pan_changed {
                            message.push_str(&crate::trf!(
                                "；声像 {} → {}",
                                format!("{old_pan:.2}"),
                                format!("{new_pan:.2}")
                            ));
                        }
                        succeed(&ui, &message);
                    });
                });
        });
    }

    {
        let weak = ui.as_weak();
        let port_preview = port.clone();
        ui.on_preset_preview(move |preset_id| {
            let _ui = try_upgrade_ui!(weak);
            let raw_embedded = port_preview
                .as_ref()
                .map_or_else(Vec::new, |p| p.embedded_presets());
            let preset_id_str = preset_id.to_string();
            let weak_bg = weak.clone();
            let _ = std::thread::Builder::new()
                .name("yeban-preset-preview".to_owned())
                .spawn(move || {
                    let info = (|| -> Result<String, String> {
                        let embedded = if raw_embedded.is_empty() {
                            BTreeMap::new()
                        } else {
                            preset::parse_embedded_presets(&raw_embedded)
                                .map_err(|error| fault_text(&error))?
                        };
                        let resolved = preset::resolve_preset(&embedded, &preset_id_str)
                            .map_err(|error| fault_text(&error))?;
                        let scope_label = match resolved.scope {
                            yeban_model::preset::PresetScope::Track => "track",
                            yeban_model::preset::PresetScope::Instrument => "instrument",
                        };
                        let sfz_note = if resolved.instrument_sfz.trim().is_empty() {
                            String::new()
                        } else {
                            let status = preset::sample_status(&resolved.instrument_sfz);
                            let declared = status["declaredSampleCount"].as_u64().unwrap_or(0);
                            let present = status["presentSampleCount"].as_u64().unwrap_or(0);
                            if declared > 0 && present == 0 {
                                crate::trf!("（采样缺失 {}/{}）", present, declared)
                            } else {
                                crate::trf!("（采样 {}/{}）", present, declared)
                            }
                        };
                        Ok(crate::trf!(
                            "预听（未修改工程）：「{}」 · {} · {} 个设备{}",
                            resolved.name,
                            scope_label,
                            resolved.devices.len(),
                            sfz_note
                        ))
                    })();
                    let _ = weak_bg.upgrade_in_event_loop(move |ui| match info {
                        Ok(msg) => succeed(&ui, &msg),
                        Err(msg) => fail(&ui, msg),
                    });
                });
        });
    }

    {
        let weak = ui.as_weak();
        let port_save = port.clone();
        let generation = std::sync::Arc::clone(&generation);
        let all_rows_save = std::sync::Arc::clone(&all_rows);
        let search_save = std::sync::Arc::clone(&search_query);
        ui.on_preset_save(move |name, _scope| {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = port_save.as_ref() else {
                fail(&ui, "当前没有可提交的工程会话".to_owned());
                return;
            };
            let (preset, path, overwritten, omitted_fields) =
                match with_project_and_track(&ui, Some(port), |project, track_id| {
                    let scope = project
                        .track(&track_id)
                        .map(preset_scope_for_track)
                        .unwrap_or_default();
                    let mut omitted = Vec::new();
                    if scope == yeban_model::preset::PresetScope::Track
                        && let Ok(track) = project.track(&track_id)
                    {
                        if track.color.is_some() {
                            omitted.push("color".to_owned());
                        }
                        if !track.automation_lanes.is_empty() {
                            omitted.push(format!("automation({})", track.automation_lanes.len()));
                        }
                        if !track.clips.is_empty() {
                            omitted.push(format!("clips({})", track.clips.len()));
                        }
                        if track.folder_id.is_some() {
                            omitted.push("folder".to_owned());
                        }
                    }
                    preset::build_save_preset(project, &track_id, name.as_str(), scope, false)
                        .map(|(preset, path, overwritten)| (preset, path, overwritten, omitted))
                        .map_err(|error| fault_text(&error))
                }) {
                    Ok(saved) => saved,
                    Err(message) => return fail(&ui, message),
                };
            ui.set_preset_save_name("".into());
            let preset_name = preset.name.clone();
            let weak_bg = weak.clone();
            let embedded_for_refresh = embedded_table(Some(port)).unwrap_or_default();
            let generation_bg = std::sync::Arc::clone(&generation);
            let all_rows_bg = std::sync::Arc::clone(&all_rows_save);
            let search_bg = std::sync::Arc::clone(&search_save);
            std::thread::spawn(move || {
                let write_res = preset::write_user_preset_file(&path, &preset)
                    .map_err(|error| fault_text(&error));
                let rows_res = if write_res.is_ok() {
                    Some(rows_for(embedded_for_refresh))
                } else {
                    None
                };
                let _ = weak_bg.upgrade_in_event_loop(move |ui| match write_res {
                    Ok(()) => {
                        generation_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if let Some(Ok((rows, skipped, missing, message))) = rows_res {
                            if let Some(message) = skipped {
                                ui.set_preset_error(message.clone().into());
                                crate::toast::notify(&ui, format!("[预设] {message}"), false);
                            }
                            ui.set_preset_sample_library_missing(missing);
                            ui.set_preset_sample_library_message(message.into());
                            *all_rows_bg.lock().unwrap_or_else(|e| e.into_inner()) = rows.clone();
                            let query = search_bg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            publish_rows(
                                &ui,
                                filter_preset_rows(&rows, &query),
                                rows.len(),
                                &query,
                            );
                        }
                        let mut saved_msg = format!(
                            "已另存「{}」到用户库{}",
                            preset_name,
                            if overwritten {
                                "（覆盖同名）"
                            } else {
                                ""
                            }
                        );
                        if !omitted_fields.is_empty() {
                            saved_msg.push_str(&crate::trf!(
                                "；未保存字段：{}",
                                omitted_fields.join(", ")
                            ));
                        }
                        succeed(&ui, &saved_msg);
                    }
                    Err(message) => fail(&ui, message),
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let port_delete = port.clone();
        let generation = std::sync::Arc::clone(&generation);
        let all_rows_delete = std::sync::Arc::clone(&all_rows);
        let search_delete = std::sync::Arc::clone(&search_query);
        ui.on_preset_delete(move |preset_id| {
            let ui = try_upgrade_ui!(weak);
            let port = some_or_return!(port_delete.as_ref(), fail(&ui, "当前没有可提交的工程会话".to_owned()));
            let Some(in_use_track) = port.with_project(|project| {
                project
                    .tracks
                    .values()
                    .find(|track| {
                        track
                            .preset
                            .as_ref()
                            .and_then(|state| state.preset_id.as_deref())
                            == Some(preset_id.as_str())
                    })
                    .map(|track| track.name.clone())
            }) else {
                return fail(&ui, "当前没有打开的工程".to_owned());
            };
            if let Some(track_name) = in_use_track {
                return fail(
                    &ui,
                    format!(
                        "预设 `{preset_id}` 正被当前工程的音轨「{track_name}」引用；先换掉该轨的预设再删"
                    ),
                );
            }
            let entry = yeban_model::preset::embedded_entry_name(preset_id.as_str());
            let entries = port.embedded_presets();
            let had_embedded = entry
                .as_ref()
                .is_some_and(|entry| entries.iter().any(|(known, _)| known == entry));
            let preset_id_str = preset_id.to_string();
            let job_id = NEXT_PRESET_JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            PENDING_PRESET_PORTS.with(|map| {
                map.borrow_mut().insert(job_id, Rc::clone(port));
            });
            let weak_bg = weak.clone();
            let generation_bg = std::sync::Arc::clone(&generation);
            let all_rows_bg = std::sync::Arc::clone(&all_rows_delete);
            let search_bg = std::sync::Arc::clone(&search_delete);
            let _ = std::thread::Builder::new()
                .name("yeban-preset-delete".to_owned())
                .spawn(move || {
                    let result = preset::delete_user_preset(&preset_id_str);
                    let _ = weak_bg.upgrade_in_event_loop(move |ui| {
                        let Some(port) =
                            PENDING_PRESET_PORTS.with(|map| map.borrow_mut().remove(&job_id))
                        else {
                            return;
                        };
                        let mut current_entries = port.embedded_presets();
                        match result {
                            Ok(path) => {
                                current_entries
                                    .retain(|(known, _)| Some(known.as_str()) != entry.as_deref());
                                port.replace_embedded_presets(current_entries);
                                refresh(&ui, Some(&port), &generation_bg, &all_rows_bg, &search_bg);
                                succeed(
                                    &ui,
                                    &format!(
                                        "已删除用户预设 `{preset_id_str}`（{}）",
                                        path.display()
                                    ),
                                );
                            }
                            Err(error)
                                if had_embedded
                                    && matches!(
                                        error,
                                        yeban_mcp::domain::error::Fault::Domain {
                                            code: yeban_mcp::tools::ErrorCode::EntityNotFound,
                                            ..
                                        }
                                    ) =>
                            {
                                current_entries
                                    .retain(|(known, _)| Some(known.as_str()) != entry.as_deref());
                                port.replace_embedded_presets(current_entries);
                                refresh(&ui, Some(&port), &generation_bg, &all_rows_bg, &search_bg);
                                succeed(&ui, &format!("已删除工程内嵌预设 `{preset_id_str}`"));
                            }
                            Err(error) => fail(&ui, fault_text(&error)),
                        }
                    });
                });
        });
    }

    {
        let weak = ui.as_weak();
        let port_rename = port.clone();
        let generation = std::sync::Arc::clone(&generation);
        let all_rows_rename = std::sync::Arc::clone(&all_rows);
        let search_rename = std::sync::Arc::clone(&search_query);
        ui.on_preset_rename(move |preset_id, name| {
            let ui = try_upgrade_ui!(weak);
            let port = some_or_return!(
                port_rename.as_ref(),
                fail(&ui, "当前没有可提交的工程会话".to_owned())
            );
            let trimmed = name.trim().to_owned();
            if trimmed.is_empty() {
                return fail(&ui, "预设名不得为空".to_owned());
            }
            let entry = yeban_model::preset::embedded_entry_name(preset_id.as_str());
            let entries = port.embedded_presets();
            let has_embedded = entry.as_ref().is_some_and(|entry| {
                entries
                    .iter()
                    .find(|(known, _)| known == entry)
                    .and_then(|(_, bytes)| yeban_model::Preset::parse(bytes).ok())
                    .is_some()
            });
            let preset_id_str = preset_id.to_string();
            let job_id = NEXT_PRESET_JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            PENDING_PRESET_PORTS.with(|map| {
                map.borrow_mut().insert(job_id, Rc::clone(port));
            });
            let weak_bg = weak.clone();
            let generation_bg = std::sync::Arc::clone(&generation);
            let all_rows_bg = std::sync::Arc::clone(&all_rows_rename);
            let search_bg = std::sync::Arc::clone(&search_rename);
            let _ = std::thread::Builder::new()
                .name("yeban-preset-rename".to_owned())
                .spawn(move || {
                    enum RenameOutcome {
                        LibraryRenamed(std::path::PathBuf),
                        EmbeddedOnly,
                        NotFound,
                        Error(String),
                    }
                    let library_exists = preset::user_preset_path(&preset_id_str)
                        .ok()
                        .is_some_and(|path| path.is_file());
                    let outcome = if !library_exists && !has_embedded {
                        RenameOutcome::NotFound
                    } else if library_exists {
                        match preset::rename_user_preset(&preset_id_str, &trimmed) {
                            Ok((_, path)) => RenameOutcome::LibraryRenamed(path),
                            Err(error) => RenameOutcome::Error(fault_text(&error)),
                        }
                    } else {
                        RenameOutcome::EmbeddedOnly
                    };
                    let _ = weak_bg.upgrade_in_event_loop(move |ui| {
                        let Some(port) =
                            PENDING_PRESET_PORTS.with(|map| map.borrow_mut().remove(&job_id))
                        else {
                            return;
                        };
                        match outcome {
                            RenameOutcome::NotFound => fail(
                                &ui,
                                format!(
                                    "预设 `{preset_id_str}` 既不在用户库，也不在工程内嵌副本里"
                                ),
                            ),
                            RenameOutcome::Error(message) => fail(&ui, message),
                            RenameOutcome::LibraryRenamed(path) => {
                                let mut current_entries = port.embedded_presets();
                                if let Some(entry) = entry.as_ref()
                                    && let Some(index) =
                                        current_entries.iter().position(|(known, _)| known == entry)
                                    && let Ok(mut parsed) =
                                        yeban_model::Preset::parse(&current_entries[index].1)
                                {
                                    parsed.name.clone_from(&trimmed);
                                    if let Ok(bytes) = serde_json::to_vec(&parsed) {
                                        current_entries[index].1 = bytes;
                                    }
                                }
                                port.replace_embedded_presets(current_entries);
                                refresh(&ui, Some(&port), &generation_bg, &all_rows_bg, &search_bg);
                                succeed(
                                    &ui,
                                    &format!("已重命名为「{trimmed}」（{}）", path.display()),
                                );
                            }
                            RenameOutcome::EmbeddedOnly => {
                                let mut current_entries = port.embedded_presets();
                                if let Some(entry) = entry.as_ref()
                                    && let Some(index) =
                                        current_entries.iter().position(|(known, _)| known == entry)
                                    && let Ok(mut parsed) =
                                        yeban_model::Preset::parse(&current_entries[index].1)
                                {
                                    parsed.name.clone_from(&trimmed);
                                    match serde_json::to_vec(&parsed) {
                                        Ok(bytes) => {
                                            current_entries[index].1 = bytes;
                                            port.replace_embedded_presets(current_entries);
                                            refresh(
                                                &ui,
                                                Some(&port),
                                                &generation_bg,
                                                &all_rows_bg,
                                                &search_bg,
                                            );
                                            succeed(
                                                &ui,
                                                &format!("已重命名工程内嵌预设为「{trimmed}」"),
                                            );
                                        }
                                        Err(error) => {
                                            fail(&ui, format!("内嵌预设序列化失败：{error}"))
                                        }
                                    }
                                } else {
                                    fail(&ui, "预设重命名路径缺失".to_owned());
                                }
                            }
                        }
                    });
                });
        });
    }

    {
        let weak = ui.as_weak();
        let port_bypass = port.clone();
        let generation = std::sync::Arc::clone(&generation);
        let all_rows_bypass = std::sync::Arc::clone(&all_rows);
        let search_bypass = std::sync::Arc::clone(&search_query);
        ui.on_preset_bypass_toggle(move |bypassed| {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = port_bypass.as_ref() else {
                fail(&ui, "当前没有可提交的工程会话".to_owned());
                return;
            };
            let embedded = match embedded_table(Some(port)) {
                Ok(table) => table,
                Err(message) => return fail(&ui, message),
            };
            let (track_id, (ops, sends_skipped)) =
                match with_project_and_track(&ui, Some(port), |project, tid| {
                    preset::build_bypass_ops(project, &tid, bypassed, &embedded)
                        .map(|result| (tid, result))
                        .map_err(|error| fault_text(&error))
                }) {
                    Ok(pair) => pair,
                    Err(message) => return fail(&ui, message),
                };
            let message = if bypassed {
                format!("bypass preset on {track_id}")
            } else {
                format!("restore preset on {track_id}")
            };
            if let Err(refusal) = port.commit_ops(now_ms(), &message, ops) {
                return fail(&ui, format!("提交被拒：{refusal}"));
            }
            refresh_undo_window(&ui, port, true);
            refresh(
                &ui,
                Some(port),
                &generation,
                &all_rows_bypass,
                &search_bypass,
            );
            let mut message = if bypassed {
                format!("已旁通 {track_id} 的预设处理")
            } else {
                format!("已恢复 {track_id} 的预设处理")
            };
            if !sends_skipped.is_empty() {
                message.push_str(&format!("；跳过发送：{}", sends_skipped.join(", ")));
            }
            succeed(&ui, &message);
        });
    }
}

/// 把草稿片段刷新进步进网格（行 = 当前风格/乐句的鼓道，页 = 当前小节）。
pub(super) fn refresh_drum_pattern(
    ui: &MainWindow,
    port: &UndoPort,
    clip_id: EntityId,
) -> Result<(), String> {
    let styles = ok_or_return!(
        yeban_theory::factory_drum_styles_cached(),
        Err("出厂风格预置读取失败".to_owned())
    );
    let style_index = ui.get_drum_gen_style_index();
    let preset = usize::try_from(style_index)
        .ok()
        .and_then(|index| styles.get(index))
        .ok_or_else(|| "请先选择一个风格".to_owned())?;
    let role = usize::try_from(ui.get_drum_gen_loop_index())
        .ok()
        .and_then(|index| yeban_theory::DrumLoopRole::ALL.get(index).copied())
        .ok_or_else(|| "乐句下标越界".to_owned())?;
    let requested_bar = u32::try_from(ui.get_drum_pattern_bar()).unwrap_or(0);
    let (bars, bar, rows) = port
        .with_project(|project| -> Result<_, String> {
            let target = crate::drum_pattern::drum_pattern_target(project, clip_id)?;
            let bars = crate::drum_pattern::drum_pattern_bars(target.duration_ticks);
            let bar = requested_bar.min(bars.saturating_sub(1));
            let rows =
                crate::drum_pattern::drum_pattern_rows(project, clip_id, preset, role, bars, bar)?;
            Ok((bars, bar, rows))
        })
        .ok_or_else(|| "没有活跃工程".to_owned())??;
    ui.set_drum_pattern_bar(i32::try_from(bar).unwrap_or(0));
    ui.set_drum_pattern_bars(i32::try_from(bars).unwrap_or(4));
    ui.set_drum_pattern_clip_id(clip_id.to_canonical_string().into());
    let ui_rows: Vec<crate::ui::DrumStepRow> = rows
        .into_iter()
        .map(|row| crate::ui::DrumStepRow {
            gm_key: i32::from(row.gm_key),
            label: row.label.into(),
            steps: slint::ModelRc::new(slint::VecModel::from(row.steps)),
        })
        .collect();
    if !update_model_in_place(
        &ui.get_drum_pattern_rows(),
        &ui_rows,
        |a, b| {
            use slint::Model as _;
            a.gm_key == b.gm_key
                && a.label == b.label
                && a.steps.row_count() == b.steps.row_count()
                && (0..b.steps.row_count()).all(|j| a.steps.row_data(j) == b.steps.row_data(j))
        },
        Clone::clone,
    ) {
        ui.set_drum_pattern_rows(slint::ModelRc::new(slint::VecModel::from(ui_rows)));
    }
    ui.set_drum_pattern_summary(
        format!("{} · {}", preset.name_zh, preset.drum_loop(role).name_zh).into(),
    );
    Ok(())
}

/// 撤销 / 重做改了工程后，若步进网格正开着，按它绑定的片段身份重投影一次。
pub(super) fn refresh_drum_pattern_from_ui(ui: &MainWindow, port: &UndoPort) {
    if !ui.get_drum_pattern_open() {
        return;
    }
    let clip_id = ok_or_return!(ui.get_drum_pattern_clip_id().parse::<EntityId>());
    if let Err(reason) = refresh_drum_pattern(ui, port, clip_id) {
        ui.set_drum_pattern_error(format!("步进网格刷新失败：{reason}").into());
    } else {
        ui.set_drum_pattern_error("".into());
    }
}

/// 鼓机生成对话框接线（`line/drum-machine-p1`）：「编辑 → 鼓机生成 (Drums)...」。
pub fn wire_drum_gen_dialog(ui: &MainWindow, port: Option<Rc<UndoPort>>) {
    let draft: Rc<RefCell<Option<crate::bridge::DrumPreviewDraft>>> = Rc::new(RefCell::new(None));

    /// 0..=100 的旋钮读数：文本格仍是精确输入权威，解析失败时旋钮保持旧值，
    fn drum_gen_knob_value(text: &str) -> Option<f32> {
        text.trim()
            .parse::<f32>()
            .ok()
            .filter(|value| (0.0..=100.0).contains(value))
    }

    fn sync_drum_gen_knobs_from_text(ui: &MainWindow) {
        if let Some(value) = drum_gen_knob_value(ui.get_drum_gen_complexity().as_str()) {
            ui.set_drum_gen_complexity_value(value);
        }
        if let Some(value) = drum_gen_knob_value(ui.get_drum_gen_intensity().as_str()) {
            ui.set_drum_gen_intensity_value(value);
        }
    }

    fn resolve_drum_gen_target(
        project: &yeban_model::YebanProjectV1,
        selected: Option<yeban_model::EntityId>,
        old_draft: Option<&crate::bridge::DrumPreviewDraft>,
    ) -> Option<yeban_model::TrackV3> {
        let valid_midi = |tid: yeban_model::EntityId| {
            project
                .tracks
                .get(&tid)
                .filter(|t| {
                    t.id != project.master_bus_track_id && t.kind == yeban_model::TrackKind::Midi
                })
                .cloned()
        };
        if let Some(draft) = old_draft {
            if let Some(tid) = draft.target_track_id {
                return valid_midi(tid);
            }
            if selected.is_some_and(|tid| draft.track_ids.contains(&tid)) {
                return None;
            }
        }
        selected.and_then(valid_midi)
    }

    fn drum_gen_target_label(
        ui: &MainWindow,
        port: Option<&Rc<UndoPort>>,
        preset: &yeban_theory::DrumStylePreset,
    ) -> String {
        let selected = selected_track_entity(ui);
        let existing_name = port.and_then(|p| {
            p.with_project(|project| {
                resolve_drum_gen_target(project, selected, None).map(|track| track.name)
            })
            .flatten()
        });
        if let Some(name) = existing_name {
            format!("将写入当前选中 MIDI 轨「{name}」· 第 {DRUM_GEN_START_BAR} 小节起")
        } else {
            drum_gen_target_text(preset.name.as_str(), DRUM_GEN_START_BAR)
        }
    }

    /// 原声鼓组的**可选采样库**提示：缺多少条、下一步装哪件。
    fn drum_gen_kit_note_for(preset: &yeban_theory::DrumStylePreset) -> String {
        use crate::bridge::AcousticKitSampleStatus;
        // T-FIX-2016793：原声鼓组提示要同步读 SFZ 文本、解析全部 region、
        // 逐样本读 WAV 头并 stat（`acoustic_kit_sample_status`），切风格时
        // 在 UI 线程上跑，1 vCPU 上可达百毫秒级。提示只是建议文案（生成时
        // 引擎装载仍会真查），按 (风格 id, SFZ 路径) 缓存 30 s，重复切回
        // 同一风格不再重扫磁盘。
        type KitNoteCacheEntry = (String, Option<String>, std::time::Instant, String);
        thread_local! {
            static KIT_NOTE_CACHE: RefCell<Option<KitNoteCacheEntry>> = const { RefCell::new(None) };
        }
        if let Some(note) = KIT_NOTE_CACHE.with(|slot| {
            slot.borrow().as_ref().and_then(|(id, sfz, at, note)| {
                (id == &preset.id
                    && sfz == &preset.sfz_path
                    && at.elapsed() < std::time::Duration::from_secs(30))
                .then(|| note.clone())
            })
        }) {
            return note;
        }
        let note = match crate::bridge::acoustic_kit_sample_status(preset) {
            AcousticKitSampleStatus::NotAcoustic | AcousticKitSampleStatus::Ready { .. } => {
                String::new()
            }
            AcousticKitSampleStatus::Missing {
                referenced,
                missing,
            } => format!(
                "该风格引用 {referenced} 条采样，当前缺 {missing} 条：{}",
                crate::bridge::ACOUSTIC_SAMPLE_LIBRARY_HINT
            ),
            AcousticKitSampleStatus::Unreadable { reason, .. } => {
                format!("原声鼓组暂不可用：{reason}")
            }
        };
        KIT_NOTE_CACHE.with(|slot| {
            *slot.borrow_mut() = Some((
                preset.id.clone(),
                preset.sfz_path.clone(),
                std::time::Instant::now(),
                note.clone(),
            ));
        });
        note
    }

    fn seed_loop_rows(ui: &MainWindow, preset: &yeban_theory::DrumStylePreset) {
        let rows = preset
            .loops()
            .iter()
            .map(|phrase| phrase.name_zh.clone().into())
            .collect::<Vec<slint::SharedString>>();
        ui.set_drum_gen_loop_names(slint::ModelRc::new(slint::VecModel::from(rows)));
        ui.set_drum_gen_loop_index(yeban_theory::DrumLoopRole::MainA as i32);
    }

    fn seed_drum_gen_fields(ui: &MainWindow, port: Option<&Rc<UndoPort>>) {
        let Ok(styles) = yeban_theory::factory_drum_styles_cached() else {
            ui.set_drum_gen_error("出厂风格预置读取失败".into());
            return;
        };
        let root = crate::sfz_load::repo_root();
        thread_local! {
            static DRUM_STYLE_SFZ_CACHE: RefCell<
                Option<(
                    std::path::PathBuf,
                    std::time::Instant,
                    Vec<yeban_theory::DrumStyleSfzStatus>,
                )>,
            > = const { RefCell::new(None) };
        }
        let statuses = DRUM_STYLE_SFZ_CACHE.with(|slot| {
            let now = std::time::Instant::now();
            if let Some((cached_root, cached_at, cached)) = slot.borrow().as_ref()
                && cached_root == root
                && now.duration_since(*cached_at) < std::time::Duration::from_secs(2)
            {
                return cached.clone();
            }
            let fresh = yeban_theory::factory_drum_style_sfz_status(root);
            *slot.borrow_mut() = Some((root.to_path_buf(), now, fresh.clone()));
            fresh
        });
        let rows: Vec<crate::ui::DrumStyleRow> = styles
            .iter()
            .enumerate()
            .map(|(index, preset)| {
                let (sfz_available, sfz_reason) = match statuses.get(index) {
                    Some(status) => (status.is_available(), status.reason().unwrap_or_default()),
                    None => (false, "风格预检结论缺失，禁止选择".to_owned()),
                };
                let sample_status = crate::bridge::acoustic_kit_sample_status(preset);
                let (available, needs_download, reason) = match sample_status {
                    crate::bridge::AcousticKitSampleStatus::Ready { .. }
                        if preset.kit_family == yeban_theory::KitFamily::Acoustic =>
                    {
                        // 采样库装到用户采样根后，`acoustic_kit_sample_status` 会先
                        // 解析到库里的 SFZ；此时仓库内的 SFZ 即使没随 nightly 打包
                        // 也不该再把卡片判成不可用（T-FIX-2016794）。
                        (true, false, String::new())
                    }
                    crate::bridge::AcousticKitSampleStatus::Missing { .. } => (
                        false,
                        true,
                        crate::bridge::ACOUSTIC_SAMPLE_LIBRARY_HINT.to_owned(),
                    ),
                    crate::bridge::AcousticKitSampleStatus::Unreadable { ref reason, .. }
                        if preset.kit_family == yeban_theory::KitFamily::Acoustic =>
                    {
                        (false, true, format!("原声鼓组不可用：{reason}"))
                    }
                    _ => (sfz_available, false, sfz_reason),
                };
                let family = match preset.kit_family {
                    yeban_theory::KitFamily::Acoustic => "原声采样",
                    yeban_theory::KitFamily::Electronic => "电子合成",
                };
                let detail = if available {
                    format!("{} BPM · {family}", preset.bpm_default)
                } else if needs_download {
                    format!("{} BPM · {family} · 需下载资源包", preset.bpm_default)
                } else {
                    format!("{} BPM · {family} · {reason}", preset.bpm_default)
                };
                crate::ui::DrumStyleRow {
                    style_index: index as i32,
                    label: preset.name_zh.clone().into(),
                    detail: detail.into(),
                    available,
                    unavailable_reason: reason.into(),
                    needs_download,
                }
            })
            .collect();
        let available_flags: Vec<bool> = rows.iter().map(|row| row.available).collect();
        ui.set_drum_gen_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
        let style_index = ui.get_drum_gen_style_index();
        let style_index = if style_index < 0
            || style_index as usize >= styles.len()
            || !available_flags
                .get(style_index as usize)
                .copied()
                .unwrap_or(false)
        {
            let fallback = available_flags
                .iter()
                .position(|available| *available)
                .unwrap_or(0);
            ui.set_drum_gen_style_index(fallback as i32);
            fallback
        } else {
            style_index as usize
        };
        if ui.get_drum_gen_complexity().trim().is_empty() {
            ui.set_drum_gen_complexity("50".into());
        }
        if ui.get_drum_gen_intensity().trim().is_empty() {
            ui.set_drum_gen_intensity("80".into());
        }
        if ui.get_drum_gen_swing().trim().is_empty() {
            ui.set_drum_gen_swing(styles[style_index].swing_permille.to_string().into());
        }
        if ui.get_drum_gen_seed().trim().is_empty()
            && let Some(seed) = port.and_then(|p| p.with_project(|project| project.rng_seed))
        {
            ui.set_drum_gen_seed(seed.to_string().into());
        }
        if ui.get_drum_gen_bars().trim().is_empty() {
            ui.set_drum_gen_bars("4".into());
        }
        seed_loop_rows(ui, &styles[style_index]);
        sync_drum_gen_knobs_from_text(ui);
        ui.set_drum_gen_kit_note(drum_gen_kit_note_for(&styles[style_index]).into());
        ui.set_drum_gen_target_label(drum_gen_target_label(ui, port, &styles[style_index]).into());
    }

    {
        let weak = ui.as_weak();
        let port_for_seed = port.clone();
        let draft_for_open = Rc::clone(&draft);
        ui.on_open_drum_gen(move || {
            let ui = upgrade_ui!(weak);
            *draft_for_open.borrow_mut() = None;
            ui.set_drum_gen_error("".into());
            seed_drum_gen_fields(&ui, port_for_seed.as_ref());
            ui.set_drum_gen_receipt("".into());
            ui.set_drum_gen_open(true);
            ui.invoke_focus_drum_gen_dialog();
        });
    }
    {
        let weak = ui.as_weak();
        let port_for_style = port.clone();
        ui.on_drum_gen_style_picked(move |index| {
            let ui = upgrade_ui!(weak);
            let Ok(styles) = yeban_theory::factory_drum_styles_cached() else {
                ui.set_drum_gen_error("出厂风格预置读取失败".into());
                return;
            };
            let Some(preset) = usize::try_from(index).ok().and_then(|i| styles.get(i)) else {
                ui.set_drum_gen_error(format!("风格下标 {index} 越界，未生成").into());
                return;
            };
            ui.set_drum_gen_style_index(index);
            // 换风格只选中，不立即生成（生成由「生成」按钮显式触发）；
            // 且不重置角色：保留当前角色序号（各风格均为 8 个乐句，序号通用）。
            let loop_index = ui.get_drum_gen_loop_index();
            seed_loop_rows(&ui, preset);
            ui.set_drum_gen_loop_index(crate::bridge::drum_gen_preserved_loop_index(loop_index));
            ui.set_drum_gen_swing(preset.swing_permille.to_string().into());
            ui.set_drum_gen_kit_note(drum_gen_kit_note_for(preset).into());
            ui.set_drum_gen_target_label(
                drum_gen_target_label(&ui, port_for_style.as_ref(), preset).into(),
            );
        });
    }
    on_ui!(ui, on_drum_gen_loop_picked, as_weak weak, move |index| {
        let ui = upgrade_ui!(weak);
        if !usize::try_from(index)
            .ok()
            .is_some_and(|i| i < yeban_theory::DrumLoopRole::ALL.len())
        {
            ui.set_drum_gen_error(format!("乐句下标 {index} 越界，未生成").into());
            return;
        }
        // 选角色只选中，不立即生成（生成由「生成」按钮显式触发）。
        ui.set_drum_gen_loop_index(index);
    });
    on_ui!(ui, on_close_drum_gen, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        let was_open = ui.get_drum_gen_open();
        ui.set_drum_gen_open(false);
        if was_open {
            ui.invoke_focus_shortcut_layer();
        }
    });
    {
        let weak = ui.as_weak();
        let port_for_open = port.clone();
        let draft_for_open = Rc::clone(&draft);
        ui.on_open_drum_pattern(move || {
            let ui = upgrade_ui!(weak);
            let Some(port) = port_for_open.as_ref() else {
                ui.set_drum_gen_error("没有撤销会话，无法编辑步进".into());
                return;
            };
            let binding = draft_for_open.borrow();
            let Some(draft) = binding.as_ref() else {
                ui.set_drum_gen_error("先生成一条 loop，再打开步进网格".into());
                ui.set_drum_gen_open(true);
                ui.invoke_focus_drum_gen_dialog();
                return;
            };
            ui.set_drum_pattern_error("".into());
            ui.set_drum_pattern_receipt("".into());
            if let Err(reason) = refresh_drum_pattern(&ui, port, draft.clip_id) {
                ui.set_drum_gen_error(format!("步进网格打不开：{reason}").into());
                return;
            }
            ui.set_drum_gen_error("".into());
            ui.set_drum_pattern_open(true);
        });
    }
    on_ui!(ui, on_close_drum_pattern, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        ui.set_drum_pattern_open(false);
        ui.invoke_focus_drum_gen_dialog();
    });
    {
        let weak = ui.as_weak();
        let port_for_bar = port.clone();
        let draft_for_bar = Rc::clone(&draft);
        ui.on_drum_pattern_bar_picked(move |bar| {
            let ui = upgrade_ui!(weak);
            ui.set_drum_pattern_bar(bar);
            let port_for_refresh = port_for_bar.clone();
            let draft_for_refresh = Rc::clone(&draft_for_bar);
            if let Some(port) = port_for_refresh.as_ref()
                && let Some(draft) = draft_for_refresh.borrow().as_ref()
                && let Err(reason) = refresh_drum_pattern(&ui, port, draft.clip_id)
            {
                ui.set_drum_pattern_error(format!("步进网格刷新失败：{reason}").into());
            }
        });
    }
    {
        let weak = ui.as_weak();
        let port_for_change = port.clone();
        let draft_for_change = Rc::clone(&draft);
        ui.on_drum_pattern_length_changed(move |new_bars| {
            let ui = upgrade_ui!(weak);
            let Some(port) = port_for_change.as_ref() else {
                ui.set_drum_pattern_error("没有撤销会话，无法调整长度".into());
                return;
            };
            let Some(draft) = draft_for_change.borrow().as_ref().cloned() else {
                ui.set_drum_pattern_error("先生成一条 loop，再调整长度".into());
                return;
            };
            let Some(op_res) = port.with_project(|project| {
                crate::drum_pattern::drum_pattern_length_op(
                    project,
                    draft.clip_id,
                    u32::try_from(new_bars).unwrap_or(0),
                )
            }) else {
                ui.set_drum_pattern_error("没有活跃工程".into());
                return;
            };
            let op = match op_res {
                Ok(op) => op,
                Err(reason) => {
                    ui.set_drum_pattern_error(reason.into());
                    return;
                }
            };
            if let Err(error) = port.commit_ops(now_ms(), "resize drum pattern", vec![op]) {
                ui.set_drum_pattern_error(
                    format!("模型拒绝了这次长度调整（片段已不存在）：{error}").into(),
                );
                return;
            }
            ui.set_drum_pattern_receipt(format!("Pattern 长度已改为 {new_bars} 小节").into());
            ui.set_drum_pattern_error("".into());
            if let Err(reason) = refresh_drum_pattern(&ui, port, draft.clip_id) {
                ui.set_drum_pattern_error(format!("步进网格刷新失败：{reason}").into());
            }
            reproject_now(&ui, port);
        });
    }
    {
        let weak = ui.as_weak();
        let port_for_toggle = port.clone();
        let draft_for_toggle = Rc::clone(&draft);
        ui.on_drum_pattern_step_toggle(move |gm_key, bar, step, on| {
            let ui = upgrade_ui!(weak);
            let Some(port) = port_for_toggle.as_ref() else {
                ui.set_drum_pattern_error("没有撤销会话，无法编辑步进".into());
                return;
            };
            let Some(draft) = draft_for_toggle.borrow().as_ref().cloned() else {
                ui.set_drum_pattern_error("先生成一条 loop，再编辑步进".into());
                return;
            };
            let gm_key = match u8::try_from(gm_key) {
                Ok(key) if key <= 127 => key,
                _ => {
                    ui.set_drum_pattern_error(format!("非法鼓键 {gm_key}，未编辑").into());
                    return;
                }
            };
            let step = usize::try_from(step).unwrap_or(usize::MAX);
            let operation = if on {
                "open drum step"
            } else {
                "close drum step"
            };
            let bars_now = u32::try_from(ui.get_drum_pattern_bars()).unwrap_or(1);
            let bar_now = u32::try_from(bar).unwrap_or(0);
            let Some(ops_res) = port.with_project(|project| {
                crate::drum_pattern::drum_pattern_toggle_ops(
                    project,
                    draft.clip_id,
                    gm_key,
                    bars_now,
                    bar_now,
                    step,
                    on,
                )
            }) else {
                ui.set_drum_pattern_error("没有活跃工程".into());
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(reason) => {
                    ui.set_drum_pattern_error(reason.into());
                    return;
                }
            };
            if let Err(error) = port.commit_ops(now_ms(), operation, ops) {
                ui.set_drum_pattern_error(
                    format!("模型拒绝了这次步进编辑（片段已不存在）：{error}").into(),
                );
                return;
            }
            ui.set_drum_pattern_receipt(
                format!("第 {} 步已{}", step + 1, if on { "打开" } else { "关闭" }).into(),
            );
            ui.set_drum_pattern_error("".into());
            if let Err(reason) = refresh_drum_pattern(&ui, port, draft.clip_id) {
                ui.set_drum_pattern_error(format!("步进网格刷新失败：{reason}").into());
            }
            reproject_now(&ui, port);
        });
    }
    on_ui!(ui, on_drum_gen_complexity_text_edited, as_weak weak, move |text| {
        let ui = upgrade_ui!(weak);
        if let Some(value) = drum_gen_knob_value(text.as_str()) {
            ui.set_drum_gen_complexity_value(value);
        }
    });
    on_ui!(ui, on_drum_gen_intensity_text_edited, as_weak weak, move |text| {
        let ui = upgrade_ui!(weak);
        if let Some(value) = drum_gen_knob_value(text.as_str()) {
            ui.set_drum_gen_intensity_value(value);
        }
    });
    on_ui!(ui, on_drum_gen_complexity_knob_changed, as_weak weak, move |value| {
        let ui = upgrade_ui!(weak);
        let value = value.clamp(0.0, 100.0).round();
        ui.set_drum_gen_complexity_value(value);
        ui.set_drum_gen_complexity(format!("{value:.0}").into());
    });
    on_ui!(ui, on_drum_gen_intensity_knob_changed, as_weak weak, move |value| {
        let ui = upgrade_ui!(weak);
        let value = value.clamp(0.0, 100.0).round();
        ui.set_drum_gen_intensity_value(value);
        ui.set_drum_gen_intensity(format!("{value:.0}").into());
    });
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let draft_for_apply = Rc::clone(&draft);
        ui.on_apply_drum_gen(move || {
            let ui = upgrade_ui!(weak);
            let Some(port) = port.as_ref() else {
                ui.set_drum_gen_error("没有撤销会话，无法生成".into());
                return;
            };
            let parse =
                |text: slint::SharedString, label: &str| parse_humanize_u64(text.as_str(), label);
            let complexity = match parse(ui.get_drum_gen_complexity(), "复杂度") {
                Ok(v) if v <= 100 => v as u8,
                Ok(_) => {
                    ui.set_drum_gen_error("复杂度必须在 0..=100 之间".into());
                    return;
                }
                Err(msg) => {
                    ui.set_drum_gen_error(msg.into());
                    return;
                }
            };
            let intensity = match parse(ui.get_drum_gen_intensity(), "强度") {
                Ok(v) if v <= 100 => v as u8,
                Ok(_) => {
                    ui.set_drum_gen_error("强度必须在 0..=100 之间".into());
                    return;
                }
                Err(msg) => {
                    ui.set_drum_gen_error(msg.into());
                    return;
                }
            };
            let swing = match parse(ui.get_drum_gen_swing(), "摇摆") {
                Ok(v) if (500..=700).contains(&v) => v as u16,
                Ok(_) => {
                    ui.set_drum_gen_error("摇摆必须在 500..=700 之间".into());
                    return;
                }
                Err(msg) => {
                    ui.set_drum_gen_error(msg.into());
                    return;
                }
            };
            let seed = match parse(ui.get_drum_gen_seed(), "基础种子") {
                Ok(v) => v,
                Err(msg) => {
                    ui.set_drum_gen_error(msg.into());
                    return;
                }
            };
            let bars = match parse(ui.get_drum_gen_bars(), "小节数") {
                Ok(v) if (1..=16).contains(&v) => v as u32,
                Ok(_) => {
                    ui.set_drum_gen_error("小节数必须在 1..=16 之间".into());
                    return;
                }
                Err(msg) => {
                    ui.set_drum_gen_error(msg.into());
                    return;
                }
            };
            let Ok(styles) = yeban_theory::factory_drum_styles_cached() else {
                ui.set_drum_gen_error("出厂风格预置读取失败".into());
                return;
            };
            let style_index = ui.get_drum_gen_style_index();
            let Some(preset) = usize::try_from(style_index)
                .ok()
                .and_then(|index| styles.get(index))
            else {
                ui.set_drum_gen_error("请先选择一个风格".into());
                return;
            };
            if matches!(
                crate::bridge::acoustic_kit_sample_status(preset),
                crate::bridge::AcousticKitSampleStatus::Missing { .. }
                    | crate::bridge::AcousticKitSampleStatus::Unreadable { .. }
            ) {
                ui.set_drum_gen_error(crate::bridge::ACOUSTIC_SAMPLE_LIBRARY_HINT.into());
                return;
            }
            let loop_index = ui.get_drum_gen_loop_index();
            let Some(role) = usize::try_from(loop_index)
                .ok()
                .and_then(|index| yeban_theory::DrumLoopRole::ALL.get(index).copied())
            else {
                ui.set_drum_gen_error(format!("乐句下标 {loop_index} 越界，未生成").into());
                return;
            };
            let selected_tid = selected_track_entity(&ui);
            let default_target_name = crate::bridge::drum_gen_track_name(preset, role);
            let fill = ui.get_drum_gen_fill();
            let Some(planned) = port.with_project(|project| {
                let target = resolve_drum_gen_target(
                    project,
                    selected_tid,
                    draft_for_apply.borrow().as_ref(),
                );
                let target_name = target
                    .as_ref()
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| default_target_name.clone());
                let kit_warning = match yeban_theory::kit_setup(preset) {
                    yeban_theory::DrumKitSetup::AcousticSfz { sfz_path }
                    | yeban_theory::DrumKitSetup::Hybrid { sfz_path, .. } => {
                        #[cfg(feature = "in-process-mcp")]
                        {
                        let status = yeban_mcp::domain::preset::sample_status(&sfz_path);
                        let declared = status["declaredSampleCount"].as_u64().unwrap_or(0);
                        let present = status["presentSampleCount"].as_u64().unwrap_or(0);
                        let parse_error = !status["parseError"].is_null();
                        if parse_error || (declared > 0 && present < declared) {
                            Some(crate::trf!(
                                "鼓组 SFZ「{}」存在缺失或不可读采样（可用 {}/{}），请在音源管理中下载采样包",
                                sfz_path,
                                present,
                                declared
                            ))
                        } else {
                            None
                        }
                        }
                        #[cfg(not(feature = "in-process-mcp"))]
                        {
                            match crate::bridge::acoustic_kit_sample_status(preset) {
                                crate::bridge::AcousticKitSampleStatus::Ready { .. }
                                | crate::bridge::AcousticKitSampleStatus::NotAcoustic => None,
                                crate::bridge::AcousticKitSampleStatus::Unreadable {
                                    reason,
                                    ..
                                } => Some(crate::trf!(
                                    "鼓组 SFZ「{}」存在不可读采样（{}），请在音源管理中下载采样包",
                                    sfz_path,
                                    reason
                                )),
                                crate::bridge::AcousticKitSampleStatus::Missing {
                                    referenced,
                                    missing,
                                    ..
                                } => Some(crate::trf!(
                                    "鼓组 SFZ「{}」存在缺失或不可读采样（可用 {}/{}），请在音源管理中下载采样包",
                                    sfz_path,
                                    referenced.saturating_sub(missing),
                                    referenced
                                )),
                            }
                        }
                    }
                    yeban_theory::DrumKitSetup::SynthDevice { .. } => None,
                };
                let has_kit_warning = kit_warning.is_some();
                if let Some(ref msg) = kit_warning {
                    ui.set_drum_gen_error(msg.as_str().into());
                }
                let ops = crate::bridge::drum_gen_ops_for_role(
                    project,
                    preset,
                    &yeban_theory::DrumGenParams {
                        complexity,
                        intensity,
                        swing_permille: Some(swing),
                        seed,
                        bars,
                        fill,
                    },
                    target.as_ref(),
                    role,
                )?;
                let cleanup = match draft_for_apply.borrow().as_ref() {
                    None => Vec::new(),
                    Some(old_draft) => crate::bridge::drum_gen_draft_cleanup_ops(
                        project, old_draft,
                    )
                    .map_err(|reason| format!("预听草稿状态已变，未生成新 loop：{reason}"))?,
                };
                Ok::<_, String>((ops, cleanup, project.bpm, target_name, has_kit_warning))
            }) else {
                ui.set_drum_gen_error("没有活跃工程".into());
                return;
            };
            let (ops, cleanup, project_bpm, target_name, has_kit_warning) = match planned {
                Ok(v) => v,
                Err(msg) => {
                    ui.set_drum_gen_error(msg.into());
                    return;
                }
            };
            let next_draft = crate::bridge::drum_gen_draft_from_ops(&ops);
            let clip_summary = crate::bridge::drum_gen_clip_summary(&ops);
            let mut batch = cleanup;
            batch.extend(ops);
            if let Err(error) = port.commit_ops(now_ms(), "generate drum pattern", batch) {
                ui.set_drum_gen_error(
                    format!("模型拒绝了这次生成（目标轨或片段已不存在）：{error}").into(),
                );
                return;
            }
            *draft_for_apply.borrow_mut() = next_draft;
            if !has_kit_warning {
                ui.set_drum_gen_error("".into());
            }
            let receipt = crate::bridge::drum_gen_receipt_text(
                preset,
                role,
                clip_summary.as_ref(),
                bars,
                &target_name,
            );
            ui.set_drum_gen_receipt(receipt.clone().into());
            if let Some(draft) = draft_for_apply.borrow().as_ref()
                && let Err(reason) = refresh_drum_pattern(&ui, port, draft.clip_id)
            {
                ui.set_drum_pattern_error(format!("步进网格刷新失败：{reason}").into());
            } else {
                ui.set_drum_pattern_error("".into());
            }
            report_notice(
                &ui,
                &format!(
                    "{receipt} →「{target_name}」第 {DRUM_GEN_START_BAR} 小节起，保留工程 {} BPM",
                    project_bpm
                ),
                false,
            );
            // 显式生成后不关闭对话框：便于不重开对比多角色，且草稿清理机制持续有效。
            reproject_now(&ui, port);
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_refresh_drum_gen_rows(move || {
            let ui = upgrade_ui!(weak);
            if ui.get_drum_gen_open() {
                ui.set_drum_gen_error("".into());
                seed_drum_gen_fields(&ui, None);
            }
        });
    }
}

/// 「用到当前轨」指向哪条轨：`(index, 轨道名)`（`index` 0 起，与 `track-<i>-*` 同一口径）。
pub(super) fn sound_library_target(ui: &MainWindow) -> Option<(i32, String)> {
    let ids = read_strings(&ui.get_track_ids());
    if ids.is_empty() {
        return None;
    }
    let names = read_strings(&ui.get_track_names());
    let last = i32::try_from(ids.len()).unwrap_or(1).saturating_sub(1);
    let index = ui
        .get_selected_track_index()
        .saturating_sub(1)
        .clamp(0, last);
    let name = names
        .get(usize::try_from(index).ok()?)
        .cloned()
        .unwrap_or_default();
    Some((index, name))
}

/// 把"当前轨是哪条"写进音源管理面板（打开时与每次用完之后都播一次）。
pub(super) fn publish_library_target(ui: &MainWindow) {
    let name = sound_library_target(ui).map_or_else(String::new, |(_, name)| name);
    ui.set_sound_library_target_name(SharedString::from(name));
}

/// 缺 SFZ 文件时要打开音源管理 —— 走与「设置 → 音源管理...」**同一条**路径。
pub(super) fn open_sound_library_for_missing_sfz(ui: &MainWindow) {
    if ui.get_sound_library_open() {
        publish_library_target(ui);
    } else {
        ui.invoke_open_sound_library();
    }
}

/// 音源管理对话框接线（主菜单「设置 → 音源管理...」）。
pub fn wire_vst3_catalog(ui: &MainWindow) {
    let weak = ui.as_weak();
    let catalog: std::rc::Rc<Result<crate::vst3_catalog::Catalog, String>> =
        std::rc::Rc::new(crate::vst3_catalog::Catalog::load_builtin());

    let publish = {
        let weak = weak.clone();
        let catalog = std::rc::Rc::clone(&catalog);
        move |query: &str| {
            let ui = try_upgrade_ui!(weak);
            match &*catalog {
                Ok(cat) => {
                    let rows = crate::vst3_catalog::rows(&cat.search(query), current_language());
                    ui.set_vst3_catalog_ids(slint::ModelRc::new(slint::VecModel::from(
                        rows.iter()
                            .map(|row| slint::SharedString::from(row.id.clone()))
                            .collect::<Vec<_>>(),
                    )));
                    ui.set_vst3_catalog_titles(slint::ModelRc::new(slint::VecModel::from(
                        rows.iter()
                            .map(|row| slint::SharedString::from(row.title.clone()))
                            .collect::<Vec<_>>(),
                    )));
                    ui.set_vst3_catalog_metas(slint::ModelRc::new(slint::VecModel::from(
                        rows.iter()
                            .map(|row| {
                                slint::SharedString::from(format!(
                                    "{} · {}",
                                    row.platforms, row.meta
                                ))
                            })
                            .collect::<Vec<_>>(),
                    )));
                    ui.set_vst3_catalog_status(
                        crate::vst3_catalog::catalog_status_in(
                            current_language(),
                            rows.len(),
                            &crate::demo_download::cache_root().join("vst3-installers"),
                        )
                        .into(),
                    );
                    ui.set_vst3_catalog_status_is_error(false);
                }
                Err(error) => {
                    eprintln!("vst3-catalog: {error}");
                    ui.set_vst3_catalog_status(error.clone().into());
                    ui.set_vst3_catalog_status_is_error(true);
                }
            }
        }
    };

    publish("");
    ui.on_vst3_catalog_search_changed({
        let publish = publish.clone();
        move |text| publish(text.as_str())
    });

    ui.on_vst3_catalog_install({
        let weak = weak.clone();
        let catalog = std::rc::Rc::clone(&catalog);
        move |id| {
            let ui = try_upgrade_ui!(weak);
            let Ok(cat) = &*catalog else {
                ui.set_vst3_catalog_status("目录不可用，无法下载".into());
                ui.set_vst3_catalog_status_is_error(true);
                return;
            };
            let Some(entry) = cat.get(id.as_str()) else {
                ui.set_vst3_catalog_status(format!("目录里没有 {}，未下载任何文件", id).into());
                ui.set_vst3_catalog_status_is_error(true);
                return;
            };
            let platform = crate::vst3_catalog::host_platform();
            let Some(target) = crate::vst3_catalog::install_target(entry, platform) else {
                ui.set_vst3_catalog_status(
                    format!(
                        "{} 没有 {} 构建（官方未提供），未下载任何文件",
                        entry.name, platform
                    )
                    .into(),
                );
                ui.set_vst3_catalog_status_is_error(true);
                return;
            };
            if !ui.get_vst3_catalog_downloading_id().is_empty() {
                ui.set_vst3_catalog_status("已有下载在进行，请等它结束".into());
                ui.set_vst3_catalog_status_is_error(true);
                return;
            }
            ui.set_vst3_catalog_downloading_id(id.clone());
            ui.set_vst3_catalog_progress(0.0);
            ui.set_vst3_catalog_status(
                format!("正在下载 {}（{}）…", entry.name, target.url).into(),
            );
            ui.set_vst3_catalog_status_is_error(false);
            let dir = crate::demo_download::cache_root().join("vst3-installers");
            let weak = weak.clone();
            let name = entry.name.clone();
            std::thread::spawn(move || {
                let mut last_percent = -1_i32;
                let mut last_emit = std::time::Instant::now();
                let result =
                    crate::vst3_catalog::download_installer(&target, &dir, |received, total| {
                        let fraction = total.map_or(0.0, |total| {
                            if total == 0 {
                                0.0
                            } else {
                                received as f32 / total as f32
                            }
                        });
                        let percent = (fraction * 100.0) as i32;
                        if !crate::vst3_catalog::should_emit_vst3_download_progress(
                            percent,
                            last_percent,
                            last_emit.elapsed().as_millis(),
                        ) {
                            return;
                        }
                        last_percent = percent;
                        last_emit = std::time::Instant::now();
                        let weak = weak.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = weak.upgrade() {
                                ui.set_vst3_catalog_progress(fraction);
                            }
                        });
                    });
                let weak2 = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return };
                    ui.set_vst3_catalog_downloading_id("".into());
                    match result {
                        Ok(path) => {
                            ui.set_vst3_catalog_progress(1.0);
                            ui.set_vst3_catalog_status(
                                format!(
                                    "{} 已下载到 {}（请用官方安装器安装）",
                                    name,
                                    path.display()
                                )
                                .into(),
                            );
                            ui.set_vst3_catalog_status_is_error(false);
                        }
                        Err(failure) => {
                            ui.set_vst3_catalog_progress(0.0);
                            eprintln!("vst3-catalog: {} 下载失败: {}", name, failure.message);
                            ui.set_vst3_catalog_status(failure.message.into());
                            ui.set_vst3_catalog_status_is_error(true);
                        }
                    }
                });
            });
        }
    });
}

/// 打开采样库对话框（只读装配，无撤销端口）。
pub fn wire_sound_library_dialog(ui: &MainWindow) {
    wire_sound_library_dialog_inner(
        ui,
        None,
        std::sync::Arc::new(scan_sound_installed_snapshot),
        std::sync::Arc::new(builtin_catalog),
    );
}

/// 带撤销端口的装配（生产 GUI 走这条）：装好的音源可以**一次点击**用到混音台当前轨。
pub fn wire_sound_library_dialog_with(ui: &MainWindow, port: Option<Rc<UndoPort>>) {
    wire_sound_library_dialog_inner(
        ui,
        port,
        std::sync::Arc::new(scan_sound_installed_snapshot),
        std::sync::Arc::new(builtin_catalog),
    );
}

/// 判据专用：注入已安装扫描接缝（慢扫描 / 确定性陈旧结果）。
#[doc(hidden)]
pub fn wire_sound_library_dialog_with_installed_scan(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    installed_scan: SoundInstalledScanHook,
    catalog_source: SoundCatalogHook,
) {
    wire_sound_library_dialog_inner(ui, port, installed_scan, catalog_source);
}

/// T-FIX-2005008：把一批包按顺序下完 —— 单包下载 / 一键全下 / 缺音源智能下载
pub(super) fn start_pack_download_batch(
    ui: &MainWindow,
    state: &SoundLibraryAsyncState,
    pending: Vec<crate::sound_library::CatalogPack>,
) -> bool {
    if pending.is_empty() {
        return false;
    }
    let Some(control) = state.begin_download() else {
        ui.set_sound_library_status(
            SoundLibraryDownloadStatus::AlreadyDownloading
                .text_in(current_language())
                .into(),
        );
        ui.set_sound_library_status_is_error(true);
        return false;
    };
    let total = pending.len();
    let total_bytes: u64 = pending.iter().fold(0u64, |sum, pack| {
        sum.saturating_add(pack.archive_size_bytes().unwrap_or(0))
    });
    let unknown = pending
        .iter()
        .filter(|pack| pack.archive_size_bytes().is_none())
        .count();
    let hint = if unknown > 0 {
        let mut text = format!("开始下载 {total} 个音源");
        if total_bytes > 0 {
            text.push_str(&format!(
                "（合计约 {}）",
                crate::sound_library::format_size(total_bytes)
            ));
        }
        text.push_str(&format!(
            "，其中 {unknown} 件大小未知；按顺序进行，可暂停 / 取消，界面照常可用"
        ));
        text
    } else {
        SoundLibraryDownloadStatus::Started { total, total_bytes }.text_in(current_language())
    };
    ui.set_sound_library_status(hint.as_str().into());
    ui.set_sound_library_status_is_error(false);
    ui.set_sound_library_retry_id("".into());
    ui.set_sound_download_paused(false);
    let worker_state = state.clone();
    let worker_weak = ui.as_weak();
    std::thread::spawn(move || {
        let roots = crate::sound_library::SoundRoots::production();
        let sounds = crate::builtin_sounds::load_builtin_sounds().unwrap_or_default();
        let mut failed: Vec<String> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut done: usize = 0;
        let mut paused = false;
        let mut cancelled = false;
        for (index, pack) in pending.iter().enumerate() {
            if control.is_cancelled() {
                cancelled = true;
                break;
            }
            if control.is_paused() {
                paused = true;
                break;
            }
            let pack_id = pack.id.clone();
            let finished_before = done;
            let this_total = pack.archive_size_bytes();
            worker_state.set_progress(DownloadTick {
                pack_id: pack_id.clone(),
                percent: -1,
                readout: crate::sound_library::format_pack_download_readout(
                    Some((index + 1, pending.len())),
                    &pack.name,
                    Some(finished_before),
                    -1,
                    0,
                    this_total,
                    None,
                ),
                downloaded: 0,
                total: this_total,
            });
            let ping_weak = worker_weak.clone();
            let _ = ping_weak.upgrade_in_event_loop(|ui| {
                ui.invoke_sound_library_drain_requested();
            });
            let mut last_percent = -1i32;
            let mut last_sample: Option<(std::time::Instant, u64)> = None;
            let mut last_emit = std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(5))
                .unwrap_or_else(std::time::Instant::now);
            let mut progress = |downloaded: u64, total_bytes: Option<u64>| {
                let now = std::time::Instant::now();
                let rate = match last_sample {
                    Some((at, bytes)) => {
                        let secs = now.duration_since(at).as_secs_f64();
                        if secs >= 0.2 {
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            let rate = ((downloaded.saturating_sub(bytes)) as f64 / secs) as u64;
                            last_sample = Some((now, downloaded));
                            Some(rate)
                        } else {
                            None
                        }
                    }
                    None => {
                        last_sample = Some((now, downloaded));
                        None
                    }
                };
                let percent = crate::sound_library::download_percent(downloaded, total_bytes);
                if crate::sound_library::should_emit_progress(
                    percent,
                    last_percent,
                    now.duration_since(last_emit).as_millis(),
                ) {
                    last_percent = percent;
                    last_emit = now;
                    worker_state.set_progress(DownloadTick {
                        pack_id: pack_id.clone(),
                        percent,
                        readout: crate::sound_library::format_pack_download_readout(
                            Some((index + 1, pending.len())),
                            &pack.name,
                            Some(finished_before),
                            percent,
                            downloaded,
                            total_bytes,
                            rate,
                        ),
                        downloaded,
                        total: total_bytes,
                    });
                    let _ = worker_weak.upgrade_in_event_loop(|ui| {
                        ui.invoke_sound_library_drain_requested();
                    });
                }
            };
            let builtin = if pack.sha256.is_empty() && pack.url.contains("/archive/") {
                sounds.iter().find(|sound| sound.id == pack_id)
            } else {
                None
            };
            let mut notes = crate::sound_library::DownloadNotes::default();
            let outcome = match builtin {
                Some(sound) => crate::builtin_sounds::download_builtin_controlled(
                    sound,
                    &roots,
                    &control,
                    &mut notes,
                    &mut progress,
                ),
                None => crate::sound_library::download_pack_controlled(
                    pack,
                    &roots,
                    &control,
                    &mut notes,
                    &mut progress,
                ),
            };
            let detail = notes.message();
            match outcome {
                Ok(_) => {
                    done += 1;
                    if !detail.is_empty() {
                        warnings.push(format!("{}：{}", pack.name, detail));
                    }
                }
                Err(crate::sound_library::SoundError::Paused { .. }) => {
                    paused = true;
                    break;
                }
                Err(crate::sound_library::SoundError::Cancelled) => {
                    let _ = crate::sound_library::discard_staging(&roots, &pack.id);
                    cancelled = true;
                    break;
                }
                Err(error) => failed.push(format!("{}：{}", pack.name, error.message())),
            }
        }
        let mut summary = if paused {
            Err(SoundDownloadFailure::Paused(format!(
                "已暂停：已完成 {done} / {total} 件（当前件断点已保留，点「继续」接着下）"
            )))
        } else if cancelled {
            Err(SoundDownloadFailure::Cancelled(
                SoundLibraryDownloadOutcome::Cancelled { done, total }.text_in(current_language()),
            ))
        } else if failed.is_empty() {
            Ok(SoundLibraryDownloadOutcome::AllDone { done }.text_in(current_language()))
        } else {
            Err(SoundDownloadFailure::Failed(
                SoundLibraryDownloadOutcome::Partial {
                    done,
                    total,
                    failures: failed.clone(),
                }
                .text_in(current_language()),
            ))
        };
        if !warnings.is_empty() {
            let note = warnings.join("；");
            summary = match summary {
                Ok(text) => Ok(format!("{text}（续传说明：{note}）")),
                Err(SoundDownloadFailure::Paused(text)) => Err(SoundDownloadFailure::Paused(
                    format!("{text}（续传说明：{note}）"),
                )),
                Err(SoundDownloadFailure::Cancelled(text)) => Err(SoundDownloadFailure::Cancelled(
                    format!("{text}（续传说明：{note}）"),
                )),
                Err(SoundDownloadFailure::Failed(text)) => Err(SoundDownloadFailure::Failed(
                    format!("{text}（续传说明：{note}）"),
                )),
            };
        }
        worker_state.finish_download("", paused, summary);
        let _ = worker_weak.upgrade_in_event_loop(|ui| {
            ui.invoke_sound_library_drain_requested();
        });
    });
    true
}

pub(super) fn wire_sound_library_dialog_inner(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    installed_scan: SoundInstalledScanHook,
    catalog_source: SoundCatalogHook,
) {
    let state = SoundLibraryAsyncState::default();
    {
        // T-FIX-2019609：冷缓存标记先以空集播出，后台算完唤醒排空重播。
        let weak = ui.as_weak();
        let state = state.clone();
        crate::missing_sounds::set_usable_packs_wake_hook(std::sync::Arc::new(move || {
            state.lock().usable_packs_dirty = true;
            let _ = weak.upgrade_in_event_loop(|ui| {
                ui.invoke_sound_library_drain_requested();
            });
        }));
    }
    let last_catalog: std::rc::Rc<std::cell::RefCell<Option<crate::sound_library::Catalog>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let last_installed: std::rc::Rc<std::cell::RefCell<Option<SoundInstalledSnapshot>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));

    let start_catalog_fetch = {
        let weak = ui.as_weak();
        let state = state.clone();
        let catalog_source = catalog_source.clone();
        move || {
            if !state.begin_catalog() {
                return;
            }
            let worker_state = state.clone();
            let worker_weak = weak.clone();
            let worker_catalog = catalog_source.clone();
            std::thread::spawn(move || {
                let outcome = worker_catalog();
                worker_state.finish_catalog(outcome);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_sound_library_drain_requested();
                });
            });
        }
    };

    {
        let weak = ui.as_weak();
        let state = state.clone();
        let installed_scan = installed_scan.clone();
        let last_installed = last_installed.clone();
        let start_catalog_fetch = start_catalog_fetch.clone();
        ui.on_open_sound_library(move || {
            let ui = upgrade_ui!(weak);
            ui.set_sound_library_status("".into());
            ui.set_sound_library_status_is_error(false);
            publish_library_target(&ui);
            ui.set_sound_catalog_state(0);
            let cached = last_installed.borrow().clone();
            if let Some(snapshot) = cached {
                publish_sound_installed_snapshot(&ui, &snapshot);
            } else {
                ui.set_sound_library_status(
                    SoundLibraryScanStatus::Scanning
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(false);
            }
            ui.set_sound_library_open(true);
            ui.set_sound_library_scanning(true);
            ui.invoke_focus_sound_library_dialog();
            start_catalog_fetch();
            request_installed_refresh(&ui, &state, &installed_scan);
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_sound_library_cancel_scan(move || {
            let ui = upgrade_ui!(weak);
            if state.cancel_installed_scan() {
                ui.set_sound_library_status(
                    SoundLibraryScanStatus::Cancelling
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(false);
            } else {
                eprintln!("[yeban-app] 忽略取消扫描：当前没有扫描在飞行");
            }
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_close_sound_library(move || {
            let ui = upgrade_ui!(weak);
            state.cancel_installed();
            if state.request_doctor_cancel() {
                emit_module_receipt(
                    &ui,
                    "sound-library",
                    &[
                        "outcome=cancelled".to_owned(),
                        "sfz-doctor=cancel-on-panel-close".to_owned(),
                    ],
                    true,
                );
                ui.set_sound_library_status(
                    DoctorRunStatus::Cancelling
                        .text_in("", current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(false);
                ui.set_sound_doctor_checking_id("".into());
            }
            let was_open = ui.get_sound_library_open();
            ui.set_sound_library_scanning(false);
            ui.set_sound_library_open(false);
            if was_open {
                ui.invoke_focus_shortcut_layer();
            }
            if rescue_rows_remaining() {
                ui.set_missing_sounds_open(true);
                ui.invoke_focus_missing_sounds_dialog();
            }
        });
    }

    {
        let weak = ui.as_weak();
        let start_catalog_fetch = start_catalog_fetch.clone();
        ui.on_sound_library_refresh_catalog(move || {
            let ui = upgrade_ui!(weak);
            ui.set_sound_catalog_state(0);
            start_catalog_fetch();
        });
    }

    {
        let weak = ui.as_weak();
        let last_catalog = last_catalog.clone();
        ui.on_sound_library_filter_changed(move |text| {
            let ui = upgrade_ui!(weak);
            if let Some(catalog) = last_catalog.borrow().as_ref() {
                publish_sound_catalog(&ui, catalog, text.as_str());
            }
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        let last_catalog = last_catalog.clone();
        ui.on_sound_library_download(move |pack_id| {
            let ui = upgrade_ui!(weak);
            let pack = last_catalog.borrow().as_ref().and_then(|catalog| {
                catalog
                    .packs
                    .iter()
                    .find(|pack| pack.id == pack_id.as_str())
                    .cloned()
            });
            let Some(pack) = pack else {
                ui.set_sound_library_status(
                    SoundLibraryDownloadStatus::PackNotFound
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            };
            if let Some(reason) = pack.download_blocked_reason() {
                ui.set_sound_library_status(
                    format!("「{}」{}（未下载）", pack.name, reason).into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            }
            if pack.is_manual_download() {
                ui.set_sound_library_status(
                    format!("「{}」{}", pack.name, pack.description).into(),
                );
                ui.set_sound_library_status_is_error(false);
                return;
            }
            let Some(control) = state.begin_download() else {
                ui.set_sound_library_status(
                    SoundLibraryDownloadStatus::AlreadyDownloading
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            };
            ui.set_sound_downloading_id(pack.id.clone().into());
            ui.set_sound_download_progress(0);
            ui.set_sound_download_paused(false);
            publish_sound_row_states(&ui, &pack.id, false, 0, 0, pack.archive_size_bytes());
            ui.set_sound_library_status("".into());
            ui.set_sound_library_status_is_error(false);
            ui.set_sound_library_retry_id("".into());
            let worker_state = state.clone();
            let worker_weak = weak.clone();
            std::thread::spawn(move || {
                let roots = crate::sound_library::SoundRoots::production();
                let pack_id = pack.id.clone();
                let ping_weak = worker_weak.clone();
                let ping_state = worker_state.clone();
                let mut last_percent = -1i32;
                let mut last_sample: Option<(std::time::Instant, u64)> = None;
                let mut last_emit = std::time::Instant::now()
                    .checked_sub(std::time::Duration::from_secs(5))
                    .unwrap_or_else(std::time::Instant::now);
                let mut progress = |downloaded: u64, total: Option<u64>| {
                    let now = std::time::Instant::now();
                    let rate = match last_sample {
                        Some((at, bytes)) => {
                            let secs = now.duration_since(at).as_secs_f64();
                            if secs >= 0.2 {
                                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                                let rate =
                                    ((downloaded.saturating_sub(bytes)) as f64 / secs) as u64;
                                last_sample = Some((now, downloaded));
                                Some(rate)
                            } else {
                                None
                            }
                        }
                        None => {
                            last_sample = Some((now, downloaded));
                            None
                        }
                    };
                    let percent = crate::sound_library::download_percent(downloaded, total);
                    if crate::sound_library::should_emit_progress(
                        percent,
                        last_percent,
                        now.duration_since(last_emit).as_millis(),
                    ) {
                        last_percent = percent;
                        last_emit = now;
                        ping_state.set_progress(DownloadTick {
                            pack_id: pack_id.clone(),
                            percent,
                            readout: crate::sound_library::format_pack_download_readout(
                                None, &pack.name, None, percent, downloaded, total, rate,
                            ),
                            downloaded,
                            total,
                        });
                        let _ = ping_weak.upgrade_in_event_loop(|ui| {
                            ui.invoke_sound_library_drain_requested();
                        });
                    }
                };
                let mut notes = crate::sound_library::DownloadNotes::default();
                let raw_outcome = {
                    let builtin = if pack.sha256.is_empty() && pack.url.contains("/archive/") {
                        crate::builtin_sounds::load_builtin_sounds()
                            .ok()
                            .and_then(|sounds| sounds.into_iter().find(|s| s.id == pack_id))
                    } else {
                        None
                    };
                    match builtin {
                        Some(sound) => crate::builtin_sounds::download_builtin_controlled(
                            &sound,
                            &roots,
                            &control,
                            &mut notes,
                            &mut progress,
                        ),
                        None => crate::sound_library::download_pack_controlled(
                            &pack,
                            &roots,
                            &control,
                            &mut notes,
                            &mut progress,
                        ),
                    }
                };
                let (paused, outcome) = match raw_outcome {
                    Ok(installed) => (
                        false,
                        Ok(SoundLibraryDownloadOutcome::Installed {
                            name: installed.name,
                        }
                        .text_in(current_language())),
                    ),
                    Err(err @ crate::sound_library::SoundError::Paused { .. }) => {
                        (true, Err(SoundDownloadFailure::Paused(err.message())))
                    }
                    Err(err @ crate::sound_library::SoundError::Cancelled) => {
                        let _ = crate::sound_library::discard_staging(&roots, &pack.id);
                        (false, Err(SoundDownloadFailure::Cancelled(err.message())))
                    }
                    Err(err) => (false, Err(SoundDownloadFailure::Failed(err.message()))),
                };
                let detail = notes.message();
                let outcome = if detail.is_empty() {
                    outcome
                } else {
                    match outcome {
                        Ok(text) => Ok(format!("{text}（{detail}）")),
                        Err(SoundDownloadFailure::Paused(text)) => {
                            Err(SoundDownloadFailure::Paused(format!("{text}（{detail}）")))
                        }
                        Err(SoundDownloadFailure::Cancelled(text)) => Err(
                            SoundDownloadFailure::Cancelled(format!("{text}（{detail}）")),
                        ),
                        Err(SoundDownloadFailure::Failed(text)) => {
                            Err(SoundDownloadFailure::Failed(format!("{text}（{detail}）")))
                        }
                    }
                };
                worker_state.finish_download(&pack.id, paused, outcome);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_sound_library_drain_requested();
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        let last_catalog = last_catalog.clone();
        ui.on_sound_library_download_all(move || {
            let ui = upgrade_ui!(weak);
            let Some(catalog) = last_catalog.borrow().clone() else {
                ui.set_sound_library_status(
                    SoundLibraryDownloadStatus::CatalogLoading
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            };
            let installed_ids = ui_sound_installed_library_ids(&ui);
            let needle = ui.get_sound_library_search().to_string();
            let pending: Vec<crate::sound_library::CatalogPack> =
                crate::sound_library::filter_pending_packs(&catalog.packs, &needle, |pack| {
                    builtin_pack_usable(&pack.id)
                        || installed_ids
                            .iter()
                            .any(|id| id == &format!("user:{}", pack.id))
                })
                .into_iter()
                .cloned()
                .collect();
            if pending.is_empty() {
                if needle.trim().is_empty() {
                    ui.set_sound_library_status(
                        SoundLibraryDownloadStatus::AllInstalled
                            .text_in(current_language())
                            .into(),
                    );
                } else {
                    ui.set_sound_library_status(
                        format!(
                            "当前过滤「{}」里没有待下载的音源（未命中或都已安装）",
                            needle.trim()
                        )
                        .as_str()
                        .into(),
                    );
                }
                ui.set_sound_library_status_is_error(false);
                return;
            }
            let _ = start_pack_download_batch(&ui, &state, pending);
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_smart_download_confirm(move || {
            let ui = upgrade_ui!(weak);
            let plan = take_smart_plan();
            if plan.is_empty() {
                ui.set_smart_download_open(false);
                if ui.get_missing_row_count() > 0 {
                    ui.set_missing_sounds_open(true);
                    ui.invoke_focus_missing_sounds_dialog();
                } else {
                    ui.invoke_focus_shortcut_layer();
                }
                return;
            }
            ui.set_smart_download_outcome("".into());
            ui.set_smart_download_outcome_is_error(false);
            ui.set_startup_open_notice("".into());
            let started = start_pack_download_batch(&ui, &state, plan);
            ui.set_smart_download_running(started);
        });
    }
    on_ui!(ui, on_smart_download_cancel, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        ui.set_smart_download_open(false);
        ui.set_smart_download_running(false);
        // T-FIX-2015991：失败打开遗留的缺音源弹窗——取消后回启动选择器（demo 仍选中），
        // 保留“未打开”提示，不弹 missing-sounds 对话框。成功打开后/会话中途的弹窗走原分支。
        if !ui.get_startup_open_notice().is_empty() {
            if !ui.get_startup_chooser_open() {
                open_startup_chooser(&ui);
            }
            return;
        }
        if ui.get_missing_row_count() > 0 {
            ui.set_missing_sounds_open(true);
            ui.invoke_focus_missing_sounds_dialog();
        } else {
            ui.invoke_focus_shortcut_layer();
        }
    });
    {
        let weak = ui.as_weak();
        ui.on_smart_download_enabled_changed(move |on| {
            if let Some(ui) = weak.upgrade() {
                ui.set_smart_download_enabled(on);
            }
            crate::settings::save_smart_download_async(on);
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_sound_library_cancel_download(move || {
            let ui = upgrade_ui!(weak);
            if state.request_cancel() {
                ui.set_sound_library_status(
                    SoundLibraryDownloadStatus::Cancelling
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(false);
            } else {
                ui.set_sound_library_status(crate::l9!(current_language(); "当前没有可取消的下载".to_string(); "There is no download to cancel".to_string(); "Aucun téléchargement à annuler".to_string(); "No hay ninguna descarga que cancelar".to_string(); "Não há download para cancelar".to_string(); "キャンセルできるダウンロードはありません".to_string(); "취소할 다운로드가 없습니다".to_string(); "Нет загрузки для отмены".to_string(); "Es läuft kein abbrechbarer Download".to_string()).into());
                ui.set_sound_library_status_is_error(false);
            }
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_sound_library_pause_download(move || {
            let ui = upgrade_ui!(weak);
            if state.request_pause() {
                ui.set_sound_library_status(
                    crate::l9!(current_language(); "正在暂停…（当前件的断点会保留，可点「继续」接着下）".to_string(); "Pausing… (the current item keeps its resume point; click “Resume” to continue)".to_string(); "Mise en pause… (le point de reprise de l'élément en cours est conservé ; cliquez sur « Reprendre » pour continuer)".to_string(); "Pausando… (el elemento actual conserva su punto de reanudación; pulsa «Reanudar» para continuar)".to_string(); "Pausando… (o item atual mantém o ponto de retomada; clique em «Retomar» para continuar)".to_string(); "一時停止しています…（現在の項目の再開位置は保持されます。「再開」を押すと続きから始まります）".to_string(); "일시 중지하는 중…(현재 항목의 이어받기 지점은 유지됩니다. 「계속」을 누르면 이어서 받습니다)".to_string(); "Приостановка… (точка возобновления текущего элемента сохраняется; нажмите «Продолжить», чтобы докачать)".to_string(); "Wird pausiert… (der aktuelle Eintrag behält seinen Fortsetzungspunkt; klicken Sie auf „Fortsetzen“, um weiterzuladen)".to_string()).into(),
                );
            } else {
                ui.set_sound_library_status(crate::l9!(current_language(); "现在没有正在进行的下载".to_string(); "No download is running right now".to_string(); "Aucun téléchargement en cours pour le moment".to_string(); "Ahora mismo no hay ninguna descarga en curso".to_string(); "Não há nenhum download em andamento agora".to_string(); "現在進行中のダウンロードはありません".to_string(); "지금 진행 중인 다운로드가 없습니다".to_string(); "Сейчас нет выполняющейся загрузки".to_string(); "Derzeit läuft kein Download".to_string()).into());
            }
            ui.set_sound_library_status_is_error(false);
        });
    }
    on_ui!(ui, on_sound_library_resume_download, as_weak weak, move |pack_id| {
        let ui = upgrade_ui!(weak);
        ui.invoke_sound_library_download(pack_id);
    });
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_sound_library_cancel_pack_download(move |pack_id| {
            let ui = upgrade_ui!(weak);
            if state.request_cancel() {
                ui.set_sound_library_status(
                    SoundLibraryDownloadStatus::Cancelling
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(false);
                return;
            }
            let roots = crate::sound_library::SoundRoots::production();
            let pack_id_str = pack_id.to_string();
            let weak_done = weak.clone();
            std::thread::spawn(move || {
                let dropped = crate::sound_library::discard_staging(&roots, pack_id_str.as_str());
                let _ = weak_done.upgrade_in_event_loop(move |ui| {
                    publish_sound_row_states(&ui, "", false, -1, 0, None);
                    let text = if dropped > 0 {
                        crate::l9!(current_language(); format!("已取消：丢弃断点 {}（这件下次从零开始）", crate::sound_library::format_size(dropped)); format!("Cancelled: discarded resume point {} (this item restarts from zero next time)", crate::sound_library::format_size(dropped)); format!("Annulé : point de reprise {} supprimé (cet élément repartira de zéro la prochaine fois)", crate::sound_library::format_size(dropped)); format!("Cancelado: punto de reanudación {} descartado (este elemento empezará de cero la próxima vez)", crate::sound_library::format_size(dropped)); format!("Cancelado: ponto de retomada {} descartado (este item recomeça do zero na próxima vez)", crate::sound_library::format_size(dropped)); format!("キャンセルしました：再開位置 {} を破棄（この項目は次回ゼロから始まります）", crate::sound_library::format_size(dropped)); format!("취소했습니다: 이어받기 지점 {}을(를) 버렸습니다(이 항목은 다음에 처음부터 시작합니다)", crate::sound_library::format_size(dropped)); format!("Отменено: точка возобновления {} отброшена (в следующий раз элемент начнётся с нуля)", crate::sound_library::format_size(dropped)); format!("Abgebrochen: Fortsetzungspunkt {} verworfen (dieser Eintrag beginnt beim nächsten Mal bei null)", crate::sound_library::format_size(dropped)))
                    } else {
                        crate::l9!(current_language(); "这件没有可取消的断点".to_string(); "This item has no resume point to cancel".to_string(); "Cet élément n'a aucun point de reprise à annuler".to_string(); "Este elemento no tiene punto de reanudación que cancelar".to_string(); "Este item não tem ponto de retomada para cancelar".to_string(); "この項目にはキャンセルできる再開位置がありません".to_string(); "이 항목에는 취소할 이어받기 지점이 없습니다".to_string(); "У этого элемента нет точки возобновления для отмены".to_string(); "Dieser Eintrag hat keinen abbrechbaren Fortsetzungspunkt".to_string())
                    };
                    ui.set_sound_library_status(text.into());
                    ui.set_sound_library_status_is_error(false);
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let port = port.clone();
        let state = state.clone();
        let installed_scan = installed_scan.clone();
        let last_installed = last_installed.clone();
        ui.on_sound_library_delete(move |library_id| {
            let ui = upgrade_ui!(weak);
            let ids: Vec<String> = ui
                .get_sound_installed_ids()
                .iter()
                .map(|id| id.to_string())
                .collect();
            let names: Vec<String> = ui
                .get_sound_installed_names()
                .iter()
                .map(|name| name.to_string())
                .collect();
            let display_name = ids
                .iter()
                .position(|id| id == library_id.as_str())
                .and_then(|index| names.get(index).cloned())
                .unwrap_or_else(|| library_id.to_string());
            let roots = crate::sound_library::SoundRoots::production();
            let dir_name = library_id
                .strip_prefix(crate::sound_library::USER_ID_PREFIX)
                .unwrap_or(library_id.as_str());
            let library_dir = roots.library_root.join(dir_name);
            let affected: Vec<String> = port
                .as_ref()
                .and_then(|port| {
                    port.with_project(|project| {
                        crate::sound_library::tracks_using_library(project, &library_dir)
                    })
                })
                .unwrap_or_default();
            let library_id_str = library_id.to_string();
            let pack_id = dir_name.to_owned();
            ui.set_sound_library_status(crate::l9!(current_language(); format!("正在删除音源库 {}…", display_name); format!("Deleting sound library {}…", display_name); format!("Suppression de la bibliothèque de sons {}…", display_name); format!("Eliminando la biblioteca de sonidos {}…", display_name); format!("Excluindo a biblioteca de sons {}…", display_name); format!("音源ライブラリ {} を削除しています…", display_name); format!("사운드 라이브러리 {}을(를) 삭제하는 중…", display_name); format!("Удаление библиотеки звуков {}…", display_name); format!("Sound-Bibliothek {} wird gelöscht…", display_name)).into());
            ui.set_sound_library_status_is_error(false);
            let (tx, rx) = std::sync::mpsc::channel();
            let id_bg = library_id_str.clone();
            let spawn_res = std::thread::Builder::new()
                .name("yeban-sound-delete".to_owned())
                .spawn(move || {
                    let res = crate::sound_library::delete_library(&roots, id_bg.as_str());
                    let _ = tx.send(res);
                });
            if let Err(err) = spawn_res {
                ui.set_sound_library_status(crate::l9!(current_language(); format!("启动后台删除失败：{err}"); format!("Failed to start the background deletion: {err}"); format!("Échec du démarrage de la suppression en arrière-plan : {err}"); format!("No se pudo iniciar la eliminación en segundo plano: {err}"); format!("Falha ao iniciar a exclusão em segundo plano: {err}"); format!("バックグラウンド削除の開始に失敗しました：{err}"); format!("백그라운드 삭제 시작 실패: {err}"); format!("Не удалось запустить фоновое удаление: {err}"); format!("Hintergrundlöschung konnte nicht gestartet werden: {err}")).into());
                ui.set_sound_library_status_is_error(true);
                return;
            }
            let delete_timer: Rc<RefCell<Option<crate::ui_scheduler::UiTimer>>> =
                Rc::new(RefCell::new(Some(crate::ui_scheduler::UiTimer::default())));
            let timer_slot = Rc::clone(&delete_timer);
            let weak_done = ui.as_weak();
            let state_done = state.clone();
            let installed_scan_done = installed_scan.clone();
            let last_installed_done = last_installed.clone();
            if let Some(timer) = delete_timer.borrow().as_ref() {
                timer.start(
                    slint::TimerMode::Repeated,
                    std::time::Duration::from_millis(25),
                    move || {
                        let result = match rx.try_recv() {
                            Ok(res) => res,
                            Err(std::sync::mpsc::TryRecvError::Empty) => return,
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                if let Some(t) = timer_slot.borrow_mut().take() {
                                    t.stop();
                                }
                                return;
                            }
                        };
                        if let Some(t) = timer_slot.borrow_mut().take() {
                            t.stop();
                        }
                        let Some(ui) = weak_done.upgrade() else {
                            return;
                        };
                        match result {
                            Ok(()) if affected.is_empty() => {
                                ui.set_sound_library_status(
                                    SoundLibraryDeleteStatus::Deleted {
                                        name: display_name.clone(),
                                    }
                                    .text_in(current_language())
                                    .into(),
                                );
                                ui.set_sound_library_status_is_error(false);
                            }
                            Ok(()) => {
                                ui.set_sound_library_search(pack_id.clone().into());
                                ui.invoke_sound_library_filter_changed(pack_id.clone().into());
                                ui.set_sound_library_status(
                                    SoundLibraryDeleteStatus::DeletedInUse {
                                        name: display_name.clone(),
                                        tracks: affected.clone(),
                                    }
                                    .text_in(current_language())
                                    .into(),
                                );
                                ui.set_sound_library_status_is_error(true);
                            }
                            Err(err) => {
                                ui.set_sound_library_status(err.message().into());
                                ui.set_sound_library_status_is_error(true);
                            }
                        }
                        let removed = {
                            let mut cache = last_installed_done.borrow_mut();
                            cache.as_mut().and_then(|snapshot| {
                                if remove_sound_installed_row(snapshot, library_id_str.as_str()) {
                                    Some(snapshot.clone())
                                } else {
                                    None
                                }
                            })
                        };
                        if let Some(snapshot) = removed {
                            publish_sound_installed_snapshot(&ui, &snapshot);
                        }
                        crate::missing_sounds::invalidate_usable_pack_cache();
                        request_installed_refresh(&ui, &state_done, &installed_scan_done);
                        refresh_sound_pack_installed_flags(&ui);
                    },
                );
            }
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        let last_installed = last_installed.clone();
        ui.on_sound_library_doctor_check(move |library_id| {
            let ui = upgrade_ui!(weak);
            let Some((library_name, library_path)) =
                cached_installed_library(&last_installed, library_id.as_str())
            else {
                ui.set_sound_library_status(
                    DoctorRunStatus::LibraryNotFound
                        .text_in("", current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            };
            if let Err(refusal) =
                crate::sfz_doctor::guard(library_id.as_str(), library_path.as_path())
            {
                ui.set_sound_library_status(
                    DoctorRunStatus::Refused(refusal)
                        .text_in(&library_name, current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            }
            if !state.begin_doctor() {
                ui.set_sound_library_status(
                    DoctorRunStatus::AlreadyChecking
                        .text_in("", current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            }
            ui.set_sound_library_status(
                DoctorRunStatus::Checking
                    .text_in(&library_name, current_language())
                    .into(),
            );
            ui.set_sound_library_status_is_error(false);
            ui.set_sound_doctor_checking_id(library_id.clone());
            ui.set_sound_doctor_cancelling(false);
            let worker_state = state.clone();
            let worker_weak = weak.clone();
            let cancel_flag = state.doctor_cancel_flag();
            std::thread::spawn(move || {
                let cancel = cancel_flag
                    .as_ref()
                    .map(std::sync::Arc::clone)
                    .unwrap_or_else(|| {
                        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))
                    });
                let progress_state = worker_state.clone();
                let progress_weak = worker_weak.clone();
                let progress_library_name = library_name.clone();
                let report = match crate::sfz_doctor::run_with(
                    library_id.as_str(),
                    library_path.as_path(),
                    |tick| {
                        let readout = crate::sfz_doctor::format_doctor_progress_in(
                            &progress_library_name,
                            tick,
                            current_language(),
                        );
                        progress_state.set_doctor_progress(DoctorTick { readout });
                        let _ = progress_weak.upgrade_in_event_loop(|ui| {
                            ui.invoke_sound_library_drain_requested();
                        });
                    },
                    cancel.as_ref(),
                ) {
                    Ok(report) => report,
                    Err(refusal) => {
                        let readout = DoctorRunStatus::Refused(refusal)
                            .text_in(&library_name, current_language());
                        worker_state.finish_doctor(&library_id, Err(readout));
                        let _ = worker_weak.upgrade_in_event_loop(|ui| {
                            ui.invoke_sound_library_drain_requested();
                        });
                        return;
                    }
                };
                let readout = crate::sfz_doctor::format_doctor_readout(&library_name, &report);
                let outcome = if report.record_error.is_some() {
                    Err(readout)
                } else {
                    Ok(readout)
                };
                worker_state.finish_doctor(&library_id, outcome);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_sound_library_drain_requested();
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        let last_installed = last_installed.clone();
        ui.on_sound_library_doctor_cancel(move |library_id| {
            let ui = upgrade_ui!(weak);
            if !state.request_doctor_cancel() {
                return;
            }
            let library_name = cached_installed_library(&last_installed, library_id.as_str())
                .map(|(name, _)| name)
                .unwrap_or_default();
            ui.set_sound_library_status(
                DoctorRunStatus::Cancelling
                    .text_in(&library_name, current_language())
                    .into(),
            );
            ui.set_sound_library_status_is_error(false);
            ui.set_sound_doctor_cancelling(true);
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        let installed_scan = installed_scan.clone();
        let last_installed = last_installed.clone();
        ui.on_sound_library_doctor_decline(move |library_id| {
            let ui = upgrade_ui!(weak);
            let library = cached_installed_library(&last_installed, library_id.as_str());
            if let Some((library_name, library_path)) = library {
                let weak_done = weak.clone();
                let state_done = state.clone();
                let installed_scan_done = installed_scan.clone();
                let lang = current_language();
                std::thread::spawn(move || {
                    let res = crate::sfz_doctor::mark_declined(&library_path)
                        .map_err(|err| err.to_string());
                    let _ = weak_done.upgrade_in_event_loop(move |ui| {
                        match res {
                            Ok(()) => {
                                ui.set_sound_library_status(
                                    DoctorDeclineStatus::Declined
                                        .text_in(&library_name, lang)
                                        .into(),
                                );
                                ui.set_sound_library_status_is_error(false);
                            }
                            Err(err) => {
                                ui.set_sound_library_status(
                                    DoctorDeclineStatus::DeclineSaveFailed(err)
                                        .text_in(&library_name, lang)
                                        .into(),
                                );
                                ui.set_sound_library_status_is_error(true);
                            }
                        }
                        request_installed_refresh(&ui, &state_done, &installed_scan_done);
                    });
                });
            } else {
                ui.set_sound_library_status(
                    DoctorRunStatus::LibraryNotFound
                        .text_in("", current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                request_installed_refresh(&ui, &state, &installed_scan);
            }
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        let installed_scan = installed_scan.clone();
        let last_catalog = last_catalog.clone();
        let last_installed = last_installed.clone();
        ui.on_sound_library_drain_requested(move || {
            let ui = upgrade_ui!(weak);
            let (
                catalog_outcome,
                progress,
                download_outcome,
                doctor_outcome,
                doctor_progress,
                installed_progress,
                installed_outcome,
                usable_packs_dirty,
                paused,
            ) = {
                let mut slot = state.lock();
                (
                    slot.catalog_outcome.take(),
                    slot.progress.take(),
                    slot.download_outcome.take(),
                    slot.doctor_outcome.take(),
                    slot.doctor_progress.take(),
                    slot.installed_progress.take(),
                    slot.installed_outcome.take(),
                    std::mem::take(&mut slot.usable_packs_dirty),
                    slot.paused,
                )
            };
            let mut active_pack = String::new();
            let mut active_percent = -1i32;
            let mut active_downloaded = 0u64;
            let mut active_total: Option<u64> = None;
            let mut row_state_dirty = false;
            if let Some(outcome) = catalog_outcome {
                match outcome {
                    Ok(catalog) => {
                        *last_catalog.borrow_mut() = Some(catalog.clone());
                        let filter = ui.get_sound_library_search().to_string();
                        publish_sound_catalog(&ui, &catalog, &filter);
                    }
                    Err(err) => {
                        ui.set_sound_catalog_state(2);
                        ui.set_sound_library_status(err.message().into());
                        ui.set_sound_library_status_is_error(true);
                    }
                }
            }
            if let Some(tick) = progress {
                active_pack = tick.pack_id.clone();
                active_percent = tick.percent;
                active_downloaded = tick.downloaded;
                active_total = tick.total;
                row_state_dirty = true;
                ui.set_sound_downloading_id(tick.pack_id.into());
                ui.set_sound_download_progress(tick.percent);
                ui.set_sound_download_paused(paused);
                ui.set_sound_library_status(tick.readout.into());
                ui.set_sound_library_status_is_error(false);
            }
            if let Some((pack_id, outcome)) = download_outcome {
                row_state_dirty = true;
                if paused {
                    ui.set_sound_downloading_id(active_pack.as_str().into());
                    ui.set_sound_download_progress(active_percent);
                    ui.set_sound_download_paused(true);
                } else {
                    ui.set_sound_downloading_id("".into());
                    ui.set_sound_download_progress(-1);
                    ui.set_sound_download_paused(false);
                    active_pack.clear();
                    active_percent = -1;
                }
                ui.set_sound_library_retry_id(
                    if matches!(outcome.as_ref(), Err(SoundDownloadFailure::Failed(_))) {
                        pack_id.clone().into()
                    } else {
                        Default::default()
                    },
                );
                let installed_ok = outcome.is_ok();
                match outcome {
                    Ok(text) => {
                        ui.set_sound_library_status(text.into());
                        ui.set_sound_library_status_is_error(false);
                    }
                    Err(SoundDownloadFailure::Paused(text)) => {
                        ui.set_sound_library_status(text.into());
                        ui.set_sound_library_status_is_error(false);
                    }
                    Err(SoundDownloadFailure::Cancelled(text)) => {
                        ui.set_sound_library_status(text.into());
                        ui.set_sound_library_status_is_error(false);
                    }
                    Err(SoundDownloadFailure::Failed(text)) => {
                        ui.set_sound_library_status(text.into());
                        ui.set_sound_library_status_is_error(true);
                    }
                }
                ui.set_smart_download_running(false);
                ui.set_smart_download_outcome(ui.get_sound_library_status());
                ui.set_smart_download_outcome_is_error(ui.get_sound_library_status_is_error());
                crate::sound_library::invalidate_staged_part_lens_cache();
                crate::missing_sounds::invalidate_usable_pack_cache();
                request_installed_refresh(&ui, &state, &installed_scan);
                refresh_sound_pack_installed_flags(&ui);
                if installed_ok {
                    rescue_after_pack_installed(&ui, &pack_id);
                }
            }
            if row_state_dirty {
                publish_sound_row_states(
                    &ui,
                    &active_pack,
                    paused,
                    active_percent,
                    active_downloaded,
                    active_total,
                );
            }
            if let Some(tick) = doctor_progress {
                ui.set_sound_library_status(tick.readout.into());
                ui.set_sound_library_status_is_error(false);
            }
            if let Some((library_id, outcome)) = doctor_outcome {
                if ui.get_sound_doctor_checking_id().as_str() == library_id.as_str() {
                    ui.set_sound_doctor_checking_id("".into());
                    ui.set_sound_doctor_cancelling(false);
                }
                match outcome {
                    Ok(text) => {
                        ui.set_sound_library_status(text.into());
                        ui.set_sound_library_status_is_error(false);
                    }
                    Err(text) => {
                        ui.set_sound_library_status(text.into());
                        ui.set_sound_library_status_is_error(true);
                    }
                }
                request_installed_refresh(&ui, &state, &installed_scan);
            }
            if let Some(scan) = installed_progress {
                ui.set_sound_library_status(
                    SoundLibraryScanStatus::ScanningAt {
                        done: scan.done,
                        total: scan.total,
                        library_name: scan.current,
                    }
                    .text_in(current_language())
                    .into(),
                );
                ui.set_sound_library_status_is_error(false);
            }
            if let Some((_generation, outcome)) = installed_outcome {
                ui.set_sound_library_scanning(false);
                match outcome {
                    Ok(Some(snapshot)) => {
                        *last_installed.borrow_mut() = Some(snapshot.clone());
                        publish_sound_installed_snapshot(&ui, &snapshot);
                        announce_sound_installed_warnings(&ui, &snapshot);
                        if SoundLibraryScanStatus::is_scan_in_progress_text(
                            ui.get_sound_library_status().as_str(),
                        ) {
                            ui.set_sound_library_status("".into());
                            ui.set_sound_library_status_is_error(false);
                        }
                        refresh_sound_pack_installed_flags(&ui);
                        if let Some(catalog) = last_catalog.borrow().clone() {
                            let filter = ui.get_sound_library_search().to_string();
                            publish_sound_catalog(&ui, &catalog, &filter);
                        }
                    }
                    Ok(None) => {
                        ui.set_sound_library_status(
                            SoundLibraryScanStatus::Cancelled
                                .text_in(current_language())
                                .into(),
                        );
                        ui.set_sound_library_status_is_error(false);
                    }
                    Err(error) => {
                        ui.set_sound_library_status(
                            SoundLibraryScanStatus::ScanFailed { error }
                                .text_in(current_language())
                                .into(),
                        );
                        ui.set_sound_library_status_is_error(true);
                    }
                }
            }
            if usable_packs_dirty && let Some(catalog) = last_catalog.borrow().clone() {
                // T-FIX-2019609：后台可用包集合算完，标记增量填充。
                let filter = ui.get_sound_library_search().to_string();
                publish_sound_catalog(&ui, &catalog, &filter);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let last_catalog = last_catalog.clone();
        let last_installed = last_installed.clone();
        ui.on_sound_library_use_pack(move |pack_id, from_installed| {
            let ui = upgrade_ui!(weak);
            let Some(port) = port.clone() else {
                ui.set_sound_library_status(
                    SoundLibraryUsePackStatus::NoUndoSession
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            };
            let Some((index, track_name)) = sound_library_target(&ui) else {
                ui.set_sound_library_status(
                    SoundLibraryUsePackStatus::NoTrack
                        .text_in(current_language())
                        .into(),
                );
                ui.set_sound_library_status_is_error(true);
                return;
            };
            // 已装行：location 是目录，解析首个 .sfz 放工作线程（见下）；
            // 行不在快照里时 installed_root 为 None，走 Incomplete 状态行。
            let (pack_name, installed_root) = if from_installed {
                match cached_installed_library(&last_installed, pack_id.as_str()) {
                    Some((name, root)) if !name.is_empty() => (name, Some(root)),
                    Some((_, root)) => (pack_id.to_string(), Some(root)),
                    None => (pack_id.to_string(), None),
                }
            } else {
                let name = last_catalog
                    .borrow()
                    .as_ref()
                    .and_then(|catalog| {
                        catalog
                            .packs
                            .iter()
                            .find(|pack| pack.id == pack_id.as_str())
                            .map(|pack| pack.name.clone())
                    })
                    .unwrap_or_else(|| pack_id.to_string());
                (name, None)
            };
            // T-FIX-2019207：首反馈必须在点按的同一帧到位——先把中间态同步写上，再去
            // 解析 .sfz / 提交，别让首帧空等到工作线程返回、再排进播放期繁忙的事件循环。
            ui.set_sound_library_status(
                SoundLibraryUsePackStatus::Switching {
                    pack_name: pack_name.clone(),
                }
                .text_in(current_language())
                .into(),
            );
            ui.set_sound_library_status_is_error(false);
            static USE_PACK_GEN: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            thread_local! {
                static PENDING_USE_PACK: RefCell<Option<(u64, Rc<UndoPort>)>> =
                    const { RefCell::new(None) };
            }
            let gen_id = USE_PACK_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            PENDING_USE_PACK.with(|slot| {
                *slot.borrow_mut() = Some((gen_id, Rc::clone(&port)));
            });
            let pack_id_str = pack_id.to_string();
            let weak_done = weak.clone();
            std::thread::spawn(move || {
                let found = if from_installed {
                    installed_root.and_then(|root| match crate::builtin_sounds::scan_sfz(&root) {
                        crate::builtin_sounds::SfzScan::Found(path) => {
                            Some(path.to_string_lossy().into_owned())
                        }
                        crate::builtin_sounds::SfzScan::Absent { .. }
                        | crate::builtin_sounds::SfzScan::Incomplete { .. } => None,
                    })
                } else {
                    crate::missing_sounds::installed_path(
                        pack_id_str.as_str(),
                        crate::sfz_load::SfzRoots::none(),
                    )
                };
                // 绑定前在同一个工作线程做与本地选取共用的可播放性校验
                // （0-region/解析失败/引用样本缺失）：绝不把缺样本 SFZ 当成功绑上。
                let validated = found.map(|path| {
                    crate::missing_sounds::validate_local_sfz(std::path::Path::new(&path))
                        .map(|()| path)
                });
                let _ = weak_done.upgrade_in_event_loop(move |ui| {
                    if USE_PACK_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen_id {
                        return;
                    }
                    let Some((_, port)) = PENDING_USE_PACK.with(|slot| slot.borrow_mut().take())
                    else {
                        return;
                    };
                    let path = match validated {
                        Some(Ok(path)) => path,
                        Some(Err(reject)) => {
                            let lang = current_language();
                            ui.set_sound_library_status(
                                SoundLibraryUsePackStatus::Rejected {
                                    pack_name,
                                    track_name,
                                    reason: reject.reason_in(lang),
                                }
                                .text_in(lang)
                                .into(),
                            );
                            ui.set_sound_library_status_is_error(true);
                            return;
                        }
                        None => {
                            ui.set_sound_library_status(
                                SoundLibraryUsePackStatus::Incomplete { pack_name }
                                    .text_in(current_language())
                                    .into(),
                            );
                            ui.set_sound_library_status_is_error(true);
                            return;
                        }
                    };
                    if commit_sampler_binding(
                        &ui,
                        &port,
                        index,
                        Some(path.as_str()),
                        "use library sound",
                    ) {
                        let resolved = RESCUE_SINK.with(|slot| {
                            slot.try_borrow_mut().ok().and_then(|mut guard| {
                                let sink = guard.as_mut()?;
                                sink.rows
                                    .borrow_mut()
                                    .retain(|item| item.track_index != index);
                                let empty = sink.rows.borrow().is_empty();
                                publish_missing_rows(&ui, &sink.rows);
                                Some(empty)
                            })
                        });
                        if resolved == Some(true) {
                            ui.set_missing_sounds_open(false);
                            ui.set_engine_error(SharedString::from(""));
                        }
                        ui.set_sound_library_status(
                            SoundLibraryUsePackStatus::Applied {
                                pack_name,
                                track_name,
                            }
                            .text_in(current_language())
                            .into(),
                        );
                        ui.set_sound_library_status_is_error(false);
                        publish_library_target(&ui);
                    }
                });
            });
        });
    }
}

/// ⭐ **硬件 MIDI 采集入口**的签名（默认 = [`crate::midi_in::capture_messages`]）。
pub type MidiInCapture =
    fn(&str, f32) -> Result<crate::midi_in::CapturedMessages, crate::midi_in::MidiInError>;

/// 与 [`wire_module_actions_with`] 相同，但可注入采集入口（`None` ⇒ 用真入口）。
pub fn wire_module_actions_with_capture(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    paths: ModulePaths,
    capture: Option<MidiInCapture>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) -> MidiInState {
    wire_module_actions_with_shared(ui, port, Rc::new(RefCell::new(paths)), capture, picker)
}

/// 工程重命名对话框接线（T-FIX-2002067 / 原 T-FIX-1504 / ISS-MX13VRXZ-C210DF）。
pub fn wire_rename_project(ui: &MainWindow, port: Option<Rc<UndoPort>>) {
    {
        let weak = ui.as_weak();
        let port = port.clone();
        ui.on_open_rename_project(move || {
            let ui = upgrade_ui!(weak);
            let current_title = port
                .as_ref()
                .and_then(|live| live.with_project(|project| project.title.clone()))
                .unwrap_or_else(|| ui.get_window_title_base().to_string());
            ui.set_rename_project_draft(current_title.into());
            ui.set_rename_project_error("".into());
            ui.set_rename_project_open(true);
            ui.invoke_focus_rename_project_dialog();
        });
    }
    on_ui!(ui, on_close_rename_project, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        ui.set_rename_project_open(false);
        ui.set_rename_project_error("".into());
        ui.invoke_focus_shortcut_layer();
    });
    on_ui!(ui, on_confirm_rename_project, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        let started = std::time::Instant::now();
        let raw = ui.get_rename_project_draft().to_string();
        let trimmed = raw.trim().to_owned();
        if trimmed.is_empty() {
            let message = "工程标题不能为空".to_owned();
            ui.set_rename_project_error(message.as_str().into());
            let receipt = module_receipt(
                "rename-project",
                &module_error_fields("rename-project", &message),
            );
            finish_module_receipt(&ui, &receipt, false, "rename-project", started);
            return;
        }
        let Some(live) = port.as_ref() else {
            let message = "当前会话未挂载权威工程，无法重命名".to_owned();
            ui.set_rename_project_error(message.as_str().into());
            let receipt = module_receipt(
                "rename-project",
                &module_error_fields("rename-project", &message),
            );
            finish_module_receipt(&ui, &receipt, false, "rename-project", started);
            return;
        };
        let Some(old_title) = live.with_project(|project| project.title.clone()) else {
            let message = "权威会话已关闭，无法读取当前工程标题".to_owned();
            ui.set_rename_project_error(message.as_str().into());
            let receipt = module_receipt(
                "rename-project",
                &module_error_fields("rename-project", &message),
            );
            finish_module_receipt(&ui, &receipt, false, "rename-project", started);
            return;
        };
        if trimmed == old_title {
            ui.set_rename_project_open(false);
            ui.set_rename_project_error("".into());
            ui.invoke_focus_shortcut_layer();
            return;
        }
        let op = yeban_model::Op::SetTitle {
            old_title,
            new_title: trimmed.clone(),
        };
        match live.commit_ops(now_ms(), "重命名工程", vec![op]) {
            Ok(_) => {
                ui.set_project_title_explicit(true);
                refresh_undo_window(&ui, live, true);
                ui.set_rename_project_open(false);
                ui.set_rename_project_error("".into());
                ui.invoke_focus_shortcut_layer();
                let receipt = module_receipt(
                    "rename-project",
                    &["outcome=ok".to_owned(), format!("title={trimmed}")],
                );
                finish_module_receipt(&ui, &receipt, true, "rename-project", started);
            }
            Err(error) => {
                let message = format!("重命名被权威拒绝：{error}");
                ui.set_rename_project_error(message.as_str().into());
                let receipt = module_receipt(
                    "rename-project",
                    &module_error_fields("rename-project", &message),
                );
                finish_module_receipt(&ui, &receipt, false, "rename-project", started);
            }
        }
    });
}

/// 工程信息对话框接线（T-FIX-2005986）。
pub fn wire_project_info(ui: &MainWindow, port: Option<Rc<UndoPort>>) {
    {
        let weak = ui.as_weak();
        let port = port.clone();
        ui.on_open_project_info(move || {
            let ui = upgrade_ui!(weak);
            let snapshot = port.as_ref().and_then(|live| {
                live.with_project(|project| {
                    (
                        project.author.clone(),
                        project.metadata.description.clone(),
                        project.metadata.tags.clone(),
                    )
                })
            });
            match snapshot {
                Some((author, description, tags)) => {
                    ui.set_project_info_author(author.into());
                    ui.set_project_info_description(description.into());
                    ui.set_project_info_tags(tags.join("\n").into());
                    ui.set_project_info_error("".into());
                }
                None => {
                    ui.set_project_info_author("".into());
                    ui.set_project_info_description("".into());
                    ui.set_project_info_tags("".into());
                    ui.set_project_info_error("当前会话未挂载权威工程，无法读取工程信息".into());
                }
            }
            ui.set_project_info_open(true);
            ui.invoke_focus_project_info_dialog();
        });
    }
    on_ui!(ui, on_close_project_info, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        ui.set_project_info_open(false);
        ui.set_project_info_error("".into());
        ui.invoke_focus_shortcut_layer();
    });
    on_ui!(ui, on_confirm_project_info, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        let started = std::time::Instant::now();
        let new_author = ui.get_project_info_author().to_string().trim().to_owned();
        let new_description = ui
            .get_project_info_description()
            .to_string()
            .trim()
            .to_owned();
        let new_tags = parse_project_tags(ui.get_project_info_tags().as_str());
        let Some(live) = port.as_ref() else {
            let message = "当前会话未挂载权威工程，无法保存工程信息".to_owned();
            ui.set_project_info_error(message.as_str().into());
            let receipt = module_receipt(
                "project-info",
                &module_error_fields("project-info", &message),
            );
            finish_module_receipt(&ui, &receipt, false, "project-info", started);
            return;
        };
        let Some((old_author, old_description, old_tags)) = live.with_project(|project| {
            (
                project.author.clone(),
                project.metadata.description.clone(),
                project.metadata.tags.clone(),
            )
        }) else {
            let message = "权威会话已关闭，无法读取当前工程信息".to_owned();
            ui.set_project_info_error(message.as_str().into());
            let receipt = module_receipt(
                "project-info",
                &module_error_fields("project-info", &message),
            );
            finish_module_receipt(&ui, &receipt, false, "project-info", started);
            return;
        };
        let mut ops = Vec::new();
        if new_author != old_author {
            ops.push(yeban_model::Op::SetAuthor {
                old_author,
                new_author: new_author.clone(),
            });
        }
        if new_description != old_description {
            ops.push(yeban_model::Op::SetDescription {
                old_description,
                new_description: new_description.clone(),
            });
        }
        if new_tags != old_tags {
            ops.push(yeban_model::Op::SetTags {
                old_tags,
                new_tags: new_tags.clone(),
            });
        }
        if ops.is_empty() {
            ui.set_project_info_open(false);
            ui.set_project_info_error("".into());
            ui.invoke_focus_shortcut_layer();
            return;
        }
        match live.commit_ops(now_ms(), "工程信息", ops) {
            Ok(_) => {
                refresh_undo_window(&ui, live, true);
                ui.set_project_info_open(false);
                ui.set_project_info_error("".into());
                ui.invoke_focus_shortcut_layer();
                let receipt = module_receipt(
                    "project-info",
                    &[
                        "outcome=ok".to_owned(),
                        format!("author={new_author:?}"),
                        format!("description_bytes={}", new_description.len()),
                        format!("tags={}", new_tags.len()),
                    ],
                );
                finish_module_receipt(&ui, &receipt, true, "project-info", started);
            }
            Err(error) => {
                let message = format!("工程信息保存被权威拒绝：{error}");
                ui.set_project_info_error(message.as_str().into());
                let receipt = module_receipt(
                    "project-info",
                    &module_error_fields("project-info", &message),
                );
                finish_module_receipt(&ui, &receipt, false, "project-info", started);
            }
        }
    });
}

/// 工程标签的 GUI 编码：每行一个，去掉行首尾空白与空行，保留行内逗号与顺序。
pub(super) fn parse_project_tags(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// GUI 记谱导入（MIDI/MusicXML）的目标解析结果。
///
/// T-FIX-2017205：`with_project` 返回的是 `Option<闭包返回值>`，
/// 「工程已关闭」与「选中项不是 MIDI 片段」必须分开，否则两者都落进
/// `no-active-project` 分支，报错原因与真实情况不符（旧代码还把
/// `Option<EntityId>` 直接塞进 `clip_id`，未选中时静默改走兜底落点）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScoreImportTarget {
    /// 端口有，但此刻没有活跃工程（`yeban_close_project` 之后）。
    ProjectClosed,
    /// 工程在，但当前选中的不是 MIDI 片段（或根本没选）。
    NoMidiClip,
    /// 可导入：目标 MIDI 片段所在轨与片段池 id。
    Ready {
        track_id: yeban_model::EntityId,
        clip_id: yeban_model::EntityId,
    },
}

/// 把「选中 ULID + 工程状态」解析为可分辨的三态。
///
/// T-FIX-2019872：GUI 的 `selected-clip-ulid` 存的是**摆放 id**（placement_id，
/// 与编曲区块、clip_ulids 同一身份），而 `is_midi_clip` 按**片段池 id**（clip_id）
/// 查内容；两者是独立 EntityId，直接拿摆放 id 查恒假，导入恒落 NoMidiClip。
/// 这里先由摆放解析出所在轨与 clip_id 再判 MIDI，目标轨也随摆放走，
/// 不再依赖选中轨与片段所在轨恰好一致。
fn resolve_score_import_target(
    port: &UndoPort,
    raw: Option<yeban_model::EntityId>,
) -> ScoreImportTarget {
    let resolved = port.with_project(|project| {
        let placement_id = raw?;
        project.tracks.iter().find_map(|(track_id, track)| {
            let placement = track.clips.get(&placement_id)?;
            crate::import_midi::is_midi_clip(project, placement.clip_id)
                .then_some((*track_id, placement.clip_id))
        })
    });
    match resolved {
        None => ScoreImportTarget::ProjectClosed,
        Some(None) => ScoreImportTarget::NoMidiClip,
        Some(Some((track_id, clip_id))) => ScoreImportTarget::Ready { track_id, clip_id },
    }
}

/// 导出启动期失败的统一披露：实测行 / 预检行 / 结果行一次性落同一份事实，
/// 渲染时按当前界面语言查表（`next` 为中文 msgid，查不到则原样显示）。
fn disclose_export_wav_failure(
    ui: &MainWindow,
    code: Option<&str>,
    reason: &str,
    measurement_next: &str,
    result_next: &str,
) {
    update_export_wav_disclosure(ui, |disclosure| {
        disclosure.measurement = ExportMeasurementLine::Failure {
            reason: reason.to_owned(),
            next: measurement_next.to_owned(),
        };
        disclosure.preflight = ExportPreflightLine::Incomplete {
            reason: reason.to_owned(),
        };
        disclosure.result = ExportResultLine::Failure {
            code: code.map(str::to_owned),
            reason: reason.to_owned(),
            next: result_next.to_owned(),
        };
    });
    ui.set_export_wav_has_output(false);
}

fn schedule_export_preflight(
    weak: &slint::Weak<MainWindow>,
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    loaded_sfz: &LoadedSfz,
) {
    if wav_export_in_flight() {
        return;
    }
    // T-FIX-2020952：预检调度即刷新未合并提案披露（导出只含主分支）。
    capture_export_pending_proposals(ui, port.map(|port| &**port));
    let Some(port) = port else {
        return;
    };
    let Some(project) = port.project_snapshot_arc() else {
        return;
    };
    super::project_io::set_export_wav_render_tracks(ui, &project);
    // 新预检先清旧 SFZ 缺样本披露；成功返回后由同源解码报告重新写入。
    update_export_wav_disclosure(ui, |disclosure| disclosure.sfz_missing = None);
    let (sample_rate, bit_depth, seconds, channels) = match parse_wav_export_options(ui) {
        Ok(options) => options,
        Err(reason) => {
            update_export_wav_disclosure(ui, |disclosure| {
                disclosure.measurement = ExportMeasurementLine::Empty;
                disclosure.preflight = ExportPreflightLine::Incomplete { reason };
            });
            return;
        }
    };
    let project_hz = project.sample_rate().hz();
    let export_sample_rate_hz = sample_rate.unwrap_or_else(|| project.sample_rate()).hz();
    if export_sample_rate_hz != project_hz {
        return;
    }
    let range = match resolve_export_range(ui, &project, export_sample_rate_hz) {
        Ok(range) => range,
        Err(reason) => {
            update_export_wav_disclosure(ui, |disclosure| {
                disclosure.measurement = ExportMeasurementLine::Empty;
                disclosure.preflight = ExportPreflightLine::Incomplete { reason };
            });
            return;
        }
    };
    let project_end_frames =
        super::project_io::export_default_end_frames(&project, export_sample_rate_hz);
    let project_end_seconds = super::project_io::export_default_end_seconds(&project)
        .or_else(|| crate::export_wav::project_audible_end_seconds(&project))
        .map(|secs| secs as f32);
    if super::project_io::export_hits_undisclosed_default(
        &range,
        ui.get_export_wav_seconds_auto(),
        seconds,
        project_end_seconds,
        project_end_frames,
    ) {
        let reason = super::project_io::export_no_playable_content_reason();
        update_export_wav_disclosure(ui, |disclosure| {
            disclosure.measurement = ExportMeasurementLine::Empty;
            disclosure.preflight = ExportPreflightLine::Incomplete { reason };
        });
        return;
    }
    let (seconds_override, frames_override) = export_duration_overrides(
        &range,
        ui.get_export_wav_seconds_auto(),
        seconds,
        project_end_seconds,
        project_end_frames,
    );
    let mut wav_options = crate::export_wav::WavExportOptions::resolve(
        &project,
        sample_rate,
        bit_depth,
        seconds_override,
        frames_override,
    );
    wav_options.channels = channels.unwrap_or(2);
    // T-FIX-2020660：显式区间样本精确（无尾帧淡出），预检与实导出同口径。
    wav_options.exact_range = range.mode != ExportRangeMode::Full;
    let limiter_explicit_off = ui.get_export_wav_limiter_explicit_off();
    let limiter_requested = ui.get_export_wav_limiter();
    wav_options.limiter = limiter_requested;
    let auto_limiter_if_hot = !limiter_explicit_off && !limiter_requested;
    if wav_options.frames == 0 || wav_options.channels > 2 {
        return;
    }
    // T-FIX-2020537：超帧上限不启动预检渲染，并响亮披露（与 MCP 同口径）。
    if let Err(reason) = crate::export_wav::validate_export_frames(wav_options.frames) {
        update_export_wav_disclosure(ui, |disclosure| {
            disclosure.measurement = ExportMeasurementLine::Empty;
            disclosure.preflight = ExportPreflightLine::Incomplete { reason };
        });
        return;
    }
    let assets_shared = port.assets_for_save_shared();
    let sfz = loaded_sfz
        .borrow()
        .clone()
        .map(|(instrument, path)| (instrument, Some(path)));
    let (generation, cancel) = begin_export_preflight();
    let weak_pf = weak.clone();
    let weak_pf_spawn_error = weak.clone();
    // 基线 882c9e137 合并的模态物理建模声部（CoupledModalSlot/ModalInstrumentVoice）
    // 在默认 2 MiB 工作线程栈上构造会栈溢出；预检线程显式给足栈，避免打开导出框即崩。
    let spawned = spawn_render_worker("export-preflight", move || {
        let assets_refs: Vec<_> = assets_shared
            .iter()
            .map(|(hash, bytes)| (hash.clone(), bytes.as_slice()))
            .collect();
        let Ok(metrics) = crate::export_wav::preflight_export_metrics_with_limiter(
            &project,
            wav_options,
            sfz,
            &assets_refs,
            None,
            range.start_frame,
            auto_limiter_if_hot,
            Some(cancel),
        ) else {
            return;
        };
        // 与 MCP render_master 同源：缺样本披露只从本次渲染的
        // `sfz_decoded` 计算，不另外扫描 SFZ 路径。
        let sfz_track_names: std::collections::BTreeMap<EntityId, String> = project
            .tracks
            .iter()
            .map(|(id, track)| (*id, track.name.clone()))
            .collect();
        let sfz_missing =
            super::project_io::SfzMissingFact::from_decoded(&metrics.sfz_decoded, &sfz_track_names);
        let _ = weak_pf.upgrade_in_event_loop(move |ui| {
            if !export_preflight_is_current(generation)
                || !ui.get_export_wav_open()
                || wav_export_in_flight()
            {
                return;
            }
            let tp_text = metrics
                .true_peak_dbtp
                .map_or_else(|| "--".to_owned(), |v| format!("{v:.2} dBTP"));
            let pre_tp_text = metrics
                .pre_limiter_true_peak_dbtp
                .map_or_else(|| "--".to_owned(), |v| format!("{v:.2} dBTP"));
            let lufs_text = metrics
                .integrated_lufs
                .map_or_else(|| "--".to_owned(), |v| format!("{v:.2} LUFS"));
            let (tp_text2, lufs_text2) = (tp_text.clone(), lufs_text.clone());
            let lra_text = metrics
                .loudness_range_lu
                .map_or_else(|| "--".to_owned(), |v| format!("{v:.2} LU"));
            // 只落事实快照：之后无论何时切换界面语言，四行披露都按当前语言重渲染。
            let preflight =
                if metrics.auto_limiter_would_engage && !limiter_explicit_off && !limiter_requested
                {
                    ExportPreflightLine::EstimateAutoLimiter {
                        range: range.clone(),
                        tp: tp_text,
                        pre_tp: pre_tp_text,
                        lufs: lufs_text,
                    }
                } else if metrics.limiter_engaged {
                    ExportPreflightLine::EstimateLimiter {
                        range: range.clone(),
                        tp: tp_text,
                        pre_tp: pre_tp_text,
                        lufs: lufs_text,
                    }
                } else {
                    ExportPreflightLine::Estimate {
                        range: range.clone(),
                        tp: tp_text,
                        lufs: lufs_text,
                    }
                };
            let measurement = ExportMeasurementLine::Preflight {
                tp: tp_text2,
                lufs: lufs_text2,
                lra: lra_text,
                limiter: metrics.limiter_engaged,
            };
            update_export_wav_disclosure(&ui, |disclosure| {
                disclosure.preflight = preflight;
                disclosure.measurement = measurement;
                disclosure.sfz_missing = sfz_missing;
            });
        });
    });
    if let Err(error) = spawned {
        let reason = crate::trf!("预检工作线程启动失败：{}", error);
        let _ = weak_pf_spawn_error.upgrade_in_event_loop(move |ui| {
            update_export_wav_disclosure(&ui, |disclosure| {
                disclosure.measurement = ExportMeasurementLine::Empty;
                disclosure.preflight = ExportPreflightLine::Incomplete { reason };
            });
        });
    }
}

/// 与 [`wire_module_actions_with_capture`] 相同，但 `paths` 是**可更新**的共享状态。
pub fn wire_module_actions_with_shared(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    paths: Rc<RefCell<ModulePaths>>,
    capture: Option<MidiInCapture>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) -> MidiInState {
    if let Some(live) = port.as_ref() {
        super::roll_editing::remember_active_undo_port(live);
    }
    wire_rename_project(ui, port.clone());
    wire_project_info(ui, port.clone());
    let loaded_sfz: LoadedSfz = Rc::new(RefCell::new(None));
    let last_output: std::sync::Arc<std::sync::Mutex<Option<std::path::PathBuf>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let wav_overwrite_confirmed: Rc<RefCell<Option<std::path::PathBuf>>> =
        Rc::new(RefCell::new(None));

    {
        let weak = ui.as_weak();
        let paths = Rc::clone(&paths);
        let port_for_seed = port.clone();
        let sfz_for_preflight = Rc::clone(&loaded_sfz);
        ui.on_open_export_wav(move || {
            let ui = upgrade_ui!(weak);
            close_other_overlay_panels(&ui, OverlayPanel::ExportWav);
            let project_meta = port_for_seed.as_ref().and_then(|port| {
                port.with_project(|project| {
                    (
                        project.title.clone(),
                        project.audio_config.bit_depth,
                        project.sample_rate().hz(),
                    )
                })
            });
            let sample_rate_options: Vec<slint::SharedString> = std::iter::once("auto".to_owned())
                .chain(project_meta.as_ref().map(|(_, _, hz)| hz.to_string()))
                .map(Into::into)
                .collect();
            ui.set_export_wav_sample_rate_options(slint::ModelRc::new(slint::VecModel::from(
                sample_rate_options,
            )));
            let default_target = {
                let base = paths.borrow().export_wav.clone();
                export_wav_default_target_for_current(
                    &base,
                    project_meta.as_ref().map(|(title, _, _)| title.as_str()),
                    crate::autosave::current_target().as_deref(),
                    std::env::var_os("YEBAN_UI_EXPORT_WAV_PATH")
                        .is_some_and(|value| !value.is_empty()),
                )
            };
            seed_export_wav_path(&ui, &default_target);
            if ui.get_export_wav_bit_depth_auto()
                && let Some((_, bit_depth, _)) = project_meta.as_ref()
            {
                // FLAC 仅 16/24（supports_bit_depth 单一事实源）：工程 32f
                // 种子在 FLAC 格式下切 24，与对话框切格式行为一致，不静默降位深。
                let token = wav_bit_depth_token(*bit_depth);
                let token = if token == "32f"
                    && ui
                        .get_export_wav_format()
                        .trim()
                        .eq_ignore_ascii_case("flac")
                {
                    "24"
                } else {
                    token
                };
                ui.set_export_wav_bit_depth(token.into());
            }
            let current = ui.get_export_wav_seconds().to_string();
            let untouched = ui.get_export_wav_seconds_auto() || current.trim().is_empty();
            if untouched {
                match audible_end_seconds(port_for_seed.as_ref(), &ui) {
                    Some(seconds) => {
                        ui.set_export_wav_seconds(format!("{seconds:.3}").as_str().into());
                        ui.set_export_wav_seconds_auto(true);
                    }
                    None => {
                        ui.set_export_wav_seconds("".into());
                        ui.set_export_wav_seconds_auto(true);
                    }
                }
            }
            // T-FIX-2020947：重开对话框时若已有选中的 placement cue，则自动引用其
            // 摆放区间；上一轮是 Cue 而本次未选中 cue 时不得静默回全曲，必须可见披露。
            let previous_mode = ExportRangeMode::from_text(ui.get_export_wav_range_mode().trim());
            let has_selected_cue = !ui.get_selected_marker_cue_id().trim().is_empty();
            let reset_from_cue = previous_mode == Some(ExportRangeMode::Cue) && !has_selected_cue;
            if has_selected_cue {
                ui.set_export_wav_range_mode("cue".into());
            } else {
                ui.set_export_wav_range_mode("full".into());
            }
            let mut cue_preflight_range: Option<super::project_io::ExportRangeSelection> = None;
            if port_for_seed
                .as_ref()
                .and_then(|port| {
                    port.with_project(|project| {
                        init_export_range_inputs(&ui, project);
                        refresh_export_range_controls(&ui, project);
                        if ui.get_export_wav_range_mode() == "cue" {
                            let hz = super::project_io::project_sample_rate_hz(&ui, project);
                            if let Ok(range) = resolve_export_range(&ui, project, hz)
                                && range.mode == ExportRangeMode::Cue
                            {
                                cue_preflight_range = Some(range);
                            }
                        }
                    })
                })
                .is_none()
            {
                ui.set_export_wav_cycle_range_available(false);
                ui.set_export_wav_selection_range_available(false);
                ui.set_export_wav_cue_range_available(false);
                ui.set_export_wav_section_options(slint::ModelRc::new(slint::VecModel::<
                    SharedString,
                >::from(
                    Vec::new()
                )));
                set_export_wav_range_readout(&ui, ExportRangeReadout::Mode(ExportRangeMode::Full));
            }
            if reset_from_cue {
                let seconds = ui
                    .get_export_wav_seconds()
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
                set_export_wav_range_readout(
                    &ui,
                    ExportRangeReadout::FullResetFromCue {
                        seconds,
                        export_end_notice: None,
                    },
                );
            }
            // T-FIX-2019878 E：同会话重开带回的固定采样率档与工程率不一致时
            // 打开即内联告警，不等点导出才报错（值本身保留，用户可改回 auto）。
            let rate_warning = project_meta.as_ref().and_then(|(_, _, project_hz)| {
                let text = ui.get_export_wav_sample_rate();
                let text = text.trim();
                if text.is_empty() || text.eq_ignore_ascii_case("auto") {
                    return None;
                }
                match text.parse::<u32>() {
                    Ok(hz) if hz != *project_hz => Some((hz, *project_hz)),
                    _ => None,
                }
            });
            let missing_assets = port_for_seed
                .as_ref()
                .map(|port| {
                    let pool = port.assets_for_save_shared();
                    let present: std::collections::BTreeSet<&yeban_model::AssetHash> =
                        pool.iter().map(|(hash, _)| hash).collect();
                    port.with_project(|project| {
                        project
                            .clip_pool
                            .values()
                            .filter_map(|entry| match &entry.content {
                                yeban_model::ClipContent::Audio { asset, .. }
                                    if !present.contains(asset) =>
                                {
                                    Some(asset.clone())
                                }
                                _ => None,
                            })
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                    })
                    .unwrap_or(0)
                })
                .unwrap_or(0);
            let preflight = if let Some((hz, project_hz)) = rate_warning {
                ExportPreflightLine::RateMismatch { hz, project_hz }
            } else if missing_assets > 0 {
                ExportPreflightLine::MissingAssets {
                    count: missing_assets,
                }
            } else if let Some(range) = cue_preflight_range {
                ExportPreflightLine::CueRange(range)
            } else {
                ExportPreflightLine::Idle
            };
            update_export_wav_disclosure(&ui, |disclosure| {
                disclosure.preflight = preflight;
                disclosure.measurement = ExportMeasurementLine::NotYet;
                disclosure.result = ExportResultLine::Empty;
                // T-FIX-2020952：打开即披露未合并提案（本次仅导出主分支）。
                disclosure.pending_proposals =
                    export_pending_proposal_count(port_for_seed.as_deref());
                disclosure.sfz_missing = None;
            });
            ui.set_export_wav_has_output(false);
            ui.set_export_wav_exporting(wav_export_in_flight());
            if ui.get_onboarding_open() {
                ui.set_onboarding_open(false);
            }
            if ui.get_startup_chooser_open() {
                close_startup_chooser(&ui);
            }
            ui.set_export_wav_open(true);
            if reset_from_cue {
                let message =
                    super::project_io::cue_range_reset_message_in(super::current_language());
                ui.set_show_floating_toast(true);
                crate::toast::notify(&ui, message, true);
            }
            ui.invoke_focus_export_wav_dialog();
            // P0-3: asynchronously preflight the pending export range using the exact
            // render path (also warms GUI_PCM_CACHE so pressing Export reuses PCM).
            if rate_warning.is_none() {
                schedule_export_preflight(&weak, &ui, port_for_seed.as_ref(), &sfz_for_preflight);
            }
        });
    }
    on_ui!(ui, on_close_export_wav, as_weak weak, move || {
        cancel_export_preflight();
        let ui = upgrade_ui!(weak);
        let was_open = ui.get_export_wav_open();
        ui.set_export_wav_open(false);
        if was_open {
            ui.invoke_focus_shortcut_layer();
        }
    });

    on_ui!(ui, on_cancel_export_wav, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        if cancel_wav_export() {
            let status = wav_cancel_status_text(current_language());
            // T-FIX-2020689：先在 UI 线程置取消确认态（Cancel 按钮同步隐藏 +
            // 预检行立即显示「正在取消…」），不等待渲染/写盘 worker 收手；
            // exporting/pending 保持到 worker 终局回调再复位。
            ui.set_export_wav_cancelling(true);
            ui.set_module_status_text(status.into());
            ui.set_module_status_succeeded(true);
            // 模态对话框遮住主窗口状态栏：把「正在取消导出…」同步写进对话框预检行并弹 toast，
            // 让单击 Cancel Export 在后台 worker 收手的窗口期内有立即可见的反馈。
            update_export_wav_disclosure(&ui, |disclosure| {
                disclosure.preflight = ExportPreflightLine::CancelPending;
            });
            crate::toast::notify(&ui, status, false);
            ui.set_show_floating_toast(true);
        } else {
            ui.set_export_wav_cancelling(false);
            ui.set_export_wav_exporting(false);
            ui.set_export_wav_progress(-1);
            crate::toast::notify(&ui, wav_cancel_finished_text(current_language()), false);
            ui.set_show_floating_toast(true);
        }
    });

    {
        let weak = ui.as_weak();
        let wav_overwrite_confirmed = Rc::clone(&wav_overwrite_confirmed);
        ui.on_confirm_export_wav_overwrite(move || {
            let ui = upgrade_ui!(weak);
            ui.set_export_wav_overwrite_prompt(false);
            let target = std::path::PathBuf::from(ui.get_export_wav_overwrite_target().to_string());
            *wav_overwrite_confirmed.borrow_mut() = Some(target);
            ui.invoke_export_wav();
        });
    }
    {
        let weak = ui.as_weak();
        let wav_overwrite_confirmed = Rc::clone(&wav_overwrite_confirmed);
        ui.on_cancel_export_wav_overwrite(move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            ui.set_export_wav_overwrite_prompt(false);
            *wav_overwrite_confirmed.borrow_mut() = None;
            let target = ui.get_export_wav_overwrite_target().to_string();
            let receipt = emit_module_receipt(
                &ui,
                "export-wav",
                &["outcome=cancelled".to_owned(), format!("path={target}")],
                true,
            );
            report_export_success(&ui, &crate::tr!("WAV 导出已取消（未写入目标文件）"));
            update_export_wav_disclosure(&ui, |disclosure| {
                disclosure.preflight = ExportPreflightLine::Empty;
                disclosure.clear_previous_task_lines();
            });
            module_trace("export-wav", started, &receipt);
        });
    }

    {
        let weak = ui.as_weak();
        let port = port.clone();
        let sfz_for_preflight = Rc::clone(&loaded_sfz);
        ui.on_select_export_range(move |requested: SharedString| {
            let ui = upgrade_ui!(weak);
            if super::project_io::reject_export_range_edit_while_exporting(&ui) {
                return;
            }
            let Some(port) = port.as_ref() else {
                report_notice(&ui, "没有撤销端口 ⇒ 拿不到当前工程的范围事实源", true);
                return;
            };
            let Some(range_res) =
                port.with_project(|project| choose_export_range(&ui, project, requested.as_str()))
            else {
                report_notice(&ui, "当前没有可导出工程 ⇒ 无法选择循环 / 选中范围", true);
                return;
            };
            match range_res {
                Ok(()) => schedule_export_preflight(&weak, &ui, Some(port), &sfz_for_preflight),
                Err(reason) => {
                    let mode = ExportRangeMode::from_text(requested.as_str())
                        .unwrap_or(ExportRangeMode::Full);
                    set_export_wav_range_readout(
                        &ui,
                        ExportRangeReadout::Unavailable {
                            mode,
                            reason: reason.clone(),
                        },
                    );
                    report_notice(&ui, &reason, true);
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let sfz_for_preflight = Rc::clone(&loaded_sfz);
        ui.on_export_wav_custom_range_edited(move || {
            let ui = upgrade_ui!(weak);
            if super::project_io::reject_export_range_edit_while_exporting(&ui) {
                return;
            }
            let Some(port) = port.as_ref() else {
                return;
            };
            port.with_project(|project| refresh_export_range_controls(&ui, project));
            schedule_export_preflight(&weak, &ui, Some(port), &sfz_for_preflight);
        });
    }
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let sfz_for_preflight = Rc::clone(&loaded_sfz);
        ui.on_export_wav_section_step(move |step: i32| {
            let ui = upgrade_ui!(weak);
            if super::project_io::reject_export_range_edit_while_exporting(&ui) {
                return;
            }
            let Some(port) = port.as_ref() else {
                report_notice(&ui, "没有撤销端口 ⇒ 拿不到当前工程的章节", true);
                return;
            };
            let Some(result) =
                port.with_project(|project| cycle_export_section(&ui, project, step))
            else {
                report_notice(&ui, "当前没有可导出工程 ⇒ 无法选择章节区段", true);
                return;
            };
            match result {
                Ok(()) => schedule_export_preflight(&weak, &ui, Some(port), &sfz_for_preflight),
                Err(reason) => {
                    set_export_wav_range_readout(
                        &ui,
                        ExportRangeReadout::Unavailable {
                            mode: ExportRangeMode::Section,
                            reason: reason.clone(),
                        },
                    );
                    report_notice(&ui, &reason, true);
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let sfz_for_preflight = Rc::clone(&loaded_sfz);
        ui.on_export_wav_seconds_edited(move || {
            let ui = upgrade_ui!(weak);
            if super::project_io::reject_export_range_edit_while_exporting(&ui) {
                return;
            }
            let Some(port) = port.as_ref() else {
                return;
            };
            port.with_project(|project| refresh_export_range_controls(&ui, project));
            schedule_export_preflight(&weak, &ui, Some(port), &sfz_for_preflight);
        });
    }
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let sfz_for_preflight = Rc::clone(&loaded_sfz);
        ui.on_select_export_channels(move |requested: SharedString| {
            let ui = upgrade_ui!(weak);
            match parse_wav_export_channels_text(requested.as_str()) {
                Ok(Some(channels)) => {
                    ui.set_export_wav_channels(channels.to_string().into());
                    schedule_export_preflight(&weak, &ui, port.as_ref(), &sfz_for_preflight);
                }
                Ok(None) => {
                    ui.set_export_wav_channels("2".into());
                    schedule_export_preflight(&weak, &ui, port.as_ref(), &sfz_for_preflight);
                }
                Err(reason) => report_notice(&ui, &reason, true),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let sfz_for_preflight = Rc::clone(&loaded_sfz);
        ui.on_export_wav_limiter_toggled(move || {
            let ui = upgrade_ui!(weak);
            schedule_export_preflight(&weak, &ui, port.as_ref(), &sfz_for_preflight);
        });
    }
    {
        let weak = ui.as_weak();
        let last_output = std::sync::Arc::clone(&last_output);
        ui.on_open_export_output_directory(move || {
            let ui = upgrade_ui!(weak);
            let Some(path) = last_output.lock().ok().and_then(|guard| guard.clone()) else {
                update_export_wav_disclosure(&ui, |disclosure| {
                    disclosure.preflight = ExportPreflightLine::NoSuccessExport;
                });
                return;
            };
            let directory = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map_or_else(|| path.clone(), std::path::Path::to_path_buf);
            match open_output_directory(&directory) {
                Ok(()) => {
                    update_export_wav_disclosure(&ui, |disclosure| {
                        disclosure.preflight = ExportPreflightLine::OutputDirOpened {
                            directory: directory.display().to_string(),
                        };
                    });
                }
                Err(error) => {
                    let reason = format!(
                        "打开输出目录失败：{error}；请在文件管理器手动打开 {}",
                        directory.display()
                    );
                    update_export_wav_disclosure(&ui, |disclosure| {
                        disclosure.preflight = ExportPreflightLine::OutputDirFailed {
                            reason: error.to_string(),
                            directory: directory.display().to_string(),
                        };
                    });
                    report_notice(&ui, &reason, true);
                }
            }
        });
    }
    on_ui!(ui, on_open_stems_output_directory, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        let directory = STEMS_CONFLICT_DIR.lock().ok().and_then(|slot| slot.clone());
        let Some(directory) = directory else {
            report_notice(
                &ui,
                "还没有分轨落点冲突记录：先执行一次分轨导出，冲突后再从这里打开目录",
                true,
            );
            return;
        };
        match open_output_directory(&directory) {
            Ok(()) => report_notice(
                &ui,
                &format!("已在系统文件管理器打开：{}", directory.display()),
                false,
            ),
            Err(error) => report_notice(
                &ui,
                &format!(
                    "打开分轨输出目录失败：{error}；请在文件管理器手动打开 {}",
                    directory.display()
                ),
                true,
            ),
        }
    });

    {
        let weak = ui.as_weak();
        let port = port.clone();
        let loaded_sfz = Rc::clone(&loaded_sfz);
        let paths = Rc::clone(&paths);
        let wav_overwrite_confirmed = Rc::clone(&wav_overwrite_confirmed);
        ui.on_export_wav(move || {
            let ui = upgrade_ui!(weak);
            // T-FIX-2020952：导出启动捕获未合并提案个数，终局 toast 与
            // 对话框披露同一事实（中途合并/新增不改写本次未包含口径）。
            capture_export_pending_proposals(&ui, port.as_deref());
            let started = std::time::Instant::now();
            // T-FIX-2021014：取消已受理、worker 尚未收手时再点导出：不得静默
            // 丢掉点击。记一次排队重导出，并在对话框预检行/状态/toast 同步给出
            // 可见披露；旧 worker 终局回调会消费排队标志并自动重开导出。
            if ui.get_export_wav_cancelling() {
                if WAV_EXPORT_IN_FLIGHT.load(std::sync::atomic::Ordering::SeqCst) {
                    if !WAV_EXPORT_RESTART_QUEUED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        let message = wav_export_cancel_queued_text(current_language());
                        update_export_wav_disclosure(&ui, |disclosure| {
                            disclosure.preflight = ExportPreflightLine::CancelQueued;
                        });
                        ui.set_module_status_text(message.into());
                        ui.set_module_status_succeeded(true);
                        crate::toast::notify(&ui, message, false);
                        ui.set_show_floating_toast(true);
                    }
                    module_trace("export-wav", started, ui.get_module_status().as_str());
                    return;
                }
                // 无在途 worker 却残留 cancelling ⇒ 陈旧确认态，不得据此永久排队；
                // 清掉后按正常导出路径重新受理本次点击。
                ui.set_export_wav_cancelling(false);
            }
            let default_target = {
                let base = paths.borrow().export_wav.clone();
                export_wav_default_target_for_current(
                    &base,
                    port.as_ref()
                        .and_then(|port| port.with_project(|project| project.title.clone()))
                        .as_deref(),
                    crate::autosave::current_target().as_deref(),
                    std::env::var_os("YEBAN_UI_EXPORT_WAV_PATH")
                        .is_some_and(|value| !value.is_empty()),
                )
            };
            let Some(port) = port.as_ref() else {
                let reason = crate::tr!("没有撤销端口 ⇒ 拿不到当前工程的权威读数");
                let receipt = module_receipt(
                    "export-wav",
                    &module_error_fields_with_next(
                        "no-project",
                        ModuleFailureText::UndoPortMissing.message(current_language()),
                        &export_open_project_next_in(current_language(), "WAV"),
                    ),
                );
                apply_module_receipt(&ui, &receipt, false);
                disclose_export_wav_failure(
                    &ui,
                    None,
                    &reason,
                    "先打开或新建一个工程，再导出音频。",
                    "先打开或新建一个工程，再导出音频。",
                );
                module_trace("export-wav", started, &receipt);
                return;
            };
            let Some(project) = port.project_snapshot_arc() else {
                let reason = crate::tr!(
                    "控制面已关闭当前工程（`yeban_close_project`）⇒ 没有可导出的工程读数"
                );
                let receipt = module_receipt(
                    "export-wav",
                    &module_error_fields_with_next(
                        NO_ACTIVE_PROJECT_CODE,
                        &reason,
                        &crate::tr!("先打开或新建一个工程，再导出音频。"),
                    ),
                );
                apply_module_receipt(&ui, &receipt, false);
                disclose_export_wav_failure(
                    &ui,
                    None,
                    &reason,
                    "先打开或新建一个工程，再导出音频。",
                    "先打开或新建一个工程，再导出音频。",
                );
                module_trace("export-wav", started, &receipt);
                return;
            };
            let sfz = loaded_sfz
                .borrow()
                .clone()
                .map(|(instrument, path)| (instrument, Some(path)));
            let path_text = ui.get_export_wav_path();
            let target = {
                let trimmed = path_text.trim();
                // T-FIX-2019868：播种默认（auto）导出时也按当前工程重算，
                // 与打开对话框播种同一口径；手改路径原样使用。
                if ui.get_export_wav_path_auto()
                    || trimmed.is_empty()
                    || is_legacy_export_wav_default(std::path::Path::new(trimmed))
                {
                    default_target.clone()
                } else {
                    // T-FIX-2021409：手改路径原样使用，不得 trim——修剪会把
                    // 尾随空格文件名静默改名并绕过文件名校验门；尾随点/空格
                    // 由 prepare_export_target 在落盘前响亮拒绝。
                    std::path::PathBuf::from(path_text.as_str())
                }
            };
            let (sample_rate, bit_depth, seconds, channels) =
                match parse_wav_export_options(&ui) {
                Ok(options) => options,
                Err(message) => {
                    let receipt = module_receipt(
                        "export-wav",
                        &module_error_fields_with_next(
                            "invalid-options",
                            &message,
                            &crate::tr!("检查采样率、位深、声道和时长，改成有效值后再导出。"),
                        ),
                    );
                    apply_module_receipt(&ui, &receipt, false);
                    disclose_export_wav_failure(
                        &ui,
                        None,
                        &message,
                        "采样率填 auto 或整数 Hz，位深填 16/24/32f，声道填 1 或 2，时长填有限正数秒后重试。",
                        "检查采样率、位深、声道和时长，改成有效值后再导出。",
                    );
                    module_trace("export-wav", started, &receipt);
                    return;
                }
            };
            let limiter_requested = ui.get_export_wav_limiter();
            let adm_dir_text = ui.get_export_wav_adm_dir();
            let adm_dir_requested = {
                let text = adm_dir_text.trim();
                (!text.is_empty()).then(|| std::path::PathBuf::from(text))
            };
            let export_sample_rate_hz = sample_rate.unwrap_or_else(|| project.sample_rate()).hz();
            let range = match resolve_export_range(&ui, &project, export_sample_rate_hz) {
                Ok(range) => range,
                Err(reason) => {
                    let next = crate::tr!(
                        "先在走带栏设循环区间或在编曲区选中片段，再重试；也可改选全曲"
                    );
                    let receipt = module_receipt(
                        "export-wav",
                        &module_error_fields_with_next("range-unavailable", &reason, &next),
                    );
                    apply_module_receipt(&ui, &receipt, false);
                    disclose_export_wav_failure(&ui, None, &reason, &next, &next);
                    module_trace("export-wav", started, &receipt);
                    return;
                }
            };
            super::project_io::set_export_wav_render_tracks(&ui, &project);
            let project_end_frames =
                super::project_io::export_default_end_frames(&project, export_sample_rate_hz);
            let project_end_seconds = super::project_io::export_default_end_seconds(&project)
                .or_else(|| crate::export_wav::project_audible_end_seconds(&project))
                .map(|seconds| seconds as f32);
            if super::project_io::export_hits_undisclosed_default(
                &range,
                ui.get_export_wav_seconds_auto(),
                seconds,
                project_end_seconds,
                project_end_frames,
            ) {
                let message = super::project_io::export_no_playable_content_reason();
                let next = crate::tr!(
                    "调整静音/独奏，或在导出时长中明确填写秒数以导出静音后重试"
                );
                let receipt = module_receipt(
                    "export-wav",
                    &module_error_fields_with_next("no-playable-content", &message, &next),
                );
                apply_module_receipt(&ui, &receipt, false);
                disclose_export_wav_failure(&ui, None, &message, &next, &next);
                module_trace("export-wav", started, &receipt);
                return;
            }
            let (seconds_override, frames_override) = export_duration_overrides(
                &range,
                ui.get_export_wav_seconds_auto(),
                seconds,
                project_end_seconds,
                project_end_frames,
            );
            let mut wav_options = crate::export_wav::WavExportOptions::resolve(
                &project,
                sample_rate,
                bit_depth,
                seconds_override,
                frames_override,
            );
            wav_options.limiter = limiter_requested;
            wav_options.channels = channels.unwrap_or(2);
            // T-FIX-2020660：显式区间样本精确（无尾帧淡出），预检与实导出同口径。
            wav_options.exact_range = range.mode != ExportRangeMode::Full;
            // T-FIX-2020537：导出帧数上限与 MCP 同口径，启动前响亮拒绝，
            // 不得静默导出超 1 小时 @ 48 kHz 的无界大文件。
            if let Err(message) = crate::export_wav::validate_export_frames(wav_options.frames) {
                let receipt = module_receipt(
                    "export-wav",
                    &module_error_fields_with_next(
                        "invalid-options",
                        &message,
                        "缩短导出时长，使总帧数不超过上限后重试。",
                    ),
                );
                apply_module_receipt(&ui, &receipt, false);
                disclose_export_wav_failure(
                    &ui,
                    None,
                    &message,
                    "缩短导出时长，使总帧数不超过 172800000 帧（3600 秒 @ 48 kHz）后重试。",
                    "缩短导出时长后重试。",
                );
                module_trace("export-wav", started, &receipt);
                return;
            }
            let format_text = ui.get_export_wav_format();
            let use_bw64 = match export_format_requires_bw64(
                &format_text,
                adm_dir_requested.as_ref().and_then(|path| path.to_str()),
            ) {
                Ok(value) => value,
                Err(message) => {
                    let receipt = module_receipt(
                        "export-wav",
                        &module_error_fields_with_next(
                            "invalid-options",
                            &message,
                            "在导出对话框选择 WAV 或 BW64；BW64 须给出 ADM 数据目录，WAV 须清空它。",
                        ),
                    );
                    apply_module_receipt(&ui, &receipt, false);
                    disclose_export_wav_failure(
                        &ui,
                        None,
                        &message,
                        "检查格式与 ADM 数据目录后重试。",
                        "检查格式与 ADM 数据目录后重试。",
                    );
                    module_trace("export-wav", started, &receipt);
                    return;
                }
            };
            wav_options.container = if use_bw64 {
                crate::export_wav::ExportContainer::Bw64
            } else if format_text.trim().eq_ignore_ascii_case("flac") {
                crate::export_wav::ExportContainer::Flac
            } else if format_text.trim().eq_ignore_ascii_case("mp3") {
                crate::export_wav::ExportContainer::Mp3
            } else if format_text.trim().eq_ignore_ascii_case("ogg") {
                crate::export_wav::ExportContainer::Ogg
            } else {
                crate::export_wav::ExportContainer::Wav
            };
            // 后缀与容器必须一致（T-FIX-2016691）：无后缀才由所选容器补后缀，已给后缀一律不改名，
            // 不一致就在这里响亮拒绝，绝不把一种容器的字节写进另一种后缀的文件。
            let target = match crate::export_wav::prepare_export_target(
                target,
                wav_options.container,
            ) {
                Ok(target) => target,
                Err(error) => {
                    let lang = current_language();
                    let reason = error.message_in(lang);
                    let next = export_wav_failure_next(&error, lang);
                    let receipt = module_receipt(
                        "export-wav",
                        &export_error_fields_with_next(
                            "export-wav",
                            error.code(),
                            &reason,
                            &next,
                        ),
                    );
                    apply_module_receipt(&ui, &receipt, false);
                    disclose_export_wav_failure(
                        &ui,
                        Some(error.code()),
                        &reason,
                        &next,
                        &next,
                    );
                    module_trace("export-wav", started, &receipt);
                    return;
                }
            };
            if let Err(rejected) =
                crate::export_wav::planned_export_container(&target, wav_options.container)
            {
                let lang = current_language();
                let message = match rejected {
                    crate::export_wav::WavExportError::Write(reason)
                        if lang == crate::cli::Language::ZhCn =>
                    {
                        reason
                    }
                    other => other.message_in(lang),
                };
                let next = crate::tr!("把文件名后缀改成与所选格式一致（wav / bw64 / flac / mp3 / ogg），或在对话框把格式改成与后缀一致，然后重试。");
                let receipt = module_receipt(
                    "export-wav",
                    &module_error_fields_with_next("container-suffix-mismatch", &message, &next),
                );
                apply_module_receipt(&ui, &receipt, false);
                disclose_export_wav_failure(&ui, None, &message, &next, &next);
                module_trace("export-wav", started, &receipt);
                return;
            }
            // T-FIX-2019878 G：参数校验先于覆盖确认——采样率/位深组合非法时
            // 先报参数错误（带稳定错误码，D），不得先问覆盖。
            // 文件名平台校验已由上面的 prepare_export_target 先于覆盖确认完成
            // （T-FIX-2021407/2021409：非法名与尾随点/空格响亮拒绝且零残留）。
            let param_rejection = if wav_options.sample_rate != project.sample_rate().hz() {
                Some(crate::export_wav::WavExportError::SampleRateMismatch {
                    requested: wav_options.sample_rate,
                    project: project.sample_rate().hz(),
                })
            } else {
                crate::export_wav::ensure_bit_depth_supported(
                    wav_options.container,
                    wav_options.bit_depth,
                )
                .err()
            };
            if let Some(error) = param_rejection {
                let lang = current_language();
                let reason = error.message_in(lang);
                let next = export_wav_failure_next(&error, lang);
                let receipt = module_receipt(
                    "export-wav",
                    &export_error_fields_with_next("export-wav", error.code(), &reason, &next),
                );
                apply_module_receipt(&ui, &receipt, false);
                disclose_export_wav_failure(
                    &ui,
                    Some(error.code()),
                    &reason,
                    &next,
                    &next,
                );
                module_trace("export-wav", started, &receipt);
                return;
            }
            let limiter_explicit_off = ui.get_export_wav_limiter_explicit_off();
            let auto_limiter_if_hot = !limiter_explicit_off;
            let overwrite_confirmed = {
                let mut slot = wav_overwrite_confirmed.borrow_mut();
                let confirmed = slot.as_ref() == Some(&target);
                *slot = None;
                confirmed
            };
            if target.symlink_metadata().is_ok() && !overwrite_confirmed {
                ui.set_export_wav_overwrite_target(target.display().to_string().into());
                ui.set_export_wav_overwrite_prompt(true);
                ui.set_export_wav_open(true);
                update_export_wav_disclosure(&ui, |disclosure| {
                    disclosure.preflight = ExportPreflightLine::OverwritePrompt;
                    disclosure.clear_previous_task_lines();
                });
                return;
            }
            let weak2 = weak.clone();
            let range_for_result = range.clone();
            let target_for_result = target.clone();
            let last_output_for_worker = std::sync::Arc::clone(&last_output);
            if WAV_EXPORT_IN_FLIGHT
                .compare_exchange(
                    false,
                    true,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_err()
            {
                report_module_failure(
                    &ui,
                    "export-wav",
                    "export-in-progress",
                    export_in_progress_message(current_language()),
                    None,
                );
                module_trace("export-wav", started, ui.get_module_status().as_str());
                return;
            }
            // 记住本次目标，供异常中断后下次启动清理同目标孤儿临时文件。
            let _ = crate::settings::update(|settings| {
                settings.last_export_wav_path = Some(target.display().to_string());
            });
            let assets_shared = port.assets_for_save_shared();
            cancel_export_preflight();
            report_wav_progress(&ui, &target);
            let wav_progress =
                std::sync::Arc::new(crate::export_wav::WavRenderProgress::new());
            ui.set_export_wav_progress(if wav_options.frames > 0 { 0 } else { -1 });
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            if let Ok(mut slot) = WAV_EXPORT_CANCEL.lock() {
                *slot = Some(std::sync::Arc::clone(&cancel));
            }
            // T-FIX-2016747：先装取消令牌，再让“取消导出”按钮可见；按钮一旦可见，
            // 单击就必然能命中在途 worker，不会落在令牌尚未装入的空窗里。
            // T-FIX-2020689：新一轮导出启动前清掉上一轮取消确认态。
            ui.set_export_wav_cancelling(false);
            ui.set_export_wav_exporting(true);
            let worker_cancel = std::sync::Arc::clone(&cancel);
            update_export_wav_disclosure(&ui, |disclosure| {
                disclosure.preflight = ExportPreflightLine::Measuring(range.clone());
                disclosure.clear_previous_task_lines();
                disclosure.measurement = ExportMeasurementLine::Measuring;
            });
            ui.set_export_wav_has_output(false);
            let spawn_result = spawn_render_worker("export-wav", move || {
                // ISS-MYACM2TE-CFBB18：先清扫同目录同目标前缀的自家残留临时文件（上次强杀留下的
                // `.yeban.tmp-*`）；只认自家命名模式，删不掉的路径+字节数随回执/告警响亮披露。
                let stale_lang = current_language();
                let stale_sweep = crate::export_wav::sweep_stale_export_temps(&target);
                let stale_fields = crate::export_wav::stale_export_temp_receipt_fields(&stale_sweep);
                let stale_lines =
                    crate::export_wav::stale_export_temp_warning_lines(&stale_sweep, stale_lang);
                let progress_stop = std::sync::Arc::new(ProgressStop::default());
                let progress_ticker = spawn_wav_progress_ticker(
                    weak2.clone(),
                    target.clone(),
                    std::sync::Arc::clone(&progress_stop),
                    std::sync::Arc::clone(&wav_progress),
                );
                let result =
                    crate::export_wav::export_wav_with_sfz_file_and_assets_to_target_range_cancellable_with_adm(
                        &project,
                        if overwrite_confirmed {
                            yeban_render::wav::WavWriteTarget::Replace(&target)
                        } else {
                            yeban_render::wav::WavWriteTarget::CreateNew(&target)
                        },
                        wav_options,
                        sfz,
                        &assets_shared
                            .iter()
                            .map(|(hash, bytes)| (hash.clone(), bytes.as_slice()))
                            .collect::<Vec<_>>(),
                        None,
                        range.start_frame,
                        auto_limiter_if_hot,
                        Some(worker_cancel),
                        adm_dir_requested.as_deref(),
                        Some(wav_progress.as_ref()),
                    );
                progress_stop.stop();
                let _ = progress_ticker.join();
                let sfz_track_names: std::collections::BTreeMap<EntityId, String> = project
                    .tracks
                    .iter()
                    .map(|(id, track)| (*id, track.name.clone()))
                    .collect();
                let scheduled = weak2.upgrade_in_event_loop(move |ui| {
                    WAV_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                    ui.set_export_wav_cancelling(false);
                    ui.set_export_wav_exporting(false);
                    ui.set_export_wav_progress(-1);
                    if let Ok(mut slot) = WAV_EXPORT_CANCEL.lock() {
                        *slot = None;
                    }
                    // T-FIX-2021014：取消收尾期排队的重导出在旧终局清场后启动；
                    // 若用户已关闭对话框则不再后台偷偷重开。
                    let restart_queued = WAV_EXPORT_RESTART_QUEUED
                        .swap(false, std::sync::atomic::Ordering::SeqCst)
                        && ui.get_export_wav_open();
                    let has_output = result.is_ok();
                    let (
                        receipt,
                        ok,
                        cancelled,
                        clipping_warning,
                        success_line,
                        disclosure,
                    ) = match result {
                        Ok(execution) => {
                            let crate::export_wav::WavExportExecution {
                                report,
                                effective_limiter,
                                auto_limiter_engaged,
                                preflight_true_peak_dbtp,
                                orphan_temp_sweep,
                            } = execution;
                            let landed = report.path.display().to_string();
                            let sfz_counts = sfz_export_counts(&report.sfz_decoded);
                            let sfz_missing_fact = super::project_io::SfzMissingFact::from_decoded(
                                &report.sfz_decoded,
                                &sfz_track_names,
                            );
                            let sfz_warning = sfz_missing_fact
                                .as_ref()
                                .map(super::project_io::SfzMissingFact::render);
                            let mut fields = vec![
                                "outcome=ok".to_owned(),
                                format!("path={landed}"),
                                format!("frames={}", report.frames),
                                format!("sample_rate={}", report.sample_rate),
                                format!("channels={}", report.channels),
                                format!("bits={}", report.bits),
                                format!("bytes={}", report.bytes),
                                format!("source={}", report.source),
                                format!("digest={}", report.digest),
                                format!("container={}", report.container),
                                format!(
                                    "adm_chunks={}",
                                    if report.adm_chunks.is_empty() {
                                        "none".to_owned()
                                    } else {
                                        report.adm_chunks.join(",")
                                    }
                                ),
                                format!(
                                    "adm_note={}",
                                    if report.adm_chunks.is_empty() {
                                        "not-written"
                                    } else {
                                        "written"
                                    }
                                ),
                                format!("overwritten={}", report.overwritten),
                                format!("audio_clips_rendered={}", report.audio_clips_rendered),
                                format!("audio_clips_skipped={}", report.audio_clips_skipped.len()),
                                format!(
                                    "limiter={}",
                                    if effective_limiter { "on" } else { "off" }
                                ),
                                format!("limiter_reductions={}", report.limiter_reductions),
                                format!(
                                    "true_peak_dbtp={}",
                                    report
                                        .true_peak_dbtp
                                        .map_or_else(|| "null".to_owned(), |v| format!("{v:.6}"))
                                ),
                                format!(
                                    "headroom_db={}",
                                    report
                                        .headroom_db
                                        .map_or_else(|| "null".to_owned(), |v| format!("{v:.6}"))
                                ),
                                format!(
                                    "integrated_lufs={}",
                                    report
                                        .integrated_lufs
                                        .map_or_else(|| "null".to_owned(), |v| format!("{v:.3}"))
                                ),
                                format!(
                                    "loudness_range_lu={}",
                                    report
                                        .loudness_range_lu
                                        .map_or_else(|| "null".to_owned(), |v| format!("{v:.2}"))
                                ),
                                format!(
                                    "preflight_peak_dbfs={}",
                                    preflight_true_peak_dbtp.map_or_else(
                                        || "null".to_owned(),
                                        |value| format!("{value:.6}")
                                    )
                                ),
                                format!(
                                    "auto_limiter_on={}",
                                    if auto_limiter_engaged { "on" } else { "off" }
                                ),
                            ];
                            fields.extend(stale_fields.iter().cloned());
                            if range_for_result.mode != ExportRangeMode::Full {
                                fields.extend([
                                    format!("range={}", range_for_result.mode.as_str()),
                                    format!(
                                        "range_start_seconds={}",
                                        format_range_seconds(range_for_result.start_seconds)
                                    ),
                                    format!(
                                        "range_seconds={}",
                                        format_range_seconds(
                                            report.frames as f64
                                                / f64::from(report.sample_rate)
                                        )
                                    ),
                                ]);
                            }
                            fields.extend(sfz_export_receipt_fields(sfz_counts));
                            fields.extend(sfz_export_missing_detail_fields(
                                &report.sfz_decoded,
                                &sfz_track_names,
                            ));
                            if let Some(note) = report.plugin_note() {
                                fields.push(format!("plugin_note=\"{note}\""));
                            }
                            if !report.source_coexistence_notes.is_empty() {
                                fields.push(format!(
                                    "sourceCoexistence={}",
                                    report.source_coexistence_notes.len()
                                ));
                                fields.push(format!(
                                    "sourceCoexistenceNote=\"{}\"",
                                    report.source_coexistence_notes[0]
                                ));
                            }
                            if report.render_empty {
                                fields.push("silent_export=true".to_owned());
                            }
                            if let Some(warning) = report.durability_warning.as_deref() {
                                fields.push(format!(
                                    "durability_warning=\"{}\"",
                                    warning.replace('"', "\\\"")
                                ));
                            }
                            if let Some(note) = report.clipping_note() {
                                fields.push(format!("clipping_note=\"{note}\""));
                            }
                            if !orphan_temp_sweep.is_empty() {
                                fields.push(format!(
                                    "orphan_temp_removed={}",
                                    orphan_temp_sweep.removed.len()
                                ));
                                fields.push(format!(
                                    "orphan_temp_removed_bytes={}",
                                    orphan_temp_sweep.removed_bytes()
                                ));
                                fields.push(format!(
                                    "orphan_temp_kept_live={}",
                                    orphan_temp_sweep.kept_live.len()
                                ));
                                fields.push(format!(
                                    "orphan_temp_failed={}",
                                    orphan_temp_sweep.failed.len()
                                ));
                            }
                            let mut warnings = Vec::new();
                            if let Some(line) = orphan_temp_sweep.warning_line() {
                                warnings.push(line);
                            }
                            if report.render_empty {
                                warnings.push(
                                    "⚠ 无可渲染内容，导出为静音（请检查素材是否挂在了可渲染轨上）"
                                        .to_owned(),
                                );
                            } else if report.true_peak_dbtp.is_none_or(|p| p <= -120.0) {
                                fields.push("silent_export=true".to_owned());
                                warnings.push(
                                    "⚠ 导出结果为纯静音（真峰值 ≤ -120 dBTP）；若挂有外部插件，请检查插件是否未产出音频或需检查离线渲染状态"
                                        .to_owned(),
                                );
                            }
                            if !report.plugins_not_executed.is_empty() {
                                warnings.push(format!(
                                    "⚠ 以下外部插件未在离线导出中执行：{}",
                                    report.plugins_not_executed.join("；")
                                ));
                            }
                            if auto_limiter_engaged {
                                let pre = preflight_true_peak_dbtp.map_or_else(
                                    || "未测出".to_owned(),
                                    |value| format!("{value:+.1} dBTP"),
                                );
                                let post = report.true_peak_dbtp.map_or_else(
                                    || "未测出".to_owned(),
                                    |value| format!("{value:+.2} dBTP"),
                                );
                                warnings.push(format!(
                                    "⚠ 预检真峰值 {pre} 超过 -0.1 dBTP，已自动启用母线限制器（限幅后实测真峰值 {post}）"
                                ));
                            }
                            if report.clipped_samples != 0 {
                                warnings.push(clipping_warning_line(
                                    report.clipped_samples,
                                    report.suggested_trim_db,
                                ));
                            }
                            if let Some(summary) = report.audio_clip_skip_summary() {
                                fields.push(format!(
                                    "audio_clips_skipped_reasons=\"{}\"",
                                    receipt_quoted_text(&report.audio_clips_skipped.join("；"))
                                ));
                                warnings.push(format!("⚠ 导出缺少音频素材：{summary}"));
                            }
                            if let Some(sfz_warning) = &sfz_warning {
                                warnings.push(sfz_warning.clone());
                            }
                            if let Some(note) = report.source_coexistence_notes.first() {
                                warnings.push(format!("⚠ {note}"));
                            }
                            if let Some(durability) = report.durability_warning.as_deref() {
                                warnings.push(format!("⚠ 持久化警告：{durability}"));
                            }
                            warnings.extend(stale_lines.iter().cloned());
                            let warning = warnings.join(" ");
                            let durability_clause = report.durability_warning.as_deref().map_or_else(
                                String::new,
                                |value| crate::trf!("（持久化警告：{}）", value),
                            );
                            // toast 文本按完成当刻语言生成一次；对话框四行则只落事实快照，
                            // 之后切换语言由 refresh_export_wav_disclosure_language 重渲染。
                            let mut success_line = export_success_line(
                                report.container,
                                &range_for_result,
                                report.render_empty,
                                &durability_clause,
                                &landed,
                            );
                            if let Some(sfz_missing) = &sfz_warning {
                                success_line.push_str(" · ");
                                success_line.push_str(sfz_missing);
                            }
                            let report_path_for_last_output = report.path.clone();
                            let preflight_fact = if auto_limiter_engaged {
                                ExportPreflightLine::DoneAutoLimiter {
                                    pre: preflight_true_peak_dbtp,
                                    post: report.true_peak_dbtp,
                                }
                            } else {
                                ExportPreflightLine::DoneNoLimiter {
                                    peak: preflight_true_peak_dbtp,
                                }
                            };
                            let report_for_measurement = report.clone();
                            let report_for_result = report;
                            let target_for_disclosure = target_for_result;
                            let range_for_disclosure = range_for_result;
                            let disclosure: Box<dyn FnOnce(&mut ExportWavDisclosure)> =
                                Box::new(move |slot| {
                                    slot.preflight = preflight_fact;
                                    slot.measurement =
                                        ExportMeasurementLine::Done(Box::new(report_for_measurement));
                                    slot.result = ExportResultLine::Success {
                                        path: target_for_disclosure,
                                        range: range_for_disclosure,
                                        report: Box::new(report_for_result),
                                    };
                                    slot.sfz_missing = sfz_missing_fact;
                                });
                            if let Ok(mut slot) = last_output_for_worker.lock() {
                                *slot = Some(report_path_for_last_output.clone());
                            }
                            (
                                module_receipt("export-wav", &fields),
                                true,
                                false,
                                warning,
                                Some(success_line),
                                disclosure,
                            )
                        }
                        Err(crate::export_wav::WavExportError::Cancelled) => {
                            let mut cancelled_fields = vec![
                                "outcome=cancelled".to_owned(),
                                format!("path={}", target.display()),
                            ];
                            cancelled_fields.extend(stale_fields.iter().cloned());
                            let receipt = module_receipt("export-wav", &cancelled_fields);
                            let disclosure: Box<dyn FnOnce(&mut ExportWavDisclosure)> =
                                Box::new(|slot| {
                                    slot.preflight = ExportPreflightLine::Cancelled;
                                    slot.measurement = ExportMeasurementLine::Cancelled;
                                    slot.result = ExportResultLine::Cancelled;
                                });
                            (receipt, true, true, String::new(), None, disclosure)
                        }
                        Err(error) => {
                            let lang = current_language();
                            let reason = error.message_in(lang);
                            let next = export_wav_failure_next(&error, lang);
                            // T-FIX-2019878 D：结果行带稳定错误码，可与回执核对。
                            let code = error.code().to_owned();
                            let mut error_fields = export_error_fields_with_next(
                                "export-wav",
                                error.code(),
                                &reason,
                                &next,
                            );
                            error_fields.extend(stale_fields.iter().cloned());
                            let receipt = module_receipt("export-wav", &error_fields);
                            let disclosure: Box<dyn FnOnce(&mut ExportWavDisclosure)> =
                                Box::new(move |slot| {
                                    slot.preflight = ExportPreflightLine::Incomplete {
                                        reason: reason.clone(),
                                    };
                                    slot.measurement = ExportMeasurementLine::Failure {
                                        reason: reason.clone(),
                                        next: next.clone(),
                                    };
                                    slot.result = ExportResultLine::Failure {
                                        code: Some(code),
                                        reason,
                                        next,
                                    };
                                });
                            (receipt, false, false, String::new(), None, disclosure)
                        }
                    };
                    update_export_wav_disclosure(&ui, |slot| disclosure(slot));
                    ui.set_export_wav_has_output(has_output);
                    if !ok {
                        // T-FIX-2020895：失败终局同样不得让点击 Cancel 时写下的
                        // 「正在取消导出…」toast 滞留到定时器过期。必须在回执
                        // 落盘前收尾：dismiss-toast 会顺带清底栏回执文本，
                        // 先清后写才不会抹掉刚落盘的失败回执。
                        settle_wav_cancel_pending_toast(&ui);
                    }
                    apply_module_receipt_with_clipping_warning(
                        &ui,
                        &receipt,
                        ok,
                        &clipping_warning,
                    );
                    if let Some(line) = &success_line {
                        let line = crate::open::append_export_pending_warning(
                            line,
                            captured_export_pending_proposals(),
                            current_language(),
                        );
                        report_export_success(&ui, &line);
                    }
                    if cancelled && !restart_queued {
                        // T-FIX-2020895：取消到达终局的同一时刻把 toast 同步
                        // 换成已取消终局文案（与覆盖取消路径、对话框结果行
                        // 同一句），不得停留在「正在取消导出…」等定时器过期。
                        // 回执落盘（ok=true）已先 dismiss 旧错误 toast 并补显
                        // 待补显槽，此处 notify 必落可见槽；取消提示若在待补显
                        // 槽也被终局文案覆盖，不会再被回放。
                        let cancelled_line = crate::open::append_export_pending_warning(
                            &crate::tr!("WAV 导出已取消（未写入目标文件）"),
                            captured_export_pending_proposals(),
                            current_language(),
                        );
                        report_export_success(&ui, &cancelled_line);
                    }
                    module_trace("export-wav", started, &receipt);
                    if restart_queued {
                        ui.invoke_export_wav();
                    }
                    // T-FIX-2020617：WAV 导出终局后，若有等待中的关闭请求按最新状态续跑。
                    super::aether_help::notify_close_busy_finished(&ui);
                });
                if scheduled.is_err() {
                    WAV_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                    WAV_EXPORT_RESTART_QUEUED.store(false, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(mut slot) = WAV_EXPORT_CANCEL.lock() {
                        *slot = None;
                    }
                }
            });
            let worker = match spawn_result {
                Ok(worker) => worker,
                Err(error) => {
                    WAV_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                    WAV_EXPORT_RESTART_QUEUED.store(false, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(mut slot) = WAV_EXPORT_CANCEL.lock() {
                        *slot = None;
                    }
                    let reason = crate::trf!("导出工作线程启动失败：{}", error);
                    let next = crate::tr!("关闭其他占用内存的程序后重试导出。");
                    let receipt = module_receipt(
                        "export-wav",
                        &module_error_fields_with_next("worker-spawn-failed", &reason, &next),
                    );
                    apply_module_receipt(&ui, &receipt, false);
                    disclose_export_wav_failure(&ui, None, &reason, &next, &next);
                    module_trace("export-wav", started, &receipt);
                    return;
                }
            };
            if let Ok(mut pending) = PENDING_EXPORT_WORKER.lock() {
                *pending = Some(worker);
            }
        });
    }

    {
        let weak = ui.as_weak();
        let port = port.clone();
        let paths = Rc::clone(&paths);
        let picker = Rc::clone(&picker);
        ui.on_export_midi(move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let Some(port) = port.as_ref() else {
                let receipt = module_receipt(
                    "export-midi",
                    &module_error_fields_with_next(
                        "no-project",
                        ModuleFailureText::UndoPortMissing.message(current_language()),
                        &export_open_project_next_in(current_language(), "MIDI"),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "export-midi", started);
                return;
            };
            let Some(project_title) = port.with_project(|project| project.title.clone()) else {
                let receipt = module_receipt(
                    "export-midi",
                    &module_error_fields_with_next(
                        NO_ACTIVE_PROJECT_CODE,
                        &crate::tr!(
                            "控制面已关闭当前工程（`yeban_close_project`）⇒ 没有可导出的工程读数"
                        ),
                        &crate::tr!("先打开或新建一个工程，再导出 MIDI。"),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "export-midi", started);
                return;
            };
            let default_target = paths.borrow().export_midi.clone();
            let target = if picker.can_prompt() {
                let request = crate::file_picker::PickerRequest::save(
                    crate::file_picker::PickerTitle::MidiExport.text(),
                    midi_export_suggested_name(&project_title),
                )
                .with_extensions(["mid"]);
                let Some(mut picked) = picker.choose_save(&request) else {
                    return;
                };
                if picked.extension().is_none() {
                    picked.set_extension("mid");
                }
                picked
            } else {
                default_target
            };
            ensure_default_parent_dir(&target);
            // T-FIX-2019461：MIDI 导出问的是"覆盖这个 MIDI 文件吗"，不是"空白工程"；
            // 目标不存在或就是刚选回的落点时零确认，存在时恰一次。
            let allow_overwrite = crate::file_picker::confirm_replacing(
                picker.as_ref(),
                crate::file_picker::OverwriteTarget::MidiFile,
                None,
                &target,
            );
            if MIDI_EXPORT_IN_FLIGHT
                .compare_exchange(
                    false,
                    true,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_err()
            {
                report_module_failure(
                    &ui,
                    "export-midi",
                    "export-in-progress",
                    midi_export_in_progress_message(current_language()),
                    None,
                );
                module_trace("export-midi", started, ui.get_module_status().as_str());
                return;
            }
            let Some(project) = port.project_snapshot_arc() else {
                MIDI_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                let receipt = module_receipt(
                    "export-midi",
                    &module_error_fields_with_next(
                        NO_ACTIVE_PROJECT_CODE,
                        &crate::tr!(
                            "控制面已关闭当前工程（`yeban_close_project`）⇒ 没有可导出的工程读数"
                        ),
                        &crate::tr!("先打开或新建一个工程，再导出 MIDI。"),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "export-midi", started);
                return;
            };
            report_midi_export_progress(&ui, &target);
            let weak2 = weak.clone();
            let worker = std::thread::spawn(move || {
                let (receipt, ok, success_line) =
                    match crate::export_midi::export_project_to_file_with_policy(
                        &project, &target, allow_overwrite,
                    ) {
                        Ok(report) => {
                            let success_line = midi_export_success_line(&report);
                            (
                                module_receipt(
                                    "export-midi",
                                    &midi_export_receipt_fields(&report),
                                ),
                                true,
                                Some(success_line),
                            )
                        }
                        Err(error) => (
                            module_receipt(
                                "export-midi",
                                &export_error_fields_with_next(
                                    "export-midi",
                                    error.code(),
                                    &error.to_string(),
                                    &crate::tr!(
                                    "检查目标文件夹是否可写、文件是否被占用；换一个可写目录后重试。"
                                ),
                                ),
                            ),
                            false,
                            None,
                        ),
                    };
                let scheduled = weak2.upgrade_in_event_loop(move |ui| {
                    MIDI_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                    apply_module_receipt(&ui, &receipt, ok);
                    if let Some(line) = &success_line {
                        // T-FIX-2020952 同根：GUI 导出只含主分支，未合并
                        // 提案个数随完成 toast 一并披露。
                        let line = crate::open::append_export_pending_warning(
                            line,
                            pending_proposal_count_snapshot(),
                            current_language(),
                        );
                        report_export_success(&ui, &line);
                    }
                    module_trace("export-midi", started, &receipt);
                });
                if scheduled.is_err() {
                    MIDI_EXPORT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                }
            });
            if let Ok(mut pending) = PENDING_EXPORT_WORKER.lock() {
                *pending = Some(worker);
            }
        });
    }

    #[cfg(not(feature = "experimental-als-export"))]
    on_ui!(ui, on_export_als, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        report_module_failure(
            &ui,
            "export-als",
            "feature-not-compiled",
            "导出 Ableton Live Set 没有开始：此版本不支持该导出（实验导出功能未编译）。请联系发行方获取支持该导出的版本。",
            Some("reason=feature-not-compiled; feature=experimental-als-export; developer rebuild: cargo run -p yeban-app --features experimental-als-export"),
        );
    });
    #[cfg(feature = "experimental-als-export")]
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let paths = Rc::clone(&paths);
        ui.on_export_als(move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let Some(port) = port.as_ref() else {
                let receipt = module_receipt(
                    "export-als",
                    &module_error_fields(
                        "no-undo-port",
                        ModuleFailureText::UndoPortMissing.message(current_language()),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "export-als", started);
                return;
            };
            let Some(project) = port.project_snapshot_arc() else {
                let receipt = module_receipt(
                    "export-als",
                    &module_error_fields(
                        NO_ACTIVE_PROJECT_CODE,
                        &crate::tr!(
                            "控制面已关闭当前工程（`yeban_close_project`）⇒ 没有可导出的工程读数"
                        ),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "export-als", started);
                return;
            };
            let target = paths.borrow().export_als.clone();
            ensure_default_parent_dir(&target);
            let bake_assets_shared: Vec<_> = project
                .clip_pool
                .values()
                .filter_map(|entry| match &entry.content {
                    yeban_model::ClipContent::Audio { asset, .. } => Some(asset.clone()),
                    _ => None,
                })
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .filter_map(|asset| port.asset_bytes_shared(&asset).map(|bytes| (asset, bytes)))
                .collect();
            let weak2 = weak.clone();
            let worker = std::thread::spawn(move || {
                let mut bake_lines: Vec<String> = Vec::new();
                let bake_assets: Vec<_> = bake_assets_shared
                    .iter()
                    .map(|(asset, bytes)| (asset.clone(), bytes.as_slice()))
                    .collect();
                let (receipt, ok, success_line) = match crate::cli::als_bake_sidecars(
                    current_language(),
                    &project,
                    &bake_assets,
                    &target,
                    &mut bake_lines,
                ) {
                    Ok(bakes) => match crate::export_als::export_project_to_file_with_bakes(
                        &project, &target, &bakes,
                    ) {
                        Ok(report) => {
                            let success_line = als_export_success_line(&report);
                            (
                                module_receipt("export-als", &als_export_receipt_fields(&report)),
                                true,
                                Some(success_line),
                            )
                        }
                        Err(error) => (
                            module_receipt(
                                "export-als",
                                &export_error_fields(
                                    "export-als",
                                    error.code(),
                                    &error.to_string(),
                                ),
                            ),
                            false,
                            None,
                        ),
                    },
                    Err(error) => (
                        module_receipt(
                            "export-als",
                            &export_error_fields(
                                "export-als",
                                "als-bake-failed",
                                &error.to_string(),
                            ),
                        ),
                        false,
                        None,
                    ),
                };
                let _ = weak2.upgrade_in_event_loop(move |ui| {
                    apply_module_receipt(&ui, &receipt, ok);
                    if let Some(line) = &success_line {
                        // T-FIX-2020952 同根：GUI 导出只含主分支，未合并
                        // 提案个数随完成 toast 一并披露。
                        let line = crate::open::append_export_pending_warning(
                            line,
                            pending_proposal_count_snapshot(),
                            current_language(),
                        );
                        report_export_success(&ui, &line);
                    }
                    module_trace("export-als", started, &receipt);
                });
            });
            if let Ok(mut pending) = PENDING_EXPORT_WORKER.lock() {
                *pending = Some(worker);
            }
        });
    }

    #[cfg(not(feature = "experimental-logic-export"))]
    on_ui!(ui, on_export_logic, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        report_module_failure(
            &ui,
            "export-logic",
            "feature-not-compiled",
            "导出 Logic Pro 工程没有开始：此版本不支持该导出（实验导出功能未编译）。请联系发行方获取支持该导出的版本。",
            Some("reason=feature-not-compiled; feature=experimental-logic-export; developer rebuild: cargo run -p yeban-app --features experimental-logic-export"),
        );
    });
    #[cfg(feature = "experimental-logic-export")]
    {
        let weak = ui.as_weak();
        let port = port.clone();
        let paths = Rc::clone(&paths);
        ui.on_export_logic(move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let Some(port) = port.as_ref() else {
                let receipt = module_receipt(
                    "export-logic",
                    &module_error_fields(
                        "no-undo-port",
                        ModuleFailureText::UndoPortMissing.message(current_language()),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "export-logic", started);
                return;
            };
            let Some(project) = port.project_snapshot_arc() else {
                let receipt = module_receipt(
                    "export-logic",
                    &module_error_fields(
                        NO_ACTIVE_PROJECT_CODE,
                        &crate::tr!(
                            "控制面已关闭当前工程（`yeban_close_project`）⇒ 没有可导出的工程读数"
                        ),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "export-logic", started);
                return;
            };
            let target = paths.borrow().export_logic.clone();
            let weak2 = weak.clone();
            let worker = std::thread::spawn(move || {
                let (receipt, ok, success_line) =
                    match crate::export_logic::export_project_to_bundle(&project, &target) {
                        Ok(report) => {
                            let success_line = logic_export_success_line(&report);
                            (
                                module_receipt(
                                    "export-logic",
                                    &logic_export_receipt_fields(&report),
                                ),
                                true,
                                Some(success_line),
                            )
                        }
                        Err(error) => (
                            module_receipt(
                                "export-logic",
                                &export_error_fields(
                                    "export-logic",
                                    error.code(),
                                    &error.to_string(),
                                ),
                            ),
                            false,
                            None,
                        ),
                    };
                let _ = weak2.upgrade_in_event_loop(move |ui| {
                    apply_module_receipt(&ui, &receipt, ok);
                    if let Some(line) = &success_line {
                        // T-FIX-2020952 同根：GUI 导出只含主分支，未合并
                        // 提案个数随完成 toast 一并披露。
                        let line = crate::open::append_export_pending_warning(
                            line,
                            pending_proposal_count_snapshot(),
                            current_language(),
                        );
                        report_export_success(&ui, &line);
                    }
                    module_trace("export-logic", started, &receipt);
                });
            });
            if let Ok(mut pending) = PENDING_EXPORT_WORKER.lock() {
                *pending = Some(worker);
            }
        });
    }

    {
        let score_import_timer: Rc<RefCell<crate::ui_scheduler::UiTimer>> =
            Rc::new(RefCell::new(crate::ui_scheduler::UiTimer::default()));

        fn finish_score_import(
            ui: &MainWindow,
            port: &Rc<UndoPort>,
            action: &'static str,
            started: std::time::Instant,
            result: Result<(crate::import_midi::MidiImportReport, &'static str), (String, String)>,
        ) {
            let (receipt, ok, loss_line) = match result {
                Ok((report, origin_str)) => {
                    let loss_line = report.losses.loss_summary(report.lyrics);
                    let mut fields = vec![
                        "outcome=ok".to_owned(),
                        format!(
                            "path={}",
                            report.path.as_ref().map_or_else(
                                || "<bytes>".to_owned(),
                                |path| path.display().to_string()
                            )
                        ),
                        format!("notes={}", report.notes),
                        format!("createdTracks={}", report.created_tracks),
                        format!("createdClips={}", report.created_clips),
                        format!("skippedEmptyTracks={}", report.losses.empty_tracks_skipped),
                        format!(
                            "skippedControlTracks={}",
                            report.losses.control_tracks_skipped
                        ),
                        format!(
                            "unmappedProgramChanges={}",
                            report.losses.unmapped_program_changes
                        ),
                        format!("audibleNotes={}", report.audible_notes),
                        format!("clippedNotes={}", report.clipped_notes),
                        format!("targetDurationTicks={}", report.target_duration_ticks),
                        format!("requiredDurationTicks={}", report.required_duration_ticks),
                        format!("track={}", report.track_id.to_canonical_string()),
                        format!("clip={}", report.clip_id.to_canonical_string()),
                        format!("commit={}", report.commit.to_canonical_string()),
                        format!("origin={origin_str}"),
                        format!("losses=\"{loss_line}\""),
                        format!("loss_detail=\"{}\"", report.losses.loss_detail()),
                        format!("lyrics_detail=\"{}\"", report.lyrics),
                    ];
                    // ⭐ T-FIX-2017018：解析期跳过的元素不许静默——回执带计数，告警带明细。
                    let skip_alert =
                        report
                            .skipped_elements
                            .as_ref()
                            .map_or_else(String::new, |skips| {
                                fields.push(format!("skippedElements={}", skips.classes));
                                fields.push(format!("skippedOccurrences={}", skips.occurrences));
                                fields.push(format!("skippedDetail=\"{}\"", skips.detail));
                                crate::trf!(
                                    "MusicXML 导入跳过了 {} 类/{} 次元素：{}",
                                    skips.classes,
                                    skips.occurrences,
                                    skips.detail
                                )
                            });
                    let alert = if action == "import-musicxml" {
                        let (
                            ignored_classes,
                            ignored_occurrences,
                            unsupported_classes,
                            unsupported_occurrences,
                        ) = report
                            .skipped_elements
                            .as_ref()
                            .map_or((0, 0, 0, 0), |skips| {
                                (
                                    skips.ignored_classes,
                                    skips.ignored_occurrences,
                                    skips.unsupported_classes,
                                    skips.unsupported_occurrences,
                                )
                            });
                        let loss_total = report.losses.musicxml_loss_total(
                            report.lyrics,
                            usize::try_from(ignored_occurrences).unwrap_or(usize::MAX),
                            usize::try_from(unsupported_occurrences).unwrap_or(usize::MAX),
                        );
                        fields.push(format!("lossTotal={loss_total}"));
                        fields.push(format!("ignoredElements={ignored_classes}"));
                        fields.push(format!("ignoredOccurrences={ignored_occurrences}"));
                        fields.push(format!("unsupportedElements={unsupported_classes}"));
                        fields.push(format!("unsupportedOccurrences={unsupported_occurrences}"));
                        if loss_total == 0 {
                            String::new()
                        } else {
                            let (ignored_detail, unsupported_detail) = report
                                .skipped_elements
                                .as_ref()
                                .map_or((String::new(), String::new()), |skips| {
                                    (
                                        skips.ignored_detail.clone(),
                                        skips.unsupported_detail.clone(),
                                    )
                                });
                            let other_detail = if loss_line.is_empty() {
                                "losses=none".to_owned()
                            } else {
                                format!("losses={loss_line}")
                            };
                            format!(
                                "lossTotal={loss_total} ignoredElements={ignored_classes} ignoredOccurrences={ignored_occurrences} unsupportedElements={unsupported_classes} unsupportedOccurrences={unsupported_occurrences} · {other_detail} · ignoredDetail={ignored_detail} · unsupportedDetail={unsupported_detail}"
                            )
                        }
                    } else if skip_alert.is_empty() {
                        loss_line.clone()
                    } else if loss_line.is_empty() {
                        skip_alert
                    } else {
                        format!("{skip_alert} {loss_line}")
                    };
                    let receipt = module_receipt(action, &fields);
                    (receipt, true, alert)
                }
                Err((msg, next)) => (
                    module_receipt(action, &module_error_fields_with_next(action, &msg, &next)),
                    false,
                    String::new(),
                ),
            };
            if ok {
                refresh_undo_window(ui, port, true);
            }
            apply_module_receipt_with_alerts(ui, &receipt, ok, "", &loss_line);
            module_trace(action, started, &receipt);
        }

        #[allow(clippy::too_many_arguments)]
        fn run_score_import<T: Send + 'static>(
            ui: &MainWindow,
            port: Option<&Rc<UndoPort>>,
            picker: &dyn crate::file_picker::FilePicker,
            timer: &Rc<RefCell<crate::ui_scheduler::UiTimer>>,
            default_path: std::path::PathBuf,
            action: &'static str,
            picker_title: crate::file_picker::PickerTitle,
            extensions: &'static [&'static str],
            no_port_msg: &str,
            no_project_msg: &str,
            parse_file: impl FnOnce(&std::path::Path) -> Result<T, (String, String)> + Send + 'static,
            commit_parsed: impl FnOnce(
                &UndoPort,
                &std::path::Path,
                T,
                &crate::import_midi::MidiImportOptions,
                u64,
            ) -> Result<
                (crate::import_midi::MidiImportReport, &'static str),
                (String, String),
            > + 'static,
        ) {
            let started = std::time::Instant::now();
            let Some(port) = port else {
                let receipt = module_receipt(
                    action,
                    &module_error_fields_with_next(
                        "no-undo-port",
                        no_port_msg,
                        &crate::tr!("请重新打开工程后再试"),
                    ),
                );
                finish_module_receipt(ui, &receipt, false, action, started);
                return;
            };
            let selected_clip_raw = ui
                .get_selected_clip_ulid()
                .as_str()
                .parse::<yeban_model::EntityId>()
                .ok();
            // 无选中片段也必须先弹文件框：导入器会在空轨/空工程自动建落点与 MIDI 轨
            //（ISS-MXY4GI7E-2AE7F6：此前在打开选择器前就拒绝，真人无法菜单导入）。
            let (selected_track, selected_clip) =
                match resolve_score_import_target(port, selected_clip_raw) {
                    ScoreImportTarget::Ready { track_id, clip_id } => {
                        (Some(track_id), Some(clip_id))
                    }
                    ScoreImportTarget::ProjectClosed => {
                        refuse_module_action(ui, action, NO_ACTIVE_PROJECT_CODE, no_project_msg);
                        return;
                    }
                    ScoreImportTarget::NoMidiClip => (None, None),
                };
            let import_options = crate::import_midi::MidiImportOptions {
                track_id: selected_track,
                clip_id: selected_clip,
                ..Default::default()
            };
            let interactive = picker.can_prompt();
            let source = if interactive {
                let request = crate::file_picker::PickerRequest::open(picker_title.text())
                    .with_extensions(extensions.iter().copied());
                some_or_return!(picker.choose_open(&request))
            } else {
                default_path
            };
            if !interactive {
                let result = parse_file(&source).and_then(|parsed| {
                    commit_parsed(port, &source, parsed, &import_options, now_ms())
                });
                finish_score_import(ui, port, action, started, result);
                return;
            }
            // 交互桌面路径：把读盘 + SMF/MusicXML 解析放到后台线程，避免大总谱导入假死 UI。
            let (tx, rx) = std::sync::mpsc::channel();
            let bg_source = source.clone();
            let _ = std::thread::Builder::new()
                .name("yeban-score-import".to_owned())
                .spawn(move || {
                    let _ = tx.send(parse_file(&bg_source));
                });
            let weak_cb = ui.as_weak();
            let port_cb = Rc::clone(port);
            let timer_cb = Rc::clone(timer);
            let mut commit_opt = Some(commit_parsed);
            timer.borrow().start(
                slint::TimerMode::Repeated,
                std::time::Duration::from_millis(16),
                move || match rx.try_recv() {
                    Ok(parsed_res) => {
                        timer_cb.borrow().stop();
                        let ui = try_upgrade_ui!(weak_cb);
                        let result = parsed_res.and_then(|parsed| {
                            let commit =
                                commit_opt.take().expect("score import callback runs once");
                            commit(&port_cb, &source, parsed, &import_options, now_ms())
                        });
                        finish_score_import(&ui, &port_cb, action, started, result);
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        timer_cb.borrow().stop();
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                },
            );
        }

        let weak_midi = ui.as_weak();
        let port_midi = port.clone();
        let paths_midi = Rc::clone(&paths);
        let picker_midi = Rc::clone(&picker);
        let timer_midi = Rc::clone(&score_import_timer);
        ui.on_import_midi(move || {
            let ui = upgrade_ui!(weak_midi);
            let default_path = paths_midi.borrow().import_midi.clone();
            run_score_import(
                &ui,
                port_midi.as_ref(),
                picker_midi.as_ref(),
                &timer_midi,
                default_path,
                "import-midi",
                crate::file_picker::PickerTitle::MidiFile,
                &["mid", "midi"],
                &crate::tr!("当前工程未处于可编辑状态，无法导入 MIDI。"),
                &crate::tr!("当前工程已被关闭，无法导入 MIDI。"),
                |source| {
                    crate::import_midi::parse_midi_file(source)
                        .map_err(|e| (e.to_string(), e.next_action().to_owned()))
                },
                |port, source, parsed, opts, ts| {
                    crate::import_midi::import_midi_parsed(port, &parsed, opts, ts)
                        .map(|mut report| {
                            report.path = Some(source.to_path_buf());
                            let origin = match report.origin {
                                yeban_model::OpOrigin::MidiInput => "midi-input",
                                yeban_model::OpOrigin::UserUi => "user-ui",
                                _ => "other",
                            };
                            (report, origin)
                        })
                        .map_err(|e| (e.to_string(), e.next_action().to_owned()))
                },
            );
        });

        let weak_xml = ui.as_weak();
        let port_xml = port.clone();
        let paths_xml = Rc::clone(&paths);
        let picker_xml = Rc::clone(&picker);
        let timer_xml = Rc::clone(&score_import_timer);
        ui.on_import_musicxml(move || {
            let ui = upgrade_ui!(weak_xml);
            let default_path = paths_xml.borrow().import_musicxml.clone();
            run_score_import(
                &ui,
                port_xml.as_ref(),
                picker_xml.as_ref(),
                &timer_xml,
                default_path,
                "import-musicxml",
                crate::file_picker::PickerTitle::MusicXml,
                &["musicxml", "mxl"],
                &crate::tr!("当前工程未处于可编辑状态，无法导入 MusicXML。"),
                &crate::tr!("当前工程已被关闭，无法导入 MusicXML。"),
                |source| {
                    crate::import_musicxml::read_score_with_report(source)
                        .map_err(crate::import_musicxml::MusicXmlImportError::Parse)
                        .map_err(|e| (e.to_string(), e.next_action()))
                },
                |port, source, parsed, opts, ts| {
                    let (score, skips) = parsed;
                    crate::import_musicxml::import_musicxml_score_with_options_and_skips(
                        port, &score, &skips, opts, ts,
                    )
                    .map(|mut report| {
                        report.path = Some(source.to_path_buf());
                        let origin = match report.origin {
                            yeban_model::OpOrigin::Import => "import",
                            _ => "other",
                        };
                        let skipped_elements =
                            crate::import_musicxml::gui_skip_summary(&report.skips);
                        let mapped = crate::import_midi::MidiImportReport {
                            path: report.path,
                            notes: report.notes,
                            audible_notes: report.audible_notes,
                            clipped_notes: report.clipped_notes,
                            target_duration_ticks: report.target_duration_ticks,
                            required_duration_ticks: report.required_duration_ticks,
                            track_id: report.track_id,
                            clip_id: report.clip_id,
                            created_tracks: report.created_tracks,
                            created_clips: report.created_clips,
                            commit: report.commit,
                            origin: report.origin,
                            losses: report.losses,
                            lyrics: report.lyrics,
                            skipped_elements,
                        };
                        (mapped, origin)
                    })
                    .map_err(|e| (e.to_string(), e.next_action()))
                },
            );
        });
    }

    {
        // ⭐ T-FIX-2016177：「取消装载」按钮——只置代际取消标志，工作线程
        // 在下一份样本前停下并以 cancelled 回执排空；busy 随排空释放。
        ui.on_cancel_sfz_load(|| {
            request_sfz_load_cancel();
        });
    }

    {
        // ⭐ T-FIX-2016177：工作线程节流后投递的进度刷新（harness 里可直接
        // invoke，见 t2016177）。
        let weak = ui.as_weak();
        ui.on_load_sfz_progress_requested(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            apply_sfz_load_progress(&ui);
        });
    }

    {
        let weak = ui.as_weak();
        let paths = Rc::clone(&paths);
        ui.on_load_sfz(move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let source = paths.borrow().load_sfz.clone();
            if !source.is_file() {
                // 装载根本没开始：清掉待绑定轨，不许串到下一次装载。
                if let Ok(mut slot) = SFZ_LOAD_SLOT.lock() {
                    slot.clear_pending_bind_track();
                }
                open_sound_library_for_missing_sfz(&ui);
                let receipt = module_receipt(
                    "load-sfz",
                    &module_error_fields(
                        "sfz-missing",
                        &crate::trf!(
                            "还没有指定 SFZ 文件（缺省路径 {} 不存在）",
                            source.display()
                        ),
                    ),
                );
                apply_module_receipt(&ui, &receipt, false);
                report_notice(
                    &ui,
                    "「装载 SFZ 音源」需要先有一个 .sfz 文件。已为你打开音源管理：在列表里选一个音源下载，装好后点「用上」就能绑到这条轨。",
                    true,
                );
                module_trace("load-sfz", started, &receipt);
                return;
            }
            let began = SFZ_LOAD_SLOT
                .lock()
                .map(|mut slot| slot.try_begin(source.clone()))
                .unwrap_or(false);
            if !began {
                let lang = current_language();
                let busy = ModuleFailureText::InstrumentLoadBusy.message(lang);
                let receipt = module_receipt(
                    "load-sfz",
                    &module_error_fields("busy", busy),
                );
                report_notice(&ui, &format!("{busy}{}", sentence_terminal_in(lang)), true);
                finish_module_receipt(&ui, &receipt, false, "load-sfz", started);
                return;
            }
            let pending_receipt = module_receipt(
                "load-sfz",
                &[
                    format!("outcome={}", SfzLoadOutcome::Pending.as_str()),
                    format!("path={}", source.display()),
                ],
            );
            apply_module_receipt(&ui, &pending_receipt, true);
            // ⭐ T-FIX-2016177：横幅进入装载态——取消按钮可见、进度条归零。
            ui.set_sfz_load_in_flight(true);
            ui.set_module_status_progress(0);
            let generation = SFZ_LOAD_SLOT
                .lock()
                .map(|slot| slot.generation())
                .unwrap_or_else(|_| {
                    // 锁坏时给一个已作废的代际：工作线程立即以取消收尾，
                    // 不静默跑完一次无人认领的装载。
                    let counter =
                        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
                    crate::sfz_load::SfzLoadGeneration::new(counter, 0)
                });
            let worker_weak = weak.clone();
            let handle = std::thread::spawn(move || {
                // ⭐ T-FIX-2016177：进度回调——每份样本都写槽快照；向 UI
                // 线程的投递节流到 100ms 一次，不拖慢解码。
                let last_push =
                    std::cell::Cell::new(std::time::Instant::now() - PROGRESS_PUSH_INTERVAL);
                let push_weak = worker_weak.clone();
                let on_progress = |progress: crate::sfz_load::SfzLoadProgress| {
                    set_sfz_load_progress(progress.clone());
                    if last_push.get().elapsed() >= PROGRESS_PUSH_INTERVAL {
                        last_push.set(std::time::Instant::now());
                        let _ = push_weak.upgrade_in_event_loop(|ui| {
                            ui.invoke_load_sfz_progress_requested();
                        });
                    }
                };
                let (loaded, receipt, ok, sample_warning, cancelled) = 'load: {
                    match crate::sfz_load::load_sfz_adapted_cancellable(
                        &source,
                        Some(crate::sfz_load::DEFAULT_PROBE_NOTE),
                        48_000.0,
                        None,
                        Some(&generation),
                        Some(&on_progress),
                    ) {
                        Err(crate::sfz_load::SfzLoadError::Cancelled(_)) => {
                            break 'load (
                                None,
                                cancelled_load_sfz_receipt(&source),
                                false,
                                None,
                                true,
                            );
                        }
                        Ok((report, instrument)) => {
                            // 解析阶段也可能被取消：解码开始前再看一眼代际，
                            // 不让已取消的装载继续烧掉几十秒解码。
                            if generation.is_cancelled() {
                                break 'load (
                                    None,
                                    cancelled_load_sfz_receipt(&source),
                                    false,
                                    None,
                                    true,
                                );
                            }
                            let sample_table = match crate::sfz_load::build_region_samples_cancellable(
                                &instrument,
                                &report.path,
                                &generation,
                                &on_progress,
                            ) {
                                Ok(table) => table,
                                Err(crate::sfz_load::SfzLoadError::Cancelled(_)) => {
                                    break 'load (
                                        None,
                                        cancelled_load_sfz_receipt(&source),
                                        false,
                                        None,
                                        true,
                                    );
                                }
                                Err(error) => {
                                    let reason = error.to_string();
                                    break 'load (
                                        None,
                                        module_receipt(
                                            "load-sfz",
                                            &module_error_fields("sfz-region-replay", &reason),
                                        ),
                                        false,
                                        Some(format!("SFZ 装载失败：{reason}")),
                                        false,
                                    );
                                }
                            };
                            let sample_fields =
                                sfz_load_sample_health_fields(&sample_table, report.regions);
                            let sample_warning =
                                sfz_load_sample_warning(&sample_table, report.regions);
                            let missing_total = sample_table.missing.len();
                            if sample_table.samples.is_empty() || missing_total > 0 {
                                let (_message, fields) =
                                    sfz_missing_samples_failure(&sample_table);
                                break 'load (
                                    None,
                                    module_receipt("load-sfz", &fields),
                                    false,
                                    sample_warning,
                                    false,
                                );
                            }
                            let loaded =
                                Some((std::sync::Arc::new(instrument), report.path.clone()));
                            let mut fields = vec![
                                format!("outcome={}", SfzLoadOutcome::Ok.as_str()),
                                format!("path={}", report.path.display()),
                                format!("bytes={}", report.bytes),
                                format!("regions={}", report.regions),
                                format!("sample_source={}", report.sample_source),
                                format!(
                                    "probe={}",
                                    report.probe.as_ref().map_or_else(
                                        || "-".to_owned(),
                                        |reading| format!(
                                            "{}:{}:{}:{}",
                                            reading.note,
                                            reading.velocity,
                                            reading.frames,
                                            reading.energy
                                        )
                                    )
                                ),
                                "wired_to_export=yes".to_owned(),
                            ];
                            fields.extend(sample_fields);
                            fields.extend(report.warnings.receipt_fields());
                            fields.extend(sfz_load_include_issue_fields(&report.include_issues));
                            (
                                loaded,
                                module_receipt("load-sfz", &fields),
                                true,
                                sample_warning,
                                false,
                            )
                        }
                        Err(error) => {
                            let reason = error.to_string();
                            (
                                None,
                                module_receipt(
                                    "load-sfz",
                                    &module_error_fields("sfz-load", &reason),
                                ),
                                false,
                                Some(format!("SFZ 装载失败：{reason}")),
                                false,
                            )
                        }
                    }
                };
                if let Ok(mut slot) = SFZ_LOAD_SLOT.lock() {
                    slot.finish(LoadSfzResult {
                        started,
                        loaded,
                        receipt,
                        ok,
                        sample_warning,
                        cancelled,
                    });
                }
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_load_sfz_drain_requested();
                });
            });
            if let Ok(mut slot) = SFZ_LOAD_SLOT.lock() {
                slot.store_worker(handle);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let loaded_sfz = Rc::clone(&loaded_sfz);
        let port = port.clone();
        ui.on_load_sfz_drain_requested(move || {
            let Some(ui) = weak.upgrade() else {
                if let Ok(mut slot) = SFZ_LOAD_SLOT.lock() {
                    let _ = slot.take_result();
                    let _ = slot.take_pending_bind_track();
                }
                return;
            };
            let (result, pending_bind) = SFZ_LOAD_SLOT
                .lock()
                .map(|mut slot| (slot.take_result(), slot.take_pending_bind_track()))
                .unwrap_or((None, None));
            let result = some_or_return!(result);
            // 音色菜单发起的装载：成功才绑定发起轨，失败/取消原绑定不变。
            // ⭐ T-FIX-2016177：取消时纵使 ok 位异常也不绑——取消是终态裁决。
            let bind = if result.cancelled {
                None
            } else {
                sfz_bind_on_drain(
                    pending_bind,
                    result.ok,
                    result.loaded.as_ref().map(|(_, path)| path.as_path()),
                )
            };
            if let Some(loaded) = result.loaded {
                *loaded_sfz.borrow_mut() = Some(loaded);
            }
            if let Some(warning) = result.sample_warning.as_deref() {
                report_notice(&ui, warning, true);
            }
            // 先落装载回执，再写绑定结果：apply_module_receipt 无条件覆盖
            // module_status/succeeded，绑定块在前会被成功回执盖掉失败状态。
            apply_module_receipt(&ui, &result.receipt, result.ok);
            // ⭐ T-FIX-2016177：装载终态——取消按钮撤下、进度条归位（取消
            // 时回执已明示「已取消」，不再另弹提示）。
            ui.set_sfz_load_in_flight(false);
            ui.set_module_status_progress(-1);
            if let Some((track, path)) = bind {
                let bound = port.as_ref().is_some_and(|port| {
                    commit_sampler_binding_to(
                        &ui,
                        port,
                        track,
                        Some(&path.to_string_lossy()),
                        "aether: 更换 SFZ 音色",
                    ) != SamplerBindOutcome::Failed
                });
                if bound {
                    let msg = crate::trf!(
                        "[音色] 已加载 SFZ 并绑定到发起轨: {}",
                        instrument_display_label(&format!("sfz:{}", path.display()))
                    );
                    ui.set_module_status(msg.clone().into());
                    ui.set_module_status_succeeded(true);
                    update_toast(&ui, msg);
                } else {
                    let msg = crate::tr!(
                        "[音色] SFZ 已装载，但未能绑定到发起轨（轨已删除或提交被拒绝）；原绑定未改变"
                    );
                    ui.set_module_status(msg.clone().into());
                    ui.set_module_status_succeeded(false);
                    update_toast(&ui, msg);
                }
            }
            module_trace("load-sfz", result.started, &result.receipt);
        });
    }

    {
        let weak = ui.as_weak();
        let paths = Rc::clone(&paths);
        ui.on_record_wav(move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let configured_target = paths.borrow().record_wav.clone();
            let target = if std::env::var_os("YEBAN_UI_RECORD_WAV_PATH").is_none()
                && configured_target.symlink_metadata().is_ok()
            {
                let parent = configured_target
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("."));
                crate::record_wav::unique_record_take_path(parent)
            } else {
                configured_target
            };
            let seconds = paths.borrow().record_seconds;
            let mut options = crate::record_wav::RecordOptions {
                seconds,
                ..crate::record_wav::RecordOptions::default()
            };
            options.capacity_frames = ((seconds * options.sample_rate as f32) as usize).max(1);
            ensure_default_parent_dir(&target);
            let (receipt, ok) = match crate::record_wav::record_test_tone(&target, &options) {
                Ok(report) => (
                    module_receipt(
                        "record-wav",
                        &[
                            "outcome=ok".to_owned(),
                            format!("path={}", report.path.display()),
                            format!("frames={}", report.frames),
                            format!("pushed={}", report.pushed),
                            format!("dropped={}", report.dropped),
                            format!("bytes={}", report.bytes),
                            format!("bits={}", report.bits),
                            format!("source={}", report.source),
                        ],
                    ),
                    true,
                ),
                Err(error) => (
                    module_receipt(
                        "record-wav",
                        &module_error_fields("record-wav", &error.to_string()),
                    ),
                    false,
                ),
            };
            apply_module_receipt(&ui, &receipt, ok);
            module_trace("record-wav", started, &receipt);
        });
    }

    let midi_state = MidiInState::new();
    {
        let weak = ui.as_weak();
        let paths = Rc::clone(&paths);
        let state = midi_state.clone();
        let port = port.clone();
        let live_note_target: Option<(yeban_model::EntityId, yeban_model::EntityId)> =
            if capture.is_none() {
                live_note_target_of(port.as_deref(), selected_track_entity(ui))
            } else {
                None
            };
        // T-FIX-2019395：选中空 MIDI 轨也要走实时腿（首音自动建片段），
        // 不能因为尚无摆放就退回批量采集。
        let live_track = live_track_of(port.as_deref(), selected_track_entity(ui));
        let live_tempo: Option<yeban_model::time_math::TempoMap> = if capture.is_none() {
            port.as_deref()
                .and_then(|port| port.with_project(yeban_model::YebanProjectV1::tempo))
        } else {
            None
        };
        state.set_note_target(live_note_target);
        let capture: MidiInCapture = capture.unwrap_or(crate::midi_in::capture_messages);
        {
            let weak = weak.clone();
            let state = state.clone();
            let port = port.clone();
            ui.on_midi_in_drain_requested(move || {
                let ui = upgrade_ui!(weak);
                apply_pending_midi_in(&ui, &state, port.as_deref());
            });
        }
        ui.on_midi_in(move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let wanted = paths.borrow().midi_in_port.clone();
            let seconds = paths.borrow().midi_in_seconds;
            apply_pending_midi_in(&ui, &state, port.as_deref());
            if state.is_in_flight() {
                let receipt = module_receipt(
                    "midi-in",
                    &module_error_fields(
                        "capture-in-progress",
                        &crate::tr!(
                            "上一次硬件 MIDI 采集还没结束 —— 本次点击被拒绝（⛔ 不排队、⛔ 不并发）"
                        ),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "midi-in", started);
                return;
            }
            let pending = module_receipt(
                "midi-in",
                &[
                    "outcome=pending".to_owned(),
                    format!("port={wanted}"),
                    format!("seconds={seconds}"),
                ],
            );
            ui.set_module_midi_in_status(pending.clone().into());
            ui.set_module_midi_in_status_succeeded(false);
            apply_module_receipt(&ui, &pending, false);
            state.begin();

            let worker_state = state.clone();
            let worker_wanted = wanted.clone();
            let worker_weak = weak.clone();
            let live_tempo = live_tempo.clone();
            let live_lane = state.live_lane();
            let note_lane = state.note_lane();
            const LIVE_ORIGIN_US: u64 = 0;
            let handle = std::thread::spawn(move || {
                let result = match (live_track, live_tempo) {
                    (Some(track), Some(tempo)) => {
                        let mut recorder =
                            crate::midi_notes::IncrementalNoteRecorder::new(LIVE_ORIGIN_US, tempo);
                        match crate::midi_in::monitor_messages_into(
                            &worker_wanted,
                            seconds,
                            track,
                            &live_lane,
                            &note_lane,
                            |timestamp_us, status, data1, data2| {
                                recorder.consume(timestamp_us, status, data1, data2)
                            },
                        ) {
                            Ok((captured, mut fields)) => {
                                let unclosed =
                                    recorder.finish(crate::midi_notes::UNCLOSED_TAIL_TICKS);
                                for note in recorder.notes() {
                                    note_lane.push(note);
                                }
                                fields.push(format!(
                                    "live-note-lane-pending={}",
                                    note_lane.pending()
                                ));
                                fields.push(format!(
                                    "live-note-lane-refused={}",
                                    note_lane.refused()
                                ));
                                fields.push(format!("live-note-lane-unclosed={unclosed}"));
                                worker_state.finish_live(fields);
                                Ok(captured)
                            }
                            Err(error) => Err(error),
                        }
                    }
                    _ => capture(&worker_wanted, seconds),
                };
                worker_state.finish(result);
                let _ = worker_weak.upgrade_in_event_loop(move |ui| {
                    ui.invoke_midi_in_drain_requested();
                });
            });
            state.set_worker(handle);
            module_trace("midi-in", started, &pending);
        });
    }

    midi_state
}

/// ⭐ **硬件 MIDI 采集的跨线程状态**（`Arc` ⇒ UI 线程与工作线程各持一份句柄）。
#[derive(Clone)]
pub struct MidiInState {
    /// 在飞标志（`begin` 置真、`finish` 置假）。
    pub(super) in_flight: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 工作线程交回的结果槽（`Some` ⇒ 有未落界面的结果）。
    pub(super) slot: std::sync::Arc<
        std::sync::Mutex<
            Option<Result<crate::midi_in::CapturedMessages, crate::midi_in::MidiInError>>,
        >,
    >,
    /// 当前工作线程的句柄（`wait_for_pending_midi_in` 用它做**确定性**等待）。
    pub(super) worker: std::sync::Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>>,
    /// ⭐ **实时车道**（会话线程（工作线程）⇒ UI 线程）：见
    pub(super) live: crate::midi_in::LiveLane,
    /// ⭐ 实时会话交回的**紧凑回执字段**（`Some` ⇒ 这一次会话真的走了实时腿；
    pub(super) live_fields: std::sync::Arc<std::sync::Mutex<Option<Vec<String>>>>,
    /// ⭐ **已配对音符的车道**（会话线程配对 ⇒ UI 线程逐条提交）。
    pub(super) note_lane: crate::midi_in::NoteLane,
    /// ⭐ **提交被拒的累计条数**（⭐ 与 `note_lane.refused()` 的"车道装不下"分开记账）：
    pub(super) note_commit_refused: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// ⭐ **实时腿的落点**（音轨 ＋ 片段）：由 UI 线程在装配时解析一次，
    pub(super) note_target:
        std::sync::Arc<std::sync::Mutex<Option<(yeban_model::EntityId, yeban_model::EntityId)>>>,
}

/// ⭐ **已配对音符的提交目标**（见 [`MidiInState::commit_live_notes`]）。
pub struct LiveNoteCommit<'a> {
    /// 唯一写者（⭐ 提交必须经撤销图 ⇒ 音符合法可撤销）。
    pub port: &'a crate::undo::UndoPort,
    /// 当前选中轨（T-FIX-2019395：空 MIDI 轨首音自动建片段；master／音频轨不建）。
    pub track_hint: Option<yeban_model::EntityId>,
    /// 会话开始时解析的既有落点（选中轨无落点时的回退，维持旧口径）。
    pub fallback: Option<(yeban_model::EntityId, yeban_model::EntityId)>,
    /// 提交时刻（⭐ 函数指针 ⇒ 判据可以喂一个**确定的**时钟）。
    pub now_ms: fn() -> u64,
}

/// ⭐ 一次"提交已配对音符"的读数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveNoteCommitReport {
    /// 本跳真的提交的条数（0 或 1）。
    pub committed: usize,
    /// 本跳被撤销图拒绝的条数（0 或 1）。
    pub refused: usize,
    /// 提交之后车道的积压条数（⭐ 限流必须**看得见**）。
    pub pending: usize,
    /// **提交被拒**的累计条数（⭐ 与车道溢出分开记账）。
    pub refused_cumulative: u64,
    /// 车道**收不下**的累计条数（⭐ 与提交拒绝分开记账）。
    pub lane_refused_cumulative: u64,
    /// 本跳是否自动新建了片段（T-FIX-2019395，界面可见反馈）。
    pub created_clip: bool,
}

/// ⭐ 提交拒绝的**界面可见**提示；本跳没有拒绝时返回 `None`。
#[must_use]
pub fn live_note_commit_status(report: &LiveNoteCommitReport) -> Option<String> {
    if report.refused == 0 {
        // T-FIX-2019395：自动建片段不能静默，状态行明示。
        return report
            .created_clip
            .then(|| crate::tr!("midi-in：已在选中 MIDI 轨自动新建片段，实时音符已落入新片段"));
    }
    Some(format!(
        "midi-in：实时音符提交被拒 {} 条（累计 {}；车道溢出 {}）",
        report.refused, report.refused_cumulative, report.lane_refused_cumulative
    ))
}

impl core::fmt::Debug for MidiInState {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("MidiInState")
            .field("in_flight", &self.is_in_flight())
            .field("has_pending", &self.has_pending())
            .field("live_pending", &self.live.pending())
            .field("note_pending", &self.note_lane.pending())
            .finish()
    }
}

impl MidiInState {
    /// 新建空状态（⛔ 不启动任何线程）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            in_flight: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            slot: std::sync::Arc::new(std::sync::Mutex::new(None)),
            worker: std::sync::Arc::new(std::sync::Mutex::new(None)),
            live: crate::midi_in::LiveLane::new(),
            live_fields: std::sync::Arc::new(std::sync::Mutex::new(None)),
            note_lane: crate::midi_in::NoteLane::new(),
            note_commit_refused: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            note_target: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// ⭐ **实时车道的句柄**（工作线程用它把会话的事件交给 UI 线程；容量与口径见
    #[must_use]
    pub fn live_lane(&self) -> crate::midi_in::LiveLane {
        self.live.clone()
    }

    /// ⭐ **音符车道的句柄**（工作线程把**已配对**的音符交给 UI 线程）。
    #[must_use]
    pub fn note_lane(&self) -> crate::midi_in::NoteLane {
        self.note_lane.clone()
    }

    /// ⭐ 音符车道此刻的积压条数（⭐ 读数：限流必须**看得见**）。
    #[must_use]
    pub fn note_lane_pending(&self) -> usize {
        self.note_lane.pending()
    }

    /// ⭐ 音符车道**收不下**的累计条数（⭐ ⛔ 不静默丢）。
    #[must_use]
    pub fn note_lane_refused(&self) -> u64 {
        self.note_lane.refused()
    }

    /// ⭐ 提交被拒的累计条数（⭐ 与车道溢出分开）。
    #[must_use]
    pub fn note_commit_refused(&self) -> u64 {
        self.note_commit_refused
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// ⭐ 记下**实时腿的落点**（装配时由 UI 线程解析一次）。
    pub fn set_note_target(&self, target: Option<(yeban_model::EntityId, yeban_model::EntityId)>) {
        if let Ok(mut slot) = self.note_target.lock() {
            *slot = target;
        }
    }

    /// ⭐ 读回落点（⭐ 提交流程用；判据路径是 `None`）。
    #[must_use]
    pub fn note_target(&self) -> Option<(yeban_model::EntityId, yeban_model::EntityId)> {
        self.note_target.lock().ok().and_then(|slot| *slot)
    }

    /// ⭐ **提交已配对的实时音符** —— 实时腿在**产品路径上**的落点。
    /// T-FIX-2019395：选中空 MIDI 轨时，建片段与首个音符同一次提交
    /// （一步撤销同时撤掉）；无落点（无选中／master／音频轨且无回退）时
    /// 音符留在车道里不弹出，维持既有忽略口径。
    pub fn commit_live_notes(&self, target: &LiveNoteCommit<'_>) -> LiveNoteCommitReport {
        let mut report = LiveNoteCommitReport::default();
        if self.note_lane.pending() > 0 {
            let plan = target
                .port
                .with_project(|project| {
                    crate::midi_notes::live_destination_plan(project, target.track_hint)
                })
                .and_then(Result::ok)
                .or_else(|| {
                    target.fallback.map(|(track_id, clip_id)| {
                        crate::midi_notes::LiveDestinationPlan {
                            track_id,
                            clip_id,
                            create_ops: Vec::new(),
                        }
                    })
                });
            if let Some(plan) = plan
                && let Some(note) = self.note_lane.pop()
            {
                let mut model_note = yeban_model::MidiNote::new(
                    yeban_model::EntityId::new(),
                    note.start_tick,
                    note.pitch,
                    note.duration_ticks(),
                );
                model_note.velocity = note.velocity;
                model_note.channel = Some(note.channel);
                let created_clip = plan.creates_clip();
                let mut ops = plan.create_ops;
                ops.push(yeban_model::Op::AddNote {
                    track_id: plan.track_id,
                    clip_id: plan.clip_id,
                    note: model_note,
                });
                match target.port.commit_ops_with_origin(
                    (target.now_ms)(),
                    yeban_model::OpOrigin::MidiInput,
                    "midi live note",
                    ops,
                ) {
                    Ok(_) => {
                        report.committed = 1;
                        report.created_clip = created_clip;
                    }
                    Err(_) => {
                        report.refused = 1;
                        self.note_commit_refused
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }
        }
        report.pending = self.note_lane.pending();
        report.refused_cumulative = self
            .note_commit_refused
            .load(std::sync::atomic::Ordering::Relaxed);
        report.lane_refused_cumulative = self.note_lane.refused();
        report
    }

    /// ⭐ **发布实时车道** —— 实时腿在**产品路径上**的落点。
    pub fn publish_live(&self, host: &mut crate::engine_host::EngineHost) -> usize {
        let batch = self.live.take();
        if batch.is_empty() {
            return 0;
        }
        let accepted = host.send_engine_events(&batch);
        if accepted < batch.len() {
            self.live.push_front(&batch[accepted..]);
        }
        accepted
    }

    /// 工作线程交回实时腿的回执字段（⛔ 只有工作线程调它；`Ok` 才算"走过实时腿"）。
    pub(super) fn finish_live(&self, fields: Vec<String>) {
        if let Ok(mut slot) = self.live_fields.lock() {
            *slot = Some(fields);
        }
    }

    /// ⭐ UI 线程**取走**实时腿的回执字段（⭐ `take` ⇒ 上一次会话的读数不会串到下一次）。
    pub(super) fn take_live_fields(&self) -> Option<Vec<String>> {
        self.live_fields
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// ⭐ 是否**已有一次采集在飞**（界面的"重复触发"闸门读它）。
    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// ⭐ 槽里是否有**还没落到界面**的结果。
    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.slot.lock().is_ok_and(|slot| slot.is_some())
    }

    /// 标记"一次采集开始"（由 `midi-in` 回调在 spawn 前调用）。
    pub(super) fn begin(&self) {
        self.in_flight
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// 工作线程交回结果（⛔ 只有工作线程调它）。
    pub(super) fn finish(
        &self,
        result: Result<crate::midi_in::CapturedMessages, crate::midi_in::MidiInError>,
    ) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = Some(result);
        }
        self.in_flight
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// 记下当前工作线程（UI 线程调；随后 `wait_for_pending_midi_in` 用它 join）。
    pub(super) fn set_worker(&self, handle: std::thread::JoinHandle<()>) {
        if let Ok(mut worker) = self.worker.lock() {
            *worker = Some(handle);
        }
    }
}

impl Default for MidiInState {
    fn default() -> Self {
        Self::new()
    }
}

/// ⭐ **确定性等待**：等当前工作线程**真的结束**（join），⛔ 不用 sleep、⛔ 不用轮询。
pub fn wait_for_pending_midi_in(state: &MidiInState) -> bool {
    let handle = state
        .worker
        .lock()
        .ok()
        .and_then(|mut worker| worker.take());
    handle.is_some_and(|handle| handle.join().is_ok())
}

/// ⭐ **把已交回的结果落到界面上** —— 唯一写 `module-midi-in-status` 的地方。
pub fn apply_pending_midi_in(
    ui: &MainWindow,
    state: &MidiInState,
    port: Option<&UndoPort>,
) -> bool {
    let result = some_or_return!(
        state.slot.lock().ok().and_then(|mut slot| slot.take()),
        false
    );
    let live_fields = state.take_live_fields();
    let (receipt, ok) = match result {
        Ok(captured) => {
            let report = captured.report();
            match land_captured_notes(port, &captured) {
                Ok(landing) => {
                    let mut fields = midi_in_ok_fields(&report);
                    if let Some(mut live) = live_fields {
                        live.push(format!(
                            "live-note-commit-refused={}",
                            state.note_commit_refused()
                        ));
                        fields.extend(live);
                    }
                    match landing {
                        None => {
                            fields.push("notes=0".to_owned());
                            fields.push("landing=nothing-to-write".to_owned());
                        }
                        Some(written) => {
                            fields.push(format!("notes={}", written.notes));
                            fields.push(format!("unclosed={}", written.unclosed));
                            fields
                                .push(format!("track={}", written.track_id.to_canonical_string()));
                            fields.push("landing=written".to_owned());
                        }
                    }
                    (module_receipt("midi-in", &fields), true)
                }
                Err(error) => (
                    module_receipt(
                        "midi-in",
                        &module_error_fields(error.code(), &error.to_string()),
                    ),
                    false,
                ),
            }
        }
        Err(error) => (
            module_receipt(
                "midi-in",
                &module_error_fields(midi_in_error_code(&error), &error.to_string()),
            ),
            false,
        ),
    };
    ui.set_module_midi_in_status(receipt.clone().into());
    ui.set_module_midi_in_status_succeeded(ok);
    apply_module_receipt(ui, &receipt, ok);
    true
}

/// 成功档回执的**读数**字段（`outcome=ok` ＋ 采集侧六项）—— ⛔ 不含落地读数（调用方按分支追加）。
pub(super) fn midi_in_ok_fields(report: &crate::midi_in::MidiInReport) -> Vec<String> {
    vec![
        "outcome=ok".to_owned(),
        format!("seconds={}", report.seconds),
        format!("events={}", report.events),
        format!("unsupported={}", report.unsupported),
        format!("dropped-events={}", report.dropped_events),
        format!(
            "jitter={}",
            report.jitter.map_or_else(
                || "n=0".to_owned(),
                |reading| format!(
                    "n={}:p50={}:p99={}:max={}",
                    reading.n, reading.p50, reading.p99, reading.max
                )
            )
        ),
        format!("first={}", report.first_events.len()),
    ]
}

/// ⭐ **把一次采集真的变成谱面** —— 与 CLI `--midi-in-write-notes` 走**同一批原语**。
pub(super) fn land_captured_notes(
    port: Option<&UndoPort>,
    captured: &crate::midi_in::CapturedMessages,
) -> Result<Option<crate::midi_notes::NoteWriteReport>, MidiInLandingError> {
    let port = some_or_return!(port, Err(MidiInLandingError::NoPort));
    let Some(pairing) = port.with_project(|project| {
        crate::midi_notes::pair_notes(
            &captured.messages,
            captured.origin_us,
            crate::midi_notes::UNCLOSED_TAIL_TICKS,
            &project.tempo(),
        )
    }) else {
        let has_note_on = captured
            .messages
            .iter()
            .any(|(_, status, _, data2)| status & 0xF0 == 0x90 && *data2 > 0);
        return if has_note_on {
            Err(MidiInLandingError::NoActiveProject)
        } else {
            Ok(None)
        };
    };
    if pairing.notes.is_empty() {
        return Ok(None);
    }
    crate::midi_notes::write_notes(port, &pairing, None, now_ms())
        .map(Some)
        .map_err(MidiInLandingError::Notes)
}

/// ⭐ 落地失败的**三种**原因（稳定码由 [`Self::code`] 给出，⛔ 不用 `Display` 原文当判别式）。
#[derive(Debug)]
pub(super) enum MidiInLandingError {
    /// 这一次装配没有撤销端口 ⇒ 谱面那一半**结构上**做不了（与 `import-midi` **同码**）。
    NoPort,
    /// 端口在、但控制面已经把工程关了 ⇒ 这一刻**没有**可写的工程。
    NoActiveProject,
    /// 有音符，但写不进工程（没有目标音轨 / 摆放，或提交被撤销端口拒绝）。
    Notes(crate::midi_notes::MidiNoteError),
}

impl MidiInLandingError {
    /// 回执里的稳定错误码。
    pub(super) fn code(&self) -> &'static str {
        match self {
            Self::NoPort => "no-undo-port",
            Self::NoActiveProject => NO_ACTIVE_PROJECT_CODE,
            Self::Notes(_) => "midi-notes",
        }
    }
}

impl core::fmt::Display for MidiInLandingError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoPort => write!(
                formatter,
                "这一次装配没有撤销端口 ⇒ 采到的音符写不进工程（与 `import-midi` 同一道门：\
                 ⛔ 不静默用一个临时会话把编辑吞掉）"
            ),
            Self::NoActiveProject => write!(
                formatter,
                "采到音符之后当前工程被控制面关闭了（`yeban_close_project`）⇒ \
                 这一批音符没有落点（⛔ 不静默丢弃，也不另建一个临时工程接住它们）"
            ),
            Self::Notes(error) => write!(formatter, "{error}"),
        }
    }
}

/// ⭐ **稳定错误码**：把 [`crate::midi_in::MidiInError`] 的六个变体映成一个可断言的码。
pub(super) fn midi_in_error_code(error: &crate::midi_in::MidiInError) -> &'static str {
    use crate::midi_in::MidiInError;
    match error {
        MidiInError::FeatureDisabled => "feature-disabled",
        MidiInError::InvalidSeconds { .. } => "midi-invalid-seconds",
        MidiInError::PortNotFound { .. } => "midi-port-not-found",
        MidiInError::AmbiguousPort { .. } => "midi-ambiguous-port",
        MidiInError::HostUnavailable(_) => "midi-host-unavailable",
        MidiInError::ConnectFailed { .. } => "midi-connect-failed",
    }
}

/// `Action` 是否有**可作用的实现** —— 宿主对此的**唯一**陈述。
#[must_use]
pub fn action_has_implementation(_action: Action) -> bool {
    true
}

/// 逻辑键解析出的 [`Action`] → 界面行为的**唯一**落点。
pub struct EngineCommandContext<'a> {
    /// 引擎宿主（换代与恢复走带都经它）。
    pub host: &'a mut EngineHost,
    /// **当前工程**（没有权威会话时，动作要基于它算"下一个值"）。
    pub project: &'a YebanProjectV1,
    /// ⭐ **节拍器开关的运行态镜面**（界面路径注入；`None` ⇒ 退回落文档字段）。
    pub metronome_on: Option<bool>,
}

/// ⭐ **"要动引擎"的动作的落点**（⭐ **不依赖界面** ⇒ 判据可无窗口地测它）。
pub fn apply_engine_command(context: &mut EngineCommandContext<'_>, action: Action) -> bool {
    match action {
        Action::ToggleMetronome => {
            let current = context
                .metronome_on
                .unwrap_or(context.project.transport.metronome_enabled);
            crate::metronome::set_enabled(context.host, context.project, !current).is_ok()
        }
        _ => false,
    }
}

/// ⭐ **判据用的落点入口**（`pub(crate)` ⇒ ⛔ 不进公共 API、⛔ 不需要文档）。
#[allow(dead_code)]
pub(crate) fn apply_action_for_criteria(
    engine: &mut EngineHost,
    project: &YebanProjectV1,
    action: Action,
) -> bool {
    let mut context = EngineCommandContext {
        host: engine,
        project,
        metronome_on: None,
    };
    apply_engine_command(&mut context, action)
}

/// ⭐ **T-FIX-754**：预备拍档位的“下一个值”，三段循环 0 → 1 → 2 → 0（2 的下一档回到 0）
pub fn next_count_in_bars(current: u8) -> u8 {
    match current {
        0 => 1,
        1 => 2,
        _ => 0,
    }
}

pub(super) fn launch_quantization_index(value: LaunchQuantization) -> i32 {
    match value {
        LaunchQuantization::Off => 0,
        LaunchQuantization::Bar => 1,
        LaunchQuantization::TwoBars => 2,
        LaunchQuantization::FourBars => 3,
        LaunchQuantization::EightBars => 4,
        LaunchQuantization::HalfBeat => 5,
        LaunchQuantization::QuarterBeat => 6,
        LaunchQuantization::EighthBeat => 7,
        LaunchQuantization::SixteenthBeat => 8,
    }
}

pub(super) fn launch_quantization_from_index(index: i32) -> Option<LaunchQuantization> {
    use LaunchQuantization::*;
    [
        Off,
        Bar,
        TwoBars,
        FourBars,
        EightBars,
        HalfBeat,
        QuarterBeat,
        EighthBeat,
        SixteenthBeat,
    ]
    .get(usize::try_from(index).ok()?)
    .copied()
}

/// ⭐ **`TransportConfig` 文档级提交的唯一落点**（`D-UI-23` 开的道，`D-UI-29` 让节拍器也走它）。
pub(super) fn commit_transport_config(
    ui: &MainWindow,
    port: &UndoPort,
    message: &str,
    old_config: yeban_model::TransportConfig,
    new_config: yeban_model::TransportConfig,
) -> bool {
    let op = yeban_model::Op::SetTransportConfig {
        old_config,
        new_config,
    };
    if port.commit_ops(now_ms(), message, vec![op]).is_err() {
        report_rejected(ui, "走带设置");
        refresh_undo_window(ui, port, true);
        return false;
    }
    refresh_undo_window(ui, port, true);
    true
}

/// 换工程时循环开关的落位口径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CycleSwitch {
    /// 换工程／首次投影：区间与开关都按工程保存值恢复
    /// （T-FIX-2020705；旧工程无 `cycle_enabled` 字段 ⇒ 缺省关）。
    RestoreSaved,
    /// 同工程刷新（撤销重放、动作同步）：沿用用户当前开关。
    KeepCurrent,
}

/// 工程里的循环区间写坏时的告警原文。
pub(super) const CYCLE_SPAN_REJECTED_NOTICE: &str =
    "工程里的循环区间无效（终点须晚于起点、两端齐全）⇒ 本次未恢复，请重设区间";

/// 从文档读出的循环区间该不该恢复：`Ok(None)` = 未设；`Err` = 写坏。
pub(super) fn cycle_span_from_transport(
    transport: &yeban_model::TransportConfig,
) -> Result<Option<(u64, u64)>, &'static str> {
    match (transport.cycle_start_tick, transport.cycle_end_tick) {
        (None, None) => Ok(None),
        (Some(start), Some(end)) if end > start => Ok(Some((start, end))),
        _ => Err(CYCLE_SPAN_REJECTED_NOTICE),
    }
}

/// 工程里的打点区间写坏时的告警原文。
pub(super) const PUNCH_SPAN_REJECTED_NOTICE: &str = "工程里的打点区间无效（须 IN、OUT 两端齐全且 OUT 晚于 IN）⇒ 本次未恢复，请重设或清除 Punch 打点";

/// 从文档读出的打点投影到界面的值：`Ok((in, out))` = 可投影（含只设 IN 的合法半态）；
/// `Err` = 写坏（只设 OUT 或 IN 不早于 OUT）。
pub(super) fn punch_view_from_transport(
    transport: &yeban_model::TransportConfig,
) -> Result<(Option<u64>, Option<u64>), &'static str> {
    match (transport.punch_in_tick, transport.punch_out_tick) {
        (None, None) => Ok((None, None)),
        // 只设 IN 是界面允许的中间态：起点门控仍生效，落盘不裁剪/不替换。
        (Some(in_tick), None) => Ok((Some(in_tick), None)),
        (Some(in_tick), Some(out_tick)) if out_tick > in_tick => {
            Ok((Some(in_tick), Some(out_tick)))
        }
        _ => Err(PUNCH_SPAN_REJECTED_NOTICE),
    }
}

/// 清成「未设区间」的界面态（读数显示 `—`）。
fn clear_cycle_view(ui: &MainWindow) {
    ui.set_cycle_start_ticks(0);
    ui.set_cycle_end_ticks(0);
    ui.set_cycle_enabled(false);
    ui.set_is_looping(false);
    ui.set_cycle_range_readout("—".into());
    ui.set_cycle_range_readout_width(48.0);
}

/// 把文档里的循环区间投影到界面（起点/终点/读数/读数宽一次完成）。
fn show_cycle_span(
    ui: &MainWindow,
    start: u64,
    end: u64,
    switch: CycleSwitch,
    saved_enabled: bool,
) {
    ui.set_cycle_start_ticks(tick_to_i32_saturating(start));
    ui.set_cycle_end_ticks(tick_to_i32_saturating(end));
    if switch == CycleSwitch::RestoreSaved {
        ui.set_cycle_enabled(saved_enabled);
        ui.set_is_looping(saved_enabled);
    }
    let readout = format!("{start} - {end}");
    ui.set_cycle_range_readout_width(devices_transport::cycle_range_readout_width(&readout));
    ui.set_cycle_range_readout(readout.into());
}

thread_local! {
    /// 同一条坏区间只告警一次（刷新会反复走这条同步）。
    static LAST_BAD_CYCLE: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
    /// 同一条坏打点只告警一次（刷新会反复走这条同步）。
    static LAST_BAD_PUNCH: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// 走带区间（punch 打点 + 循环区间）**唯一的**文档→界面同步落点。
///
/// 打开工程、撤销重放、动作同步都走这里：打点与循环区间各只有一份同步代码，
/// 不允许为其中一半另抄一份。
pub fn sync_transport_range_views(
    ui: &MainWindow,
    transport: yeban_model::TransportConfig,
    switch: CycleSwitch,
) {
    match punch_view_from_transport(&transport) {
        Ok((in_tick, out_tick)) => {
            ui.set_punch_in_ticks(in_tick.map_or(-1, tick_to_i32_saturating));
            ui.set_punch_out_ticks(out_tick.map_or(-1, tick_to_i32_saturating));
        }
        Err(notice) => {
            ui.set_punch_in_ticks(-1);
            ui.set_punch_out_ticks(-1);
            let key = (
                transport.punch_in_tick.unwrap_or(u64::MAX),
                transport.punch_out_tick.unwrap_or(u64::MAX),
            );
            let first_sighting = LAST_BAD_PUNCH.with(|cell| {
                if cell.get() == Some(key) {
                    false
                } else {
                    cell.set(Some(key));
                    true
                }
            });
            if first_sighting {
                report_notice(ui, notice, true);
            }
        }
    }
    match cycle_span_from_transport(&transport) {
        Ok(Some((start, end))) => show_cycle_span(ui, start, end, switch, transport.cycle_enabled),
        Ok(None) => clear_cycle_view(ui),
        Err(notice) => {
            clear_cycle_view(ui);
            let key = (
                transport.cycle_start_tick.unwrap_or(u64::MAX),
                transport.cycle_end_tick.unwrap_or(u64::MAX),
            );
            let first_sighting = LAST_BAD_CYCLE.with(|cell| {
                if cell.get() == Some(key) {
                    false
                } else {
                    cell.set(Some(key));
                    true
                }
            });
            if first_sighting {
                report_notice(ui, notice, true);
            }
        }
    }
}

/// T-FIX-2020535: placement cue 行在 marker-list 中的 id 前缀。cue 不是
/// PlaybackMarker：位置由 placement 决定、不可拖动，跳转目标是 placement
/// start_tick；前缀让 jump/moved 回调能区分两类行。
pub(super) const PLACEMENT_CUE_LIST_ID_PREFIX: &str = "cue:";

/// T-FIX-2020659: 标记/片段 cue 列表行的用户可读位置（小节.拍.拍内 tick），
/// 与走带时间码同源；网格每次刷新只构造一次，畸形拍号图才退化为原始 tick。
struct MarkerPositionFormatter {
    bar_grid: Option<yeban_model::BarGrid>,
    timecode_grid: Option<crate::bridge::TimecodeGrid>,
}

impl MarkerPositionFormatter {
    fn for_project(project: &YebanProjectV1) -> Self {
        Self {
            bar_grid: yeban_model::BarGrid::new(
                project.time_signature,
                &project.time_signature_map,
            ),
            timecode_grid: crate::bridge::TimecodeGrid::from_time_signature(
                project.time_signature.numerator,
                project.time_signature.denominator,
            ),
        }
    }

    fn text(&self, tick: u64) -> String {
        match (self.timecode_grid, self.bar_grid.as_ref()) {
            (Some(grid), bar_grid) => grid.timecode_at_with_grid(tick, bar_grid),
            (None, Some(bar_grid)) => bar_grid.timecode_at(tick),
            (None, None) => format!("tick {tick}"),
        }
    }
}

/// T-FIX-2006457: project markers -> jump-list rows (pure function, unit-tested).
pub(super) fn markers_to_list_items(
    markers: &[yeban_model::PlaybackMarker],
    project: &YebanProjectV1,
) -> Vec<MarkerListItem> {
    if markers.is_empty() {
        return Vec::new();
    }
    let positions = MarkerPositionFormatter::for_project(project);
    markers
        .iter()
        .map(|marker| {
            let raw_label = marker.label.trim();
            let label = if raw_label.is_empty() {
                crate::tr!("未命名标记")
            } else {
                raw_label.to_owned()
            };
            let position = positions.text(marker.tick);
            let display = crate::trf!("{} · {} · {} tick", label, position, marker.tick);
            MarkerListItem {
                id: marker.id.to_canonical_string().into(),
                label: marker.label.clone().into(),
                tick: tick_to_i32_saturating(marker.tick),
                display: display.into(),
                is_cue: false,
                stack_index: 0,
                stack_rows: 1,
            }
        })
        .collect()
}

/// placement cue 的展示标题（编号/名称拼合，全空为空串），列表与删除回执共用。
pub(super) fn placement_cue_title(cue: &yeban_model::PlacementCue) -> String {
    let number = cue.number.trim();
    let name = cue.name.trim();
    match (number.is_empty(), name.is_empty()) {
        (false, false) => format!("{number} {name}"),
        (false, true) => number.to_owned(),
        (true, false) => name.to_owned(),
        (true, true) => String::new(),
    }
}

/// T-FIX-2020535: placement cue -> jump-list rows。孤儿 cue（placement 已删）
/// 无 tick 可跳，与 cue-sheet 排除口径一致，不入列。
pub(super) fn placement_cues_to_list_items(project: &YebanProjectV1) -> Vec<MarkerListItem> {
    if project.placement_cues.is_empty() {
        return Vec::new();
    }
    let positions = MarkerPositionFormatter::for_project(project);
    let mut rows: Vec<(u64, String, MarkerListItem)> = Vec::new();
    for (placement_id, cue) in &project.placement_cues {
        let Some((track, placement)) = project.tracks.values().find_map(|track| {
            track
                .clips
                .get(placement_id)
                .map(|placement| (track, placement))
        }) else {
            continue;
        };
        let title = placement_cue_title(cue);
        let number = cue.number.trim();
        let name = cue.name.trim();
        let position = positions.text(placement.start_tick);
        let display = if title.is_empty() {
            crate::trf!(
                "Cue · {} · {} · {} tick",
                track.name,
                position,
                placement.start_tick
            )
        } else {
            crate::trf!(
                "Cue {} · {} · {} · {} tick",
                title,
                track.name,
                position,
                placement.start_tick
            )
        };
        let chip_label = if !number.is_empty() {
            number.to_owned()
        } else if !name.is_empty() {
            name.to_owned()
        } else {
            crate::tr!("Cue")
        };
        rows.push((
            placement.start_tick,
            display.clone(),
            MarkerListItem {
                id: format!(
                    "{PLACEMENT_CUE_LIST_ID_PREFIX}{}",
                    placement_id.to_canonical_string()
                )
                .into(),
                label: chip_label.into(),
                tick: tick_to_i32_saturating(placement.start_tick),
                display: display.into(),
                is_cue: true,
                stack_index: 0,
                stack_rows: 1,
            },
        ));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    rows.into_iter().map(|(_, _, item)| item).collect()
}

/// T-FIX-2020535: Marker list / 时间线数据源：playback marker 与 placement
/// cue 合并按 tick 排序（同 tick 时 marker 在前），GUI 不再静默隐藏 cue。
pub(crate) fn marker_list_items_for_project(project: &YebanProjectV1) -> Vec<MarkerListItem> {
    if project.markers.is_empty() && project.placement_cues.is_empty() {
        return Vec::new();
    }
    let mut items = markers_to_list_items(&project.markers, project);
    items.extend(placement_cues_to_list_items(project));
    items.sort_by(|a, b| {
        a.tick
            .cmp(&b.tick)
            .then_with(|| a.is_cue.cmp(&b.is_cue))
            .then_with(|| a.display.as_str().cmp(b.display.as_str()))
    });
    assign_marker_stack_rows(&mut items);
    items
}

/// T-FIX-2020936：同 tick 的标记/ cue 依次占独立行，并把全局最大行数透传给
/// UI（每条均带同一个 `stack_rows`），使标尺标牌区能按需增高且每条都可独立点击。
pub(super) fn assign_marker_stack_rows(items: &mut [MarkerListItem]) {
    let mut max_rows = 1usize;
    let mut start = 0usize;
    while start < items.len() {
        let tick = items[start].tick;
        let mut end = start + 1;
        while end < items.len() && items[end].tick == tick {
            end += 1;
        }
        max_rows = max_rows.max(end - start);
        for (row, item) in items[start..end].iter_mut().enumerate() {
            item.stack_index = i32::try_from(row).unwrap_or(i32::MAX);
        }
        start = end;
    }
    let max_rows = i32::try_from(max_rows).unwrap_or(i32::MAX);
    for item in items {
        item.stack_rows = max_rows;
    }
}

/// T-FIX-2020535: cue 行 id -> placement start_tick（跳转目标）。
pub(super) fn placement_cue_jump_tick(project: &YebanProjectV1, list_id: &str) -> Option<u64> {
    let placement_id = list_id
        .strip_prefix(PLACEMENT_CUE_LIST_ID_PREFIX)?
        .parse::<EntityId>()
        .ok()?;
    if !project.placement_cues.contains_key(&placement_id) {
        return None;
    }
    project
        .tracks
        .values()
        .find_map(|track| track.clips.get(&placement_id))
        .map(|placement| placement.start_tick)
}

/// T-FIX-2020997: 选中的 placement cue 行 -> 仅清除该摆放 cue 的 op 与展示标签。
/// 只改 `placement_cues`，轨道/摆放/片段池均不触碰；cue 或宿主摆放缺失返回 None。
pub(super) fn placement_cue_delete_target(
    project: &YebanProjectV1,
    list_id: &str,
) -> Option<(yeban_model::Op, String)> {
    let placement_id = list_id
        .strip_prefix(PLACEMENT_CUE_LIST_ID_PREFIX)?
        .parse::<EntityId>()
        .ok()?;
    let cue = project.placement_cues.get(&placement_id)?;
    let (track_id, track) = project
        .tracks
        .iter()
        .find(|(_, track)| track.clips.contains_key(&placement_id))?;
    let title = placement_cue_title(cue);
    let label = if title.is_empty() {
        track.name.clone()
    } else {
        format!("{title} · {}", track.name)
    };
    let op = yeban_model::Op::SetClipPlacementCue {
        track_id: *track_id,
        placement_id,
        old_cue: Some(cue.clone()),
        new_cue: None,
    };
    Some((op, label))
}

pub(super) fn clear_selected_placement_cue(ui: &MainWindow) {
    if !ui.get_selected_marker_cue_id().is_empty() {
        ui.set_selected_marker_cue_id("".into());
    }
}

/// 标记列表单击 placement cue 行：建立 cue 选中态（UI 高亮）并回执选中对象。
pub(super) fn select_placement_cue(
    ui: &MainWindow,
    project: &YebanProjectV1,
    list_id: &str,
) -> Option<String> {
    let (_, label) = placement_cue_delete_target(project, list_id)?;
    ui.set_selected_marker_cue_id(list_id.into());
    Some(label)
}

/// Delete 落到已选中的 placement cue：仅删除该 cue（保留轨道与片段，一步撤销）；
/// 若 cue 已消失则响亮提示并吞掉本次 Delete，绝不回落到删轨/删片段。
pub(super) fn delete_selected_placement_cue(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    list_id: &str,
) -> bool {
    let planned = port.with_project(|project| placement_cue_delete_target(project, list_id));
    let Some(planned) = planned else {
        return false;
    };
    let Some((op, label)) = planned else {
        clear_selected_placement_cue(ui);
        report_notice(
            ui,
            "Delete 未执行：选中的 placement cue 已不存在（轨道与片段保持不变）。",
            true,
        );
        return true;
    };
    if port
        .commit_ops(now_ms(), "delete placement cue", vec![op])
        .is_err()
    {
        report_rejected(ui, "删除 placement cue");
        return false;
    }
    clear_selected_placement_cue(ui);
    refresh_undo_window(ui, port, true);
    report_notice(
        ui,
        &format!("已删除 placement cue「{label}」（轨道与片段保留，Ctrl+Z 可撤销）"),
        false,
    );
    true
}

/// T-FIX-2020535: 上一个/下一个跳转目标：playback marker 与 placement cue
/// 的 tick 一并参与，与 Marker list 所见一致。
pub(super) fn marker_or_cue_jump_tick(
    project: &YebanProjectV1,
    from_tick: u64,
    forward: bool,
) -> Option<u64> {
    let marker_tick = if forward {
        project.marker_after(from_tick).map(|marker| marker.tick)
    } else {
        project.marker_before(from_tick).map(|marker| marker.tick)
    };
    let cue_tick = project
        .placement_cues
        .keys()
        .filter_map(|placement_id| {
            project
                .tracks
                .values()
                .find_map(|track| track.clips.get(placement_id))
                .map(|placement| placement.start_tick)
        })
        .filter(|tick| {
            if forward {
                *tick > from_tick
            } else {
                *tick < from_tick
            }
        })
        .min_by(|a, b| if forward { a.cmp(b) } else { b.cmp(a) });
    match (marker_tick, cue_tick) {
        (Some(marker), Some(cue)) => Some(if forward {
            marker.min(cue)
        } else {
            marker.max(cue)
        }),
        (Some(marker), None) => Some(marker),
        (None, Some(cue)) => Some(cue),
        (None, None) => None,
    }
}

/// T-FIX-2006665: 删除目标只认播放头 tick **精确相等**的标记。
pub(super) fn marker_target_for_delete(
    markers: &[yeban_model::PlaybackMarker],
    playhead_tick: u64,
) -> Option<&yeban_model::PlaybackMarker> {
    markers.iter().find(|marker| marker.tick == playhead_tick)
}

/// T-FIX-2006457: project the live project's marker set into the transport
pub(crate) fn write_marker_list(ui: &MainWindow, next: &[MarkerListItem]) {
    write_slice_if_changed(ui.get_marker_list(), next, |model| {
        ui.set_marker_list(model);
    });
}

pub(super) fn refresh_marker_list(ui: &MainWindow, port: &UndoPort) {
    let next: Vec<MarkerListItem> = port
        .with_project(marker_list_items_for_project)
        .unwrap_or_default();
    write_marker_list(ui, &next);
}

#[derive(Clone, Copy)]
pub(super) enum PunchEdit {
    SetIn,
    SetOut,
    Clear,
}

pub(super) fn edit_punch_markers(ui: &MainWindow, port: &UndoPort, edit: PunchEdit) {
    let Some(old) = port.with_project(|project| project.transport) else {
        report_punch_rejection(ui, PunchRejection::NoProject);
        return;
    };
    if ui.get_recording() || ui.get_is_recording() {
        report_punch_rejection(ui, PunchRejection::Recording);
        return;
    }
    let mut new = old;
    let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or_default();
    let label = match edit {
        PunchEdit::SetIn => {
            if old.punch_out_tick.is_some_and(|out| tick >= out) {
                report_punch_rejection(ui, PunchRejection::InAfterOut);
                return;
            }
            new.punch_in_tick = Some(tick);
            "set punch in"
        }
        PunchEdit::SetOut => {
            let Some(start) = old.punch_in_tick else {
                report_punch_rejection(ui, PunchRejection::MissingIn);
                return;
            };
            if tick <= start {
                report_punch_rejection(ui, PunchRejection::OutBeforeIn);
                return;
            }
            new.punch_out_tick = Some(tick);
            "set punch out"
        }
        PunchEdit::Clear => {
            new.punch_in_tick = None;
            new.punch_out_tick = None;
            "clear punch markers"
        }
    };
    if new != old {
        commit_transport_config(ui, port, label, old, new);
    }
}

/// Punch 打点被拒的五种情形（T-FIX-2005668 / 审计 254 F4 等）：闭集枚举，
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PunchRejection {
    /// 没有活跃工程。
    NoProject,
    /// 录音进行中。
    Recording,
    /// Punch-in 晚于（或等于）已有的 Punch-out。
    InAfterOut,
    /// 还没有 Punch-in 就先设 Punch-out。
    MissingIn,
    /// Punch-out 早于（或等于）已有的 Punch-in。
    OutBeforeIn,
}

impl PunchRejection {
    /// 按当前语言取文案（中文项是源语言原文，⛔ 不是第二份手抄）。
    pub(super) fn text_in(self, lang: crate::cli::Language) -> &'static str {
        let index = crate::cli::Language::ALL
            .iter()
            .position(|candidate| *candidate == lang)
            .unwrap_or(0);
        match self {
            Self::NoProject => NO_PROJECT_IN[index],
            Self::Recording => RECORDING_IN[index],
            Self::InAfterOut => IN_AFTER_OUT_IN[index],
            Self::MissingIn => MISSING_IN_IN[index],
            Self::OutBeforeIn => OUT_BEFORE_IN_IN[index],
        }
    }
}

/// 见 [`PunchRejection`]。
pub(super) const NO_PROJECT_IN: [&str; 9] = [
    "没有活跃工程，无法设置 Punch 打点",
    "no active project, cannot set Punch markers",
    "aucun projet actif, impossible de définir les repères Punch",
    "no hay proyecto activo, no se pueden definir las marcas Punch",
    "nenhum projeto ativo, não é possível definir as marcas Punch",
    "アクティブなプロジェクトがありません。Punch マーカーを設定できません",
    "활성 프로젝트가 없어 Punch 마커를 설정할 수 없습니다",
    "нет активного проекта, нельзя задать метки Punch",
    "kein aktives Projekt, Punch-Marker kann nicht gesetzt werden",
];
/// 见 [`PunchRejection`]。
pub(super) const RECORDING_IN: [&str; 9] = [
    "录音进行中，不能更改 Punch 打点",
    "recording in progress, cannot change Punch markers",
    "enregistrement en cours, impossible de modifier les repères Punch",
    "grabación en curso, no se pueden cambiar las marcas Punch",
    "gravação em andamento, não é possível alterar as marcas Punch",
    "録音中は Punch マーカーを変更できません",
    "녹음 중에는 Punch 마커를 변경할 수 없습니다",
    "идёт запись, нельзя изменить метки Punch",
    "Aufnahme läuft, Punch-Marker kann nicht geändert werden",
];
/// 见 [`PunchRejection`]。
pub(super) const IN_AFTER_OUT_IN: [&str; 9] = [
    "Punch-in 必须早于 Punch-out",
    "Punch-in must be earlier than Punch-out",
    "Punch-in doit être antérieur à Punch-out",
    "Punch-in debe ser anterior a Punch-out",
    "Punch-in deve ser anterior a Punch-out",
    "Punch-in は Punch-out より前にする必要があります",
    "Punch-in은 Punch-out보다 앞서야 합니다",
    "Punch-in должен быть раньше Punch-out",
    "Punch-in muss vor Punch-out liegen",
];
/// 见 [`PunchRejection`]。
pub(super) const MISSING_IN_IN: [&str; 9] = [
    "请先设置 Punch-in",
    "set Punch-in first",
    "définissez d'abord Punch-in",
    "defina Punch-in primero",
    "defina Punch-in primeiro",
    "先に Punch-in を設定してください",
    "먼저 Punch-in을 설정하세요",
    "сначала задайте Punch-in",
    "zuerst Punch-in setzen",
];
/// 见 [`PunchRejection`]。
pub(super) const OUT_BEFORE_IN_IN: [&str; 9] = [
    "Punch-out 必须晚于 Punch-in",
    "Punch-out must be later than Punch-in",
    "Punch-out doit être postérieur à Punch-in",
    "Punch-out debe ser posterior a Punch-in",
    "Punch-out deve ser posterior a Punch-in",
    "Punch-out は Punch-in より後にする必要があります",
    "Punch-out은 Punch-in보다 뒤여야 합니다",
    "Punch-out должен быть позже Punch-in",
    "Punch-out muss nach Punch-in liegen",
];

pub(super) fn report_punch_rejection(ui: &MainWindow, rejection: PunchRejection) {
    let message = rejection.text_in(current_language());
    ui.set_status_selection(message.into());
    crate::toast::notify(ui, message, true);
    ui.set_show_floating_toast(true);
}

/// 统一浏览器：真开/真关，并把键盘焦点还给画布层（T-FIX-2015964）。
/// 打开时不再把焦点留在搜索框；关闭后同键可再次打开，Esc 也能走同一条路径。
pub(super) fn toggle_browser(ui: &MainWindow) -> bool {
    let browser_focused = ui.get_show_left_inspector() && ui.get_left_panel_tab() == "browser";
    if browser_focused {
        ui.set_show_left_inspector(false);
    } else {
        if !ui.get_show_left_inspector() {
            ui.set_show_left_inspector(true);
        }
        ui.set_left_panel_tab("browser".into());
    }
    ui.invoke_zone_toggle("inspector".into());
    ui.invoke_focus_shortcut_layer();
    true
}

/// T-FIX-2019564 P6：卷帘工具激活的**唯一**落点——数字键、铅笔按钮与
/// B 切换共用：高亮状态与文字回执同拍更新，激活不再无声无息。
pub(super) fn activate_roll_tool(ui: &MainWindow, digit: u8) {
    cancel_note_drag(ui);
    cancel_velocity_drag(ui);
    ui.set_active_tool(i32::from(digit));
    ui.set_active_tool_name(tool_name_for_digit(digit).into());
    let hint = match digit {
        2 => crate::tr!("铅笔工具：单击网格落音"),
        3 => crate::tr!("剪刀工具：单击音符切分"),
        4 => crate::tr!("力度工具：拖动力度柱调整力度"),
        5 => crate::tr!("橡皮工具：单击音符删除"),
        _ => crate::tr!("选择工具：单击选中音符，双击空白落音"),
    };
    ui.set_roll_edit_status(hint.into());
}

pub(super) fn apply_action(
    ui: &MainWindow,
    undo: Option<&Rc<UndoPort>>,
    context: Option<&mut EngineCommandContext<'_>>,
    action: Action,
) -> bool {
    // T-FIX-2015988：Action 执行入口的 RAII 计时。主线程长任务此前只有心跳样本，
    // 68 ms 级长任务无法归属到具体操作；此后每次动作都留一条 `main_task` 样本。
    let _action_scope = crate::ui_timing::TimingScope::new(action.timing_name());
    if !action_has_implementation(action) {
        return false;
    }
    match action {
        Action::ToggleMetronome => {
            if let Some(port) = undo {
                let Some(old_config) = port.with_project(|project| project.transport) else {
                    eprintln!("[yeban-app] 节拍器拨动没有可投影的工程: 权威会话此刻没有活跃工程");
                    return false;
                };
                let mut new_config = old_config;
                new_config.metronome_enabled = !old_config.metronome_enabled;
                let committed =
                    commit_transport_config(ui, port, "toggle metronome", old_config, new_config);
                if committed {
                    ui.set_metronome_on(new_config.metronome_enabled);
                }
                return committed;
            }
            let context = some_or_return!(context, false);
            let current = ui.get_metronome_on();
            context.metronome_on = Some(current);
            let applied = apply_engine_command(context, action);
            if applied {
                ui.set_metronome_on(!current);
            }
            applied
        }
        Action::ToggleCountIn => {
            let port = some_or_return!(undo, false);
            let Some(old_config) = port.with_project(|project| project.transport) else {
                eprintln!("[yeban-app] 预备拍拨动没有可投影的工程: 权威会话此刻没有活跃工程");
                return false;
            };
            let mut new_config = old_config;
            new_config.count_in_bars = next_count_in_bars(old_config.count_in_bars);
            let committed =
                commit_transport_config(ui, port, "toggle count-in", old_config, new_config);
            if committed {
                ui.set_count_in_bars(i32::from(new_config.count_in_bars));
            }
            committed
        }
        Action::SelectTool(tool) => {
            if let Some(port) = undo {
                port.perform(UiAction::SelectTool(tool));
            }
            activate_roll_tool(ui, tool.digit());
            true
        }
        Action::TogglePencilTool => {
            let pencil = i32::from(PENCIL_TOOL_DIGIT);
            let next = if ui.get_active_tool() == pencil {
                i32::from(crate::input::Tool::Select.digit())
            } else {
                pencil
            };
            activate_roll_tool(ui, next as u8);
            true
        }
        Action::Cancel => {
            // T-FIX-2021000：自动化点拖动在手时 Esc 先取消当前手势（保持原值、不置脏、
            // 响亮披露已取消），不被关闭面板/浏览器的既有分支抢先吞掉。
            if cancel_automation_point_drag(ui) {
                return true;
            }
            if ui.get_recovery_prompt_open() {
                ui.set_recovery_prompt_open(false);
                return true;
            }
            if let Some(port) = undo
                && port.undo_tree_open()
            {
                port.perform(UiAction::CloseUndoTree);
                refresh_undo_window(ui, port, false);
                return true;
            }
            if ui.get_export_wav_open() {
                ui.invoke_close_export_wav();
                return true;
            }
            if close_dialog_on_cancel(ui) {
                return true;
            }
            if ui.get_song_overview_fullscreen() {
                ui.invoke_song_overview_toggle_fullscreen();
                return true;
            }
            if ui.get_ai_drawer_open() {
                ui.invoke_toggle_ai_drawer();
                return true;
            }
            if ui.get_macro_panel_open() {
                ui.set_macro_panel_open(false);
                return true;
            }
            if ui.get_arrangement_clip_context_open() {
                ui.set_arrangement_clip_context_open(false);
                ui.invoke_focus_shortcut_layer();
                return true;
            }
            if !ui.get_arrangement_local_menu().is_empty() {
                ui.set_arrangement_local_menu("".into());
                ui.invoke_focus_shortcut_layer();
                return true;
            }
            if ui.get_dock_instrument_menu_open() {
                // 轻量弹出菜单优先于浏览器面板收起（T-FIX-2016187）：
                // 否则 Esc 被浏览器出口吞掉，菜单关不掉。
                ui.set_dock_instrument_menu_open(false);
                return true;
            }
            if ui.get_show_left_inspector() && ui.get_left_panel_tab() == "browser" {
                // Esc 是浏览器唯一不依赖修饰键的出口：先收起面板、再把键盘交还画布。
                toggle_browser(ui);
                return true;
            }
            let height = cancel_track_height_drag(ui, undo);
            let mixer = ui.invoke_mixer_cancel_gesture();
            let note = cancel_note_drag(ui);
            let velocity = cancel_velocity_drag(ui);
            let clip = cancel_clip_drag(ui);
            let clip_trim = cancel_clip_trim(ui);
            let clip_fade = cancel_clip_fade_drag(ui);
            let reorder = cancel_track_reorder(ui);
            height || mixer || note || velocity || clip || clip_trim || clip_fade || reorder
        }
        Action::ToggleView => {
            ui.set_arrangement_view(!ui.get_arrangement_view());
            true
        }
        Action::ShowView(View::Session) => {
            ui.set_arrangement_view(false);
            ui.invoke_focus_shortcut_layer();
            true
        }
        Action::ShowView(View::Arrangement) => {
            ui.set_arrangement_view(true);
            ui.invoke_focus_shortcut_layer();
            true
        }
        Action::SelectConsoleTab { index } => {
            ui.set_show_lower_dock(true);
            ui.set_console_tab(i32::from(index));
            true
        }
        Action::FocusSidebarSearch => {
            if !ui.get_show_left_inspector() {
                ui.set_show_left_inspector(true);
            }
            ui.invoke_focus_sidebar_search();
            ui.get_sidebar_search_focused()
        }
        Action::ToggleConsoleMaximize => {
            ui.set_console_maximized(!ui.get_console_maximized());
            true
        }
        Action::ToggleAiDrawer => {
            ui.invoke_toggle_ai_drawer();
            true
        }
        Action::SelectTrackBy(direction) => {
            let track_ids = read_strings(&ui.get_track_ids());
            match i32::try_from(track_ids.len()) {
                Ok(count) if count > 0 => {
                    let current = selected_track_id(ui);
                    let index = current
                        .as_deref()
                        .and_then(|id| track_ids.iter().position(|candidate| candidate == id))
                        .and_then(|position| i32::try_from(position).ok());
                    let target = match index {
                        Some(index) => (index + i32::from(direction)).clamp(0, count - 1),
                        None => 0,
                    };
                    ui.invoke_track_select(target);
                    true
                }
                _ => false,
            }
        }
        Action::MoveSelectedTrackBy(direction) => {
            let port = some_or_return!(undo, false);
            let selected = some_or_return!(selected_track_id(ui), false);
            commit_move_track_by_id(ui, port, &selected, i32::from(direction))
        }
        Action::GoToBeginning => {
            let was_playing = ui.get_playing();
            ui.invoke_stop();
            if was_playing {
                ui.invoke_toggle_play();
            }
            true
        }
        Action::PlayPause | Action::ResumeFromCursor => {
            ui.invoke_toggle_play();
            true
        }
        Action::Undo | Action::Redo | Action::OpenTimeMachine => {
            let port = some_or_return!(undo, false);
            let ui_action = some_or_return!(crate::undo::dispatch_key(action), false);
            let outcome = port.perform(ui_action);
            if matches!(outcome, ActionOutcome::Refused { .. }) {
                announce_empty_undo_shortcut(ui, action, port);
            }
            if matches!(action, Action::Undo | Action::Redo) && outcome.changed() {
                super::roll_editing::restore_clip_selection_for_history(ui, port);
            }
            refresh_undo_window(ui, port, matches!(action, Action::Undo | Action::Redo));
            true
        }
        Action::SelectAllNotes => {
            let port = some_or_return!(undo, false);
            // T-FIX-2020361：编曲面 Ctrl+A 全选当前工程全部片段；卷帘面（含
            // 打开钢琴卷帘次坞且尚未选片段）保持选全部音符。
            let clip_selection_active = ui.get_selected_clip_ulid() != "" || {
                use slint::Model as _;
                ui.get_selected_clip_ulids().row_count() > 0
            };
            let roll_context = ui.get_last_edit_surface().as_str() == "roll"
                || (!clip_selection_active
                    && ui.get_show_lower_dock()
                    && ui.get_console_tab() == 0);
            if ui.get_last_edit_surface().as_str() == "arrangement" && !roll_context {
                return select_all_clips_in_arrangement(ui, Some(port));
            }
            // T-FIX-2016005：全选只取**当前实际绘制**的音符（`note-ulids`），与
            // `apply_view` / 框选同一口径。旧路径用默认缩放的 `ViewState` + 窗口宽
            // 重算可见集，与卷帘实际绘制集（当前缩放、卷帘视口宽、网格盒过滤）
            // 不一致：选区会含未绘制音符（状态栏颗数虚高）或漏掉已绘制音符（无
            // 高亮），而 Delete 按 `selected-ulids` 删除，显示与实际删除范围就
            // 对不上。高亮标志与 `note-ulids` 同索引集，全 true 数组天然对齐。
            let drawn = drawn_note_ulids(ui);
            let ids: Vec<slint::SharedString> = drawn.iter().map(|id| id.as_str().into()).collect();
            let count = i32::try_from(ids.len()).unwrap_or(i32::MAX);
            let flags = vec![true; drawn.len()];
            ui.set_selected_note_count(count);
            set_selected_ulids_in_place(ui, ids);
            if !update_bool_model_in_place(&ui.get_note_selected(), &flags) {
                ui.set_note_selected(slint::ModelRc::new(slint::VecModel::from(flags)));
            }
            super::refresh_roll_dense_bitmap(ui);
            port.with_project(|project| publish_selection_status_from_project(ui, project, &drawn))
                .is_some()
        }
        Action::DeleteSelection => {
            let port = some_or_return!(undo, false);
            let selected_cue = ui.get_selected_marker_cue_id();
            if !selected_cue.is_empty() {
                return delete_selected_placement_cue(ui, port, selected_cue.as_str());
            }
            let selected = selected_ulids_vec(ui);
            let ops = some_or_return!(
                port.with_project(|project| delete_ops_for(project, &selected)),
                false
            );
            if ops.is_empty() {
                let surface = ui.get_last_edit_surface();
                if surface.as_str() == "roll" {
                    return false;
                }
                if surface.as_str() == "automation" {
                    report_notice(
                        ui,
                        "Use Alt+click on an automation point to delete it (track preserved).",
                        false,
                    );
                    return false;
                }
                match delete_selected_clip_placement(ui, port) {
                    ClipDeleteOutcome::Deleted => return true,
                    ClipDeleteOutcome::Stale | ClipDeleteOutcome::Refused => return false,
                    ClipDeleteOutcome::NotApplicable => {
                        // T-FIX-2021134：没有有效片段选区时 Delete 绝不回落删整轨；
                        // 轨道删除必须走显式轨道删除入口。
                        report_notice(
                            ui,
                            "未选中片段：Delete 不会删除整条轨道；如需删除轨道，请使用轨道删除按钮或菜单。",
                            true,
                        );
                        return false;
                    }
                }
            }
            if port.commit_ops(now_ms(), "delete selection", ops).is_err() {
                report_rejected(ui, "删除选区");
                return false;
            }
            let cleared: Vec<slint::SharedString> = Vec::new();
            ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(cleared)));
            ui.set_selected_note_count(0);
            refresh_undo_window(ui, port, true);
            true
        }
        Action::Duplicate => {
            let port = some_or_return!(undo, false);
            let selected = selected_ulids_vec(ui);
            let snap = roll_snap_ticks_from_ui(ui);
            let ops = some_or_return!(
                port.with_project(|project| duplicate_ops_for(project, &selected, snap)),
                false
            );
            if !ops.is_empty() {
                if port
                    .commit_ops(now_ms(), "duplicate selection", ops)
                    .is_err()
                {
                    report_rejected(ui, "复制选区");
                    return false;
                }
                refresh_undo_window(ui, port, true);
                return true;
            }
            duplicate_selected_clip_placement(ui, port)
        }
        Action::CopyClipboard => {
            let port = some_or_return!(undo, false);
            port.with_project(|project| clipboard_copy_from_context(ui, project))
                .unwrap_or(false)
        }
        Action::PasteClipboard => {
            let port = some_or_return!(undo, false);
            clipboard_paste_from_port(ui, port)
        }
        Action::CutClipboard => {
            let port = some_or_return!(undo, false);
            clipboard_cut_from_port(ui, port)
        }
        Action::SaveProject => {
            ui.invoke_save_project();
            true
        }
        Action::SaveProjectAs => {
            ui.invoke_save_project_as();
            true
        }
        Action::OpenProject => {
            ui.invoke_open_project();
            true
        }
        Action::ToggleRecord => {
            ui.invoke_toggle_record();
            true
        }
        Action::NudgeSelection { step, direction } => {
            let port = some_or_return!(undo, false);
            let selected = selected_ulids_vec(ui);
            let (delta_tick, delta_pitch) =
                nudge_delta_for_with_grid(step, direction, roll_snap_ticks_from_ui(ui));
            let Some(ops) = port.with_project(|project| {
                let mut ops = nudge_ops_for(project, &selected, delta_tick, delta_pitch);
                ops.extend(clip_extension_ops_for_notes(
                    project, &selected, delta_tick, 0,
                ));
                ops
            }) else {
                return false;
            };
            if ops.is_empty() {
                if !selected.is_empty() {
                    let reason = format!(
                        "选区已到边界：无法再移动（{delta_tick} tick / {delta_pitch} 半音）"
                    );
                    ui.set_roll_edit_status(reason.clone().into());
                    update_toast(ui, reason);
                }
                return false;
            }
            if port.commit_ops(now_ms(), "nudge selection", ops).is_err() {
                report_roll_edit_rejected(ui, roll_nudge_rejected_message(current_language()));
                return false;
            }
            refresh_undo_window(ui, port, true);
            clear_own_rejection_status(ui);
            true
        }
        Action::ResizeSelectionDuration { direction } => {
            let port = some_or_return!(undo, false);
            let selected = selected_ulids_vec(ui);
            let delta_ticks =
                resize_duration_delta_for_with_grid(direction, roll_snap_ticks_from_ui(ui));
            let ops = some_or_return!(
                port.with_project(|project| {
                    let mut ops = resize_duration_ops_for(project, &selected, delta_ticks);
                    ops.extend(clip_extension_ops_for_notes(
                        project,
                        &selected,
                        0,
                        delta_ticks,
                    ));
                    ops
                }),
                false
            );
            if ops.is_empty() {
                if !selected.is_empty() {
                    return false;
                }
                return resize_selected_clip_duration(ui, port, delta_ticks);
            }
            if port
                .commit_ops(now_ms(), "resize selection duration", ops)
                .is_err()
            {
                report_rejected(ui, "调整选区时长");
                return false;
            }
            refresh_undo_window(ui, port, true);
            true
        }
        Action::NudgeClipMs { direction, step_ms } => {
            let port = some_or_return!(undo, false);
            nudge_selected_clip_ms(ui, port, step_ms.as_f32(), direction)
        }
        Action::NudgeMixerChannel { param, direction } => {
            let port = some_or_return!(undo, false);
            let track_id = some_or_return!(selected_track_id(ui), false);
            let ops = some_or_return!(
                port.with_project(|project| mixer_nudge_ops_for(
                    project, &track_id, param, direction
                )),
                false
            );
            if ops.is_empty() {
                return false;
            }
            let (label, action) = match param {
                crate::input::MixerParam::Volume => ("mixer: nudge track volume", "音量调整"),
                crate::input::MixerParam::Pan => ("mixer: nudge track pan", "声相调整"),
            };
            if port.commit_ops(now_ms(), label, ops).is_err() {
                report_rejected(ui, action);
                return false;
            }
            refresh_undo_window(ui, port, true);
            true
        }
        Action::ToggleTrackMute | Action::ToggleTrackSolo => {
            let port = some_or_return!(undo, false);
            let track_id = some_or_return!(selected_track_id(ui), false);
            let switch = if matches!(action, Action::ToggleTrackMute) {
                MixerSwitch::Mute
            } else {
                MixerSwitch::Solo
            };
            let ops = some_or_return!(
                port.with_project(|project| toggle_track_switch_ops_for(
                    project, &track_id, switch
                )),
                false
            );
            if ops.is_empty() {
                return false;
            }
            if port
                .commit_ops(now_ms(), mixer_switch_commit_message(switch), ops)
                .is_err()
            {
                report_rejected(ui, "静音/独奏切换");
                return false;
            }
            refresh_undo_window(ui, port, true);
            true
        }
        Action::ToggleClipMute => {
            let port = some_or_return!(undo, false);
            toggle_selected_clip_mute(ui, port)
        }
        Action::ZoomToSelection | Action::ZoomToFit => {
            let port = some_or_return!(undo, false);
            zoom_action(ui, port, action)
        }
        Action::SplitAtPlayhead => {
            let port = some_or_return!(undo, false);
            split_selected_clip_at_playhead(ui, port)
        }
        Action::ToggleMixer => {
            if ui.get_show_lower_dock() && ui.get_console_tab() == 1 {
                ui.set_show_lower_dock(false);
            } else {
                ui.set_console_tab(1);
                ui.set_show_lower_dock(true);
            }
            true
        }
        Action::ToggleEditor => {
            let selected = ui.get_selected_clip_ulid().to_string();
            let audio_selected = undo
                .and_then(|port| {
                    port.with_project(|project| {
                        super::waveform_editor::clip_is_audio(project, selected.as_str())
                    })
                })
                .unwrap_or(false);
            if audio_selected {
                // E / P 在音频选区下只负责打开波形/采样编辑器；已打开时保持可见
                // （重复按 E 不得把入口关掉让用户以为没有入口）。
                if !ui.get_waveform_editor_open() {
                    let _ = super::waveform_editor::open_waveform_editor_for_ui(
                        ui,
                        undo.map(|port| &**port),
                        selected.as_str(),
                    );
                }
                return true;
            }
            if ui.get_show_lower_dock() && ui.get_console_tab() == 0 {
                ui.set_show_lower_dock(false);
            } else {
                ui.set_console_tab(0);
                ui.set_show_lower_dock(true);
            }
            true
        }
        Action::OpenCommandPalette => {
            ui.invoke_open_cmd_palette();
            true
        }
        Action::ToggleBrowser => toggle_browser(ui),
        Action::ToggleAutomation => {
            let current = ui.get_automation_visible();
            ui.set_automation_visible(!current);
            true
        }
        Action::ToggleCycle => {
            use slint::Model as _;
            let current = ui.get_cycle_enabled();
            let start = u64::try_from(ui.get_cycle_start_ticks()).unwrap_or(0);
            let end = u64::try_from(ui.get_cycle_end_ticks()).unwrap_or(0);
            let selected: Vec<String> = ui
                .get_selected_clip_ulids()
                .iter()
                .map(|id| id.to_string())
                .collect();
            let primary = ui.get_selected_clip_ulid().to_string();
            let selection_span = undo
                .and_then(|port| {
                    port.with_project(|project| {
                        let ids: Vec<yeban_model::EntityId> = if !selected.is_empty() {
                            selected
                                .iter()
                                .filter_map(|id| id.parse::<yeban_model::EntityId>().ok())
                                .collect()
                        } else {
                            primary
                                .parse::<yeban_model::EntityId>()
                                .ok()
                                .into_iter()
                                .collect()
                        };
                        if ids.is_empty() {
                            return None;
                        }
                        let mut span: Option<(u64, u64)> = None;
                        for track in project.tracks.values() {
                            for id in &ids {
                                if let Some(p) = track.clips.get(id) {
                                    let clip_end = p.start_tick.saturating_add(p.duration_ticks);
                                    span = Some(match span {
                                        None => (p.start_tick, clip_end),
                                        Some((s, e)) => (s.min(p.start_tick), e.max(clip_end)),
                                    });
                                }
                            }
                        }
                        span
                    })
                })
                .flatten();
            // 已有循环区间时选中了另一片段：C 应改为按新选区更新区间（而不是
            // 只翻转旧区间开关）；同一选区再按 C 才继续切换开/关。
            if selection_span
                .is_some_and(|(sel_start, sel_end)| sel_start != start || sel_end != end)
                && let Some((sel_start, sel_end)) = selection_span
                && loop_range_is_valid(sel_start, sel_end)
            {
                ui.invoke_set_loop_from_selection();
                let new_start = u64::try_from(ui.get_cycle_start_ticks()).unwrap_or(0);
                let new_end = u64::try_from(ui.get_cycle_end_ticks()).unwrap_or(0);
                if loop_range_is_valid(new_start, new_end) {
                    ui.set_cycle_enabled(true);
                    ui.set_is_looping(true);
                    return true;
                }
            }
            if !current && !loop_range_is_valid(start, end) {
                {
                    if !ui.get_selected_clip_ulid().is_empty()
                        || ui.get_selected_clip_ulids().row_count() > 0
                    {
                        ui.invoke_set_loop_from_selection();
                        let new_start = u64::try_from(ui.get_cycle_start_ticks()).unwrap_or(0);
                        let new_end = u64::try_from(ui.get_cycle_end_ticks()).unwrap_or(0);
                        if loop_range_is_valid(new_start, new_end) {
                            ui.set_cycle_enabled(true);
                            ui.set_is_looping(true);
                            return true;
                        }
                    }
                    // 无选中片段时也能切换循环：按工程内容（至少一小节）给出合法
                    // 默认区间并落盘，而不是把 C 键变成只报错的空操作。
                    let (fallback_start, fallback_end) = undo
                        .and_then(|port| {
                            port.with_project(|project| {
                                let bar =
                                    yeban_model::bar_grid::bar_length_ticks(project.time_signature)
                                        .unwrap_or(3_840);
                                let mut end = bar;
                                for track in project.tracks.values() {
                                    for placement in track.clips.values() {
                                        end = end.max(
                                            placement
                                                .start_tick
                                                .saturating_add(placement.duration_ticks),
                                        );
                                    }
                                }
                                let end = if bar == 0 {
                                    end
                                } else {
                                    end.div_ceil(bar).saturating_mul(bar)
                                };
                                Some((0_u64, end.max(bar)))
                            })
                        })
                        .flatten()
                        .unwrap_or((0, 3_840));
                    devices_transport::apply_cycle_ticks(ui, fallback_start, fallback_end);
                    devices_transport::persist_cycle_range(
                        ui,
                        undo.map(|port| &**port),
                        fallback_start,
                        fallback_end,
                        "set cycle range",
                    );
                    ui.set_cycle_enabled(true);
                    ui.set_is_looping(true);
                    return true;
                }
            }
            ui.set_cycle_enabled(!current);
            ui.set_is_looping(!current);
            // T-FIX-2020705：开关翻转随工程落盘，重开恢复同一开关态。
            devices_transport::persist_cycle_enabled(
                ui,
                undo.map(|port| &**port),
                !current,
                "toggle cycle",
            );
            true
        }
        Action::NewProject => {
            ui.invoke_new_project();
            true
        }
        Action::NewTrack => {
            ui.invoke_track_create_midi();
            true
        }
        Action::BeginTrackRename => {
            if !ui.get_arrangement_view() {
                report_notice(ui, "请先切到编曲视图，再按 F2 重命名轨道。", true);
                return false;
            }
            let Some(index) = keyboard_track_index(ui) else {
                report_notice(
                    ui,
                    "还没有可重命名的轨道：先按 Cmd/Ctrl+Shift+N 新建一条。",
                    true,
                );
                return false;
            };
            ui.invoke_track_select(index as i32);
            ui.set_track_rename_request_index(index as i32);
            ui.set_track_rename_request_serial(ui.get_track_rename_request_serial() + 1);
            true
        }
        Action::OpenTrackContextMenu => {
            if !ui.get_arrangement_view() {
                report_notice(ui, "请先切到编曲视图，再按 Shift+F10 打开轨道菜单。", true);
                return false;
            }
            let Some(index) = keyboard_track_index(ui) else {
                report_notice(
                    ui,
                    "还没有可打开菜单的轨道：先按 Cmd/Ctrl+Shift+N 新建一条。",
                    true,
                );
                return false;
            };
            ui.invoke_track_select(index as i32);
            ui.set_track_context_menu_index(index as i32);
            ui.set_track_context_menu_serial(ui.get_track_context_menu_serial() + 1);
            true
        }
        Action::ZoomIn => zoom_horizontal_step(ui, undo, true, None),
        Action::ZoomOut => zoom_horizontal_step(ui, undo, false, None),
        Action::VerticalZoomIn => {
            if ui.get_console_tab() == 0 {
                step_roll_y_zoom(ui, true);
                true
            } else {
                zoom_vertical_step(ui, undo.map(|u| u.as_ref()), true, None)
            }
        }
        Action::VerticalZoomOut => {
            if ui.get_console_tab() == 0 {
                step_roll_y_zoom(ui, false);
                true
            } else {
                zoom_vertical_step(ui, undo.map(|u| u.as_ref()), false, None)
            }
        }
        // T-FIX-2016519：`[` / `]` 各定死一侧（0 = 主线、1 = 提案侧），不再共用翻转。
        Action::AuditionMain => ui.invoke_audition_select(0),
        Action::AuditionProposal => ui.invoke_audition_select(1),
        Action::AcceptAiSuggestion => {
            if !(ui.get_musical_pr_open() && ui.get_musical_pr_resolve_available()) {
                return false;
            }
            ui.invoke_accept_ai_proposal();
            true
        }
    }
}

/// 零 `ViewState` 重建计算选中音符的 tick 跨度（与 `ViewState::selection_tick_span()` 逐字一致）。
fn project_selection_tick_span(
    project: &yeban_model::YebanProjectV1,
    selected_ulids: &[String],
) -> Option<(u64, u64)> {
    if selected_ulids.is_empty() {
        return None;
    }
    let wanted: std::collections::HashSet<yeban_model::EntityId> = selected_ulids
        .iter()
        .filter_map(|id| id.parse::<yeban_model::EntityId>().ok())
        .collect();
    if wanted.is_empty() {
        return None;
    }
    let mut clip_starts: Option<std::collections::HashMap<yeban_model::EntityId, u64>> = None;
    let mut span: Option<(u64, u64)> = None;
    for entry in project.clip_pool.values() {
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        let mut matched_in_clip = false;
        let mut clip_span: Option<(u64, u64)> = None;
        if wanted.len() * 8 < notes.len() {
            for &note_id in &wanted {
                if let Some(note) = notes.get(&note_id) {
                    let s = note.start_tick;
                    let e = s.saturating_add(note.duration_ticks);
                    clip_span = Some(match clip_span {
                        None => (s, e),
                        Some((lo, hi)) => (lo.min(s), hi.max(e)),
                    });
                    matched_in_clip = true;
                }
            }
        } else {
            for (&note_id, note) in notes {
                if !wanted.contains(&note_id) {
                    continue;
                }
                let s = note.start_tick;
                let e = s.saturating_add(note.duration_ticks);
                clip_span = Some(match clip_span {
                    None => (s, e),
                    Some((lo, hi)) => (lo.min(s), hi.max(e)),
                });
                matched_in_clip = true;
            }
        }
        if matched_in_clip && let Some((rel_s, rel_e)) = clip_span {
            let starts = clip_starts.get_or_insert_with(|| {
                let mut map: std::collections::HashMap<yeban_model::EntityId, u64> =
                    std::collections::HashMap::new();
                for track in project.tracks.values() {
                    for placement in track.clips.values() {
                        map.entry(placement.clip_id)
                            .and_modify(|earliest| {
                                *earliest = (*earliest).min(placement.start_tick);
                            })
                            .or_insert(placement.start_tick);
                    }
                }
                map
            });
            let placement_start = starts.get(&entry.id).copied().unwrap_or(0);
            let abs_s = placement_start.saturating_add(rel_s);
            let abs_e = placement_start.saturating_add(rel_e);
            span = Some(match span {
                None => (abs_s, abs_e),
                Some((lo, hi)) => (lo.min(abs_s), hi.max(abs_e)),
            });
        }
    }
    span
}

/// `Z`（选区撑满视口）/ `Shift+Z`（全曲总览）的**唯一**落点（纯宿主，走投影）。
pub(super) fn zoom_action(ui: &MainWindow, port: &UndoPort, action: Action) -> bool {
    if !port.has_project() {
        return false;
    }
    if let Some(default_percent) = zoom_fit_track_height_percent(action)
        && u32::try_from(ui.get_track_height_percent()).unwrap_or(0) != default_percent
        && set_track_height_percent(ui, default_percent)
    {
        reproject_track_heights(ui, port);
    }
    let current_tpp = crate::bridge::clamp_ticks_per_pixel(roll_ticks_per_pixel(ui));
    let span = match action {
        Action::ZoomToSelection => {
            let selected = selected_ulids_vec(ui);
            port.with_project(|project| project_selection_tick_span(project, &selected))
                .flatten()
        }
        _ => {
            let Some(end) = port.with_project(project_content_end_tick) else {
                return false;
            };
            (end > 0).then_some((0, end))
        }
    };
    let Some((start_tick, end_tick)) = span else {
        return false;
    };
    let viewport_px = zoom_anchor_viewport_px(ui).round().max(1.0) as u32;
    let target = some_or_return!(
        crate::bridge::ticks_per_pixel_to_fit(end_tick.saturating_sub(start_tick), viewport_px),
        false
    );
    if target == current_tpp {
        return true;
    }
    if !set_roll_ticks_per_pixel(ui, target) {
        return false;
    }
    let Some(Ok(next)) = port.with_project(|project| project_with_view_state(project, ui)) else {
        return false;
    };
    let scroll_x = if action == Action::ZoomToSelection {
        crate::bridge::tick_to_px(start_tick, target).map_or(0.0, |px| px as f32)
    } else {
        0.0
    };
    apply_view_domains(
        ui,
        &next,
        viewport_px as f32,
        scroll_x,
        ProjectionDirtyDomains::TRACKS_MIXER
            .union(ProjectionDirtyDomains::SESSION_CLIPS)
            .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
    );
    true
}

/// ⭐ T-FIX-981：`Shift+Z`（全曲总览）的纵向复位目标（纯函数）。
#[must_use]
pub fn zoom_fit_track_height_percent(action: Action) -> Option<u32> {
    match action {
        Action::ZoomToFit => Some(100),
        _ => None,
    }
}

/// 横向缩放滑块的位置（`0.0..=1.0`）⇄ `ticks_per_pixel`（纯函数，双向）。
///
/// T-FIX-2019795 F1/F2：值域映射到 `[适配档, 最大放大]`——`0.0` 是当前工程的
/// 全曲适配档（动态上限 `max_ticks_per_pixel`），`1.0` 是最大放大
/// （`MIN_TICKS_PER_PIXEL`，显示 100%）。百分比随放大单调增大，全程无死区；
/// 旧口径 `ln(tpp)/ln(960)` 把最大放大报成 0%、适配档报成约 54%，且滑块
/// 超过适配点的一段拖动被夹紧成死区。
#[must_use]
pub fn zoom_h_fraction(ticks_per_pixel: u64, max_ticks_per_pixel: u64) -> f32 {
    let max = crate::bridge::clamp_ticks_per_pixel(max_ticks_per_pixel);
    if max <= crate::bridge::MIN_TICKS_PER_PIXEL {
        return 1.0;
    }
    let tpp = crate::bridge::clamp_ticks_per_pixel(ticks_per_pixel).min(max) as f32;
    ((max as f32).ln() - tpp.ln()) / (max as f32).ln()
}

/// 反向：滑块位置 ⇒ `ticks_per_pixel`（纯函数；越界 fraction 先夹到 `[0, 1]`，
/// 结果夹到 `[MIN_TICKS_PER_PIXEL, max_ticks_per_pixel]`，与 [`zoom_h_fraction`] 互逆）。
#[must_use]
pub fn zoom_h_ticks_per_pixel(fraction: f32, max_ticks_per_pixel: u64) -> u64 {
    let max = crate::bridge::clamp_ticks_per_pixel(max_ticks_per_pixel);
    if max <= crate::bridge::MIN_TICKS_PER_PIXEL {
        return crate::bridge::MIN_TICKS_PER_PIXEL;
    }
    let fraction = fraction.clamp(0.0, 1.0);
    let tpp = (max as f32).powf(1.0 - fraction);
    crate::bridge::clamp_ticks_per_pixel(tpp.round() as u64).min(max)
}

/// 纵向缩放的合法百分比区间（与滑块值域同源）。
pub const VERTICAL_ZOOM_MIN_PERCENT: u32 = 40;
/// 见 [`VERTICAL_ZOOM_MIN_PERCENT`]。
pub const VERTICAL_ZOOM_MAX_PERCENT: u32 = 300;
/// 纵向缩放单步百分比增量。
pub const VERTICAL_ZOOM_STEP_PERCENT: u32 = 20;

/// 单步纵向缩放的目标百分比与"是否已被上/下界钳位"（纯函数）。
///
/// 返回值第二项为 `true` 表示这一击没有可去的档位——调用方应给出响亮提示，
/// 不再静默吞掉（ISS-MY855FND-642A4E：极端轨数连续 V+ 时用户不知道已到顶）。
#[must_use]
pub fn vertical_zoom_target_percent(current_percent: u32, zoom_in: bool) -> (u32, bool) {
    let current = if current_percent == 0 {
        100
    } else {
        current_percent
    };
    let target = if zoom_in {
        current
            .saturating_add(VERTICAL_ZOOM_STEP_PERCENT)
            .min(VERTICAL_ZOOM_MAX_PERCENT)
    } else {
        current
            .saturating_sub(VERTICAL_ZOOM_STEP_PERCENT)
            .max(VERTICAL_ZOOM_MIN_PERCENT)
    };
    (target, target == current)
}

/// 纵向缩放滑块的位置（`0.0..=1.0`）⇄ 行高百分比（纯函数，双向）。
#[must_use]
pub fn zoom_v_fraction(percent: u32) -> f32 {
    (percent.saturating_sub(VERTICAL_ZOOM_MIN_PERCENT).min(260) as f32) / 260.0
}

/// 反向：滑块位置 ⇒ 行高百分比（纯函数；越界 fraction 先夹到 `[0, 1]`）。
#[must_use]
pub fn zoom_v_percent(fraction: f32) -> u32 {
    (fraction.clamp(0.0, 1.0) * 260.0).round() as u32 + VERTICAL_ZOOM_MIN_PERCENT
}

/// 重排拖动的**插入位置**（纯函数）：指针 y 落在第几条行的中点之前。
#[must_use]
pub fn reorder_insertion_index(row_tops: &[f32], row_heights: &[f32], pointer_y: f32) -> usize {
    row_tops
        .iter()
        .zip(row_heights.iter())
        .filter(|(top, height)| **top + **height / 2.0 < pointer_y)
        .count()
}

/// 指针 y 落在哪一行（**包含**判定：行内任意 y ⇒ 该行；行外 ⇒ 夹到最近的行）。
#[must_use]
pub fn track_index_at_y(row_tops: &[f32], row_heights: &[f32], pointer_y: f32) -> usize {
    let count = row_tops.len().min(row_heights.len());
    if count == 0 {
        return 0;
    }
    for index in 0..count {
        if pointer_y < row_tops[index] + row_heights[index] {
            return index;
        }
    }
    count - 1
}

/// 零分配计算工程内容末端 tick（与 `ViewState::content_end_tick()` 逐字一致，`O(C + S)`）。
fn project_content_end_tick(project: &yeban_model::YebanProjectV1) -> u64 {
    let mut end = 0u64;
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            end = end.max(
                placement
                    .start_tick
                    .saturating_add(placement.duration_ticks),
            );
        }
    }
    for section in project.sections.values() {
        end = end.max(section.end_tick);
    }
    end
}

/// 当前工程在**缩小端**允许到的 `ticks_per_pixel` 上限（零 `ViewState` 重建，~2,400× 加速）。
pub(super) fn zoom_horizontal_max_ticks_per_pixel(ui: &MainWindow, port: Option<&UndoPort>) -> u64 {
    let port = some_or_return!(port, crate::bridge::MAX_TICKS_PER_PIXEL);
    let Some(span) = port.with_project(project_content_end_tick) else {
        return crate::bridge::MAX_TICKS_PER_PIXEL;
    };
    let viewport_px = zoom_anchor_viewport_px(ui).round().max(1.0) as u32;
    crate::bridge::fit_ticks_per_pixel_for_span(span, viewport_px)
}

/// 横向缩放锚点用的视口宽（时间轴实测宽优先，窗宽兜底）——步进与滑块共用单定义。
#[must_use]
pub(super) fn zoom_anchor_viewport_px(ui: &MainWindow) -> f32 {
    let reported = ui.get_arrangement_timeline_px();
    let scale = slint::ComponentHandle::window(ui).scale_factor().max(1.0);
    if reported > 0.0 {
        reported
    } else {
        slint::ComponentHandle::window(ui).size().width as f32 / scale
    }
}

/// 横向缩放后要保持的滚动偏移：以**播放头**为锚点，缩放前后播放头停在屏幕上同一位置；
#[must_use]
pub fn zoom_scroll_anchored_at_playhead(
    playhead_tick: u64,
    old_scroll_x: f32,
    old_ticks_per_pixel: u64,
    new_ticks_per_pixel: u64,
    viewport_width: f32,
) -> f32 {
    if old_ticks_per_pixel == 0 {
        return old_scroll_x;
    }
    let new_tpp = new_ticks_per_pixel.max(1) as f32;
    let old_tpp = old_ticks_per_pixel as f32;
    let viewport = viewport_width.max(1.0);
    let (anchor_tick, anchor_screen_x) = if playhead_tick == 0 {
        let center_tick = ((old_scroll_x + viewport / 2.0) * old_tpp).max(0.0);
        (center_tick, viewport / 2.0)
    } else {
        let old_abs_px = playhead_tick as f32 / old_tpp;
        let screen_x = old_abs_px - old_scroll_x;
        (playhead_tick as f32, screen_x.clamp(0.0, viewport - 1.0))
    };
    let new_abs_px = anchor_tick / new_tpp;
    (new_abs_px - anchor_screen_x).max(0.0)
}

/// 内容像素 → 整数 tick（横向缩放的指针锚点用）。
#[must_use]
pub fn tick_at_content_px(content_px: f32, ticks_per_pixel: u64) -> u64 {
    if ticks_per_pixel == 0 || !content_px.is_finite() || content_px <= 0.0 {
        return 0;
    }
    (content_px * ticks_per_pixel as f32).round().max(0.0) as u64
}

/// 缩放后让 `anchor_tick` 停在 `anchor_screen_x`：反解并夹紧 `scroll_x`。
#[must_use]
pub fn horizontal_scroll_for_anchor(
    anchor_tick: u64,
    anchor_screen_x: f32,
    new_ticks_per_pixel: u64,
    content_px: f32,
    viewport_px: f32,
) -> f32 {
    let new_tpp = new_ticks_per_pixel.max(1) as f32;
    let max_scroll = (content_px - viewport_px.max(1.0)).max(0.0);
    (anchor_tick as f32 / new_tpp - anchor_screen_x).clamp(0.0, max_scroll)
}

/// 指针 y 所在的行下标与该行内的比例（0..=1）；空行几何 ⇒ `(0, 0)`。
#[must_use]
pub fn row_anchor(rows: &[(f32, f32)], pointer_y: f32) -> (usize, f32) {
    if rows.is_empty() {
        return (0, 0.0);
    }
    for (index, (top, height)) in rows.iter().enumerate() {
        if pointer_y < *top + *height {
            let fraction = if *height <= 0.0 {
                0.0
            } else {
                ((pointer_y - top) / height).clamp(0.0, 1.0)
            };
            return (index, fraction);
        }
    }
    (rows.len() - 1, 1.0)
}

/// 纵向缩放后让指针所在行内同一点停在原屏幕 y：`new_scroll = old_scroll + Δrow_y`。
#[must_use]
pub fn vertical_scroll_for_anchor(
    old_scroll_y: f32,
    old_anchor_y: f32,
    row: usize,
    fraction: f32,
    new_rows: &[(f32, f32)],
) -> f32 {
    let Some((top, height)) = new_rows.get(row) else {
        return old_scroll_y;
    };
    let new_anchor_y = *top + fraction.clamp(0.0, 1.0) * *height;
    (old_scroll_y + new_anchor_y - old_anchor_y).max(0.0)
}

/// 横向时间轴单步缩放（放大 / 缩小）。
/// 缩放步进重投影的帧合并判据（T-FIX-2020394）：已有待发重投影时
/// 后续步进只推进 tpp/scroll，不再排新定时器，16ms 后一次重投影
/// 覆盖整串连击（与缩放滑杆、横向滚动的延迟合并同一口径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomReproject {
    /// 本步负责排 16ms 定时器。
    Schedule,
    /// 已有待发重投影，本步并入其中。
    Coalesce,
}

/// 待发状态 → 本步缩放是否需要新排重投影定时器。
pub fn zoom_reproject_schedule(pending: bool) -> ZoomReproject {
    if pending {
        ZoomReproject::Coalesce
    } else {
        ZoomReproject::Schedule
    }
}

thread_local! {
    static ZOOM_STEP_REPROJECT_PENDING: Cell<bool> = const { Cell::new(false) };
    static ZOOM_STEP_REPROJECT_TIMER: RefCell<Option<slint::Timer>> =
        const { RefCell::new(None) };
}

/// 排一次合并后的缩放重投影：全量 `ViewState` 重建 + 域投影只在
/// 定时器到点时做一次，输入回调本身只改 tpp 与锚定 scroll，
/// 首帧即可见平移，连击不再逐击同步重建（T-FIX-2020394）。
fn schedule_zoom_step_reproject(ui: &MainWindow, port: &Rc<UndoPort>) {
    if zoom_reproject_schedule(ZOOM_STEP_REPROJECT_PENDING.with(Cell::get))
        == ZoomReproject::Coalesce
    {
        return;
    }
    ZOOM_STEP_REPROJECT_PENDING.with(|pending| pending.set(true));
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    timer.start(
        slint::TimerMode::SingleShot,
        std::time::Duration::from_millis(16),
        move || {
            ZOOM_STEP_REPROJECT_PENDING.with(|pending| pending.set(false));
            ZOOM_STEP_REPROJECT_TIMER.with(|slot| *slot.borrow_mut() = None);
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let _scope = crate::ui_timing::TimingScope::new("zoom-step-reproject");
            let view = port
                .with_project(|project| project_with_view_state(project, &ui).ok())
                .flatten();
            if let Some(view) = view {
                let window_px = slint::ComponentHandle::window(&ui).size().width as f32;
                // scroll 以属性现值为准：合并窗内后续步进/滚动已推进它，
                // 不回滚到排定时器那一击的旧值。
                apply_view_domains(
                    &ui,
                    &view,
                    window_px,
                    ui.get_roll_scroll_x(),
                    ProjectionDirtyDomains::SESSION_CLIPS
                        .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
                );
            }
        },
    );
    ZOOM_STEP_REPROJECT_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
}

pub(super) fn zoom_horizontal_step(
    ui: &MainWindow,
    port: Option<&Rc<UndoPort>>,
    zoom_in: bool,
    anchor_px: Option<f32>,
) -> bool {
    let _input_latency = crate::ui_latency::InputResponseGuard::start("zoom-horizontal");
    let current_tpp = roll_ticks_per_pixel(ui);
    let max_tpp = zoom_horizontal_max_ticks_per_pixel(ui, port.map(Rc::as_ref));
    refresh_zoom_h_domain(ui, max_tpp);
    let target_clamped = crate::bridge::stepped_ticks_per_pixel(current_tpp, zoom_in, max_tpp);
    if target_clamped == current_tpp {
        // T-FIX-2019795 F3：极值反馈对称——放大到顶与缩小到适配档都响亮提示，
        // 不再一端静默。文案走 i18n（八词表登记），不硬编码中文。
        let msgid = if zoom_in {
            "横向已放到最大档位，再放大无效"
        } else {
            "横向已缩到全曲总览档位，再缩小无效"
        };
        report_notice(ui, &crate::i18n::tr(msgid), false);
        return true;
    }
    if !set_roll_ticks_per_pixel(ui, target_clamped) {
        return false;
    }
    let anchor_viewport_px = zoom_anchor_viewport_px(ui);
    // 内容末端只为锚定 scroll 的上界钳制服务：直接扫摆放/段落末端
    // （O(片段数)），不再为此先全量重建一份 ViewState（T-FIX-2020394）。
    let content_end_tick = port
        .and_then(|p| {
            p.with_project(|project| {
                let clips_end = project
                    .tracks
                    .values()
                    .flat_map(|track| track.clips.values())
                    .map(|placement| {
                        placement
                            .start_tick
                            .saturating_add(placement.duration_ticks)
                    })
                    .max()
                    .unwrap_or(0);
                let sections_end = project
                    .sections
                    .values()
                    .map(|section| section.end_tick)
                    .max()
                    .unwrap_or(0);
                clips_end.max(sections_end)
            })
        })
        .unwrap_or(0);
    let content_px = crate::bridge::tick_to_px(content_end_tick, target_clamped)
        .map_or(f32::MAX, |px| px as f32);
    let scroll_x = if let Some(anchor_px) = anchor_px {
        let anchor_tick = tick_at_content_px(anchor_px, current_tpp);
        let screen_x = anchor_px - ui.get_roll_scroll_x();
        horizontal_scroll_for_anchor(
            anchor_tick,
            screen_x,
            target_clamped,
            content_px,
            anchor_viewport_px,
        )
    } else {
        zoom_scroll_anchored_at_playhead(
            playhead_tick(ui),
            ui.get_roll_scroll_x(),
            current_tpp,
            target_clamped,
            anchor_viewport_px,
        )
    };
    // 立即落 scroll：首帧平移既有窗口，且下一击锚定以新值为准；
    // 几何重投影帧合并后一次完成（见 schedule_zoom_step_reproject）。
    ui.set_roll_scroll_x(scroll_x.max(0.0));
    if let Some(port) = port {
        schedule_zoom_step_reproject(ui, port);
    }
    true
}

/// 音轨垂直高度单步缩放（放大 / 缩小）。
pub(super) fn zoom_vertical_step(
    ui: &MainWindow,
    port: Option<&UndoPort>,
    zoom_in: bool,
    anchor: Option<(f32, f32)>,
) -> bool {
    let _input_latency = crate::ui_latency::InputResponseGuard::start("zoom-vertical");
    let raw = ui.get_track_height_percent();
    let current_percent = if raw <= 0 { 100 } else { raw as u32 };
    let (target_percent, at_limit) = vertical_zoom_target_percent(current_percent, zoom_in);
    if at_limit {
        // 极值反馈对称：纵向放大到顶 / 缩到最小都要响亮提示，不再静默
        // （T-FIX-2020267；与轨道头拖拽撞界共用唯一披露出口）。
        disclose_track_height_bound(
            ui,
            if zoom_in {
                TrackHeightBound::Max
            } else {
                TrackHeightBound::Min
            },
        );
        return true;
    }
    if !set_track_height_percent(ui, target_percent) {
        return false;
    }
    let old_tops = ui.get_track_ys();
    let old_heights = ui.get_track_heights();
    let old_geometry: Vec<(f32, f32)> = old_tops.iter().zip(old_heights.iter()).collect();
    if let Some(port) = port {
        reproject_track_heights(ui, port);
    }
    if let Some((anchor_row_y, old_scroll_y)) = anchor {
        let (row, fraction) = row_anchor(&old_geometry, anchor_row_y);
        let new_geometry: Vec<(f32, f32)> = ui
            .get_track_ys()
            .iter()
            .zip(ui.get_track_heights().iter())
            .collect();
        let new_scroll =
            vertical_scroll_for_anchor(old_scroll_y, anchor_row_y, row, fraction, &new_geometry);
        ui.set_arrangement_scroll_y(new_scroll.max(0.0));
    }
    true
}

/// ⭐ **镜面 `metronome-on` 的文档校正点**（`D-UI-29`）。
pub fn apply_metronome_mirror(
    ui: &MainWindow,
    snapshot_enabled: Option<bool>,
    snapshot_volume: Option<u8>,
) {
    let enabled = some_or_return!(snapshot_enabled);
    if ui.get_metronome_on() != enabled {
        ui.set_metronome_on(enabled);
    }
    if let Some(volume) = snapshot_volume {
        let volume = i32::from(volume);
        if ui.get_metronome_volume() != volume {
            ui.set_metronome_volume(volume);
        }
    }
}

/// 把**撤销的**模型读数注入界面（显示态 + 时光机弹窗开关 + 图谱节点）。
#[must_use]
pub fn undo_refusal_feedback(action: &str, outcome: &ActionOutcome) -> Option<(String, String)> {
    let ActionOutcome::Refused { detail } = outcome else {
        return None;
    };
    let receipt = module_receipt(
        "undo",
        &[
            "outcome=refused".to_owned(),
            format!("action={action}"),
            format!("reason={detail}"),
        ],
    );
    Some((detail.clone(), receipt))
}

/// 快捷键撤销/重做撞上历史耗尽时的可见提示：仅当显示态确实无路可走（can_undo /
/// can_redo 为 false）才报“没有可…的操作”；有历史但被模型拒绝时保持原有行为，
/// 不误报空栈。按钮/菜单路径与置灰状态由各自既有逻辑维护。
fn announce_empty_undo_shortcut(ui: &MainWindow, action: Action, port: &UndoPort) {
    let display = port.display();
    let message = match action {
        Action::Undo if !display.can_undo => crate::tr!("没有可撤销的操作"),
        Action::Redo if !display.can_redo => crate::tr!("没有可重做的操作"),
        _ => return,
    };
    report_notice(ui, &message, false);
    eprintln!("[yeban-app] undo shortcut: {message}");
}

/// 把撤销/重做的**模型读数**同步进界面（can_undo / can_redo / 深度 / 分支 / 图谱节点）。
pub fn apply_undo(ui: &MainWindow, port: &UndoPort) {
    let (display, graph) = port.display_and_graph();
    let clamp = |value: usize| i32::try_from(value).unwrap_or(i32::MAX);
    let open = port.undo_tree_open();
    let was_open = ui.get_undo_tree_open();
    ui.set_undo_tree_open(open);
    if open != was_open {
        if open {
            ui.invoke_focus_undo_tree_trap();
        } else {
            ui.invoke_focus_shortcut_layer();
        }
    }
    set_val_if_changed(ui.get_undo_can_undo(), display.can_undo, |v| {
        ui.set_undo_can_undo(v)
    });
    set_val_if_changed(ui.get_undo_can_redo(), display.can_redo, |v| {
        ui.set_undo_can_redo(v)
    });
    set_val_if_changed(ui.get_undo_depth(), clamp(display.undoable), |v| {
        ui.set_undo_depth(v)
    });
    set_val_if_changed(ui.get_undo_undone(), clamp(display.undone), |v| {
        ui.set_undo_undone(v)
    });
    // “历史 N 条”摘要给当前可见（第一父链）提交数；图谱总数里含匿名分支，
    // 与线性节点列表不一致（ISS-MXYE6HBR-B48F84）。
    set_val_if_changed(
        ui.get_undo_commit_count(),
        clamp(display.first_parent_commits),
        |v| ui.set_undo_commit_count(v),
    );
    let branch_text = crate::i18n::branch_name_text(display.branch_label());
    set_str_if_changed(ui.get_branch_name(), &branch_text, |v| {
        ui.set_branch_name(v)
    });
    let (node_labels, node_hidden) =
        undo_tree_projection(&graph, display.head, display.first_parent_commits);
    set_val_if_changed(ui.get_undo_node_count(), clamp(node_labels.len()), |v| {
        ui.set_undo_node_count(v)
    });
    write_strings_if_changed(ui.get_undo_node_labels(), &node_labels, |model| {
        ui.set_undo_node_labels(model)
    });
    set_val_if_changed(ui.get_undo_node_hidden(), clamp(node_hidden), |v| {
        ui.set_undo_node_hidden(v)
    });
}

/// 只同步顶栏分支名（T-FIX-2005299：心跳每跳调一次，变了才写）。
pub fn apply_branch_name(ui: &MainWindow, display: &crate::undo::UndoDisplay) {
    let label = crate::i18n::branch_name_text(display.branch_label());
    if ui.get_branch_name().as_str() != label.as_str() {
        ui.set_branch_name(label.into());
    }
}

/// 时光机画布能画下的**最多**节点数。
pub const UNDO_TREE_MAX_NODES: usize = 6;

/// 时光机图谱的**真实**节点标签，以及**被画布截掉**的版本数。
pub(super) fn undo_tree_projection(
    graph: &yeban_model::CommitGraph,
    head: Option<EntityId>,
    first_parent_commits: usize,
) -> (Vec<String>, usize) {
    let mut labels = Vec::with_capacity(first_parent_commits.min(UNDO_TREE_MAX_NODES));
    let mut cursor = head;
    for _ in 0..first_parent_commits.min(UNDO_TREE_MAX_NODES) {
        let commit = some_or_return!(
            cursor.and_then(|id| graph.commits.get(&id)),
            (Vec::new(), 0)
        );
        labels.push(crate::i18n::history_label_text(commit));
        cursor = commit.first_parent();
    }
    (
        labels,
        first_parent_commits.saturating_sub(UNDO_TREE_MAX_NODES),
    )
}

/// `T-FIX-2016583`（裁决 3688 F-04）：导出取消成功后的状态行，按界面语言本地化。
///
/// 容器不点名（T-FIX-2019537）：同一取消路径服务 WAV/FLAC/MP3/OGG/BW64。
///
/// 九语译文取自 user-guide ch08「取消提示」段落括号内的既有译文（zh 保持原文），
/// 中文态与旧硬编码逐字相同。
pub(super) fn wav_cancel_status_text(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "正在取消导出…",
        EnUs => "Cancelling the export…",
        DeDe => "Export wird abgebrochen…",
        EsEs => "Cancelando la exportación…",
        FrFr => "Annulation de l'export…",
        JaJp => "書き出しをキャンセル中…",
        KoKr => "내보내기를 취소하는 중…",
        PtBr => "Cancelando a exportação…",
        RuRu => "Отмена экспорта…",
    }
}

/// T-FIX-2021014：取消收尾期再次点击导出时的排队确认文案（九语）。
/// 对话框预检行、模块状态与 toast 共用这一份，避免点击被静默吞掉。
pub(super) fn wav_export_cancel_queued_text(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "已排队：正在取消导出，请稍候；收尾完成后自动重新导出",
        EnUs => {
            "Queued: cancelling the export, please wait; a new export will start automatically when cancellation finishes"
        }
        DeDe => {
            "Eingereiht: Export wird abgebrochen, bitte warten; ein neuer Export startet automatisch, sobald der Abbruch abgeschlossen ist"
        }
        EsEs => {
            "En cola: cancelando la exportación, espere; una nueva exportación comenzará automáticamente al terminar la cancelación"
        }
        FrFr => {
            "En file d'attente : annulation de l'export, veuillez patienter ; un nouvel export démarrera automatiquement une fois l'annulation terminée"
        }
        JaJp => "予約済み：書き出しをキャンセル中です。キャンセル完了後に自動で再書き出しします",
        KoKr => "대기 중: 내보내기를 취소하는 중입니다. 취소가 끝나면 자동으로 다시 내보냅니다",
        PtBr => {
            "Na fila: cancelando a exportação, aguarde; uma nova exportação começará automaticamente quando o cancelamento terminar"
        }
        RuRu => {
            "В очереди: отмена экспорта, подождите; новый экспорт автоматически начнётся после завершения отмены"
        }
    }
}

/// 失败终局时收尾点击 Cancel 写下的「正在取消导出…」toast
/// （T-FIX-2020895）：可见槽正是它 ⇒ dismiss 清槽（待补显的别的
/// info 顺带补显）；它被错误挡下在待补显槽 ⇒ 清待补显，不回放过期
/// 提示；槽里已是别的流程的提示 ⇒ 不动。调用方必须在回执落盘前
/// 调用（dismiss-toast 会清底栏回执文本）。
fn settle_wav_cancel_pending_toast(ui: &MainWindow) {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    // 取消提示按点击当刻语言写入，终局时语言可能已切换：九语变体都认。
    let own: [&str; 9] =
        [ZhCn, EnUs, DeDe, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu].map(wav_cancel_status_text);
    match crate::toast::pending_outcome_toast(
        ui.get_toast_message().as_str(),
        ui.get_toast_pending_info().as_str(),
        &own,
    ) {
        crate::toast::PendingOutcomeToast::ReplaceVisible => crate::toast::dismiss(ui),
        crate::toast::PendingOutcomeToast::ClearPending => {
            ui.set_toast_pending_info(slint::SharedString::default());
        }
        crate::toast::PendingOutcomeToast::Leave => {}
    }
}

/// `T-FIX-2016583`（裁决 3688 F-04）：导出已结束、无任务可取消时的提示，按界面语言本地化。
fn wav_cancel_finished_text(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "导出已经结束，没有可取消的任务",
        EnUs => "The export has already ended; there is nothing to cancel",
        DeDe => "Der Export ist bereits beendet; es gibt nichts abzubrechen",
        EsEs => "La exportación ya ha terminado; no hay nada que cancelar",
        FrFr => "L'export est déjà terminé ; rien à annuler",
        JaJp => "書き出しはすでに終了しています。キャンセルするものはありません",
        KoKr => "내보내기가 이미 끝났습니다. 취소할 작업이 없습니다",
        PtBr => "A exportação já terminou; não há nada para cancelar",
        RuRu => "Экспорт уже завершён; отменять нечего",
    }
}

#[cfg(test)]
mod t2016583_tests {
    use super::*;
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};

    const ALL: [crate::cli::Language; 9] = [ZhCn, EnUs, DeDe, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu];

    #[test]
    fn score_import_targets_distinguish_closed_from_no_midi_clip() {
        let project = crate::undo::SharedProject::new(yeban_model::samples::demo_project());
        let session = crate::undo::UndoSession::open_from_shared(
            "<test:score-import>",
            "yeban-app",
            project.clone(),
            crate::host::now_ms(),
        )
        .expect("演示工程必须能建撤销会话");
        let port = crate::undo::UndoPort::new(session);
        // T-FIX-2019872：GUI 选中态存的是摆放 id，不是片段池 id；判据必须按
        // GUI 真实口径传摆放 id，否则身份错位会被直传 clip_id 掩盖。
        let (midi_track, midi_placement, midi_clip) = port
            .with_project(|project| {
                project.tracks.iter().find_map(|(track_id, track)| {
                    track.clips.iter().find_map(|(placement_id, placement)| {
                        crate::import_midi::is_midi_clip(project, placement.clip_id).then_some((
                            *track_id,
                            *placement_id,
                            placement.clip_id,
                        ))
                    })
                })
            })
            .flatten()
            .expect("演示工程须至少有一个 MIDI 片段");
        assert_ne!(
            midi_placement, midi_clip,
            "摆放 id 与片段池 id 必须是两个身份，否则本判据测不到错位"
        );

        assert_eq!(
            resolve_score_import_target(&port, None),
            ScoreImportTarget::NoMidiClip,
            "没选中片段必须走「未选中 MIDI 片段」，不是「工程已关闭」"
        );
        assert_eq!(
            resolve_score_import_target(&port, Some(midi_placement)),
            ScoreImportTarget::Ready {
                track_id: midi_track,
                clip_id: midi_clip,
            },
            "点击选中 MIDI 片段（摆放 id）必须解析到 Ready，导入才进得了文件选择"
        );
        assert_eq!(
            resolve_score_import_target(&port, Some(midi_clip)),
            ScoreImportTarget::NoMidiClip,
            "片段池 id 不是摆放身份，不得冒充选中态"
        );
        // 旧实现的 `with_project` 双 Option 折叠：工程在、没选中时得到 Some(None)，
        // 被当成「可导入」继续走兜底落点；这条判据锁死三态，不许再折叠。
        let legacy = port.with_project(|project| {
            None::<yeban_model::EntityId>
                .filter(|id| crate::import_midi::is_midi_clip(project, *id))
        });
        assert_eq!(legacy, Some(None), "旧口径在现场确实是 Some(None)");
        assert_ne!(
            resolve_score_import_target(&port, None),
            ScoreImportTarget::Ready {
                track_id: midi_track,
                clip_id: midi_clip,
            },
            "三态解析不得把未选中折叠成可导入"
        );
    }

    #[test]
    fn score_import_error_texts_are_in_every_catalog() {
        const MSGIDS: [&str; 6] = [
            "未选中 MIDI 片段：先在编曲区选中一个 MIDI 片段，再导入。",
            "先选中一个 MIDI 片段，再重新导入",
            "当前工程未处于可编辑状态，无法导入 MusicXML。",
            "当前工程已被关闭，无法导入 MusicXML。",
            "MusicXML 解析失败：{}",
            "确认文件是 .musicxml / .mxl；如仍失败，请从源软件重新导出后再试",
        ];
        for msgid in MSGIDS {
            for lang in ALL.into_iter().filter(|lang| *lang != ZhCn) {
                let text = crate::i18n::tr_in(lang, msgid);
                assert_ne!(text, msgid, "{lang:?} 缺词表条目: {msgid}");
                // 日语正文本来就用汉字，不能按汉字判「回退中文」。
                assert!(
                    lang == crate::cli::Language::JaJp
                        || !text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                    "{lang:?} 回退到中文: {text}"
                );
            }
            if msgid.contains("{}") {
                let rendered =
                    crate::i18n::trf_in(ZhCn, msgid, &["/tmp/score.musicxml".to_owned()]);
                assert!(rendered.contains("/tmp/score.musicxml"));
            }
        }
    }

    #[test]
    fn cancel_status_is_localised_for_all_nine_languages() {
        let expected = [
            "正在取消导出…",
            "Cancelling the export…",
            "Export wird abgebrochen…",
            "Cancelando la exportación…",
            "Annulation de l'export…",
            "書き出しをキャンセル中…",
            "내보내기를 취소하는 중…",
            "Cancelando a exportação…",
            "Отмена экспорта…",
        ];
        for (lang, want) in ALL.into_iter().zip(expected) {
            assert_eq!(wav_cancel_status_text(lang), want);
        }
    }

    #[test]
    fn cancel_finished_is_localised_and_never_chinese_when_not_zh() {
        let expected = [
            "导出已经结束，没有可取消的任务",
            "The export has already ended; there is nothing to cancel",
            "Der Export ist bereits beendet; es gibt nichts abzubrechen",
            "La exportación ya ha terminado; no hay nada que cancelar",
            "L'export est déjà terminé ; rien à annuler",
            "書き出しはすでに終了しています。キャンセルするものはありません",
            "내보내기가 이미 끝났습니다. 취소할 작업이 없습니다",
            "A exportação já terminou; não há nada para cancelar",
            "Экспорт уже завершён; отменять нечего",
        ];
        for (lang, want) in ALL.into_iter().zip(expected) {
            assert_eq!(wav_cancel_finished_text(lang), want);
        }
        for lang in ALL.into_iter().filter(|l| *l != ZhCn) {
            assert!(
                !wav_cancel_finished_text(lang).contains("取消"),
                "{lang:?} 不得回退到中文"
            );
            assert!(
                !wav_cancel_status_text(lang).contains("正在取消"),
                "{lang:?} 不得回退到中文"
            );
        }
    }
}

/// T-FIX-2019682 F3：锁毒化后恢复取回内部值，不 panic。
#[cfg(all(test, feature = "in-process-mcp"))]
mod lock_recovering_tests {
    use super::lock_recovering;
    use std::sync::{Arc, Mutex};

    #[test]
    fn poisoned_lock_recovers_inner_value() {
        let mutex = Arc::new(Mutex::new(41_u32));
        let poisoner = Arc::clone(&mutex);
        let joined = std::thread::spawn(move || {
            let mut guard = poisoner.lock().expect("first lock");
            *guard += 1;
            panic!("poison the lock on purpose");
        })
        .join();
        assert!(joined.is_err(), "poisoner thread must panic");
        assert!(
            mutex.is_poisoned(),
            "lock must be poisoned for this criterion"
        );
        assert_eq!(*lock_recovering(&mutex), 42);
        *lock_recovering(&mutex) = 7;
        assert_eq!(*lock_recovering(&mutex), 7);
    }
}

/// T-FIX-2021405：预设库搜索无匹配、真空库未安装、清空恢复三态。
#[cfg(test)]
mod preset_search_empty_tests {
    use super::{filter_preset_rows, preset_library_empty_reason};

    fn rows(count: usize) -> Vec<crate::ui::PresetRowData> {
        (0..count)
            .map(|index| crate::ui::PresetRowData {
                id: format!("factory-{index}").into(),
                name: format!("工厂预设 {index}").into(),
                detail: "钢琴 · 0 个宏 · 0 条发送".into(),
                kind: "factory".into(),
                instrument: "钢琴".into(),
            })
            .collect()
    }

    #[test]
    fn search_no_match_names_query_and_total_not_sample_library() {
        let all = rows(7);
        assert!(filter_preset_rows(&all, "zzzz不存在关键词").is_empty());
        // 即使采样库同时未安装，有条目时的无匹配也只报搜索口径。
        let reason = preset_library_empty_reason("zzzz不存在关键词", all.len(), true);
        assert_eq!(
            reason,
            "没有匹配「zzzz不存在关键词」的条目（本类共 7 条；清空搜索框回到全部）"
        );
        assert!(!reason.contains("采样库未安装"));
    }

    #[test]
    fn truly_empty_library_reports_sample_library_not_installed() {
        assert!(filter_preset_rows(&[], "zzzz").is_empty());
        assert_eq!(
            preset_library_empty_reason("zzzz", 0, true),
            "采样库未安装；下载后工厂乐器预制会出现在这里。"
        );
        assert_eq!(
            preset_library_empty_reason("", 0, false),
            "用户库里还没有预设；先在当前轨上点「另存当前轨为预设」。"
        );
    }

    #[test]
    fn clearing_search_restores_all_rows() {
        let all = rows(7);
        assert!(filter_preset_rows(&all, "zzzz不存在关键词").is_empty());
        assert_eq!(filter_preset_rows(&all, "").len(), 7);
        assert_eq!(filter_preset_rows(&all, "  ").len(), 7);
    }
}
