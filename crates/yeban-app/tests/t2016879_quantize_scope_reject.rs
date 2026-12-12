//! T-FIX-2016879 回归：未选中片段时量化/人性化必须响亮拒绝，不得作用于全工程。
//!
//! 改前：`scope_note_groups` 在 `selected_clip_ulid` 为空时遍历全工程所有轨
//! 所有片段，量化/人性化一次改全工程，而对话框恒显示「将作用于整片段」。
//! 改后：空选区返回 Err（提示先选片段），工程零改动；选中片段时行为不变。

use yeban_app::host::{humanize_clip_ops_for, quantize_clip_ops_for};

fn midi_placement_ulid(project: &yeban_model::YebanProjectV1) -> String {
    for track in project.tracks.values() {
        for (placement_id, placement) in &track.clips {
            let has_notes = project
                .clip_pool
                .get(&placement.clip_id)
                .and_then(|entry| entry.content.notes())
                .is_some_and(|notes| !notes.is_empty());
            if has_notes {
                return placement_id.to_string();
            }
        }
    }
    panic!("filled_project 应含带音符的 MIDI 片段");
}

#[test]
fn quantize_and_humanize_reject_without_selected_clip() {
    let project = yeban_model::samples::filled_project();
    let before = project.clone();

    let quantize = quantize_clip_ops_for(&project, "", 240, 1000, None);
    assert!(
        quantize.is_err(),
        "未选片段量化应被拒绝，实际得到 {} 条 op",
        quantize.map_or(0, |ops| ops.len())
    );

    let humanize = humanize_clip_ops_for(&project, "", 1, 10, 10, None);
    assert!(
        humanize.is_err(),
        "未选片段人性化应被拒绝，实际得到 {} 条 op",
        humanize.map_or(0, |ops| ops.len())
    );

    assert_eq!(project, before, "拒绝路径不得改动工程");
}

#[test]
fn quantize_and_humanize_still_work_with_selected_clip() {
    let project = yeban_model::samples::filled_project();
    let ulid = midi_placement_ulid(&project);

    let quantize =
        quantize_clip_ops_for(&project, &ulid, 240, 1000, None).expect("选中片段时量化应成功");
    let humanize =
        humanize_clip_ops_for(&project, &ulid, 1, 10, 10, None).expect("选中片段时人性化应成功");
    assert!(!humanize.is_empty(), "选中带音符片段人性化应产出 op");
    // 量化 op 只许落在选中片段所属轨上（作用域不越界）。
    let selected_track = project
        .tracks
        .iter()
        .find(|(_, track)| track.clips.keys().any(|id| id.to_string() == ulid))
        .map(|(track_id, _)| *track_id)
        .expect("选中片段所属轨");
    for op in &quantize {
        let track_id = match op {
            yeban_model::ops::Op::SetNoteTiming { track_id, .. }
            | yeban_model::ops::Op::SetNoteExpression { track_id, .. } => *track_id,
            other => panic!("量化产出意外 op: {other:?}"),
        };
        assert_eq!(track_id, selected_track, "量化 op 越出选中片段所属轨");
    }
}
