//! T-FIX-2020518：冻结轨必须有可见 frozen 标识，freeze/unfreeze 入口带状态
//! （ISS-MY9YTXAI-986E1C）。
//!
//! 此前 GUI 对冻结轨零披露：`TrackData` 没有 frozen 字段、轨道头无徽标、
//! File 菜单与 FRZ 按钮是无状态通用开关文案「冻结/解冻当前轨」，重开
//! frozen=true 工程与普通轨外观一致。本测试钉死三面：
//!
//! * 数据面：`TrackView.frozen`（bridge）→ `TrackData.frozen`（tokens）→
//!   `view_to_tracks` 映射，三处任一断链徽标都会静默消失；
//! * 轨道头：左右两份 arrangement 轨道头都按 `trk.frozen` 显示徽标；
//! * 入口状态：File 菜单、FRZ 按钮（accessible-checked + 文案）、溢出行
//!   文案都随当前轨冻结状态在「冻结当前轨 / 解冻当前轨」间切换，不得回退
//!   成无状态通用文案。
//!
//! 执行回执（toast）此前已在 freeze-track 处理器各分支存在，本单不改。

use std::fs;
use std::path::PathBuf;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    fs::read_to_string(manifest().join(rel)).unwrap_or_else(|_| panic!("{rel} 必须可读"))
}

#[test]
fn frozen_state_flows_from_model_to_track_data() {
    let bridge = read("src/bridge.rs");
    assert!(
        bridge.contains("pub frozen: bool,"),
        "TrackView 必须带 frozen 字段"
    );
    assert!(
        bridge.contains("frozen: track.is_frozen(),"),
        "TrackView 构造必须从模型 is_frozen() 取值"
    );
    let tokens = read("ui/tokens.slint");
    assert!(
        tokens.contains("    frozen: bool,"),
        "TrackData 必须带 frozen 字段"
    );
    let host = read("src/host/aether_help.rs");
    assert!(
        host.contains("frozen: trk.frozen,"),
        "view_to_tracks 必须把 frozen 映射进 TrackData"
    );
}

#[test]
fn both_track_headers_show_frozen_badge() {
    let arrangement = read("ui/arrangement.slint");
    assert_eq!(
        arrangement.matches("-frozen-badge\"").count(),
        2,
        "左右两份轨道头都必须有 frozen 徽标"
    );
    assert_eq!(
        arrangement.matches("if trk.frozen : Rectangle {").count(),
        2,
        "徽标必须按 trk.frozen 条件显示"
    );
}

#[test]
fn freeze_entry_points_carry_state() {
    let app = read("ui/app.slint");
    assert!(
        app.contains("root.tracks[root.safe-selected-idx].frozen"),
        "File 菜单文案必须读当前轨 frozen 状态"
    );
    assert!(
        app.contains("@tr(\"解冻当前轨\")") && app.contains("@tr(\"冻结当前轨\")"),
        "File 菜单必须在冻结/解冻文案间切换"
    );
    assert!(
        !app.contains("@tr(\"冻结/解冻当前轨\")"),
        "File 菜单不得回退无状态通用文案"
    );
    let transport = read("ui/transport_bar.slint");
    assert!(
        transport.contains("current-track-frozen"),
        "FRZ 按钮必须接收当前轨冻结状态"
    );
    assert!(
        transport.contains("accessible-checked: root.current-track-frozen;"),
        "FRZ 按钮必须以 accessible-checked 披露冻结状态"
    );
    assert!(
        !transport.contains("@tr(\"冻结/解冻当前轨\")"),
        "FRZ 按钮/溢出行不得回退无状态通用文案"
    );
}

#[test]
fn new_freeze_strings_translated_in_all_locales() {
    for locale in [
        "en-US", "de-DE", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let po = read(&format!("translations/{locale}/LC_MESSAGES/yeban-app.po"));
        for msgid in ["冻结当前轨", "解冻当前轨", "冻结", "轨道 {} 已冻结"] {
            assert!(
                po.contains(&format!("msgid \"{msgid}\"")),
                "{locale} 缺少 msgid「{msgid}」"
            );
        }
    }
}
