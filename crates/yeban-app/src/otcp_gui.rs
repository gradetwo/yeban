//! OTCP pitch-correction GUI (Hub #711) - submit / poll / note table / deliver.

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

/// Human text for a `Fault`: domain failures use `message` verbatim (matching the MCP receipt).
fn fault_text(fault: &Fault) -> String {
    match fault {
        Fault::Domain { message, .. } => message.clone(),
        Fault::Impl { error } => format!("{error:?}"),
    }
}

fn param_error(message: impl Into<String>) -> Fault {
    Fault::domain(ErrorCode::InvalidParameterRange, message)
}

fn no_project_status() -> &'static str {
    crate::l9!(crate::host::current_language(); "没有打开的工程"; "No project is open"; "Aucun projet ouvert"; "No hay ningún proyecto abierto"; "Nenhum projeto aberto"; "開いているプロジェクトがありません"; "열린 프로젝트가 없습니다"; "Нет открытого проекта"; "Kein Projekt geöffnet")
}

fn no_project_no_undo_status() -> &'static str {
    crate::l9!(crate::host::current_language(); "没有打开的工程（撤销端口未装配）"; "No project is open (undo port not wired)"; "Aucun projet ouvert (port d'annulation non câblé)"; "No hay ningún proyecto abierto (puerto de deshacer no conectado)"; "Nenhum projeto aberto (porta de desfazer não conectada)"; "開いているプロジェクトがありません（アンドゥポート未接続）"; "열린 프로젝트가 없습니다(실행 취소 포트 미연결)"; "Нет открытого проекта (порт отмены не подключён)"; "Kein Projekt geöffnet (Undo-Port nicht verdrahtet)")
}

fn submit_first_status() -> &'static str {
    crate::l9!(crate::host::current_language(); "先提交任务，或填一个任务号"; "Submit a job first, or enter a job id"; "Envoyez d'abord une tâche, ou saisissez un id de tâche"; "Primero envía una tarea o escribe un id de tarea"; "Primeiro envie uma tarefa ou insira um id de tarefa"; "先にジョブを送信するか、ジョブ id を入力してください"; "먼저 작업을 제출하거나 작업 id를 입력하세요"; "Сначала отправьте задачу или введите id задачи"; "Übermitteln Sie zuerst einen Auftrag oder geben Sie eine Auftrags-ID ein")
}

fn selected_audio_clip(
    ui: &MainWindow,
    project: &YebanProjectV1,
) -> Result<(EntityId, EntityId, String), String> {
    let text = ui.get_selected_clip_ulid();
    let text = text.trim();
    if text.is_empty() {
        return Err(crate::l9!(crate::host::current_language(); "先在编曲视图里选一个音频片段"; "First select an audio clip in the arrangement view"; "Sélectionnez d'abord un clip audio dans la vue d'arrangement"; "Primero selecciona un clip de audio en la vista de arreglo"; "Primeiro selecione um clipe de áudio na vista de arranjo"; "まずアレンジ画面でオーディオクリップを選択してください"; "먼저 편곡 화면에서 오디오 클립을 선택하세요"; "Сначала выберите аудиоклип в окне аранжировки"; "Wählen Sie zuerst einen Audioclip in der Arrangement-Ansicht").to_owned());
    }
    let clip_id = EntityId::from_str(text)
        .map_err(|error| crate::l9!(crate::host::current_language(); format!("选中的片段 id 不是合法 ULID（{text}）：{error}"); format!("The selected clip id is not a valid ULID ({text}): {error}"); format!("L'id du clip sélectionné n'est pas un ULID valide ({text}) : {error}"); format!("El id del clip seleccionado no es un ULID válido ({text}): {error}"); format!("O id do clipe selecionado não é um ULID válido ({text}): {error}"); format!("選択したクリップの id は有効な ULID ではありません（{text}）：{error}"); format!("선택한 클립 id가 유효한 ULID가 아닙니다({text}): {error}"); format!("Id выбранного клипа не является допустимым ULID ({text}): {error}"); format!("Die ID des ausgewählten Clips ist keine gültige ULID ({text}): {error}")))?;
    let clip = project
        .clip_pool
        .get(&clip_id)
        .ok_or_else(|| crate::l9!(crate::host::current_language(); format!("片段 {clip_id} 已不在工程里"); format!("Clip {clip_id} is no longer in the project"); format!("Le clip {clip_id} n'est plus dans le projet"); format!("El clip {clip_id} ya no está en el proyecto"); format!("O clipe {clip_id} não está mais no projeto"); format!("クリップ {clip_id} はプロジェクトにありません"); format!("클립 {clip_id}이(가) 프로젝트에 더 이상 없습니다"); format!("Клипа {clip_id} больше нет в проекте"); format!("Clip {clip_id} ist nicht mehr im Projekt")))?;
    if !matches!(clip.content, ClipContent::Audio { .. }) {
        return Err(
            crate::l9!(crate::host::current_language(); format!("片段 {clip_id} 不是音频片段（OTCP 校正只接音频片段）"); format!("Clip {clip_id} is not an audio clip (OTCP correction only accepts audio clips)"); format!("Le clip {clip_id} n'est pas un clip audio (la correction OTCP n'accepte que les clips audio)"); format!("El clip {clip_id} no es un clip de audio (la corrección OTCP solo acepta clips de audio)"); format!("O clipe {clip_id} não é um clipe de áudio (a correção OTCP só aceita clipes de áudio)"); format!("クリップ {clip_id} はオーディオクリップではありません（OTCP 補正はオーディオクリップのみ対応）"); format!("클립 {clip_id}은(는) 오디오 클립이 아닙니다(OTCP 보정은 오디오 클립만 받습니다)"); format!("Клип {clip_id} не является аудиоклипом (коррекция OTCP принимает только аудиоклипы)"); format!("Clip {clip_id} ist kein Audioclip (die OTCP-Korrektur akzeptiert nur Audioclips)")),
        );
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
    Err(
        crate::l9!(crate::host::current_language(); format!("片段 {clip_id} 没有摆在任何音轨上"); format!("Clip {clip_id} is not placed on any track"); format!("Le clip {clip_id} n'est placé sur aucune piste"); format!("El clip {clip_id} no está colocado en ninguna pista"); format!("O clipe {clip_id} não está colocado em nenhuma faixa"); format!("クリップ {clip_id} はどのトラックにも配置されていません"); format!("클립 {clip_id}이(가) 어떤 트랙에도 배치되어 있지 않습니다"); format!("Клип {clip_id} не размещён ни на одной дорожке"); format!("Clip {clip_id} ist auf keiner Spur platziert")),
    )
}

fn parse_key_root(text: &str) -> Result<u8, Fault> {
    let text = text.trim();
    if text.is_empty() {
        return Err(param_error(
            crate::l9!(crate::host::current_language(); "`keyRoot` 必须是 0–11 的整数（C=0）"; "`keyRoot` must be an integer from 0 to 11 (C=0)"; "`keyRoot` doit être un entier de 0 à 11 (C=0)"; "`keyRoot` debe ser un entero de 0 a 11 (C=0)"; "`keyRoot` deve ser um inteiro de 0 a 11 (C=0)"; "`keyRoot` は 0–11 の整数でなければなりません（C=0）"; "`keyRoot`는 0–11의 정수여야 합니다(C=0)"; "`keyRoot` должен быть целым числом от 0 до 11 (C=0)"; "`keyRoot` muss eine ganze Zahl von 0 bis 11 sein (C=0)"),
        ));
    }
    let value = text
        .parse::<u64>()
        .map_err(|_| param_error(crate::l9!(crate::host::current_language(); "参数 `keyRoot` 类型非法, 期望 `integer`"; "Parameter `keyRoot` has an invalid type, expected `integer`"; "Le paramètre `keyRoot` a un type invalide, `integer` attendu"; "El parámetro `keyRoot` tiene un tipo no válido, se esperaba `integer`"; "O parâmetro `keyRoot` tem um tipo inválido, esperado `integer`"; "パラメータ `keyRoot` の型が不正です。`integer` が必要です"; "매개변수 `keyRoot`의 형식이 잘못되었습니다. `integer`가 필요합니다"; "Параметр `keyRoot` имеет недопустимый тип, ожидается `integer`"; "Parameter `keyRoot` hat einen ungültigen Typ, erwartet wird `integer`")))?;
    otcp::validate_key_root(value)
}

fn parse_tuning(text: &str) -> Result<f32, Fault> {
    let text = text.trim();
    if text.is_empty() {
        return otcp::validate_tuning_hz(440.0);
    }
    let value = text
        .parse::<f64>()
        .map_err(|_| param_error(crate::l9!(crate::host::current_language(); "参数 `tuningHz` 类型非法, 期望 `number`"; "Parameter `tuningHz` has an invalid type, expected `number`"; "Le paramètre `tuningHz` a un type invalide, `number` attendu"; "El parámetro `tuningHz` tiene un tipo no válido, se esperaba `number`"; "O parâmetro `tuningHz` tem um tipo inválido, esperado `number`"; "パラメータ `tuningHz` の型が不正です。`number` が必要です"; "매개변수 `tuningHz`의 형식이 잘못되었습니다. `number`가 필요합니다"; "Параметр `tuningHz` имеет недопустимый тип, ожидается `number`"; "Parameter `tuningHz` hat einen ungültigen Typ, erwartet wird `number`")))?;
    otcp::validate_tuning_hz(value)
}

fn note_rows(data: &serde_json::Value) -> Vec<SharedString> {
    let corrected_label = crate::l9!(crate::host::current_language(); "校正"; "Corrected"; "Corrigé"; "Corregido"; "Corrigido"; "補正"; "보정"; "Исправлено"; "Korrigiert");
    let kept_label = crate::l9!(crate::host::current_language(); "保持"; "Kept"; "Conservé"; "Conservado"; "Mantido"; "保持"; "유지"; "Сохранено"; "Behalten");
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
                if corrected { corrected_label } else { kept_label }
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
            crate::l9!(crate::host::current_language(); "交付可取"; "Delivery ready"; "Livraison prête"; "Entrega lista"; "Entrega pronta"; "交付可能"; "전달 가능"; "Доставка готова"; "Auslieferung bereit").to_owned()
        }
        Some(value) => value
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .map_or_else(
                || crate::l9!(crate::host::current_language(); "交付未就绪"; "Delivery not ready"; "Livraison pas prête"; "Entrega no lista"; "Entrega não pronta"; "交付の準備ができていません"; "전달 준비 안 됨"; "Доставка не готова"; "Auslieferung nicht bereit").to_owned(),
                |reason| crate::l9!(crate::host::current_language(); format!("交付未就绪（{reason}）"); format!("Delivery not ready ({reason})"); format!("Livraison pas prête ({reason})"); format!("Entrega no lista ({reason})"); format!("Entrega não pronta ({reason})"); format!("交付の準備ができていません（{reason}）"); format!("전달 준비 안 됨({reason})"); format!("Доставка не готова ({reason})"); format!("Auslieferung nicht bereit ({reason})")),
            ),
        None => crate::l9!(crate::host::current_language(); "交付未就绪"; "Delivery not ready"; "Livraison pas prête"; "Entrega no lista"; "Entrega não pronta"; "交付の準備ができていません"; "전달 준비 안 됨"; "Доставка не готова"; "Auslieferung nicht bereit").to_owned(),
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

/// Wire the OTCP dialog open / close / submit / poll / note table / deliver callbacks.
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
                let was_open = ui.get_otcp_open();
                ui.set_otcp_open(false);
                if was_open {
                    ui.invoke_focus_shortcut_layer();
                }
            }
        }
    });

    ui.on_otcp_submit({
        let weak = weak.clone();
        let port = port.clone();
        move || {
            let ui = some_or_return!(weak.upgrade());
            let Some(port) = &port else {
                ui.set_otcp_status(no_project_no_undo_status().into());
                return;
            };
            let Some(selected) = port.with_project(|project| selected_audio_clip(&ui, project))
            else {
                ui.set_otcp_status(no_project_status().into());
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
                Err(param_error(crate::l9!(crate::host::current_language(); "`scale` 必须是音阶名（major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor）"; "`scale` must be a scale name (major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor)"; "`scale` doit être un nom de gamme (major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor)"; "`scale` debe ser un nombre de escala (major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor)"; "`scale` deve ser um nome de escala (major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor)"; "`scale` は音階名でなければなりません（major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor）"; "`scale`는 음계 이름이어야 합니다(major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor)"; "`scale` должен быть названием гаммы (major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor)"; "`scale` muss ein Skalenname sein (major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor)")))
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
                ui.set_otcp_status(crate::l9!(crate::host::current_language(); "正在提交修音任务，请稍候…"; "Submitting the pitch-correction job, please wait…"; "Envoi de la tâche de correction de hauteur, veuillez patienter…"; "Enviando la tarea de corrección de tono, espera…"; "Enviando a tarefa de correção de altura, aguarde…"; "ピッチ補正ジョブを送信しています。お待ちください…"; "피치 보정 작업을 제출 중입니다. 잠시 기다려 주세요…"; "Отправка задачи коррекции высоты тона, подождите…"; "Pitch-Korrekturauftrag wird übermittelt, bitte warten…").into());
                return;
            }
            let Some(project) = port.try_project() else {
                SUBMIT_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                ui.set_otcp_status(no_project_status().into());
                return;
            };
            ui.set_otcp_clip_label(label.into());
            ui.set_otcp_status(crate::l9!(crate::host::current_language(); "正在后台解码并提交修音任务…"; "Decoding and submitting the pitch-correction job in the background…"; "Décodage et envoi de la tâche de correction de hauteur en arrière-plan…"; "Decodificando y enviando la tarea de corrección de tono en segundo plano…"; "Decodificando e enviando a tarefa de correção de altura em segundo plano…"; "バックグラウンドでデコードしてピッチ補正ジョブを送信しています…"; "백그라운드에서 디코딩하고 피치 보정 작업을 제출 중입니다…"; "Декодирование и отправка задачи коррекции высоты тона в фоне…"; "Pitch-Korrekturauftrag wird im Hintergrund dekodiert und übermittelt…").into());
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
                            ui.set_otcp_status(crate::l9!(crate::host::current_language(); format!("提交成功 · 任务 {} 运行中", outcome.job_id); format!("Submitted · Job {} is running", outcome.job_id); format!("Envoi réussi · Tâche {} en cours", outcome.job_id); format!("Envío correcto · Tarea {} en ejecución", outcome.job_id); format!("Envio concluído · Tarefa {} em execução", outcome.job_id); format!("送信成功 · ジョブ {} 実行中", outcome.job_id); format!("제출 성공 · 작업 {} 실행 중", outcome.job_id); format!("Отправлено · Задача {} выполняется", outcome.job_id); format!("Übermittelt · Auftrag {} läuft", outcome.job_id)).into());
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
                ui.set_otcp_status(submit_first_status().into());
                return;
            }
            let generation = POLL_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let project = port.as_ref().and_then(|port| port.try_project());
            ui.set_otcp_status(crate::l9!(crate::host::current_language(); "正在后台查询任务状态…"; "Checking the job status in the background…"; "Vérification de l'état de la tâche en arrière-plan…"; "Consultando el estado de la tarea en segundo plano…"; "Consultando o estado da tarefa em segundo plano…"; "バックグラウンドでジョブの状態を確認しています…"; "백그라운드에서 작업 상태를 조회 중입니다…"; "Проверка состояния задачи в фоне…"; "Auftragsstatus wird im Hintergrund abgefragt…").into());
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
                    ui.set_otcp_status(no_project_status().into());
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
            ui.set_otcp_status(crate::l9!(crate::host::current_language(); "正在后台读取音符表…"; "Reading the note table in the background…"; "Lecture du tableau des notes en arrière-plan…"; "Leyendo la tabla de notas en segundo plano…"; "Lendo a tabela de notas em segundo plano…"; "バックグラウンドでノート表を読み込んでいます…"; "백그라운드에서 노트 표를 읽는 중입니다…"; "Чтение таблицы нот в фоне…"; "Notentabelle wird im Hintergrund gelesen…").into());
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
                                ui.set_otcp_status(crate::l9!(crate::host::current_language(); format!("音符表 {count} 个"); format!("Note table: {count} notes"); format!("Tableau des notes : {count} notes"); format!("Tabla de notas: {count} notas"); format!("Tabela de notas: {count} notas"); format!("ノート表 {count} 件"); format!("노트 표 {count}개"); format!("Таблица нот: {count}"); format!("Notentabelle: {count} Noten")).into());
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
                ui.set_otcp_status(no_project_no_undo_status().into());
                return;
            };
            let job_id = ui.get_otcp_job_id().to_string();
            if job_id.trim().is_empty() {
                ui.set_otcp_status(submit_first_status().into());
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
                ui.set_otcp_status(crate::l9!(crate::host::current_language(); "正在交付修音结果，请稍候…"; "Delivering the pitch-correction result, please wait…"; "Livraison du résultat de correction de hauteur, veuillez patienter…"; "Entregando el resultado de la corrección de tono, espera…"; "Entregando o resultado da correção de altura, aguarde…"; "ピッチ補正結果を交付しています。お待ちください…"; "피치 보정 결과를 전달 중입니다. 잠시 기다려 주세요…"; "Доставка результата коррекции высоты тона, подождите…"; "Pitch-Korrekturergebnis wird ausgeliefert, bitte warten…").into());
                return;
            }
            let Some(project) = port.try_project() else {
                DELIVER_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                ui.set_otcp_status(no_project_status().into());
                return;
            };
            let seq = NEXT_DELIVER_JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            PENDING_DELIVER_PORTS.with(|map| {
                map.borrow_mut().insert(seq, Rc::clone(port));
            });
            ui.set_otcp_status(crate::l9!(crate::host::current_language(); "正在后台读取并验证修音交付结果…"; "Reading and verifying the pitch-correction delivery in the background…"; "Lecture et vérification de la livraison de correction de hauteur en arrière-plan…"; "Leyendo y verificando la entrega de la corrección de tono en segundo plano…"; "Lendo e verificando a entrega da correção de altura em segundo plano…"; "バックグラウンドでピッチ補正の交付結果を読み込んで検証しています…"; "백그라운드에서 피치 보정 전달 결과를 읽고 검증 중입니다…"; "Чтение и проверка доставки коррекции высоты тона в фоне…"; "Pitch-Korrekturauslieferung wird im Hintergrund gelesen und geprüft…").into());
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
                                ui.set_otcp_status(crate::l9!(crate::host::current_language(); format!("已交付 · 提交 {} · 任务 {job_id}", id.to_canonical_string()); format!("Delivered · Commit {} · Job {job_id}", id.to_canonical_string()); format!("Livré · Validation {} · Tâche {job_id}", id.to_canonical_string()); format!("Entregado · Confirmación {} · Tarea {job_id}", id.to_canonical_string()); format!("Entregue · Commit {} · Tarefa {job_id}", id.to_canonical_string()); format!("交付済み · コミット {} · ジョブ {job_id}", id.to_canonical_string()); format!("전달 완료 · 커밋 {} · 작업 {job_id}", id.to_canonical_string()); format!("Доставлено · Коммит {} · Задача {job_id}", id.to_canonical_string()); format!("Ausgeliefert · Commit {} · Auftrag {job_id}", id.to_canonical_string())).into());
                                host::reproject_now(&ui, &port);
                                let mark_weak = ui_weak.clone();
                                let id_str = id.to_canonical_string();
                                let _ = std::thread::Builder::new()
                                    .name("yeban-otcp-mark-delivered".to_owned())
                                    .spawn(move || {
                                        if let Err(fault) =
                                            otcp::mark_job_delivered(&job_id, "gui-direct")
                                        {
                                            let msg = crate::l9!(crate::host::current_language(); format!("已提交 {id_str}，但交付收据写失败：{}", fault_text(&fault)); format!("Submitted {id_str}, but writing the delivery receipt failed: {}", fault_text(&fault)); format!("Validé {id_str}, mais l'écriture du reçu de livraison a échoué : {}", fault_text(&fault)); format!("Confirmado {id_str}, pero no se pudo escribir el recibo de entrega: {}", fault_text(&fault)); format!("Commit feito {id_str}, mas a gravação do recibo de entrega falhou: {}", fault_text(&fault)); format!("コミット {id_str} 済みですが、交付レシートの書き込みに失敗しました：{}", fault_text(&fault)); format!("커밋 {id_str} 완료, 그러나 전달 영수증 기록 실패: {}", fault_text(&fault)); format!("Коммит {id_str} выполнен, но запись квитанции о доставке не удалась: {}", fault_text(&fault)); format!("Commit {id_str} erfolgt, aber das Schreiben der Auslieferungsquittung ist fehlgeschlagen: {}", fault_text(&fault)));
                                            let _ = mark_weak.upgrade_in_event_loop(move |ui| {
                                                ui.set_otcp_status(msg.into());
                                            });
                                        }
                                    });
                            }
                            Err(refusal) => {
                                ui.set_otcp_status(crate::l9!(crate::host::current_language(); format!("交付被拒：{refusal}"); format!("Delivery refused: {refusal}"); format!("Livraison refusée : {refusal}"); format!("Entrega rechazada: {refusal}"); format!("Entrega recusada: {refusal}"); format!("交付が拒否されました：{refusal}"); format!("전달 거부됨: {refusal}"); format!("Доставка отклонена: {refusal}"); format!("Auslieferung abgelehnt: {refusal}")).into());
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

#[cfg(test)]
mod tests {
    #[test]
    fn otcp_gui_copy_goes_through_l9() {
        let source = include_str!("otcp_gui.rs");
        let source = source.split("#[cfg(test)]").next().unwrap_or(source);
        let mut l9_lines = 0usize;
        for (index, line) in source.lines().enumerate() {
            if line.contains("l9!") {
                l9_lines += 1;
                assert!(
                    line.matches(';').count() >= 9,
                    "l9 invocation on line {} must carry nine language arms",
                    index + 1
                );
            }
            let has_han = line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
            assert!(
                !has_han || line.contains("l9!"),
                "hardcoded Han copy outside l9 on line {}: {line}",
                index + 1
            );
        }
        assert!(
            l9_lines >= 20,
            "expected the OTCP copy table, got {l9_lines}"
        );
        assert!(!super::no_project_status().is_empty());
        assert!(!super::no_project_no_undo_status().is_empty());
        assert!(!super::submit_first_status().is_empty());
    }
}
