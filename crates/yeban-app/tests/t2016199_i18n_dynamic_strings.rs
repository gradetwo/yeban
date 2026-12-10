//! T-FIX-2016199：ja/ko/ru 动态字符串仍显示中文——SFZ 报告 / 宏面板 / 泳道标签。
//!
//! 判据只用公开无参包装器 + 全局语言控制（`set_current_language` 为 pub；
//! `Mutex` 串行 + `Drop` 恢复），以便干净树能编译并真实红→绿；
//! `_in` 纯函数由包装器转调覆盖。SFZ 三行是守卫判据（`tr!`/词表本就正确，
//! 两树皆过）；语言切换触发重投影由 host.rs 内单测覆盖 pending 标志往返。

use std::sync::Mutex;

use yeban_app::automation::{
    fold_toggle_element_id, project_lanes_at_cursor, read_toggle_element_id, write_mode_element_id,
};
use yeban_app::bridge::{
    DEFAULT_TICKS_PER_PIXEL, TimecodeGrid, ViewState, automation_target_display, demo_project,
    device_rack_projection, macro_mapping_choices, master_device_track_label,
    note_accessible_label,
};
use yeban_app::cli::Language;
use yeban_app::elements::{ElementKind, ElementRegistry};
use yeban_app::host::{current_language, set_current_language};
use yeban_app::i18n::tr_in;
use yeban_model::AutomationTarget;
use yeban_model::ids::EntityId;

static LANG_LOCK: Mutex<()> = Mutex::new(());

/// 切全局语言，`Drop` 时恢复（单测串行执行；持锁期间其它语言单测阻塞）。
struct LanguageGuard {
    previous: Language,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl LanguageGuard {
    fn set(lang: Language) -> Self {
        let lock = LANG_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = current_language();
        set_current_language(lang);
        Self {
            previous,
            _lock: lock,
        }
    }
}

impl Drop for LanguageGuard {
    fn drop(&mut self) {
        set_current_language(self.previous);
    }
}

fn grid_44() -> TimecodeGrid {
    TimecodeGrid::from_time_signature(4, 4).expect("4/4 网格")
}

fn macro_track() -> (yeban_model::YebanProjectV1, yeban_model::TrackV3) {
    // 注意：demo_project() 的轨都没有宏；带宏的演示轨在 filled_project() 里
    //（samples.rs:127 起；T-FIX-2016199 判据修正）。
    let project = yeban_model::samples::filled_project();
    let track = project
        .tracks
        .values()
        .find(|t| !t.macros.is_empty())
        .expect("演示工程应有带宏的轨")
        .clone();
    (project, track)
}

#[test]
fn note_label_ja_ko_ru_and_zh_unchanged() {
    let grid = grid_44();
    {
        let _guard = LanguageGuard::set(Language::JaJp);
        assert_eq!(
            note_accessible_label(60, 0, 480, Some(grid)),
            "音符 C4 第1小節第1拍 長さ1/8"
        );
        assert_eq!(
            note_accessible_label(60, 0, 480, None),
            "音符 C4 tick 0 長さ1/8"
        );
    }
    {
        let _guard = LanguageGuard::set(Language::KoKr);
        assert_eq!(
            note_accessible_label(60, 0, 480, Some(grid)),
            "음표 C4 제1마디 제1박 길이 1/8"
        );
    }
    {
        let _guard = LanguageGuard::set(Language::RuRu);
        assert_eq!(
            note_accessible_label(60, 0, 480, Some(grid)),
            "Нота C4 такт 1 доля 1 длительность 1/8"
        );
    }
    {
        let _guard = LanguageGuard::set(Language::ZhCn);
        assert_eq!(
            note_accessible_label(60, 0, 480, Some(grid)),
            "音符 C4 第1小节第1拍 时值1/8"
        );
    }
}

#[test]
fn macro_target_display_ja_and_ko() {
    let (_project, track) = macro_track();
    let track_id = track.id;
    {
        let _guard = LanguageGuard::set(Language::JaJp);
        assert_eq!(
            automation_target_display(&AutomationTarget::TrackVolume { track_id }),
            "音量"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::TrackPan { track_id }),
            "パン"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::SendGain {
                track_id,
                edge_id: EntityId::new(),
            }),
            "送信ゲイン"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::DeviceParam {
                track_id,
                slot_index: 0,
                param_index: 0,
            }),
            "デバイス 0 パラメータ 0"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::Macro {
                track_id,
                macro_index: 0,
            }),
            "マクロ 0"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::MidiCc {
                track_id,
                controller: 1,
                channel: None,
            }),
            "CC 1"
        );
    }
    {
        let _guard = LanguageGuard::set(Language::KoKr);
        assert_eq!(
            automation_target_display(&AutomationTarget::TrackVolume { track_id }),
            "음량"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::TrackPan { track_id }),
            "팬"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::SendGain {
                track_id,
                edge_id: EntityId::new(),
            }),
            "전송 게인"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::DeviceParam {
                track_id,
                slot_index: 0,
                param_index: 0,
            }),
            "장치 0 파라미터 0"
        );
        assert_eq!(
            automation_target_display(&AutomationTarget::Macro {
                track_id,
                macro_index: 0,
            }),
            "매크로 0"
        );
    }
}

#[test]
fn macro_mapping_choices_ja() {
    let (project, track) = macro_track();
    let _guard = LanguageGuard::set(Language::JaJp);
    let choices = macro_mapping_choices(&project, &track, 0);
    assert!(!choices.is_empty(), "选择器不得为空");
    let by_key = |key: &str| {
        choices
            .iter()
            .find(|c| c.key == key)
            .unwrap_or_else(|| panic!("应有 {key} 选择"))
    };
    assert_eq!(by_key("volume").label, "音量");
    assert_eq!(by_key("pan").label, "パン");
    for choice in choices.iter().filter(|c| c.key.starts_with("macro-")) {
        assert!(
            choice.label.starts_with("マクロ "),
            "宏选择应以 マクロ 开头：{}",
            choice.label
        );
    }
    for choice in choices.iter().filter(|c| c.key.starts_with("send-")) {
        assert!(
            choice.label.starts_with("送信"),
            "发送选择应以 送信 开头：{}",
            choice.label
        );
    }
    for choice in choices.iter().filter(|c| c.key.starts_with("device-")) {
        assert!(
            !choice.label.contains("设备") && !choice.label.contains("参数"),
            "设备选择不得含中文结构词：{}",
            choice.label
        );
    }
}

#[test]
fn macro_rack_title_ja_and_no_track() {
    let (project, track) = macro_track();
    let _guard = LanguageGuard::set(Language::JaJp);
    let (label, _, _) = device_rack_projection(Some(&track));
    assert_eq!(label, format!("トラック {} · デバイスチェーン", track.name));
    let master_label = master_device_track_label(&project);
    assert!(
        master_label.contains("マスターバス"),
        "主总线标题应含 マスターバス：{master_label}"
    );
    assert!(
        master_label.contains("デバイスチェーン"),
        "主总线标题应含 デバイスチェーン：{master_label}"
    );
    let (no_track_label, _, _) = device_rack_projection(None);
    assert_eq!(no_track_label, "表示できるトラックがありません");
}

#[test]
fn automation_lane_stored_labels_ja() {
    let project = demo_project();
    let _guard = LanguageGuard::set(Language::JaJp);
    let lanes =
        project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).expect("投影演示工程泳道");
    assert!(!lanes.is_empty(), "演示工程应有泳道");
    // 每条泳道的存储字段都应等于当前语言下的 _in 重算值（命名目标原样保留用户数据）。
    for lane in &lanes {
        assert_eq!(
            lane.label,
            lane.label_in(Language::JaJp),
            "泳道 {} 存储 label 应为日文",
            lane.target_key
        );
        assert_eq!(
            lane.target_label,
            lane.target_short_in(Language::JaJp),
            "泳道 {} 存储 target_label 应为日文",
            lane.target_key
        );
        assert_eq!(lane.write_label, lane.write_short_in(Language::JaJp));
        assert_eq!(lane.read_label, lane.read_short_in(Language::JaJp));
        assert_eq!(lane.badge, lane.badge_text_in(Language::JaJp));
        assert!(
            !lane.label.contains("自动化"),
            "泳道全句不得含中文 自动化：{}",
            lane.label
        );
    }
    assert!(
        lanes.iter().any(|l| l.label.contains("オートメーション")),
        "至少一条泳道全句应含 オートメーション"
    );
    // cutoff 泳道的目标是具名设备参数：短名取文档名（用户数据，不译）。
    let cutoff = lanes
        .iter()
        .find(|l| l.target_key == "device-0-0")
        .expect("cutoff 泳道存在");
    assert_eq!(cutoff.target_label, "cutoff");
}

#[test]
fn element_registry_fold_toggle_ja() {
    let project = demo_project();
    let _guard = LanguageGuard::set(Language::JaJp);
    let view = ViewState::demo();
    let registry = ElementRegistry::from_view(&view);
    let lanes =
        project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|l| l.target_key == "device-0-0")
        .expect("cutoff 泳道存在");
    let fold_id = fold_toggle_element_id(lane.track_index, &lane.target_key);
    let fold = registry.get(&fold_id).expect("折叠开关应在注册表里");
    assert!(matches!(fold.kind, ElementKind::Button));
    assert!(
        fold.label.contains("レーンを折りたたむ"),
        "折叠行应含日文：{}",
        fold.label
    );
    assert!(
        !fold.label.contains("折叠泳道"),
        "折叠行不得含中文：{}",
        fold.label
    );
    let write_id = write_mode_element_id(lane.track_index, &lane.target_key);
    let write = registry.get(&write_id).expect("写模式开关应在注册表里");
    assert!(
        write.label.contains("書き込みモード"),
        "写模式行应含日文：{}",
        write.label
    );
    assert!(
        !write.label.contains("写入模式"),
        "写模式行不得含中文：{}",
        write.label
    );
    let read_id = read_toggle_element_id(lane.track_index, &lane.target_key);
    let read = registry.get(&read_id).expect("读开关应在注册表里");
    assert!(
        read.label.contains("読み取り切替"),
        "读开关行应含日文：{}",
        read.label
    );
    assert!(
        !read.label.contains("读开关"),
        "读开关行不得含中文：{}",
        read.label
    );
}

#[test]
fn sfz_report_guard_ja_ko_ru() {
    // 守卫判据：SFZ 行走 tr! 且词表正确——两树皆过，证 B 类根因在刷新触发而非翻译。
    assert_eq!(
        tr_in(Language::JaJp, "内置乐器发声，无需 SFZ 采样器"),
        "内蔵楽器で発音します。SFZ サンプラーは不要です"
    );
    assert_eq!(
        tr_in(Language::KoKr, "内置乐器发声，无需 SFZ 采样器"),
        "내장 악기로 소리가 나며, SFZ 샘플러가 필요 없습니다"
    );
    assert_eq!(
        tr_in(Language::RuRu, "内置乐器发声，无需 SFZ 采样器"),
        "Звучит через встроенный инструмент, SFZ-сэмплер не нужен"
    );
    let _guard = LanguageGuard::set(Language::JaJp);
    let view = ViewState::demo();
    let names = view.track_names();
    let reasons = view.track_sfz_report_unbound_reasons();
    assert_eq!(names.len(), reasons.len());
    let reason_of = |name: &str| {
        names
            .iter()
            .position(|n| n == name)
            .map(|i| reasons[i].as_str())
            .unwrap_or_else(|| panic!("演示工程应有 {name} 轨"))
    };
    assert_eq!(
        reason_of("鼓"),
        "内蔵楽器で発音します。SFZ サンプラーは不要です"
    );
    assert_eq!(
        reason_of("打击"),
        "オーディオトラック：オーディオクリップを直接再生します。サンプラーは不要です"
    );
    assert_eq!(
        reason_of("主音"),
        "サンプラー未割当 · このトラックにはまだクリップがありません"
    );
}
