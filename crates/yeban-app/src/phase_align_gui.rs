//! 自动相位对齐 GUI（Hub #711；T-FIX-2014082 异步化）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::str::FromStr as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use slint::{ComponentHandle, Model as _};

use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::phase_align_auto::{self, PhaseAlignAutoOutcome};
use yeban_mcp::phase_align_auto_provider::RealPhaseAlignAutoProvider;
use yeban_mcp::song_overview_provider::ProviderContext;
use yeban_model::{AssetHash, ClipContent, EntityId, YebanProjectV1};

use crate::host;
use crate::ui::MainWindow;
use crate::undo::UndoPort;

/// T-FIX-2014082：相位对齐测量**在途**标志（与 `WAV_EXPORT_IN_FLIGHT` 同款口径）。
static PHASE_ALIGN_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// 当前相位对齐测量的取消令牌。与 `PHASE_ALIGN_IN_FLIGHT` 同生共死：spawn 前装、
static PHASE_ALIGN_CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// 待排空的测量结果（Send 槽）。工作线程把 outcome 放进来，再经
static PENDING_PHASE_ALIGN_OUTCOME: Mutex<Option<PhaseAlignPendingOutcome>> = Mutex::new(None);

/// T-FIX-2014082：相位对齐工作线程的句柄（`wait_for_pending_phase_align` 用它在
static PENDING_PHASE_ALIGN_WORKER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// 工作线程算出的测量结果（连同 `apply` 意图），等 UI 线程排空时应用。
struct PhaseAlignPendingOutcome {
    outcome: Result<PhaseAlignAutoOutcome, Fault>,
    apply: bool,
}

/// 相位对齐测量是否正在进行（判据用：终局后必须是 `false`）。
#[must_use]
pub fn phase_align_in_flight() -> bool {
    PHASE_ALIGN_IN_FLIGHT.load(Ordering::SeqCst)
}

/// 取消在途相位对齐测量；返回 `true` = 确实有一个在途 worker 已收到取消。
pub fn cancel_phase_align() -> bool {
    let slot = ok_or_return!(PHASE_ALIGN_CANCEL.lock(), false);
    let cancel = some_or_return!(slot.as_ref(), false);
    cancel.store(true, Ordering::SeqCst);
    true
}

/// 判据专用：等待在途相位对齐 worker 收手；返回 `true` = 确实 join 到了一个 worker。
pub fn wait_for_pending_phase_align() -> bool {
    let handle = some_or_return!(
        PENDING_PHASE_ALIGN_WORKER
            .lock()
            .ok()
            .and_then(|mut worker| worker.take()),
        false
    );
    handle.join().is_ok()
}

/// 判据专用：把相位对齐在途标志、取消令牌与待排空结果复位（同一进程内多条判据
pub fn reset_phase_align_in_flight_for_test() {
    PHASE_ALIGN_IN_FLIGHT.store(false, Ordering::SeqCst);
    if let Ok(mut slot) = PHASE_ALIGN_CANCEL.lock() {
        *slot = None;
    }
    if let Ok(mut slot) = PENDING_PHASE_ALIGN_OUTCOME.lock() {
        *slot = None;
    }
}

fn fault_text(fault: &Fault) -> String {
    match fault {
        Fault::Domain { message, .. } => message.clone(),
        Fault::Impl { error } => format!("{error:?}"),
    }
}

fn track_at(ui: &MainWindow, index: usize) -> Option<(EntityId, String)> {
    let ids = ui.get_track_ids();
    let names = ui.get_track_names();
    let id = ids.row_data(index)?;
    let name = names.row_data(index)?;
    EntityId::from_str(id.as_str())
        .ok()
        .map(|id| (id, name.to_string()))
}

fn selected_track(ui: &MainWindow) -> Option<(EntityId, String)> {
    let selected_id = ui.get_selected_track_id();
    let selected_id = selected_id.trim();
    if !selected_id.is_empty() {
        let ids = ui.get_track_ids();
        let count = ids.row_count();
        for index in 0..count {
            if let Some(id) = ids.row_data(index)
                && id.as_str() == selected_id
            {
                return track_at(ui, index);
            }
        }
    }
    // `MainWindow.selected_track_index` is 1-based (1..=N).
    let index = ui
        .get_selected_track_index()
        .checked_sub(1)
        .and_then(|idx| usize::try_from(idx).ok())?;
    track_at(ui, index)
}

fn first_other_track(ui: &MainWindow, exclude: EntityId) -> Option<(EntityId, String)> {
    let count = ui.get_track_ids().row_count();
    (0..count).find_map(|index| {
        let (id, name) = track_at(ui, index)?;
        (id != exclude).then_some((id, name))
    })
}

fn resolve_track(project: &YebanProjectV1, text: &str, param: &str) -> Result<EntityId, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("`{param}` 必填，必须是 26 字符 ULID"));
    }
    if let Ok(id) = EntityId::from_str(text) {
        if project.tracks.contains_key(&id) {
            return Ok(id);
        }
        let label = if param == "referenceTrackId" {
            "基准轨"
        } else {
            "目标轨"
        };
        return Err(format!("{label} {id} 不在工程里"));
    }
    let lower = text.to_lowercase();
    project
        .tracks
        .values()
        .find(|track| track.name.to_lowercase() == lower)
        .map(|track| track.id)
        .ok_or_else(|| format!("工程里没有名为 `{text}` 的轨"))
}

fn format_status(outcome: &PhaseAlignAutoOutcome) -> String {
    let data = &outcome.data;
    let lag_samples = data
        .get("lagSamples")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let lag_ms = data
        .get("lagMs")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let correlation = data
        .get("correlation")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let confidence = data
        .get("confidence")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let applied = data
        .get("applied")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let delay = data.get("appliedDelay").and_then(|value| {
        let before = value.get("delaySamplesBefore")?.as_i64()?;
        let after = value.get("delaySamplesAfter")?.as_i64()?;
        Some(format!("延时 {before}→{after} 采样"))
    });
    let polarity = data
        .get("appliedPolarity")
        .and_then(|value| value.get("invertAfter"))
        .and_then(serde_json::Value::as_bool)
        .map(|invert| format!("极性翻转={invert}"));
    let head = if applied {
        "已测量并补偿"
    } else {
        "只测量（未改工程）"
    };
    let mut parts = vec![
        head.to_owned(),
        format!("lag {lag_samples} 采样 / {lag_ms:.2} ms"),
        format!("ρ={correlation:.2}"),
        format!("confidence {confidence}"),
    ];
    if let Some(delay) = delay {
        parts.push(delay);
    }
    if let Some(polarity) = polarity {
        parts.push(polarity);
    }
    parts.join(" · ")
}

/// 测量真正需要的资产哈希：基准轨 + 目标轨的音频片段 asset ∪ 全部
fn needed_asset_hashes(
    project: &YebanProjectV1,
    reference: EntityId,
    target: EntityId,
) -> BTreeSet<AssetHash> {
    let mut hashes = BTreeSet::new();
    for track_id in [reference, target] {
        let track = some_or_continue!(project.tracks.get(&track_id));
        for placement in track.clips.values() {
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
            if let ClipContent::Audio { asset, .. } = &entry.content {
                hashes.insert(asset.clone());
            }
        }
    }
    for hash_text in project.embedded_samples.values() {
        if let Ok(hash) = AssetHash::parse(hash_text) {
            hashes.insert(hash);
        }
    }
    hashes
}

/// 相位对齐测量期的省时进度 ticker（T-FIX-2014082；照 `spawn_wav_progress_ticker`
fn spawn_phase_align_progress_ticker(
    weak: slint::Weak<MainWindow>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let poll = Duration::from_millis(50);
        let tick = Duration::from_secs(2);
        let mut elapsed = 0u64;
        let mut waited = Duration::ZERO;
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(poll);
            if stop.load(Ordering::SeqCst) {
                break;
            }
            waited += poll;
            if waited < tick {
                continue;
            }
            waited -= tick;
            elapsed += 2;
            let line = format!("正在测量相位…（已进行 {elapsed} 秒）");
            if weak
                .upgrade_in_event_loop(move |ui| {
                    ui.set_phase_align_status(line.into());
                })
                .is_err()
            {
                break;
            }
        }
    })
}

/// UI 线程入口：把槽里的测量结果应用到工程与界面（drain 回调调它）。
fn apply_pending_phase_align(ui: &MainWindow, port: &Rc<UndoPort>) {
    let pending = match PENDING_PHASE_ALIGN_OUTCOME
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    {
        Some(pending) => pending,
        None => return,
    };
    let cancelled = PHASE_ALIGN_CANCEL
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|token| token.load(Ordering::SeqCst)))
        .unwrap_or(false);
    PHASE_ALIGN_IN_FLIGHT.store(false, Ordering::SeqCst);
    if let Ok(mut slot) = PHASE_ALIGN_CANCEL.lock() {
        *slot = None;
    }
    ui.set_phase_align_running(false);
    if cancelled {
        ui.set_phase_align_status("已取消，工程未变".into());
        return;
    }
    match pending.outcome {
        Ok(outcome) => {
            if pending.apply && !outcome.ops.is_empty() {
                let ops = outcome.ops.clone();
                match port.commit_ops(host::now_ms(), &outcome.title, ops) {
                    Ok(id) => {
                        let mut status = format_status(&outcome);
                        status.push_str(&format!(" · 提交 {}", id.to_canonical_string()));
                        ui.set_phase_align_status(status.into());
                        host::reproject_now(ui, port);
                    }
                    Err(refusal) => {
                        ui.set_phase_align_status(format!("补偿被拒：{refusal}").into());
                    }
                }
            } else {
                ui.set_phase_align_status(format_status(&outcome).into());
            }
        }
        Err(fault) => {
            ui.set_phase_align_status(fault_text(&fault).into());
        }
    }
}

/// 接相位对齐对话框的打开 / 关闭 / 测量 / 取消 / 排空。
pub fn wire_phase_align_dialog(
    ui: &MainWindow,
    port: Option<Rc<UndoPort>>,
    project_dir: Option<PathBuf>,
) {
    let weak = ui.as_weak();
    ui.on_open_phase_align({
        let weak = weak.clone();
        move || {
            let ui = some_or_return!(weak.upgrade());
            ui.set_phase_align_open(true);
            if !phase_align_in_flight() {
                ui.set_phase_align_status("".into());
            }
            let (reference, target) = match selected_track(&ui) {
                Some((id, name)) => match first_other_track(&ui, id) {
                    Some((_, other)) => (name, other),
                    None => (name, String::new()),
                },
                None => match (track_at(&ui, 0), track_at(&ui, 1)) {
                    (Some((_, first)), Some((_, second))) => (first, second),
                    _ => (String::new(), String::new()),
                },
            };
            ui.set_phase_align_reference(reference.into());
            ui.set_phase_align_target(target.into());
        }
    });

    ui.on_close_phase_align({
        let weak = weak.clone();
        move || {
            if phase_align_in_flight() {
                let _ = cancel_phase_align();
            }
            if let Some(ui) = weak.upgrade() {
                let was_open = ui.get_phase_align_open();
                ui.set_phase_align_open(false);
                if was_open {
                    ui.invoke_focus_shortcut_layer();
                }
            }
        }
    });

    ui.on_cancel_phase_align({
        let weak = weak.clone();
        move || {
            if phase_align_in_flight()
                && cancel_phase_align()
                && let Some(ui) = weak.upgrade()
            {
                ui.set_phase_align_status("正在取消…".into());
            }
        }
    });

    ui.on_phase_align_drain_requested({
        let weak = weak.clone();
        let port = port.clone();
        move || {
            let ui = some_or_return!(weak.upgrade());
            let port = some_or_return!(&port);
            apply_pending_phase_align(&ui, port);
        }
    });

    ui.on_run_phase_align({
        let weak = weak.clone();
        let port = port.clone();
        let project_dir = project_dir.clone();
        move || {
            let ui = some_or_return!(weak.upgrade());
            let Some(port) = &port else {
                ui.set_phase_align_status("没有打开的工程（撤销端口未装配）".into());
                return;
            };
            let Some(project) = port.try_project() else {
                ui.set_phase_align_status("没有打开的工程".into());
                return;
            };
            let reference = match resolve_track(
                &project,
                ui.get_phase_align_reference().as_str(),
                "referenceTrackId",
            ) {
                Ok(id) => id,
                Err(message) => {
                    ui.set_phase_align_status(message.into());
                    return;
                }
            };
            let target = match resolve_track(
                &project,
                ui.get_phase_align_target().as_str(),
                "targetTrackId",
            ) {
                Ok(id) => id,
                Err(message) => {
                    ui.set_phase_align_status(message.into());
                    return;
                }
            };
            if reference == target {
                ui.set_phase_align_status(
                    "`referenceTrackId` 与 `targetTrackId` 不能是同一条轨：自己与自己没有时差可测"
                        .into(),
                );
                return;
            }
            let max_lag_text = ui.get_phase_align_max_lag_ms();
            let max_lag_text = max_lag_text.trim();
            let max_lag_ms = if max_lag_text.is_empty() {
                50.0
            } else {
                match max_lag_text.parse::<f64>() {
                    Ok(value) => value,
                    Err(_) => {
                        ui.set_phase_align_status("参数 `maxLagMs` 类型非法, 期望 `number`".into());
                        return;
                    }
                }
            };
            let apply = ui.get_phase_align_apply();
            let needed = needed_asset_hashes(&project, reference, target);
            let mut assets = BTreeMap::new();
            for hash in needed {
                if let Some(bytes) = port.asset_bytes(&hash) {
                    assets.insert(hash, bytes);
                }
            }
            if PHASE_ALIGN_IN_FLIGHT
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                ui.set_phase_align_status("正在测量相位对齐，请等这次完成后再运行。".into());
                return;
            }
            let cancel = Arc::new(AtomicBool::new(false));
            if let Ok(mut slot) = PHASE_ALIGN_CANCEL.lock() {
                *slot = Some(Arc::clone(&cancel));
            }
            ui.set_phase_align_status("正在测量相位…".into());
            ui.set_phase_align_running(true);
            let project_dir = project_dir.clone();
            let weak2 = weak.clone();
            let worker = std::thread::spawn(move || {
                let progress_stop = Arc::new(AtomicBool::new(false));
                let progress_ticker =
                    spawn_phase_align_progress_ticker(weak2.clone(), Arc::clone(&progress_stop));
                let provider = RealPhaseAlignAutoProvider::new(ProviderContext::shared(
                    project_dir,
                    Arc::new(assets),
                ));
                let outcome = phase_align_auto::measure_phase_alignment(
                    &project, &provider, reference, target, max_lag_ms, apply,
                );
                progress_stop.store(true, Ordering::SeqCst);
                let _ = progress_ticker.join();
                if let Ok(mut slot) = PENDING_PHASE_ALIGN_OUTCOME.lock() {
                    *slot = Some(PhaseAlignPendingOutcome { outcome, apply });
                }
                let scheduled = weak2.upgrade_in_event_loop(move |ui| {
                    ui.invoke_phase_align_drain_requested();
                });
                if scheduled.is_err() {
                    PHASE_ALIGN_IN_FLIGHT.store(false, Ordering::SeqCst);
                }
            });
            if let Ok(mut pending) = PENDING_PHASE_ALIGN_WORKER.lock() {
                *pending = Some(worker);
            }
        }
    });
}
