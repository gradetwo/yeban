//! 自动相位对齐 GUI（Hub #711；T-FIX-2014082 异步化）。
//!
//! 入口：菜单「轨道 → 自动相位对齐...」（`app.slint` 的 `open-phase-align`）。
//! 测量与补偿语义全部复用 `yeban_mcp::domain::phase_align_auto::measure_phase_alignment`
//! （同一个 provider、同一套 `maxLagMs` / 轨存在性 / 同轨 / 低相关 / ±4800 采样门），
//! 本模块只做轨名解析、Slint 文本拼装与 `UndoPort::commit_ops`。
//!
//! # 异步化（T-FIX-2014082，按 `on_export_wav` 三段式）
//!
//! 旧形在事件循环线程上同步跑完整离线渲染（3 分钟工程 ~25–30 秒），窗口冻住。
//! 新形：校验仍在 UI 线程同步做 → spawn 前只拷贝测量真正需要的资产 → 单飞位
//! `compare_exchange` → 工作线程跑测量 → 进度走 2 秒 ticker → 完成经事件循环
//! 请 UI 线程排空（drain 回调在 UI 线程上提交/写状态）。
//!
//! 回写不用 `upgrade_in_event_loop` 闭包直接提交：`Rc<UndoPort>` 非 `Send`，
//! 闭包不能捕获它。照 instrument probe / sound library 的既定模式：工作线程把
//! 结果放进 Send 槽（`PENDING_PHASE_ALIGN_OUTCOME`），再经 `upgrade_in_event_loop`
//! 请 UI 线程 `invoke_phase_align_drain_requested()`；drain 回调在 UI 线程上
//! 读槽并应用（可触 `port`）。无事件循环代理时（Tier-1）闭包不执行，结果留槽，
//! 由判据直接 `invoke_phase_align_drain_requested()` 排空；worker 侧兜底只清在途
//! 标志——取消令牌故意不这里清，取消与否由 drain 时查位决定。
//!
//! 取消：`measure_phase_alignment` 本身无取消 token（trait 与 MCP 共享，穿 token
//! 超范围）；工作线程把测量跑完，drain 时查取消位——已取消则丢弃结果、显示
//! 「已取消，工程未变」、工程不提交。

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
///
/// 唯一置位点 = `on_run_phase_align` 的 spawn 前 `compare_exchange`；唯一清零点 =
/// drain 回写（以及 `upgrade_in_event_loop` 失败时的 worker 兜底）。
static PHASE_ALIGN_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// 当前相位对齐测量的取消令牌。与 `PHASE_ALIGN_IN_FLIGHT` 同生共死：spawn 前装、
/// 终局回写清。`cancel_phase_align` 只置位，不取走 Arc。
static PHASE_ALIGN_CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// 待排空的测量结果（Send 槽）。工作线程把 outcome 放进来，再经
/// `upgrade_in_event_loop` 请 UI 线程排空；drain 回调在 UI 线程上读槽并应用。
static PENDING_PHASE_ALIGN_OUTCOME: Mutex<Option<PhaseAlignPendingOutcome>> = Mutex::new(None);

/// T-FIX-2014082：相位对齐工作线程的句柄（`wait_for_pending_phase_align` 用它在
/// 判据里做确定性等待 —— 与 `wait_for_pending_export` 同一手法）。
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
///
/// 只置位，不取走 Arc、不清在途标志：取消与否由 drain 回写时查位决定；终局
/// 清零点只有 drain 回写（以及无事件循环代理时 worker 的在途标志兜底）。
pub fn cancel_phase_align() -> bool {
    let Ok(slot) = PHASE_ALIGN_CANCEL.lock() else {
        return false;
    };
    let Some(cancel) = slot.as_ref() else {
        return false;
    };
    cancel.store(true, Ordering::SeqCst);
    true
}

/// 判据专用：等待在途相位对齐 worker 收手；返回 `true` = 确实 join 到了一个 worker。
///
/// join 返回后 drain 请求闭包一定已在事件循环队列（有代理时），测试再
/// `drain_event_loop` 即确定性落地（⛔ 无 sleep / 无轮询 / 无超时）；无代理时
/// （Tier-1）结果留槽，测试直接 `invoke_phase_align_drain_requested()` 排空。
pub fn wait_for_pending_phase_align() -> bool {
    let Some(handle) = PENDING_PHASE_ALIGN_WORKER
        .lock()
        .ok()
        .and_then(|mut worker| worker.take())
    else {
        return false;
    };
    handle.join().is_ok()
}

/// 判据专用：把相位对齐在途标志、取消令牌与待排空结果复位（同一进程内多条判据
/// 互不影响）。⛔ 产品路径不调用它 —— 终局清零点只有 drain 回写与 worker 兜底。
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
    let index = usize::try_from(ui.get_selected_track_index()).ok()?;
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
/// `embedded_samples` 值（`arm_all` 为全部采样器轨武装内嵌 SFZ 时读它们）。
///
/// 磁盘 SFZ/样本走 `project_dir`，不走池；其余轨的音频不参与本次测量
/// （`render_stems_for_tracks_to_buffers` 只渲染两条 `wanted` 轨）。
fn needed_asset_hashes(
    project: &YebanProjectV1,
    reference: EntityId,
    target: EntityId,
) -> BTreeSet<AssetHash> {
    let mut hashes = BTreeSet::new();
    for track_id in [reference, target] {
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
        for placement in track.clips.values() {
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            if let ClipContent::Audio { asset, .. } = &entry.content {
                hashes.insert(asset.clone());
            }
        }
    }
    for hash_text in project.embedded_samples.values() {
        // 解析失败的哈希在池里不可能有对应键；测量时 `arm_embedded` 会报与
        // 全池路径相同的错，这里不提前失败。
        if let Ok(hash) = AssetHash::parse(hash_text) {
            hashes.insert(hash);
        }
    }
    hashes
}

/// 相位对齐测量期的省时进度 ticker（T-FIX-2014082；照 `spawn_wav_progress_ticker`
/// 的形状：50 ms 粒度等 stop，累计满 2 s 刷一次「已进行 N 秒」状态行）。
///
/// 只改状态行，不碰终局写点。测量结束由调用方 `stop.store(true)` 后 `join`
/// 收尾，保证终局状态行不被后续 tick 覆盖。窗口升级失败（无事件循环代理）
/// 时静默退出，⛔ 不影响测量本身。
fn spawn_phase_align_progress_ticker(
    weak: slint::Weak<MainWindow>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        // ⭐ T-FIX-2005386 同款：取消/终局必须**即时**收手，⛔ 不能让一次 2s 的 sleep
        // 把 worker 的 `stop + join` 再拖满 2s。这里用 50ms 粒度等 stop，只有累计
        // 满 2s 才刷一次「已进行 N 秒」状态行 ⇒ 进度文案节奏不变、取消延迟 ≤50ms。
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
///
/// 槽空时什么都不做（幂等：重复排空无害）。终局清零点：drain 一到就清在途标志
/// 与取消令牌，并把 `phase-align-running` 复位。取消检查在提交之前：已取消
/// 则丢弃结果、显示「已取消，工程未变」、工程不提交。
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
    // 终局清零点（T-FIX-1163 同款）：drain 一到就清在途标志与取消令牌。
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
            let Some(ui) = weak.upgrade() else {
                return;
            };
            ui.set_phase_align_open(true);
            // 测量在途时不清空状态行：进行中反馈（「正在测量相位…」/ ticker 秒表）
            // 必须留在界面上，直到 drain 写终局。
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
            // 关闭即取消：在途测量完成后 drain 会丢弃结果，工程不变。
            if phase_align_in_flight() {
                let _ = cancel_phase_align();
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_phase_align_open(false);
            }
        }
    });

    ui.on_cancel_phase_align({
        let weak = weak.clone();
        move || {
            // 立即反馈「正在取消…」；终局「已取消，工程未变」由 drain 回写。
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
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let Some(port) = &port else {
                return;
            };
            apply_pending_phase_align(&ui, port);
        }
    });

    ui.on_run_phase_align({
        let weak = weak.clone();
        let port = port.clone();
        let project_dir = project_dir.clone();
        move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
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
            // ⭐ T-FIX-2014082：spawn 前只拷贝测量真正需要的资产（两轨音频片段 +
            // 内嵌 SFZ），⛔ 不再整池收集（T-FIX-357 的教训：`UndoPort` 非 Send，
            // 池克隆必须在 UI 线程做，而整池克隆正是 3 分钟工程卡 UI 的主因之一）。
            // 池里没有的哈希这里跳过：测量时 provider 会报与全池路径相同的错。
            let needed = needed_asset_hashes(&project, reference, target);
            let mut assets = BTreeMap::new();
            for hash in needed {
                if let Some(bytes) = port.asset_bytes(&hash) {
                    assets.insert(hash, bytes);
                }
            }
            // ⭐ T-FIX-2014082：单飞——`compare_exchange` 是两次点击之间唯一的
            // 串行点；重复点击响亮拒绝（⛔ 不静默覆盖 / 不静默丢弃）。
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
                // 测量结束先停 ticker 并 join，保证终局状态行不被后续 tick 覆盖。
                progress_stop.store(true, Ordering::SeqCst);
                let _ = progress_ticker.join();
                // 结果进 Send 槽，再请 UI 线程排空（drain 回调在 UI 线程上提交/写状态）。
                if let Ok(mut slot) = PENDING_PHASE_ALIGN_OUTCOME.lock() {
                    *slot = Some(PhaseAlignPendingOutcome { outcome, apply });
                }
                let scheduled = weak2.upgrade_in_event_loop(move |ui| {
                    ui.invoke_phase_align_drain_requested();
                });
                // T-FIX-1163 同款兜底：无事件循环代理时（如 Tier-1 软件平台）闭包
                // 不会执行，在 worker 侧兜底清在途标志，⛔ 不把界面永久钉在
                // 「正在进行中」。取消令牌故意不这里清：取消与否由 drain 回写时
                // 查位决定，槽里的结果由判据直接排空。
                if scheduled.is_err() {
                    PHASE_ALIGN_IN_FLIGHT.store(false, Ordering::SeqCst);
                }
            });
            // ⭐ T-FIX-469：存句柄（判据 join 用）；并发测量时后者覆盖前者，与
            // 「一次模块操作」的串行语义一致（⛔ 不改变测量行为）。
            if let Ok(mut pending) = PENDING_PHASE_ALIGN_WORKER.lock() {
                *pending = Some(worker);
            }
        }
    });
}
