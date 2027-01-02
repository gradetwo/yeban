//! 音频片段的波形 / 采样编辑器入口与投影。
//!
//! 唯一事实源是当前工程 + 会话波形缓存：所有入口（双击、视图菜单、底栏
//! 编辑器页签、右键菜单、E 键）都走 [`open_waveform_editor_in_project`]，
//! 选择变化走 [`sync_selection_editor`]，波形批次完成后由
//! [`refresh_active_waveform_editor`] 刷新已有面板；非音频或缺失素材一律
//! 经 `report_notice` 响亮提示，绝不静默吞掉。

use slint::{ModelRc, VecModel};
use yeban_model::YebanProjectV1;
use yeban_model::project::{ClipContent, ClipPoolEntry};

use super::roll_editing::clip_placement_for;
use super::{current_language, report_notice};
use crate::ui::MainWindow;

/// 波形编辑器面板的峰值柱数（固定，与素材长度无关，避免缩放时重算包络）。
const EDITOR_WAVEFORM_BINS: usize = 160;

/// 片段内容类别：仅用于入口分流（音频打开波形编辑器，MIDI 保持钢琴卷帘）。
pub(super) enum WaveformClipKind {
    Audio,
    Midi,
    Unknown,
}

fn clip_kind_in_project(project: &YebanProjectV1, clip_ulid: &str) -> WaveformClipKind {
    let Some((_track_id, _placement_id, placement)) = clip_placement_for(project, clip_ulid) else {
        return WaveformClipKind::Unknown;
    };
    match project
        .clip_pool
        .get(&placement.clip_id)
        .map(|entry| &entry.content)
    {
        Some(ClipContent::Audio { .. }) => WaveformClipKind::Audio,
        Some(ClipContent::Midi { .. }) => WaveformClipKind::Midi,
        None => WaveformClipKind::Unknown,
    }
}

/// 只判断片段类别；缺失片段或 MIDI 都返回对应类别供入口分流。
pub(super) fn clip_entry_kind(project: &YebanProjectV1, clip_ulid: &str) -> WaveformClipKind {
    clip_kind_in_project(project, clip_ulid)
}

/// 选中片段是否是音频片段（E 键 / 选择同步用）。
pub(super) fn clip_is_audio(project: &YebanProjectV1, clip_ulid: &str) -> bool {
    matches!(
        clip_kind_in_project(project, clip_ulid),
        WaveformClipKind::Audio
    )
}

struct EditorSnapshot {
    title: String,
    detail: String,
    status: String,
    peaks: Vec<f32>,
    ready: bool,
    notice_error: bool,
}

fn audio_notice_text(label: &str, status: &str) -> String {
    let lang = current_language();
    crate::l9!(lang;
        format!("[波形编辑器] 已打开「{label}」：{status}");
        format!("[Waveform Editor] Opened \"{label}\": {status}");
        format!("[Éditeur de forme d'onde] « {label} » ouvert : {status}");
        format!("[Editor de forma de onda] Abierto «{label}»: {status}");
        format!("[Editor de forma de onda] Aberto “{label}”: {status}");
        format!("[波形エディター]「{label}」を開きました：{status}");
        format!("[파형 편집기] “{label}” 열림: {status}");
        format!("[Редактор формы волны] Открыт «{label}»: {status}");
        format!("[Wellenform-Editor] „{label}“ geöffnet: {status}")
    )
}

fn status_ready(peaks: usize) -> String {
    let lang = current_language();
    crate::l9!(lang;
        format!("波形就绪 · {peaks} 柱峰值 · 可采样编辑");
        format!("Waveform ready · {peaks} peak bins · sample editing available");
        format!("Forme d'onde prête · {peaks} barres de crête · édition d'échantillon disponible");
        format!("Forma de onda lista · {peaks} barras de pico · edición de muestra disponible");
        format!("Forma de onda pronta · {peaks} barras de pico · edição de amostra disponível");
        format!("波形準備完了 · {peaks} ピーク · サンプル編集可能");
        format!("파형 준비됨 · 피크 {peaks}개 · 샘플 편집 가능");
        format!("Форма волны готова · {peaks} пиковых столбцов · доступно редактирование сэмпла");
        format!("Wellenform bereit · {peaks} Spitzenbalken · Sample-Bearbeitung verfügbar")
    )
}

fn status_unanalyzed() -> String {
    let lang = current_language();
    crate::l9!(lang;
        "波形待分析 · 后台分析完成后自动刷新".to_owned();
        "Waveform pending analysis · refreshes automatically when background analysis finishes".to_owned();
        "Analyse de la forme d'onde en attente · actualisation automatique une fois l'analyse terminée".to_owned();
        "Forma de onda pendiente de análisis · se actualizará automáticamente al terminar".to_owned();
        "Forma de onda aguardando análise · atualiza automaticamente ao concluir".to_owned();
        "波形は分析待ちです · バックグラウンド分析完了後に自動更新されます".to_owned();
        "파형 분석 대기 중 · 백그라운드 분석이 끝나면 자동으로 새로고침됩니다".to_owned();
        "Форма волны ожидает анализа · обновится автоматически после завершения".to_owned();
        "Wellenform wartet auf Analyse · wird nach Abschluss automatisch aktualisiert".to_owned()
    )
}

fn status_failed() -> String {
    let lang = current_language();
    crate::l9!(lang;
        "波形不可用 · 音频资产解码失败（素材可能损坏或格式不支持）".to_owned();
        "Waveform unavailable · audio asset failed to decode (damaged or unsupported format)".to_owned();
        "Forme d'onde indisponible · échec du décodage de l'actif audio (fichier endommagé ou format non pris en charge)".to_owned();
        "Forma de onda no disponible · no se pudo decodificar el recurso de audio (dañado o formato no compatible)".to_owned();
        "Forma de onda indisponível · falha ao decodificar o ativo de áudio (corrompido ou formato não suportado)".to_owned();
        "波形は利用できません · 音声アセットのデコードに失敗しました（破損または未対応形式）".to_owned();
        "파형을 사용할 수 없음 · 오디오 자산 디코딩 실패(손상되었거나 지원되지 않는 형식)".to_owned();
        "Форма волны недоступна · не удалось декодировать аудиоактив (повреждён или формат не поддерживается)".to_owned();
        "Wellenform nicht verfügbar · Audiodatei konnte nicht dekodiert werden (beschädigt oder nicht unterstütztes Format)".to_owned()
    )
}

fn status_missing_asset() -> String {
    let lang = current_language();
    crate::l9!(lang;
        "波形不可用 · 工程资产索引里没有这份音频素材（资源缺失）".to_owned();
        "Waveform unavailable · audio asset is missing from the project asset index".to_owned();
        "Forme d'onde indisponible · actif audio absent de l'index des ressources du projet".to_owned();
        "Forma de onda no disponible · el recurso de audio falta en el índice de recursos del proyecto".to_owned();
        "Forma de onda indisponível · o ativo de áudio está ausente do índice de recursos do projeto".to_owned();
        "波形は利用できません · プロジェクトのアセット索引に音声素材がありません".to_owned();
        "파형을 사용할 수 없음 · 프로젝트 자산 인덱스에 오디오 자산이 없습니다".to_owned();
        "Форма волны недоступна · аудиоактив отсутствует в индексе ресурсов проекта".to_owned();
        "Wellenform nicht verfügbar · Audiodatei fehlt im Asset-Index des Projekts".to_owned()
    )
}

fn unnamed_clip_label() -> String {
    let lang = current_language();
    crate::l9!(lang;
        "未命名片段".to_owned();
        "Untitled Clip".to_owned();
        "Clip sans titre".to_owned();
        "Clip sin título".to_owned();
        "Clipe sem título".to_owned();
        "無題のクリップ".to_owned();
        "이름 없는 클립".to_owned();
        "Клип без названия".to_owned();
        "Unbenannter Clip".to_owned()
    )
}

fn build_editor_snapshot(project: &YebanProjectV1, clip_ulid: &str) -> Option<EditorSnapshot> {
    let (track_id, _placement_id, placement) = clip_placement_for(project, clip_ulid)?;
    let track = project.tracks.get(&track_id)?;
    let entry: &ClipPoolEntry = project.clip_pool.get(&placement.clip_id)?;
    let ClipContent::Audio {
        asset,
        gain_db,
        stretch_ratio,
        pitch_shift_cents,
        reverse,
        ..
    } = &entry.content
    else {
        return None;
    };
    let label: String = if entry.name.trim().is_empty() {
        unnamed_clip_label()
    } else {
        entry.name.clone()
    };
    let track_name = track.name.trim();
    let start_tick: u64 = placement.start_tick;
    let duration_ticks: u64 = placement.duration_ticks;
    let end_tick = start_tick.saturating_add(duration_ticks);
    let start_frame = placement.source_start_samples.unwrap_or(0);
    let frames = yeban_model::time_math::ticks_to_frames(
        placement.duration_ticks,
        project.bpm,
        yeban_model::ids::PPQ,
        project.audio_config.sample_rate.hz(),
    )
    .unwrap_or(0);
    let sample_rate = f64::from(project.audio_config.sample_rate.hz());
    let seconds = if sample_rate > 0.0 {
        frames as f64 / sample_rate
    } else {
        0.0
    };
    let asset_key = asset.to_string();
    let asset_present = !asset_key.is_empty() && project.assets.contains_key(asset);
    let peaks = if asset_present {
        crate::waveform_cache::peaks_for_clip(
            asset_key.as_str(),
            EDITOR_WAVEFORM_BINS,
            start_frame,
            frames,
            *stretch_ratio,
            *pitch_shift_cents,
            *reverse,
        )
    } else {
        Vec::new()
    };
    let (status, ready, notice_error) = if !asset_present || asset_key.is_empty() {
        (status_missing_asset(), false, true)
    } else if crate::waveform_cache::is_failed(asset_key.as_str()) {
        (status_failed(), false, true)
    } else if peaks.is_empty() {
        (status_unanalyzed(), false, false)
    } else {
        (status_ready(peaks.len()), true, false)
    };
    let fade_in = placement.fade_in_ticks.unwrap_or(0);
    let fade_out = placement.fade_out_ticks.unwrap_or(0);
    let loop_tag = if placement.loop_config.enabled {
        format!(
            " · Loop {}-{}",
            placement.loop_config.start_tick, placement.loop_config.end_tick
        )
    } else {
        String::new()
    };
    let reverse_tag = if *reverse { " · Reverse" } else { "" };
    let stretch_tag = if (*stretch_ratio - 1.0).abs() > f32::EPSILON {
        format!(" · Stretch {:.2}x", *stretch_ratio)
    } else {
        String::new()
    };
    let pitch_tag = if pitch_shift_cents.abs() > f32::EPSILON {
        format!(" · Pitch {:+.0} ct", *pitch_shift_cents)
    } else {
        String::new()
    };
    let detail = format!(
        "{label} · Track {track_name} · {start_tick}-{end_tick} tick ({duration_ticks} tick) · {seconds:.3} s · {gain_db:+.1} dB · Fade {fade_in}/{fade_out} tick{loop_tag}{reverse_tag}{stretch_tag}{pitch_tag}"
    );
    let title = format!("{label} · {track_name}");
    Some(EditorSnapshot {
        title,
        detail,
        status,
        peaks,
        ready,
        notice_error,
    })
}

fn clear_editor(ui: &MainWindow) {
    ui.set_waveform_editor_active(false);
    ui.set_waveform_editor_clip_ulid("".into());
    ui.set_waveform_editor_title("".into());
    ui.set_waveform_editor_detail("".into());
    ui.set_waveform_editor_status("".into());
    ui.set_waveform_editor_ready(false);
    ui.set_waveform_editor_peaks(ModelRc::new(VecModel::from(Vec::<f32>::new())));
}

fn apply_editor_snapshot(ui: &MainWindow, clip_ulid: &str, snapshot: EditorSnapshot) {
    ui.set_waveform_editor_active(true);
    ui.set_waveform_editor_clip_ulid(clip_ulid.into());
    ui.set_waveform_editor_title(snapshot.title.into());
    ui.set_waveform_editor_detail(snapshot.detail.into());
    ui.set_waveform_editor_status(snapshot.status.into());
    ui.set_waveform_editor_ready(snapshot.ready);
    ui.set_waveform_editor_peaks(ModelRc::new(VecModel::from(snapshot.peaks)));
}

fn show_editor_surface(ui: &MainWindow) {
    ui.set_last_edit_surface("roll".into());
    ui.set_show_lower_dock(true);
    if ui.get_console_tab() == 0 {
        // 与既有双击/底栏切换保持一致：仍刷新 Theme.active-dock-tab。
        ui.invoke_apply_dock_tab("pianoroll".into());
    } else {
        ui.set_console_tab(0);
    }
}

/// 选择变化时同步编辑器上下文：选中音频片段即让「编辑器」页签切到波形面，
/// 选中 MIDI/空选区则回到钢琴卷帘；不弹通知，避免选择操作刷屏。
pub(super) fn sync_selection_editor(
    ui: &MainWindow,
    project: &YebanProjectV1,
    primary: &str,
) -> bool {
    if primary.is_empty() {
        clear_editor(ui);
        return false;
    }
    let Some(snapshot) = build_editor_snapshot(project, primary) else {
        clear_editor(ui);
        return false;
    };
    apply_editor_snapshot(ui, primary, snapshot);
    true
}

/// 波形分析批次结束后刷新仍开着的编辑器；不改变当前活动页签。
pub(super) fn refresh_active_waveform_editor(ui: &MainWindow, project: &YebanProjectV1) {
    if !ui.get_waveform_editor_active() {
        return;
    }
    let clip_ulid = ui.get_waveform_editor_clip_ulid().to_string();
    if clip_ulid.is_empty() {
        clear_editor(ui);
        return;
    }
    let Some(snapshot) = build_editor_snapshot(project, clip_ulid.as_str()) else {
        clear_editor(ui);
        return;
    };
    apply_editor_snapshot(ui, clip_ulid.as_str(), snapshot);
}

fn report_open_failure(ui: &MainWindow, text: String) {
    report_notice(ui, text.as_str(), true);
}

fn report_open_success(ui: &MainWindow, label: &str, status: &str, error: bool) {
    let text = audio_notice_text(label, status);
    report_notice(ui, text.as_str(), error);
}

/// 在给定工程上下文中打开波形编辑器；缺失 / MIDI / 素材不可用都响亮提示。
pub(super) fn open_waveform_editor_in_project(
    ui: &MainWindow,
    project: &YebanProjectV1,
    requested_clip_ulid: &str,
) -> bool {
    let lang = current_language();
    let target = if requested_clip_ulid.trim().is_empty() {
        ui.get_selected_clip_ulid().to_string()
    } else {
        requested_clip_ulid.trim().to_owned()
    };
    if target.is_empty() {
        report_open_failure(
            ui,
            crate::l9!(lang;
                "[波形编辑器] 无法打开：当前没有选中片段，请先选中一个音频片段。".to_owned();
                "[Waveform Editor] Cannot open: no clip is selected. Select an audio clip first.".to_owned();
                "[Éditeur de forme d'onde] Impossible d'ouvrir : aucun clip sélectionné. Sélectionnez d'abord un clip audio.".to_owned();
                "[Editor de forma de onda] No se puede abrir: no hay ningún clip seleccionado. Selecciona primero un clip de audio.".to_owned();
                "[Editor de forma de onda] Não é possível abrir: nenhum clipe selecionado. Selecione primeiro um clipe de áudio.".to_owned();
                "[波形エディター] 開けません：クリップが選択されていません。先に音声クリップを選択してください。".to_owned();
                "[파형 편집기] 열 수 없음: 선택된 클립이 없습니다. 먼저 오디오 클립을 선택하세요.".to_owned();
                "[Редактор формы волны] Невозможно открыть: клип не выбран. Сначала выберите аудиоклип.".to_owned();
                "[Wellenform-Editor] Kann nicht geöffnet werden: kein Clip ausgewählt. Wählen Sie zuerst einen Audioclip aus.".to_owned()
            ),
        );
        return false;
    }
    let Some((_track_id, _placement_id, placement)) = clip_placement_for(project, target.as_str())
    else {
        report_open_failure(
            ui,
            crate::l9!(lang;
                format!("[波形编辑器] 无法打开：未找到片段 {target}（可能已被删除或来自其他工程）。");
                format!("[Waveform Editor] Cannot open: clip {target} was not found (it may have been deleted or belongs to another project).");
                format!("[Éditeur de forme d'onde] Impossible d'ouvrir : clip {target} introuvable (supprimé ou issu d'un autre projet).");
                format!("[Editor de forma de onda] No se puede abrir: no se encontró el clip {target} (puede haberse eliminado o ser de otro proyecto).");
                format!("[Editor de forma de onda] Não é possível abrir: clipe {target} não encontrado (pode ter sido excluído ou ser de outro projeto).");
                format!("[波形エディター] 開けません：クリップ {target} が見つかりません（削除済みか別プロジェクトの可能性があります）。");
                format!("[파형 편집기] 열 수 없음: 클립 {target}을(를) 찾을 수 없습니다(삭제되었거나 다른 프로젝트의 클립일 수 있음).");
                format!("[Редактор формы волны] Невозможно открыть: клип {target} не найден (возможно, удалён или относится к другому проекту).");
                format!("[Wellenform-Editor] Kann nicht geöffnet werden: Clip {target} nicht gefunden (möglicherweise gelöscht oder aus einem anderen Projekt).")
            ),
        );
        return false;
    };
    let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
        report_open_failure(
            ui,
            crate::l9!(lang;
                format!("[波形编辑器] 无法打开片段 {target}：片段池缺少内容定义（工程可能损坏）。");
                format!("[Waveform Editor] Cannot open clip {target}: clip pool content is missing (project may be damaged).");
                format!("[Éditeur de forme d'onde] Impossible d'ouvrir le clip {target} : contenu du pool manquant (projet peut-être endommagé).");
                format!("[Editor de forma de onda] No se puede abrir el clip {target}: falta el contenido en el pool (el proyecto puede estar dañado).");
                format!("[Editor de forma de onda] Não é possível abrir o clipe {target}: conteúdo ausente no pool (o projeto pode estar corrompido).");
                format!("[波形エディター] クリップ {target} を開けません：クリッププールの内容がありません（プロジェクトが破損している可能性があります）。");
                format!("[파형 편집기] 클립 {target}을(를) 열 수 없음: 클립 풀 내용이 없습니다(프로젝트가 손상되었을 수 있음).");
                format!("[Редактор формы волны] Невозможно открыть клип {target}: отсутствует содержимое пула клипов (проект может быть повреждён).");
                format!("[Wellenform-Editor] Clip {target} kann nicht geöffnet werden: Inhalt im Clip-Pool fehlt (Projekt möglicherweise beschädigt).")
            ),
        );
        return false;
    };
    if !matches!(entry.content, ClipContent::Audio { .. }) {
        let label = if entry.name.trim().is_empty() {
            unnamed_clip_label()
        } else {
            entry.name.clone()
        };
        report_open_failure(
            ui,
            crate::l9!(lang;
                format!("[波形编辑器] 无法打开「{label}」：该片段是 MIDI 片段，不是音频片段；请选中音频片段。");
                format!("[Waveform Editor] Cannot open \"{label}\": this is a MIDI clip, not an audio clip. Select an audio clip.");
                format!("[Éditeur de forme d'onde] Impossible d'ouvrir « {label} » : c'est un clip MIDI, pas un clip audio. Sélectionnez un clip audio.");
                format!("[Editor de forma de onda] No se puede abrir «{label}»: es un clip MIDI, no un clip de audio. Selecciona un clip de audio.");
                format!("[Editor de forma de onda] Não é possível abrir “{label}”: é um clipe MIDI, não um clipe de áudio. Selecione um clipe de áudio.");
                format!("[波形エディター]「{label}」を開けません：これは MIDI クリップであり、音声クリップではありません。音声クリップを選択してください。");
                format!("[파형 편집기] “{label}”을(를) 열 수 없음: MIDI 클립이며 오디오 클립이 아닙니다. 오디오 클립을 선택하세요.");
                format!("[Редактор формы волны] Невозможно открыть «{label}»: это MIDI-клип, а не аудиоклип. Выберите аудиоклип.");
                format!("[Wellenform-Editor] „{label}“ kann nicht geöffnet werden: Das ist ein MIDI-Clip, kein Audioclip. Wählen Sie einen Audioclip aus.")
            ),
        );
        return false;
    }
    let Some(snapshot) = build_editor_snapshot(project, target.as_str()) else {
        report_open_failure(
            ui,
            crate::l9!(lang;
                format!("[波形编辑器] 无法打开片段 {target}：片段元数据不完整。");
                format!("[Waveform Editor] Cannot open clip {target}: clip metadata is incomplete.");
                format!("[Éditeur de forme d'onde] Impossible d'ouvrir le clip {target} : métadonnées incomplètes.");
                format!("[Editor de forma de onda] No se puede abrir el clip {target}: los metadatos están incompletos.");
                format!("[Editor de forma de onda] Não é possível abrir o clipe {target}: metadados incompletos.");
                format!("[波形エディター] クリップ {target} を開けません：クリップのメタデータが不完全です。");
                format!("[파형 편집기] 클립 {target}을(를) 열 수 없음: 클립 메타데이터가 불완전합니다.");
                format!("[Редактор формы волны] Невозможно открыть клип {target}: метаданные клипа неполны.");
                format!("[Wellenform-Editor] Clip {target} kann nicht geöffnet werden: Clip-Metadaten sind unvollständig.")
            ),
        );
        return false;
    };
    let label = if entry.name.trim().is_empty() {
        unnamed_clip_label()
    } else {
        entry.name.clone()
    };
    let status = snapshot.status.clone();
    let notice_error = snapshot.notice_error;
    apply_editor_snapshot(ui, target.as_str(), snapshot);
    show_editor_surface(ui);
    report_open_success(ui, label.as_str(), status.as_str(), notice_error);
    true
}

/// 入口统一读点：有会话工程就按当前工程判定并打开，没有工程也响亮提示。
pub(super) fn open_waveform_editor_for_ui(
    ui: &MainWindow,
    port: Option<&crate::undo::UndoPort>,
    requested_clip_ulid: &str,
) -> bool {
    if let Some(port) = port
        && let Some(opened) = port.with_project(|project| {
            open_waveform_editor_in_project(ui, project, requested_clip_ulid)
        })
    {
        return opened;
    }
    let lang = current_language();
    report_open_failure(
        ui,
        crate::l9!(lang;
            "[波形编辑器] 无法打开：当前没有可读取的工程，请先打开或新建工程。".to_owned();
            "[Waveform Editor] Cannot open: no readable project is active. Open or create a project first.".to_owned();
            "[Éditeur de forme d'onde] Impossible d'ouvrir : aucun projet lisible n'est actif. Ouvrez ou créez d'abord un projet.".to_owned();
            "[Editor de forma de onda] No se puede abrir: no hay un proyecto legible activo. Abre o crea primero un proyecto.".to_owned();
            "[Editor de forma de onda] Não é possível abrir: não há um projeto legível ativo. Abra ou crie um projeto primeiro.".to_owned();
            "[波形エディター] 開けません：読み込み可能なプロジェクトがありません。先にプロジェクトを開くか作成してください。".to_owned();
            "[파형 편집기] 열 수 없음: 읽을 수 있는 프로젝트가 없습니다. 먼저 프로젝트를 열거나 새로 만드세요.".to_owned();
            "[Редактор формы волны] Невозможно открыть: нет доступного проекта. Сначала откройте или создайте проект.".to_owned();
            "[Wellenform-Editor] Kann nicht geöffnet werden: Kein lesbares Projekt aktiv. Öffnen oder erstellen Sie zuerst ein Projekt.".to_owned()
        ),
    );
    false
}
