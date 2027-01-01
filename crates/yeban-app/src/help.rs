//! 帮助系统的宿主应用层：把手册 / 速查 / 引导 / 课程四块的数据面写进

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;

use slint::{ModelRc, SharedString, VecModel};
use yeban_model::ids::EntityId;

use crate::cli::Language;
use crate::help_state::{self, ActiveLesson, HelpState};
use crate::lessons::{self, Lesson};
use crate::manual;
use crate::silence_check::{self, Snapshot};
use crate::ui::{
    HelpShortcutRow, LessonRow, MainWindow, ManualLine as UiManualLine,
    SilenceCheckRow as UiSilenceCheckRow,
};
use crate::undo::UndoPort;

/// 打开用户手册：写入章节目录并呈现当前章（首次打开是第一章）。
pub fn open_manual(ui: &MainWindow) {
    let titles: Vec<SharedString> = manual::CHAPTERS
        .iter()
        .map(|chapter| SharedString::from(chapter.title))
        .collect();
    ui.set_manual_chapters(ModelRc::new(VecModel::from(titles)));
    apply_manual_chapter(ui, ui.get_manual_chapter_index());
    ui.set_help_manual_open(true);
}

/// 呈现某一章（下标夹紧到合法范围）。
pub fn apply_manual_chapter(ui: &MainWindow, index: i32) {
    let index = usize::try_from(index)
        .unwrap_or(0)
        .min(manual::CHAPTERS.len() - 1);
    let chapter = &manual::CHAPTERS[index];
    let lines: Vec<UiManualLine> = manual::parse_chapter(chapter.markdown)
        .into_iter()
        .map(|line| UiManualLine {
            text: SharedString::from(line.text.as_str()),
            level: i32::from(line.level),
        })
        .collect();
    ui.set_manual_lines(ModelRc::new(VecModel::from(lines)));
    ui.set_manual_chapter_index(i32::try_from(index).unwrap_or(0));
}

/// 关闭用户手册。
pub fn close_manual(ui: &MainWindow) {
    ui.set_help_manual_open(false);
}

/// 按锚点打开帮助的结果（T-FIX-487）：调用方只看这个枚举，
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpTopicOutcome {
    /// 已打开某章（值为章节 id）。
    OpenedChapter(&'static str),
    /// 已打开某个既有帮助入口（值为命令名）。
    OpenedEntry(&'static str),
    /// 锚点已知但正文未入 main：什么都没打开，已报提示。
    Missing,
    /// 锚点在应用外：什么都没打开，已报提示。
    External,
    /// 注册表里没有这个锚点：什么都没打开，已报提示。
    Unknown,
}

/// 按锚点打开帮助的唯一入口（T-FIX-487）：注册表精确匹配
pub fn open_help_topic(ui: &MainWindow, anchor: &str, port: &Rc<UndoPort>) -> HelpTopicOutcome {
    use manual::HelpTopicStatus;
    let Some(row) = manual::resolve_help_anchor(anchor) else {
        crate::host::report_notice(
            ui,
            &help_topic_notice(HelpTopicNotice::Unknown, anchor),
            false,
        );
        return HelpTopicOutcome::Unknown;
    };
    if !row.is_covered() {
        let notice = match row.status {
            HelpTopicStatus::Missing => HelpTopicNotice::Missing,
            HelpTopicStatus::External => HelpTopicNotice::External,
            HelpTopicStatus::Present => unreachable!("is_covered() 已排除 Present"),
        };
        crate::host::report_notice(ui, &help_topic_notice(notice, anchor), false);
        return match row.status {
            HelpTopicStatus::Missing => HelpTopicOutcome::Missing,
            HelpTopicStatus::External => HelpTopicOutcome::External,
            HelpTopicStatus::Present => unreachable!("is_covered() 已排除 Present"),
        };
    }
    match (row.chapter, row.entry) {
        (Some(chapter_id), None) => {
            if let Some(index) = manual::chapter_index(chapter_id) {
                ui.set_manual_chapter_index(i32::try_from(index).unwrap_or(0));
            }
            open_manual(ui);
            HelpTopicOutcome::OpenedChapter(chapter_id)
        }
        (None, Some(entry)) => {
            match entry {
                "help-manual" => open_manual(ui),
                "help-shortcuts" => open_shortcuts(ui),
                "help-about" => open_about(ui),
                // 旧锚点拼写仍可打开同一入口（别名单一来源在 manual::HELP_ANCHOR_ALIASES）。
                "help-onboarding" | "getting-started-onboarding" => open_onboarding(ui),
                "help-lessons" => open_lessons(ui, port),
                _ => return HelpTopicOutcome::Unknown,
            }
            HelpTopicOutcome::OpenedEntry(entry)
        }
        _ => {
            crate::host::report_notice(
                ui,
                &help_topic_notice(HelpTopicNotice::Unknown, anchor),
                false,
            );
            HelpTopicOutcome::Unknown
        }
    }
}

/// 按锚点打不开时的提示事项（T-FIX-487）：三档闭集，锚点名原样进占位、不译。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelpTopicNotice {
    /// 已知主题但正文未入 main。
    Missing,
    /// 主题在应用外。
    External,
    /// 注册表里没有这个锚点。
    Unknown,
}

/// 按当前语言渲染一条按锚点打不开的提示。
fn help_topic_notice(notice: HelpTopicNotice, anchor: &str) -> String {
    help_topic_notice_in(notice, anchor, crate::host::current_language())
}

/// 在 `lang` 下的完整展示文案。锚点名是命令参数，原样进占位、不译。
#[must_use]
fn help_topic_notice_in(notice: HelpTopicNotice, anchor: &str, lang: Language) -> String {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match (notice, lang) {
        (HelpTopicNotice::Missing, ZhCn) => {
            format!("帮助主题「{anchor}」还没有正文，暂未提供")
        }
        (HelpTopicNotice::Missing, EnUs) => {
            format!("Help topic “{anchor}” has no content yet and is not available")
        }
        (HelpTopicNotice::Missing, FrFr) => {
            format!(
                "Le sujet d’aide « {anchor} » n’a pas encore de contenu et n’est pas disponible"
            )
        }
        (HelpTopicNotice::Missing, EsEs) => {
            format!("El tema de ayuda «{anchor}» aún no tiene contenido y no está disponible")
        }
        (HelpTopicNotice::Missing, PtBr) => {
            format!("O tópico de ajuda “{anchor}” ainda não tem conteúdo e não está disponível")
        }
        (HelpTopicNotice::Missing, JaJp) => {
            format!("ヘルプトピック「{anchor}」にはまだ本文がなく、利用できません")
        }
        (HelpTopicNotice::Missing, KoKr) => {
            format!("도움말 주제 “{anchor}”에는 아직 내용이 없어 이용할 수 없습니다")
        }
        (HelpTopicNotice::Missing, RuRu) => {
            format!("У раздела справки «{anchor}» пока нет содержания, он недоступен")
        }
        (HelpTopicNotice::Missing, DeDe) => {
            format!("Zum Hilfethema „{anchor}“ gibt es noch keinen Inhalt, es ist nicht verfügbar")
        }
        (HelpTopicNotice::External, ZhCn) => {
            format!("帮助主题「{anchor}」在应用外，应用内暂未提供")
        }
        (HelpTopicNotice::External, EnUs) => {
            format!("Help topic “{anchor}” lives outside the app and is not available here")
        }
        (HelpTopicNotice::External, FrFr) => {
            format!(
                "Le sujet d’aide « {anchor} » se trouve hors de l’application et n’est pas disponible ici"
            )
        }
        (HelpTopicNotice::External, EsEs) => {
            format!(
                "El tema de ayuda «{anchor}» está fuera de la aplicación y no está disponible aquí"
            )
        }
        (HelpTopicNotice::External, PtBr) => {
            format!(
                "O tópico de ajuda “{anchor}” está fora do aplicativo e não está disponível aqui"
            )
        }
        (HelpTopicNotice::External, JaJp) => {
            format!("ヘルプトピック「{anchor}」はアプリの外部にあり、ここでは利用できません")
        }
        (HelpTopicNotice::External, KoKr) => {
            format!("도움말 주제 “{anchor}”는 앱 외부에 있어 여기에서는 이용할 수 없습니다")
        }
        (HelpTopicNotice::External, RuRu) => {
            format!("Раздел справки «{anchor}» находится вне приложения и здесь недоступен")
        }
        (HelpTopicNotice::External, DeDe) => {
            format!(
                "Das Hilfethema „{anchor}“ liegt außerhalb der App und ist hier nicht verfügbar"
            )
        }
        (HelpTopicNotice::Unknown, ZhCn) => {
            format!("找不到帮助主题「{anchor}」")
        }
        (HelpTopicNotice::Unknown, EnUs) => {
            format!("No help topic named “{anchor}” was found")
        }
        (HelpTopicNotice::Unknown, FrFr) => {
            format!("Aucun sujet d’aide nommé « {anchor} » n’a été trouvé")
        }
        (HelpTopicNotice::Unknown, EsEs) => {
            format!("No se encontró ningún tema de ayuda llamado «{anchor}»")
        }
        (HelpTopicNotice::Unknown, PtBr) => {
            format!("Nenhum tópico de ajuda chamado “{anchor}” foi encontrado")
        }
        (HelpTopicNotice::Unknown, JaJp) => {
            format!("「{anchor}」というヘルプトピックは見つかりませんでした")
        }
        (HelpTopicNotice::Unknown, KoKr) => {
            format!("“{anchor}”라는 도움말 주제를 찾을 수 없습니다")
        }
        (HelpTopicNotice::Unknown, RuRu) => {
            format!("Раздел справки с именем «{anchor}» не найден")
        }
        (HelpTopicNotice::Unknown, DeDe) => {
            format!("Kein Hilfethema mit dem Namen „{anchor}“ gefunden")
        }
    }
}

/// 打开「关于」（T-FIX-2019761）。版本取单一源
/// `yeban_model::project::DEFAULT_WRITER_VERSION`，与 `--version` 同源，不硬编码。
pub fn open_about(ui: &MainWindow) {
    ui.set_about_version(slint::SharedString::from(
        yeban_model::project::DEFAULT_WRITER_VERSION,
    ));
    ui.set_about_open(true);
}

/// 打开快捷键速查面板（行来自 `cli::shortcut_rows()`，未落地的行标「暂未落地」）。
pub fn open_shortcuts(ui: &MainWindow) {
    let rows: Vec<HelpShortcutRow> = crate::cli::shortcut_rows()
        .iter()
        .map(|row| {
            let (keys, action) = split_shortcut_label(row.label);
            HelpShortcutRow {
                keys: SharedString::from(keys.as_str()),
                action: SharedString::from(action.as_str()),
                status: SharedString::from(if row.implemented { "" } else { "暂未落地" }),
            }
        })
        .chain(crate::cli::ui_shortcut_rows().iter().map(|row| {
            let (keys, action) = split_shortcut_label(row.label);
            HelpShortcutRow {
                keys: SharedString::from(keys.as_str()),
                action: SharedString::from(action.as_str()),
                status: SharedString::from(""),
            }
        }))
        .collect();
    ui.set_help_shortcut_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_help_shortcuts_open(true);
    ui.invoke_focus_help_shortcuts_dialog();
}

/// 关闭快捷键速查。
pub fn close_shortcuts(ui: &MainWindow) {
    ui.set_help_shortcuts_open(false);
}

/// 打开静音排查清单：**现取**当前运行状态再判定，⛔ 不缓存上一次的「通过」。
pub fn open_silence_checklist(ui: &MainWindow, port: &Rc<UndoPort>, output_status: Option<&str>) {
    refresh_silence_checklist(ui, port, output_status);
    ui.set_silence_checklist_open(true);
}

/// 用最新运行状态重算清单（「重新检测」按钮与打开时共用）。
pub fn refresh_silence_checklist(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    output_status: Option<&str>,
) {
    let (project_rate_hz, track_mutes, track_solos, master_mute) = port
        .with_project(|project| {
            let ids = project.display_track_ids();
            let mut mutes = Vec::with_capacity(ids.len());
            let mut solos = Vec::with_capacity(ids.len());
            for id in &ids {
                if let Some(track) = project.tracks.get(id) {
                    mutes.push(track.mute);
                    solos.push(track.solo);
                }
            }
            let master_mute = project
                .tracks
                .get(&project.master_bus_track_id)
                .map(|track| track.mute);
            (
                Some(project.audio_config.sample_rate.hz()),
                Some(mutes),
                Some(solos),
                master_mute,
            )
        })
        .unwrap_or((None, None, None, None));

    let snapshot = Snapshot {
        output_status: output_status
            .map_or_else(|| ui.get_audio_device_status().to_string(), str::to_owned),
        project_rate_hz,
        track_mutes,
        track_solos,
        master_mute,
        is_playing: Some(ui.get_playing()),
        master_level: Some(ui.get_master_meter_level()),
    };
    let rows = silence_check::evaluate(&snapshot);
    let summary = silence_check::Summary::of(&rows).text();
    let ui_rows: Vec<UiSilenceCheckRow> = rows
        .iter()
        .map(|row| UiSilenceCheckRow {
            item: SharedString::from(row.item),
            state: row.state.code(),
            status: SharedString::from(row.state.label()),
            detail: SharedString::from(row.detail.as_str()),
            action: SharedString::from(row.action.as_str()),
        })
        .collect();
    ui.set_silence_check_rows(ModelRc::new(VecModel::from(ui_rows)));
    ui.set_silence_check_summary(SharedString::from(summary));
}

/// 关闭静音排查清单（保留上次结果，重新打开时会再算一遍）。
pub fn close_silence_checklist(ui: &MainWindow) {
    ui.set_silence_checklist_open(false);
}

/// 把策略表的规范写法 `Cmd/Ctrl+S → 保存工程` 拆成（键位， 说明），
fn split_shortcut_label(label: &str) -> (String, String) {
    let single = if cfg!(target_os = "macos") {
        "Cmd+"
    } else {
        "Ctrl+"
    };
    let folded = label.replace("Cmd/Ctrl+", single);
    match folded.split_once(" → ") {
        Some((keys, action)) => (keys.trim().to_owned(), action.trim().to_owned()),
        None => (folded, String::new()),
    }
}

/// 导览的一步：讲哪个真实区域、切步时要不要先把界面导航过去。
struct TourStep {
    title: &'static str,
    body: &'static str,
    /// 卡片落位区（见 onboarding_overlay.slint 的 card-zone）。
    zone: i32,
    /// 切到这一步时先执行的既有命令（真导航，不做假热点）。
    command: Option<&'static str>,
    /// 是否确保左侧检查器可见（不可见才发 toggle，⛔ 不盲目翻转）。
    ensure_inspector: bool,
}

fn tour_steps() -> Vec<TourStep> {
    vec![
        TourStep {
            title: "欢迎来到夜半",
            body: "夜半是一款 AI 原生的编曲工作站：中间排轨道、底部写音符与混音、左边挑音色。这一圈导览带你把五个主要区域认一遍，每一步都会把界面切到正讲的那一区。随时可以跳过；之后想再看，从「帮助 → 新手引导」重开。",
            zone: 0,
            command: None,
            ensure_inspector: false,
        },
        TourStep {
            title: "走带栏：播放与速度",
            body: "窗口最上方是走带栏：播放 / 暂停（空格键）、停止、回到开头、循环开关都在这里，速度（BPM）的显示与敲入也在这一行。当前打开的是演示工程时，按一下空格即可试听；空工程需要先添加片段或导入音频后才会出声。",
            zone: 2,
            command: None,
            ensure_inspector: false,
        },
        TourStep {
            title: "轨道区：一切编排发生的地方",
            body: "中间是编曲区：一条轨道一行，片段（Clip）摆在时间轴上。拖动片段改位置，拖边缘改长度。工具行上有「吸附」开关与网格精度（1/1 到 1/64 七档，缺省 1/16）：开时拖动按网格取整，关时自由拖动。轨道头工具行的最前面是「轨道菜单」。段落标记与小节标尺在编曲区上方。",
            zone: 1,
            command: None,
            ensure_inspector: false,
        },
        TourStep {
            title: "钢琴卷帘：写音符的地方",
            body: "底部的第四个页签是钢琴卷帘（前三个依次是设备堆叠、设备机架、混音控制台；按 P 打开）：横轴是时间、纵轴是音高。数字键 2 是绘制工具，点下去就是一个音符。导览已经帮你切到了这一页——往下看就是它。",
            zone: 1,
            command: Some("tab-pianoroll"),
            ensure_inspector: false,
        },
        TourStep {
            title: "混音控制台：推子与效果",
            body: "底部的第三个页签是混音控制台（按 X 打开）：每条轨道一个通道条，条顶是轨名行（超长省略；主控条显示 Master），再往下是声像、静音 / 独奏和推子，轨道的效果链也从这里进。导览已经帮你切到了这一页。",
            zone: 1,
            command: Some("tab-mixer"),
            ensure_inspector: false,
        },
        TourStep {
            title: "检查器与音色库",
            body: "左栏是通道检查器（按 I 显隐）：选中哪条轨道，这里就显示它的通道参数；左栏下方是音色库，预置音色与 SFZ 音色从这里挑。导览已经确保检查器是打开的，看左边就是。",
            zone: 3,
            command: None,
            ensure_inspector: true,
        },
        TourStep {
            title: "导览结束",
            body: "五个区域都认完了。想系统地学，用「帮助 → 教学课程」跟着写出你的第一段旋律；忘了键位看「帮助 → 快捷键速查」；完整说明在「帮助 → 用户手册」里。",
            zone: 0,
            command: None,
            ensure_inspector: false,
        },
    ]
}

/// 打开新手引导（从第一步开始）。
pub fn open_onboarding(ui: &MainWindow) {
    clear_terminal_state_for_open(ui);
    apply_onboarding_step(ui, 0);
    ui.set_onboarding_open(true);
}

fn clear_terminal_state_for_open(ui: &MainWindow) {
    let state = load_session_state();
    if !state.onboarding_finished && !state.onboarding_dismissed {
        return;
    }
    update_state(ui, |state| {
        state.onboarding_finished = false;
        state.onboarding_dismissed = false;
    });
}

/// 首次启动自动打开引导的唯一入口（仅 `main.rs` 的真实装配调用）：
#[must_use]
pub fn show_onboarding_if_first_launch(ui: &MainWindow) -> bool {
    if ui.get_startup_chooser_open() {
        return false;
    }
    if !help_state::load().should_auto_show_onboarding() {
        return false;
    }
    open_onboarding(ui);
    true
}

/// 启动时的引导决策：**显式打开工程**（`--open <path>`）跳过首次启动引导。
#[must_use]
pub fn show_onboarding_for_launch(ui: &MainWindow, explicit_project: bool) -> bool {
    if explicit_project {
        return false;
    }
    show_onboarding_if_first_launch(ui)
}

/// 呈现导览的某一步：先按步导航界面，再写卡片读数。
pub fn apply_onboarding_step(ui: &MainWindow, index: usize) {
    let steps = tour_steps();
    let index = index.min(steps.len() - 1);
    let step = &steps[index];
    if let Some(command) = step.command {
        ui.invoke_command_execute(SharedString::from(command));
    }
    if step.ensure_inspector {
        // T-FIX-2019582 F8：只切显隐会把左栏停在「浏览器」页签，第 6 步却说"看左边就是"。
        // 显隐与页签一起保证：左栏打开 **且** 停在检查器页签。
        if !ui.get_show_left_inspector() {
            ui.set_show_left_inspector(true);
        }
        if ui.get_left_panel_tab() != "inspector" {
            ui.set_left_panel_tab(SharedString::from("inspector"));
        }
    }
    ui.set_onboarding_step_index(i32::try_from(index).unwrap_or(0));
    ui.set_onboarding_step_count(i32::try_from(steps.len()).unwrap_or(0));
    // T-FIX-2020576：导览 title/body 是中文源串 msgid，呈现随界面语言查词表。
    ui.set_onboarding_step_title(SharedString::from(crate::i18n::tr(step.title)));
    ui.set_onboarding_step_body(SharedString::from(crate::i18n::tr(step.body)));
    ui.set_onboarding_card_zone(step.zone);
}

/// 「下一步」：走完最后一步 ⇒ 落盘「已完成」并关层（以后不再自动弹）。
pub fn onboarding_next(ui: &MainWindow) {
    let index = usize::try_from(ui.get_onboarding_step_index()).unwrap_or(0);
    if index + 1 >= tour_steps().len() {
        update_state(ui, |state| {
            state.onboarding_finished = true;
            state.onboarding_dismissed = false;
        });
        ui.set_onboarding_open(false);
    } else {
        apply_onboarding_step(ui, index + 1);
    }
}

/// 「上一步」。
pub fn onboarding_back(ui: &MainWindow) {
    let index = usize::try_from(ui.get_onboarding_step_index()).unwrap_or(0);
    if index > 0 {
        apply_onboarding_step(ui, index - 1);
    }
}

/// 「跳过导览」：关层并落盘 dismissed（用户已明确拒绝本次引导，
/// 下次启动不得再自动弹出）。
pub fn onboarding_skip(ui: &MainWindow) {
    update_state_sync(ui, |state| {
        state.onboarding_finished = false;
        state.onboarding_dismissed = true;
    });
    ui.set_onboarding_open(false);
}

/// 「不再显示」：落盘 dismissed 并关层。
pub fn onboarding_dismiss_forever(ui: &MainWindow) {
    update_state_sync(ui, |state| {
        state.onboarding_finished = false;
        state.onboarding_dismissed = true;
    });
    ui.set_onboarding_open(false);
}

/// 落盘失败的事项闭集（两处调用点各一；T-FIX-447，形态同
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum HelpSaveFailureSubject {
    /// 新手引导设置（`update_state`）。
    OnboardingSettings,
    /// 学习进度（开课 / 完成一步）。
    LessonProgress,
}

impl HelpSaveFailureSubject {
    /// 事项在 `lang` 下的称呼（九语闭集，与 `settings.rs` 同款形态）。
    #[must_use]
    fn label_in(self, lang: Language) -> &'static str {
        match self {
            Self::OnboardingSettings => {
                crate::l9!(lang => "新手引导设置"; "Onboarding settings"; "Paramètres d'accueil"; "Ajustes de incorporación"; "Configurações de integração"; "オンボーディング設定"; "온보딩 설정"; "Параметры ознакомления"; "Onboarding-Einstellungen")
            }
            Self::LessonProgress => {
                crate::l9!(lang => "学习进度"; "Lesson progress"; "Progression de la leçon"; "Progreso de la lección"; "Progresso da lição"; "レッスンの進捗"; "수업 진행 상황"; "Прогресс урока"; "Lektionsfortschritt")
            }
        }
    }
}

/// 落盘失败的可见文案（与 [`crate::host::report_notice`] 的错误级口径一致）：
fn save_failure_message(
    subject: HelpSaveFailureSubject,
    error: &help_state::HelpStateError,
) -> String {
    save_failure_message_in(subject, error, crate::host::current_language())
}

/// 在 `lang` 下的完整展示文案。中文态与 T-FIX-311 原文逐字相同（单测钉死）；
#[must_use]
fn save_failure_message_in(
    subject: HelpSaveFailureSubject,
    error: &help_state::HelpStateError,
    lang: Language,
) -> String {
    let what = subject.label_in(lang);
    crate::l9!(lang; format!("{what}未能保存：本次已生效，但下次启动可能回退（{error}）"); format!( "{what} failed to save: it applies to this session, but may roll back on next launch ({error})" ); format!( "Échec de l'enregistrement de {what} : appliqué pour cette session, mais il risque de revenir en arrière au prochain démarrage ({error})" ); format!( "No se pudo guardar {what}: se aplica en esta sesión, pero podría revertirse en el próximo inicio ({error})" ); format!( "Não foi possível salvar {what}: vale para esta sessão, mas poderá ser revertido na próxima inicialização ({error})" ); format!( "{what}を保存できませんでした：このセッションでは有効ですが、次回起動時に元に戻る可能性があります（{error}）" ); format!( "{what}을(를) 저장하지 못했습니다: 이번 세션에는 적용되지만, 다음 시작 시 되돌려질 수 있습니다({error})" ); format!( "Не удалось сохранить {what}: действует в этом сеансе, но при следующем запуске может быть отменено ({error})" ); format!( "{what} konnte nicht gespeichert werden: gilt für diese Sitzung, kann beim nächsten Start aber zurückgesetzt werden ({error})" ))
}

/// T-FIX-328：本会话内最后一次改过的 [`HelpState`]（按设置文件路径分键）。
static SESSION_STATE: Mutex<BTreeMap<PathBuf, HelpState>> = Mutex::new(BTreeMap::new());

fn remember_session_state(state: &HelpState) {
    if let Ok(mut guard) = SESSION_STATE.lock() {
        guard.insert(crate::settings::settings_path(), state.clone());
    }
}

/// 取本会话的 [`HelpState`]：有缓存就以缓存为准（见 [`SESSION_STATE`]），
fn load_session_state() -> HelpState {
    if let Ok(guard) = SESSION_STATE.lock()
        && let Some(cached) = guard.get(&crate::settings::settings_path())
    {
        return cached.clone();
    }
    help_state::load()
}

fn update_state(_ui: &MainWindow, edit: impl FnOnce(&mut HelpState)) {
    let mut state = load_session_state();
    edit(&mut state);
    remember_session_state(&state);
    help_state::save_async(&state);
}

fn update_state_sync(_ui: &MainWindow, edit: impl FnOnce(&mut HelpState)) {
    let mut state = load_session_state();
    edit(&mut state);
    remember_session_state(&state);
    let _ = help_state::save(&state);
}

/// 打开教学课程抽屉：刷新课程列表与（若有）进行中课程的当前步。
pub fn open_lessons(ui: &MainWindow, port: &Rc<UndoPort>) {
    refresh_lessons(ui, port);
    ui.set_lessons_open(true);
}

/// 关闭教学课程抽屉（进行中的课与进度都已落盘，关层不丢）。
pub fn close_lessons(ui: &MainWindow) {
    ui.set_lessons_open(false);
}

/// 开始 / 继续一节课。新开课时把当前轨道 id 集合记为判定基准落盘；
pub fn start_lesson(ui: &MainWindow, port: &Rc<UndoPort>, lesson_id: &str) {
    let lesson = some_or_return!(lessons::lesson(lesson_id));
    let mut state = load_session_state();
    let resuming = state
        .active_lesson
        .as_ref()
        .is_some_and(|active| active.lesson_id == lesson.id)
        && !state.lesson_progress(&lesson.id).finished;
    if !resuming {
        let baseline: Vec<String> = port
            .with_project(|project| {
                project
                    .tracks
                    .keys()
                    .map(EntityId::to_canonical_string)
                    .collect()
            })
            .unwrap_or_default();
        state.lessons.remove(&lesson.id);
        state.active_lesson = Some(ActiveLesson {
            lesson_id: lesson.id.clone(),
            baseline_track_ids: baseline,
            current_step: 0,
        });
    }
    remember_session_state(&state);
    match help_state::save(&state) {
        Ok(()) => ui.set_lesson_feedback(SharedString::from("")),
        Err(error) => {
            eprintln!("[yeban-app] 学习进度落盘失败（下次启动可能回退）: {error}");
            ui.set_lesson_feedback(SharedString::from(save_failure_message(
                HelpSaveFailureSubject::LessonProgress,
                &error,
            )));
        }
    }
    refresh_lessons_with_state(ui, port, &state);
}

/// 「完成本步（检查）」：对真实工程跑判定。通过才推进并落盘；
pub fn check_current_step(ui: &MainWindow, port: &Rc<UndoPort>) {
    let mut state = load_session_state();
    let active = some_or_return!(state.active_lesson.clone());
    let lesson = some_or_return!(lessons::lesson(&active.lesson_id));
    let step_index = usize::try_from(active.current_step).unwrap_or(0);
    let step = some_or_return!(lesson.steps.get(step_index));
    let baseline = baseline_set(&active);
    let verdict = port.with_project(|project| lessons::evaluate(&step.check, &baseline, project));
    let Some(verdict) = verdict else {
        ui.set_lesson_feedback(SharedString::from("当前没有打开的工程，无法检查。"));
        return;
    };
    if verdict.done {
        let total = u32::try_from(lesson.steps.len()).unwrap_or(0);
        let next = active.current_step + 1;
        let progress = state.lessons.entry(lesson.id.clone()).or_default();
        progress.steps_done = next.min(total);
        progress.finished = next >= total;
        if next >= total {
            state.active_lesson = None;
        } else if let Some(active) = state.active_lesson.as_mut() {
            active.current_step = next;
        }
        remember_session_state(&state);
        match help_state::save(&state) {
            Ok(()) => ui.set_lesson_feedback(SharedString::from("")),
            Err(error) => {
                eprintln!("[yeban-app] 学习进度落盘失败（下次启动可能回退）: {error}");
                ui.set_lesson_feedback(SharedString::from(save_failure_message(
                    HelpSaveFailureSubject::LessonProgress,
                    &error,
                )));
            }
        }
    } else {
        ui.set_lesson_step_progress(SharedString::from(verdict.progress.as_str()));
        ui.set_lesson_feedback(SharedString::from(format!(
            "还没达到这一步的要求（{}）。照正文再做一做，然后重新检查。",
            verdict.progress
        )));
        return;
    }
    refresh_lessons_with_state(ui, port, &state);
}

/// 返回课程列表：进行中的课保持落盘状态，列表里显示「进行中」。
pub fn exit_lesson(ui: &MainWindow) {
    refresh_lesson_rows(ui, &load_session_state());
    ui.set_lesson_active(false);
}

/// 工程提交 / 撤销 / 重做后的课程实测进度刷新。
pub fn refresh_active_lesson(ui: &MainWindow, port: &UndoPort) {
    if !ui.get_lessons_open() || !ui.get_lesson_active() {
        return;
    }
    let state = load_session_state();
    let active = some_or_return!(state.active_lesson.as_ref());
    let lesson = some_or_return!(lessons::lesson(&active.lesson_id));
    apply_active_lesson(ui, port, &lesson, active);
}

fn refresh_lessons(ui: &MainWindow, port: &Rc<UndoPort>) {
    refresh_lessons_with_state(ui, port, &load_session_state());
}

/// 与 [`refresh_lessons`] 同款，但以调用方手里的内存态为准，不从磁盘重读。
fn refresh_lessons_with_state(ui: &MainWindow, port: &Rc<UndoPort>, state: &HelpState) {
    refresh_lesson_rows(ui, state);
    match &state.active_lesson {
        Some(active) => match lessons::lesson(&active.lesson_id) {
            Some(lesson) => apply_active_lesson(ui, port, &lesson, active),
            None => ui.set_lesson_active(false),
        },
        None => ui.set_lesson_active(false),
    }
}

/// 课程列表状态文案（T-FIX-2021349）：中文源串作 msgid 随界面语言查词表，
/// 与导览 title/body 同一条呈现路径；`active_step` 是进行中课程的当前步
/// （1 起），非进行中课程传 `None`。
#[must_use]
pub fn lesson_status_text_in(
    lang: Language,
    finished: bool,
    steps_done: u32,
    active_step: Option<u32>,
) -> String {
    if finished {
        crate::i18n::tr_in(lang, "已完成")
    } else if let Some(step) = active_step {
        crate::i18n::trf_in(lang, "进行中 · 第 {} 步", &[step.to_string()])
    } else if steps_done > 0 {
        crate::i18n::trf_in(lang, "已过 {} 步", &[steps_done.to_string()])
    } else {
        crate::i18n::tr_in(lang, "未开始")
    }
}

fn refresh_lesson_rows(ui: &MainWindow, state: &HelpState) {
    let lang = crate::host::current_language();
    let rows: Vec<LessonRow> = lessons::catalog()
        .iter()
        .map(|lesson| {
            let progress = state.lesson_progress(&lesson.id);
            let active_step = state
                .active_lesson
                .as_ref()
                .filter(|active| active.lesson_id == lesson.id)
                .map(|active| active.current_step + 1);
            // T-FIX-2021349：课程标题/简介是中文源串 msgid，呈现随语言查词表，
            // 不再把中文原文直写进非中文界面。
            LessonRow {
                lesson_id: SharedString::from(lesson.id.as_str()),
                title: SharedString::from(crate::i18n::tr_in(lang, &lesson.title)),
                summary: SharedString::from(crate::i18n::tr_in(lang, &lesson.summary)),
                status: SharedString::from(lesson_status_text_in(
                    lang,
                    progress.finished,
                    progress.steps_done,
                    active_step,
                )),
            }
        })
        .collect();
    ui.set_lesson_rows(ModelRc::new(VecModel::from(rows)));
}

fn apply_active_lesson(ui: &MainWindow, port: &UndoPort, lesson: &Lesson, active: &ActiveLesson) {
    let step_index = usize::try_from(active.current_step)
        .unwrap_or(0)
        .min(lesson.steps.len() - 1);
    let step = &lesson.steps[step_index];
    ui.set_lesson_active(true);
    ui.set_lesson_title(SharedString::from(crate::i18n::tr(&lesson.title)));
    ui.set_lesson_step_index(i32::try_from(step_index).unwrap_or(0));
    ui.set_lesson_step_count(i32::try_from(lesson.steps.len()).unwrap_or(0));
    ui.set_lesson_step_title(SharedString::from(step.title.as_str()));
    ui.set_lesson_step_body(SharedString::from(step.body.as_str()));
    let baseline = baseline_set(active);
    let progress = port
        .with_project(|project| lessons::evaluate(&step.check, &baseline, project).progress)
        .unwrap_or_else(|| "（当前没有打开的工程）".to_owned());
    ui.set_lesson_step_progress(SharedString::from(progress.as_str()));
}

fn baseline_set(active: &ActiveLesson) -> BTreeSet<EntityId> {
    active
        .baseline_track_ids
        .iter()
        .filter_map(|text| text.parse::<EntityId>().ok())
        .collect()
}
