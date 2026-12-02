//! **片段四键的模型拒绝与陈旧选区必须有看得见的回执**（T-FIX-493）。
//!
//! 任务单 T-FIX-493（来源 `ISS-MWWUPGTV-43EA48`）：片段**删除 / 复制（Cmd+D） /
//! 切分（Cmd+T）/ 静音（Cmd+M）**被模型拒绝或选中陈旧摆放时，用户必须看到可见回执：
//!
//! | 分支 | 口径 |
//! | :--- | :--- |
//! | `commit_ops` 被模型拒绝（四入口） | `report_rejected`（提示条 ＋ 模块回执） |
//! | 空 ops **陈旧选区**（删除 / 复制 / 静音） | `report_notice` 如实措辞「陈旧选中，工程没有变化」 |
//! | 空 ops ＝ 播放头不在摆放内（切分） | **保持静默**（文档化的不消费设计） |

#![allow(unused)]
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::rc::Rc;
use std::str::FromStr as _;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_model::{ClipPlacement, EntityId, YebanProjectV1};
use yeban_ui_test_port::port::Permission;

/// 提交时间戳（固定值 ⇒ 判据确定性）。
const NOW_MS: u64 = 1_700_000_000_000;

/// `Delete` 的键文本（`\u{7f}`；与 `tests/delete_selected_clip.rs` 同一口径）。
const DELETE_TEXT: &str = "\u{7f}";

/// 一条活窗口 ＋ 撤销端口（生产同一个 `build_live_ui_with` 装配）。
fn assemble() -> (MainWindow, Rc<UndoPort>, live::LiveUi) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<T-FIX-493 clip rejection>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            console_tab: 2,
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 ＋ Tier-1 端口");
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    (window, port, ui)
}

fn commit_count(port: &UndoPort) -> usize {
    port.display().commit_count
}

/// 项目中全部摆放（id、轨道、摆放），按 start_tick 升序。
fn placements(project: &YebanProjectV1) -> Vec<(String, EntityId, ClipPlacement)> {
    let mut out: Vec<(String, EntityId, ClipPlacement)> = Vec::new();
    for (track_id, track) in &project.tracks {
        for placement in track.clips.values() {
            out.push((placement.id.to_canonical_string(), *track_id, *placement));
        }
    }
    out.sort_by_key(|(_, _, p)| p.start_tick);
    out
}

fn port_placements(port: &UndoPort) -> Vec<(String, EntityId, ClipPlacement)> {
    placements(&port.project())
}

/// 夹具第一条摆放的身份（`filled_project`：MIDI 剪辑 `[0, 3840)`，确定序）。
fn first_placement_id() -> String {
    let all = placements(&filled_project());
    assert_eq!(all.len(), 2, "夹具必须恰好 2 条摆放");
    all[0].0.clone()
}

/// 一个合法但**不在工程里**的摆放身份（夹具 ULID 方案：`01J8ZQ` ＋ 20 位十进制序号）。
fn stale_clip_ulid() -> String {
    EntityId::from_str(&format!("01J8ZQ{:020}", 999_999_999_u128))
        .expect("canonical fixture ulid")
        .to_canonical_string()
}

/// 模型拒绝的可见回执：提示条 ＋ 模块回执一起出现，点名动作、标成错误。
fn assert_rejected(window: &MainWindow, action: &str) {
    let module = window.get_module_status_text();
    assert!(
        module.contains(action),
        "模块回执必须点名动作 `{action}`，实测 {module:?}"
    );
    assert!(
        !window.get_module_status_succeeded(),
        "模块回执必须标成失败态，实测文本 {module:?}"
    );
    let toast = window.get_toast_message();
    assert!(
        toast.contains(action),
        "提示条必须点名动作 `{action}`，实测 {toast:?}"
    );
    assert!(window.get_toast_is_error(), "提示条必须标成错误");
    assert!(window.get_show_floating_toast(), "提示条必须真的显示");
}

/// 陈旧选区的可见回执：措辞**如实**（点名动作 ＋ "陈旧选中"，不冒用"被模型拒绝"）。
fn assert_stale_receipt(window: &MainWindow, action: &str) {
    let module = window.get_module_status_text();
    assert!(
        module.contains(action) && module.contains("陈旧选中"),
        "模块回执必须点名动作 `{action}` 且写明陈旧选中，实测 {module:?}"
    );
    assert!(
        !window.get_module_status_succeeded(),
        "陈旧选区回执必须标成失败态，实测文本 {module:?}"
    );
    let toast = window.get_toast_message();
    assert!(
        toast.contains(action) && toast.contains("陈旧选中"),
        "提示条必须如实写明陈旧选中，实测 {toast:?}"
    );
    assert!(window.get_toast_is_error(), "提示条必须标成错误");
    assert!(window.get_show_floating_toast(), "提示条必须真的显示");
}

/// 选中主摆放（写 `selected-clip-ulid` 属性：`selected_clip_ulids_or_primary` 的读点）。
fn select_primary_clip(window: &MainWindow, ulid: &str) {
    window.set_selected_clip_ulid(ulid.into());
}

// ===========================================================================
// ① Delete 删除选中的剪辑摆放 —— 模型拒绝
// ===========================================================================

#[test]
fn a_refused_clip_delete_is_visibly_reported() {
    let (window, port, _ui) = assemble();
    let id = first_placement_id();
    select_primary_clip(&window, &id);
    let before_commits = commit_count(&port);

    port.refuse_next_commit_for_test();
    let consumed = window.invoke_key_action(DELETE_TEXT.into(), false, false, false, false);
    assert!(!consumed, "被拒绝的键盘动作保持不消费（既有设计）");
    assert_rejected(&window, "删除片段");
    assert_eq!(port_placements(&port).len(), 2, "被拒绝 ⇒ 摆放一位不改");
    assert_eq!(commit_count(&port), before_commits, "被拒绝 ⇒ 提交数不动");

    // 成功路径回归：替身已用掉，同一条手势必须真的删掉。
    assert!(window.invoke_key_action(DELETE_TEXT.into(), false, false, false, false));
    assert_eq!(port_placements(&port).len(), 1, "成功路径必须真的删掉一条");
    assert_eq!(commit_count(&port), before_commits + 1);
}

// ===========================================================================
// ② Cmd/Ctrl+D 复制选中的剪辑摆放 —— 模型拒绝
// ===========================================================================

#[test]
fn a_refused_clip_duplicate_is_visibly_reported() {
    let (window, port, _ui) = assemble();
    let id = first_placement_id();
    select_primary_clip(&window, &id);
    let before_commits = commit_count(&port);

    port.refuse_next_commit_for_test();
    let consumed = window.invoke_key_action("d".into(), false, true, false, false);
    assert!(!consumed, "被拒绝的键盘动作保持不消费（既有设计）");
    assert_rejected(&window, "复制片段");
    assert_eq!(port_placements(&port).len(), 2, "被拒绝 ⇒ 没有副本");
    assert_eq!(commit_count(&port), before_commits);

    // 成功路径回归：一条摆放的复制 = `AddClip` ＋ `AddClipPlacement`，新增一份。
    assert!(window.invoke_key_action("d".into(), false, true, false, false));
    assert_eq!(port_placements(&port).len(), 3, "成功路径必须真的多出一份");
    assert_eq!(commit_count(&port), before_commits + 1);
}

// ===========================================================================
// ③ Cmd/Ctrl+T 在播放头切分选中的剪辑摆放 —— 模型拒绝
// ===========================================================================

#[test]
fn a_refused_clip_split_is_visibly_reported() {
    let (window, port, _ui) = assemble();
    let id = first_placement_id();
    select_primary_clip(&window, &id);
    window.set_playhead_ticks(2400); // 在第一条摆放 `[0, 3840)` 内部
    let before_commits = commit_count(&port);

    port.refuse_next_commit_for_test();
    let consumed = window.invoke_key_action("t".into(), false, true, false, false);
    assert!(!consumed, "被拒绝的键盘动作保持不消费（既有设计）");
    assert_rejected(&window, "切分片段");
    assert_eq!(port_placements(&port).len(), 2, "被拒绝 ⇒ 没有右半");
    assert_eq!(commit_count(&port), before_commits);

    // 成功路径回归：切分 = 左半保留原 id ＋ 右半从播放头开始。
    assert!(window.invoke_key_action("t".into(), false, true, false, false));
    let after = port_placements(&port);
    assert_eq!(after.len(), 3, "成功路径必须多出一条右半");
    assert!(
        after
            .iter()
            .any(|(pid, _, p)| pid != &id && p.start_tick == 2400),
        "右半必须从播放头 2400 开始，实测 {after:?}"
    );
    assert_eq!(commit_count(&port), before_commits + 1);
}

// ===========================================================================
// ④ Cmd/Ctrl+M 静音选中的剪辑摆放 —— 模型拒绝
// ===========================================================================

#[test]
fn a_refused_clip_mute_is_visibly_reported() {
    let (window, port, _ui) = assemble();
    let id = first_placement_id();
    select_primary_clip(&window, &id);
    let before_commits = commit_count(&port);

    port.refuse_next_commit_for_test();
    let consumed = window.invoke_key_action("m".into(), false, true, false, false);
    assert!(!consumed, "被拒绝的键盘动作保持不消费（既有设计）");
    assert_rejected(&window, "静音片段");
    let before_muted = port_placements(&port)
        .iter()
        .find(|(pid, _, _)| pid == &id)
        .expect("夹具摆放仍在")
        .2
        .muted;
    assert!(!before_muted, "被拒绝 ⇒ 静音位不动（夹具初始未静音）");
    assert_eq!(commit_count(&port), before_commits);

    // 成功路径回归：静音位真的翻上。
    assert!(window.invoke_key_action("m".into(), false, true, false, false));
    let muted = port_placements(&port)
        .iter()
        .find(|(pid, _, _)| pid == &id)
        .expect("夹具摆放仍在")
        .2
        .muted;
    assert!(muted, "成功路径必须真的静音");
    assert_eq!(commit_count(&port), before_commits + 1);
}

// ===========================================================================
// ⑤–⑦ 陈旧选区（身份不在工程里）：删除 / 复制 / 静音 —— 如实回执，不冒用"被拒"
// ===========================================================================

#[test]
fn a_stale_clip_delete_reports_a_visible_receipt() {
    let (window, port, _ui) = assemble();
    select_primary_clip(&window, &stale_clip_ulid());
    let before_commits = commit_count(&port);

    let consumed = window.invoke_key_action(DELETE_TEXT.into(), false, false, false, false);
    assert!(!consumed, "陈旧选区不消费（既有设计）");
    assert_stale_receipt(&window, "删除片段");
    assert_eq!(port_placements(&port).len(), 2, "工程一位不改");
    assert_eq!(commit_count(&port), before_commits);
}

#[test]
fn a_stale_clip_duplicate_reports_a_visible_receipt() {
    let (window, port, _ui) = assemble();
    select_primary_clip(&window, &stale_clip_ulid());
    let before_commits = commit_count(&port);

    let consumed = window.invoke_key_action("d".into(), false, true, false, false);
    assert!(!consumed, "陈旧选区不消费（既有设计）");
    assert_stale_receipt(&window, "复制片段");
    assert_eq!(port_placements(&port).len(), 2, "工程一位不改");
    assert_eq!(commit_count(&port), before_commits);
}

#[test]
fn a_stale_clip_mute_reports_a_visible_receipt() {
    let (window, port, _ui) = assemble();
    select_primary_clip(&window, &stale_clip_ulid());
    let before_commits = commit_count(&port);

    let consumed = window.invoke_key_action("m".into(), false, true, false, false);
    assert!(!consumed, "陈旧选区不消费（既有设计）");
    assert_stale_receipt(&window, "静音片段");
    assert_eq!(port_placements(&port).len(), 2, "工程一位不改");
    assert_eq!(commit_count(&port), before_commits);
}
