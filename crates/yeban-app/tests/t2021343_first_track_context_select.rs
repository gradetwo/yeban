//! T-FIX-2021343：重开已保存工程后首轨直右键「+ 新建文件夹轨」被模型
//! 拒绝（ISS-MYCEW7EI-EF702C）。
//!
//! 根源是两份选中态脱节：宿主 `selected-track-id`（ULID）在无 MIDI 音符
//! 的工程重开后为空（`default_selected_track_id` 只认有音符的轨），而
//! 编曲面 `selected-track-id` 只是 1-based 行号投影，投影回退为 1。
//! `open-track-context-menu` 此前以「行号相等」为守卫跳过 `select-track`，
//! 首轨右键便从未建立宿主选中态，菜单动作（按 ULID 执行）被拒绝；
//! 第 2 轨起行号不等、或先左键任一轨，都会先建立选中态故成功。
//!
//! 本测试钉死：打开轨道右键菜单必须无条件选中右键目标轨，不得再以
//! 行号相等为守卫；左右两份轨道头与键盘入口都汇入同一函数。

use std::fs;
use std::path::PathBuf;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    fs::read_to_string(manifest().join(rel)).unwrap_or_else(|_| panic!("{rel} 必须可读"))
}

/// 截取 `open-track-context-menu` 函数体（定义处到下一个同级函数定义）。
fn context_menu_body(arrangement: &str) -> &str {
    let start = arrangement
        .find("function open-track-context-menu(")
        .expect("arrangement 必须定义 open-track-context-menu");
    let rest = &arrangement[start..];
    let end = rest
        .find("\n    function begin-track-rename()")
        .expect("open-track-context-menu 之后应为 begin-track-rename");
    &rest[..end]
}

#[test]
fn opening_track_context_menu_always_selects_target_track() {
    let arrangement = read("ui/arrangement.slint");
    let body = context_menu_body(&arrangement);
    assert!(
        body.contains("root.select-track(track-id);"),
        "打开右键菜单必须选中右键目标轨"
    );
    assert!(
        !body.contains("if root.selected-track-id != track-id"),
        "不得以行号相等为守卫跳过 select-track：行号投影回退为 1 时首轨\
         右键将永不建立宿主 ULID 选中态，菜单动作被模型拒绝"
    );
}

#[test]
fn all_track_context_entries_funnel_through_shared_opener() {
    let arrangement = read("ui/arrangement.slint");
    // 定义 1 处 + open-track-context-menu-at 1 处 + 左右两份轨道头各 1 处。
    assert_eq!(
        arrangement.matches("open-track-context-menu(").count(),
        4,
        "轨道右键入口必须共用 open-track-context-menu 这一处选中逻辑"
    );
    // 菜单动作按宿主 ULID 选中态执行，这正是打开菜单时必须先选中的原因。
    let host = read("src/host/tracks_mixer.rs");
    assert!(
        host.contains("on_track_folder_create"),
        "新建文件夹轨处理器应在 tracks_mixer"
    );
}
