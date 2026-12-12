//! OTCP 音高校正 GUI（Hub #711）——提交 / 轮询 / 音符表 / 交付四个面。

use std::rc::Rc;
use std::str::FromStr as _;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::otcp::{self, OtcpDeliveryParts};
use yeban_mcp::tools::ErrorCode;
use yeban_model::{AssetHash, ClipContent, EntityId, YebanProjectV1};

use crate::host;
use crate::ui::MainWindow;
use crate::undo::UndoPort;

/// `Fault` 的人话：领域失败原样用 `message`（与 MCP 回执逐字一致）。
fn fault_text(fault: &Fault) -> String {
    match fault {
        Fault::Domain { message, .. } => message.clone(),
        Fault::Impl { error } => format!("{error:?}"),
    }
}

fn param_error(message: impl Into<String>) -> Fault {
    Fault::domain(ErrorCode::InvalidParameterRange, message)
}

fn selected_audio_clip(
    ui: &MainWindow,
    project: &YebanProjectV1,
) -> Result<(EntityId, EntityId, String), String> {
    let text = ui.get_selected_clip_ulid();
    let text = text.trim();
    if text.is_empty() {
        return Err("先在编曲视图里选一个音频片段".to_owned());
    }
    let clip_id = EntityId::from_str(text)
        .map_err(|error| format!("选中的片段 id 不是合法 ULID（{text}）：{error}"))?;
    let clip = project
        .clip_pool
        .get(&clip_id)
        .ok_or_else(|| format!("片段 {clip_id} 已不在工程里"))?;
    if !matches!(clip.content, ClipContent::Audio { .. }) {
        return Err(format!(
            "片段 {clip_id} 不是音频片段（OTCP 校正只接音频片段）"
        ));
    }
    for track in project.tracks.values() {
        if track
            .clips
            .values()
            .any(|placement| placement.clip_id == clip_id)
        {
            return Ok((track.id, clip_id, format!("{} · {}", track.name, clip.name)));
        }
    }
    Err(format!("片段 {clip_id} 没有摆在任何音轨上"))
}

fn parse_key_root(text: &str) -> Result<u8, Fault> {
    let text = text.trim();
    if text.is_empty() {
        return Err(param_error("`keyRoot` 必须是 0–11 的整数（C=0）"));
    }
    let value = text
        .parse::<u64>()
        .map_err(|_| param_error("参数 `keyRoot` 类型非法, 期望 `integer`"))?;
    otcp::validate_key_root(value)
}

fn parse_tuning(text: &str) -> Result<f32, Fault> {
    let text = text.trim();
    if text.is_empty() {
        return otcp::validate_tuning_hz(440.0);
    }
    let value = text
        .parse::<f64>()
        .map_err(|_| param_error("参数 `tuningHz` 类型非法, 期望 `number`"))?;
    otcp::validate_tuning_hz(value)
}

fn note_rows(data: &serde_json::Value) -> Vec<SharedString> {
    let notes = data
        .get("notes")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    notes
        .iter()
        .map(|note| {
            let index = note
                .get("index")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let start = note
                .get("startContentSec")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0);
            let end = note
                .get("endContentSec")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0);
            let detected = note
                .get("detectedMidi")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let target = note
                .get("targetMidi")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let cents = note
                .get("offsetCents")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0);
            let corrected = note
                .get("corrected")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            SharedString::from(format!(
                "#{index:<3} {start:>6.2}–{end:>6.2}s  MIDI {detected:>3}→{target:<3}  {cents:+6.1}¢  {}",
                if corrected { "校正" } else { "保持" }
            ))
        })
        .collect()
}

fn set_note_rows(ui: &MainWindow, data: &serde_json::Value) {
    ui.set_otcp_notes_rows(ModelRc::new(VecModel::from(note_rows(data))));
}

fn job_status(data: &serde_json::Value) -> String {
    let status = data
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let before = data
        .get("notesBefore")
        .and_then(|value| value.get("count"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let after = data
        .get("notesAfter")
        .and_then(|value| value.get("count"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let delivery = match data.get("delivery") {
        Some(value) if value.get("ready").and_then(serde_json::Value::as_bool) == Some(true) => {
            "交付可取".to_owned()
        }
        Some(value) => value
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .map_or_else(
                || "交付未就绪".to_owned(),
                |reason| format!("交付未就绪（{reason}）"),
            ),
        None => "交付未就绪".to_owned(),
    };
    let asset = data
        .get("asset")
        .and_then(|value| value.get("path"))
        .and_then(serde_json::Value::as_str)
        .map_or_else(String::new, |path| format!(" · {path}"));
    let error = data
        .get("error")
        .and_then(|value| value.get("message"))
        .and_then(serde_json::Value::as_str)
        .map_or_else(String::new, |message| format!(" · {message}"));
    crate::l9!(crate::host::current_language(); format!("状态 {status} · 音符 {before}→{after} · {delivery}{asset}{error}"); format!("Status {status} · Notes {before}→{after} · {delivery}{asset}{error}"); format!("État {status} · Notes {before}→{after} · {delivery}{asset}{error}"); format!("Estado {status} · Notas {before}→{after} · {delivery}{asset}{error}"); format!("Status {status} · Notas {before}→{after} · {delivery}{asset}{error}"); format!("状態 {status} · ノート {before}→{after} · {delivery}{asset}{error}"); format!("상태 {status} · 노트 {before}→{after} · {delivery}{asset}{error}"); format!("Состояние {status} · Ноты {before}→{after} · {delivery}{asset}{error}"); format!("Status {status} · Noten {before}→{after} · {delivery}{asset}{error}"))
}

/// 接 OTCP 对话框的打开 / 关闭 / 提交 / 轮询 / 音符表 / 交付。
pub fn wire_otcp_dialog(ui: &MainWindow, port: Option<Rc<UndoPort>>) {
    let weak = ui.as_weak();
    ui.on_open_otcp({
        let weak = weak.clone();
        let port = port.clone();
        move || {
            let ui = some_or_return!(weak.upgrade());
            ui.set_otcp_open(true);
            ui.set_otcp_status("".into());
            if let Some(port) = &port
                && let Some(Ok((_, _, label))) =
                    port.with_project(|project| selected_audio_clip(&ui, project))
            {
                ui.set_otcp_clip_label(label.into());
            }
        }
    });

    ui.on_close_otcp({
        let weak = weak.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_otcp_open(false);
            }
        }
    });

    ui.on_otcp_submit({
        let weak = weak.clone();
        let port = port.clone();
        move || {
            let ui = some_or_return!(weak.upgrade());
            let Some(port) = &port else {
                ui.set_otcp_status("没有打开的工程（撤销端口未装配）".into());
                return;
            };
            let Some(selected) = port.with_project(|project| selected_audio_clip(&ui, project))
            else {
                ui.set_otcp_status("没有打开的工程".into());
                return;
            };
            let (track_id, clip_id, label) = match selected {
                Ok(value) => value,
                Err(message) => {
                    ui.set_otcp_status(message.into());
                    return;
                }
            };
            let key_root = match parse_key_root(ui.get_otcp_key_root().as_str()) {
                Ok(value) => value,
                Err(fault) => {
                    ui.set_otcp_status(fault_text(&fault).into());
                    return;
                }
            };
            let scale = ui.get_otcp_scale().to_string();
            let scale = if scale.trim().is_empty() {
                Err(param_error(
                    "`scale` 必须是音阶名（major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor）",
                ))
            } else {
                otcp::validate_scale(&scale)
            };
            let scale = match scale {
                Ok(value) => value,
                Err(fault) => {
                    ui.set_otcp_status(fault_text(&fault).into());
                    return;
                }
            };
            let mode = ui.get_otcp_mode();
            let mode = if mode.trim().is_empty() {
                "snapNotes".to_owned()
            } else {
                mode.to_string()
            };
            let mode = match otcp::validate_mode(&mode) {
                Ok(value) => value,
                Err(fault) => {
                    ui.set_otcp_status(fault_text(&fault).into());
                    return;
                }
            };
            let tuning_hz = match parse_tuning(ui.get_otcp_tuning_hz().as_str()) {
                Ok(value) => value,
                Err(fault) => {
                    ui.set_otcp_status(fault_text(&fault).into());
                    return;
                }
            };
            static SUBMIT_IN_FLIGHT: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if SUBMIT_IN_FLIGHT
                .compare_exchange(
                    false,
                    true,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_err()
            {
                ui.set_otcp_status("正在提交修音任务，请稍候…".into());
                return;
            }
            let Some(project) = port.try_project() else {
                SUBMIT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                ui.set_otcp_status("没有打开的工程".into());
                return;
            };
            ui.set_otcp_clip_label(label.into());
            ui.set_otcp_status("正在后台解码并提交修音任务…".into());
            let assets_shared: std::collections::BTreeMap<AssetHash, std::sync::Arc<Vec<u8>>> =
                port.assets_for_save_shared().into_iter().collect();
            let worker_weak = weak.clone();
            let spawned = std::thread::Builder::new()
                .name("yeban-otcp-submit".to_owned())
                .spawn(move || {
                    let outcome = otcp::submit_correction(
                        &project,
                        |hash| assets_shared.get(hash).map(|arc| (**arc).clone()),
                        track_id,
                        clip_id,
                        key_root,
                        scale,
                        mode,
                        tuning_hz,
                        true,
                        false,
                        Vec::new(),
                    );
                    SUBMIT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                    let _ = worker_weak.upgrade_in_event_loop(move |ui| match outcome {
                        Ok(outcome) => {
                            ui.set_otcp_job_id(outcome.job_id.as_str().into());
                            ui.set_otcp_status(
                                format!("提交成功 · 任务 {} 运行中", outcome.job_id).into(),
                            );
                        }
                        Err(fault) => ui.set_otcp_status(fault_text(&fault).into()),
                    });
                });
            if let Err(err) = spawned {
                SUBMIT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                ui.set_otcp_status(crate::l9!(crate::host::current_language(); format!("启动后台提交失败：{err}"); format!("Failed to start the background submission: {err}"); format!("Échec du démarrage de l'envoi en arrière-plan : {err}"); format!("No se pudo iniciar el envío en segundo plano: {err}"); format!("Falha ao iniciar o envio em segundo plano: {err}"); format!("バックグラウンド送信の開始に失敗しました：{err}"); format!("백그라운드 제출 시작 실패: {err}"); format!("Не удалось запустить фоновую отправку: {err}"); format!("Hintergrundübermittlung konnte nicht gestartet werden: {err}")).into());
            }
        }
    });

    ui.on_otcp_poll({
        let weak = weak.clone();
        let port = port.clone();
        move || {
            static POLL_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let ui = some_or_return!(weak.upgrade());
            let job_id = ui.get_otcp_job_id().to_string();
            if job_id.trim().is_empty() {
                ui.set_otcp_status("先提交任务，或填一个任务号".into());
                return;
            }
            let generation = POLL_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let project = port.as_ref().and_then(|port| port.try_project());
            ui.set_otcp_status("正在后台查询任务状态…".into());
            let worker_weak = weak.clone();
            let _ = std::thread::Builder::new()
                .name("yeban-otcp-poll".to_owned())
                .spawn(move || {
                    let res = otcp::job_data(&job_id, project.as_ref());
                    let _ = worker_weak.upgrade_in_event_loop(move |ui| {
                        if POLL_GEN.load(std::sync::atomic::Ordering::SeqCst) != generation {
                            return;
                        }
                        match res {
                            Ok(data) => {
                                ui.set_otcp_status(job_status(&data).into());
                                if data.get("status").and_then(serde_json::Value::as_str)
                                    == Some("succeeded")
                                {
                                    let notes = if data
                                        .get("notesAfter")
                                        .and_then(|value| value.get("count"))
                                        .and_then(serde_json::Value::as_u64)
                                        .unwrap_or(0)
                                        > 0
                                    {
                                        data.get("notesAfter")
                                    } else {
                                        data.get("notesBefore")
                                    };
                                    if let Some(notes) = notes {
                                        set_note_rows(&ui, notes);
                                    }
                                }
                            }
                            Err(fault) => ui.set_otcp_status(fault_text(&fault).into()),
                        }
                    });
                });
        }
    });

    ui.on_otcp_notes({
        let weak = weak.clone();
        let port = port.clone();
        move || {
            static NOTES_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let ui = some_or_return!(weak.upgrade());
            let job_id = ui.get_otcp_job_id().to_string();
            enum NotesQuery {
                ByJob(String),
                ByClip(EntityId, EntityId),
            }
            let query = if job_id.trim().is_empty() {
                let Some(selected) = port.as_ref().and_then(|port| {
                    port.with_project(|project| selected_audio_clip(&ui, project))
                }) else {
                    ui.set_otcp_status("没有打开的工程".into());
                    return;
                };
                match selected {
                    Ok((track_id, clip_id, _)) => NotesQuery::ByClip(track_id, clip_id),
                    Err(message) => {
                        ui.set_otcp_status(message.into());
                        return;
                    }
                }
            } else {
                NotesQuery::ByJob(job_id)
            };
            let generation = NOTES_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            ui.set_otcp_status("正在后台读取音符表…".into());
            let worker_weak = weak.clone();
            let _ = std::thread::Builder::new()
                .name("yeban-otcp-notes".to_owned())
                .spawn(move || {
                    let result = match query {
                        NotesQuery::ByJob(id) => {
                            otcp::notes_data_for_job(&id).map_err(|fault| fault_text(&fault))
                        }
                        NotesQuery::ByClip(track_id, clip_id) => {
                            otcp::notes_data_for_clip(&track_id, &clip_id)
                                .map_err(|fault| fault_text(&fault))
                        }
                    };
                    let _ = worker_weak.upgrade_in_event_loop(move |ui| {
                        if NOTES_GEN.load(std::sync::atomic::Ordering::SeqCst) != generation {
                            return;
                        }
                        match result {
                            Ok(data) => {
                                set_note_rows(&ui, &data);
                                let count = data
                                    .get("totalCount")
                                    .and_then(serde_json::Value::as_u64)
                                    .unwrap_or(0);
                                ui.set_otcp_status(format!("音符表 {count} 个").into());
                            }
                            Err(message) => ui.set_otcp_status(message.into()),
                        }
                    });
                });
        }
    });

    ui.on_otcp_deliver({
        let weak = weak.clone();
        let port = port.clone();
        move || {
            static DELIVER_IN_FLIGHT: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            static NEXT_DELIVER_JOB: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(1);
            thread_local! {
                static PENDING_DELIVER_PORTS: std::cell::RefCell<
                    std::collections::BTreeMap<u64, Rc<UndoPort>>,
                > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
            }
            let ui = some_or_return!(weak.upgrade());
            let Some(port) = &port else {
                ui.set_otcp_status("没有打开的工程（撤销端口未装配）".into());
                return;
            };
            let job_id = ui.get_otcp_job_id().to_string();
            if job_id.trim().is_empty() {
                ui.set_otcp_status("先提交任务，或填一个任务号".into());
                return;
            }
            if DELIVER_IN_FLIGHT
                .compare_exchange(
                    false,
                    true,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_err()
            {
                ui.set_otcp_status("正在交付修音结果，请稍候…".into());
                return;
            }
            let Some(project) = port.try_project() else {
                DELIVER_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                ui.set_otcp_status("没有打开的工程".into());
                return;
            };
            let seq = NEXT_DELIVER_JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            PENDING_DELIVER_PORTS.with(|map| {
                map.borrow_mut().insert(seq, Rc::clone(port));
            });
            ui.set_otcp_status("正在后台读取并验证修音交付结果…".into());
            let worker_weak = weak.clone();
            let spawned = std::thread::Builder::new()
                .name("yeban-otcp-deliver".to_owned())
                .spawn(move || {
                    let prepared = otcp::delivery_for_job(&project, &job_id).map(|parts| {
                        let hash = AssetHash::of_bytes(&parts.asset_bytes);
                        (parts, hash)
                    });
                    let ui_weak = worker_weak.clone();
                    let delivered = worker_weak.upgrade_in_event_loop(move |ui| {
                        DELIVER_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                        let port = PENDING_DELIVER_PORTS.with(|map| map.borrow_mut().remove(&seq));
                        let Some(port) = port else {
                            return;
                        };
                        let (parts, hash) = match prepared {
                            Ok(pair) => pair,
                            Err(fault) => {
                                ui.set_otcp_status(fault_text(&fault).into());
                                return;
                            }
                        };
                        let OtcpDeliveryParts {
                            ops,
                            asset_bytes,
                            title,
                            ..
                        } = parts;
                        let inserted = port.insert_asset(hash, asset_bytes);
                        let _ = inserted;
                        match port.commit_ops(host::now_ms(), &title, ops) {
                            Ok(id) => {
                                ui.set_otcp_status(
                                    format!(
                                        "已交付 · 提交 {} · 任务 {job_id}",
                                        id.to_canonical_string()
                                    )
                                    .into(),
                                );
                                host::reproject_now(&ui, &port);
                                let mark_weak = ui_weak.clone();
                                let id_str = id.to_canonical_string();
                                let _ = std::thread::Builder::new()
                                    .name("yeban-otcp-mark-delivered".to_owned())
                                    .spawn(move || {
                                        if let Err(fault) =
                                            otcp::mark_job_delivered(&job_id, "gui-direct")
                                        {
                                            let msg = format!(
                                                "已提交 {id_str}，但交付收据写失败：{}",
                                                fault_text(&fault)
                                            );
                                            let _ = mark_weak.upgrade_in_event_loop(move |ui| {
                                                ui.set_otcp_status(msg.into());
                                            });
                                        }
                                    });
                            }
                            Err(refusal) => {
                                ui.set_otcp_status(format!("交付被拒：{refusal}").into());
                            }
                        }
                    });
                    if delivered.is_err() {
                        DELIVER_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                    }
                });
            if let Err(err) = spawned {
                DELIVER_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                PENDING_DELIVER_PORTS.with(|map| {
                    map.borrow_mut().remove(&seq);
                });
                ui.set_otcp_status(crate::l9!(crate::host::current_language(); format!("启动后台交付失败：{err}"); format!("Failed to start the background delivery: {err}"); format!("Échec du démarrage de la livraison en arrière-plan : {err}"); format!("No se pudo iniciar la entrega en segundo plano: {err}"); format!("Falha ao iniciar a entrega em segundo plano: {err}"); format!("バックグラウンド交付の開始に失敗しました：{err}"); format!("백그라운드 전달 시작 실패: {err}"); format!("Не удалось запустить фоновую доставку: {err}"); format!("Hintergrundauslieferung konnte nicht gestartet werden: {err}")).into());
            }
        }
    });
}
