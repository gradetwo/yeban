//! T-FIX-2005216：钢琴卷帘音符的无障碍标签必须人可读（音高 / 小节拍位 / 时值），不含 ULID。
//!
//! 修前 `piano_roll.slint` 的标签是 `@tr("音符 {}", note_ulid)` —— 读屏器只报一串内部 ID。
//! 修后标签由投影在 `VisibleNotes::labels` 里按音符现算（`note-labels`，第七个平行数组），
//! 界面只做 `accessible-label: root.note-labels[note_index]` 绑定；`accessible-id`
//! 保持 `note-{ulid}-rect` 不变。
//!
//! 红对照：把 `.slint` 的绑定改回 `@tr("音符 {}", note_ulid)` ⇒ 判据③变红
//! （旧绑定仍在）；把 `apply_scroll_view` 的 `set_note_labels` 删掉 ⇒
//! `note-labels` 全空，判据①同样变红。

use std::collections::BTreeMap;
use std::str::FromStr as _;

use slint::Model as _;
use yeban_app::bridge::{PITCH_LANE_BASE, ViewState};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::project::ClipContent;
use yeban_model::{EntityId, MidiNote, YebanProjectV1};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const WINDOW: Size = Size::new(1440, 900);
const VIEWPORT: f32 = 1440.0;
/// 被核对的卷帘模板 —— ⛔ 不读判据自己所在的文件，读 `.slint` 原文。
const PIANO_ROLL: &str = include_str!("../ui/console/piano_roll.slint");

fn fixture_id(index: u128) -> EntityId {
    EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("canonical fixture ulid")
}

/// 同一 MIDI 剪辑里的三颗音符：音高 / 拍位 / 时值各不相同，且都在 60..=75 可见窗口内。
/// 音高取 64/67/71 而不用 60：D5 裁剪（`retain_note_boxes_within`）只注入完整落在
/// 网格画布里的音符框，而测试窗的网格实高约 198px，底道（60，y=212）会被裁掉；
/// 64/67/71 的 y=156/114/58 全在画布内。60 的标签格式由 `bridge.rs` 的单元判据覆盖。
/// 返回（工程，[E4-960-960, G4-0-480, B4-4320-240] 的身份）。
fn labeled_notes_project() -> (YebanProjectV1, Vec<EntityId>) {
    let mut project = yeban_model::samples::filled_project();
    let mut clip_id = None;
    for entry in project.clip_pool.values() {
        if matches!(entry.content, ClipContent::Midi { .. }) {
            clip_id = Some(entry.id);
        }
    }
    let clip_id = clip_id.expect("夹具必须有 MIDI 片段");
    let ids = [fixture_id(10), fixture_id(20), fixture_id(30)];
    let ClipContent::Midi { notes } = &mut project
        .clip_pool
        .get_mut(&clip_id)
        .expect("片段池条目")
        .content
    else {
        unreachable!();
    };
    notes.clear();
    // E4，第 1 小节第 2 拍，1/4 音符。
    notes.insert(ids[0], MidiNote::new(ids[0], 960, 64, 960));
    // G4，第 1 小节第 1 拍，1/8 音符。
    notes.insert(ids[1], MidiNote::new(ids[1], 0, 67, 480));
    // B4，第 2 小节第 1 拍 +480 tick，1/16 音符。
    notes.insert(ids[2], MidiNote::new(ids[2], 4320, 71, 240));
    (project, ids.to_vec())
}

/// 走真实的绘制注入路径（`apply_scroll_view`），读回 `note-ulids` 与 `note-labels`。
fn inject_labels(project: &YebanProjectV1) -> (Vec<String>, Vec<String>) {
    let mut view = ViewState::from_project(project).expect("投影");
    // 作用域与选轨无关：本判据只钉标签内容。关掉"按选中轨收窄片段"这支，
    // 否则夹具音符可能被 `retain_clip_ids` 滤掉，与标签无关。
    view.selected_track = None;
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(WINDOW, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + MainWindow");
    let ui = port.ui();
    ui.set_roll_base_pitch(i32::from(PITCH_LANE_BASE));
    host::apply_scroll_view(ui, &view, VIEWPORT, 0.0);
    let ulids: Vec<String> = ui
        .get_note_ulids()
        .iter()
        .map(|value| value.to_string())
        .collect();
    let labels: Vec<String> = ui
        .get_note_labels()
        .iter()
        .map(|value| value.to_string())
        .collect();
    (ulids, labels)
}

/// 判据①：标签含音高与拍位、不含 ULID；与 `note-ulids` 同索引集。
#[test]
fn note_accessible_labels_name_pitch_bar_beat_and_duration_without_ulid() {
    let (project, ids) = labeled_notes_project();
    let (ulids, labels) = inject_labels(&project);
    assert_eq!(
        labels.len(),
        ulids.len(),
        "note-labels 必须与 note-ulids 同索引集（现读 {} / {}）",
        labels.len(),
        ulids.len()
    );
    let by_ulid: BTreeMap<&str, &str> = ulids
        .iter()
        .zip(labels.iter())
        .map(|(ulid, label)| (ulid.as_str(), label.as_str()))
        .collect();
    let want: [(&str, &str); 3] = [
        (
            &ids[0].to_canonical_string(),
            "音符 E4 第1小节第2拍 时值1/4",
        ),
        (
            &ids[1].to_canonical_string(),
            "音符 G4 第1小节第1拍 时值1/8",
        ),
        (
            &ids[2].to_canonical_string(),
            "音符 B4 第2小节第1拍+480tick 时值1/16",
        ),
    ];
    for (ulid, expected) in want {
        let label = by_ulid
            .get(ulid)
            .unwrap_or_else(|| panic!("注入数组里找不到音符 {ulid}（现读 {ulids:?}）"));
        assert_eq!(*label, expected, "音符 {ulid} 的标签必须是 {expected}");
        assert!(
            !label.contains(ulid),
            "标签⛔ 不得含 ULID（现读 {label}，ulid {ulid}）"
        );
    }
    // 其余标签同样不得含任何一颗音符的 ULID。
    for label in &labels {
        for ulid in &ulids {
            assert!(
                !label.contains(ulid.as_str()),
                "标签⛔ 不得含 ULID（现读 {label}，ulid {ulid}）"
            );
        }
    }
}

/// 在已注入的 `note-ulids` / `note-labels` 里找某颗音符的标签。
fn read_label(ui: &yeban_app::ui::MainWindow, ulid: &str) -> Option<String> {
    let ulids: Vec<String> = ui
        .get_note_ulids()
        .iter()
        .map(|value| value.to_string())
        .collect();
    let labels: Vec<String> = ui
        .get_note_labels()
        .iter()
        .map(|value| value.to_string())
        .collect();
    ulids
        .iter()
        .zip(labels.iter())
        .find(|(u, _)| u.as_str() == ulid)
        .map(|(_, label)| label.clone())
}

/// 判据②：标签随音符移动、改音高、改时值更新（同一身份重投影即变）。
#[test]
fn note_accessible_label_follows_move_pitch_and_duration_edits() {
    let (mut project, ids) = labeled_notes_project();
    let ulid0 = ids[0].to_canonical_string();

    // Tier-1 平台每个测试线程只能装一次：整个判据只开一个窗口，
    // 改后重投影、向同一个 `ui` 再注入一次（正是真实编辑路径）。
    let mut view = ViewState::from_project(&project).expect("投影");
    view.selected_track = None;
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(WINDOW, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + MainWindow");
    let ui = port.ui();
    ui.set_roll_base_pitch(i32::from(PITCH_LANE_BASE));
    host::apply_scroll_view(ui, &view, VIEWPORT, 0.0);
    let before = read_label(ui, &ulid0).expect("重注前必须有该音符");
    assert_eq!(before, "音符 E4 第1小节第2拍 时值1/4");

    // 同一身份：音高 64 → 66，起点 960 → 1920，时值 960 → 240。
    let mut clip_id = None;
    for entry in project.clip_pool.values() {
        if matches!(entry.content, ClipContent::Midi { .. }) {
            clip_id = Some(entry.id);
        }
    }
    let ClipContent::Midi { notes } = &mut project
        .clip_pool
        .get_mut(&clip_id.expect("夹具必须有 MIDI 片段"))
        .expect("片段池条目")
        .content
    else {
        unreachable!();
    };
    notes.insert(ids[0], MidiNote::new(ids[0], 1920, 66, 240));
    let mut view2 = ViewState::from_project(&project).expect("重投影");
    view2.selected_track = None;
    host::apply_scroll_view(ui, &view2, VIEWPORT, 0.0);
    let after = read_label(ui, &ulid0).expect("重注后必须有该音符");
    assert_eq!(
        after, "音符 F#4 第1小节第3拍 时值1/16",
        "移动 / 改音高 / 改时值后标签必须跟着变（改前 {before}）"
    );
}

/// 判据③：`accessible-id` 保持 `note-{ulid}-rect` 不变，标签绑定改走 `note-labels`。
#[test]
fn note_accessible_id_stays_note_ulid_rect_while_label_binds_to_note_labels() {
    assert!(
        PIANO_ROLL.contains("accessible-id: \"note-\" + note_ulid + \"-rect\";"),
        "accessible-id 必须保持 `note-{{ulid}}-rect`（修后仍是这一行）"
    );
    assert!(
        PIANO_ROLL.contains("accessible-label: root.note-labels[note_index];"),
        "accessible-label 必须绑定到投影算好的 `note-labels` 数组"
    );
    assert!(
        !PIANO_ROLL.contains("accessible-label: @tr(\"音符 {}\", note_ulid);"),
        "修前那行 `accessible-label: @tr(\"音符 {{}}\", note_ulid)` 必须消失（红对照）"
    );
}
