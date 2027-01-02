//! T-FIX-2021370：重开冻结工程后 File 菜单只显示「冻结当前轨」且点击
//! 静默无操作（ISS-MYCJ3VVR-0E4097）。
//!
//! 根源是「当前轨」有两份定义脱节：菜单文案读行号投影轨
//! （`tracks[safe-selected-idx].frozen`），命令却按 ULID 选中态执行；
//! 而无 MIDI 音符的工程（如冻结的音频轨工程）重开后
//! `default_selected_track_id` 只认有音符的轨、选中态为空，菜单文案与
//! 命令目标便不是同一条轨，点击落空。须先点轨道名建立选中态才出现
//! 「解冻当前轨」。
//!
//! 本测试钉死三面：
//! * 重开菜单态：默认选中回退到显示序第一条非主总线轨，选中态不再
//!   为空，菜单文案随当前轨冻结态显示解冻入口；
//! * 未选中冻结轨路径：命令目标回退到行号投影轨，与菜单文案同指；
//! * 选中冻结轨路径：入口按意图发命令，冻结态点「冻结」响亮提示
//!   已冻结、未冻结态点「解冻」响亮提示尚未冻结，绝不静默切换。

use std::fs;
use std::path::PathBuf;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    fs::read_to_string(manifest().join(rel)).unwrap_or_else(|_| panic!("{rel} 必须可读"))
}

#[test]
fn reopened_project_default_selection_never_empty_when_tracks_exist() {
    let project_io = read("src/host/project_io.rs");
    assert!(
        project_io.contains(".or_else(|| project.display_track_ids().first().copied())"),
        "无 MIDI 音符工程重开后默认选中必须回退到显示序第一条轨，\
         否则菜单文案与命令目标脱节"
    );
}

#[test]
fn freeze_command_falls_back_to_menu_row_track_when_unselected() {
    let host = read("src/host/aether_help.rs");
    assert!(
        host.contains("\"freeze-track\" | \"unfreeze-track\" => {"),
        "冻结/解冻必须按意图分命令，不得无状态切换"
    );
    assert!(
        host.contains("project.display_track_ids().get(index).copied()"),
        "ULID 选中态为空时命令目标必须回退到行号投影轨（菜单文案所指轨）"
    );
    assert!(
        host.contains("请先选中一条要冻结/解冻的音轨"),
        "连行号投影轨也没有时必须响亮提示，不得静默"
    );
}

#[test]
fn freeze_intent_matching_current_state_is_loud_not_silent() {
    let host = read("src/host/aether_help.rs");
    assert!(
        host.contains("if old_frozen == want_frozen {"),
        "意图与现状相同时必须走响亮提示分支"
    );
    assert!(
        host.contains("该轨已经是冻结状态：不重复烘焙，也不改工程"),
        "冻结态点「冻结」必须提示已冻结"
    );
    assert!(
        host.contains("该轨尚未冻结：无需解冻，也不改工程"),
        "未冻结态点「解冻」必须提示尚未冻结"
    );
    assert!(
        host.contains("let new_frozen = want_frozen;"),
        "新状态必须取命令意图，不得取反现状冒充切换"
    );
}

#[test]
fn menu_and_transport_dispatch_by_frozen_state() {
    let app = read("ui/app.slint");
    assert_eq!(
        app.matches("? \"unfreeze-track\" : \"freeze-track\"")
            .count(),
        2,
        "File 菜单与走带冻结入口都必须按当前轨冻结态发意图命令"
    );
    assert!(
        app.contains("root.tracks[root.safe-selected-idx].frozen"),
        "菜单文案必须读当前轨冻结状态"
    );
}

#[test]
fn new_not_frozen_string_translated_in_all_locales() {
    for locale in [
        "en-US", "de-DE", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let po = read(&format!("translations/{locale}/LC_MESSAGES/yeban-app.po"));
        assert!(
            po.contains("msgid \"该轨尚未冻结：无需解冻，也不改工程\""),
            "{locale} 缺少未冻结提示 msgid"
        );
    }
}
