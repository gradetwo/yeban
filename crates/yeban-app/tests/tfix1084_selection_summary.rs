//! T-FIX-1084：卷帘状态栏选区摘要判据。
//!
//! 状态栏的「选区信息」格此前只显示 tick/时间区间（`selection_tick_span`），
//! 用户看不到选中了几颗、音高（或音高范围）、落在哪条轨。本判据钉住
//! `ViewState::selection_summary` —— 它必须把选中音符的**颗数 / 音高范围 /
//! 轨名集合 / tick 并集**一次算齐，且与投影自己的 `notes` / `clips` 同一口径，
//! 不允许在宿主里再遍历第二份工程。

use yeban_app::bridge::{ViewState, filled_project_for_playback};
use yeban_model::samples::filled_project;

fn view() -> ViewState {
    ViewState::from_project(&filled_project()).expect("filled_project 必须能投影")
}

#[test]
fn single_note_summary_has_count_pitch_track_and_span() {
    let view = view();
    assert!(!view.notes.is_empty(), "夹具必须有音符");
    let note = view.notes.first().expect("音符");
    let summary = view
        .selection_summary(std::slice::from_ref(&note.id))
        .expect("选中存在的音符 ⇒ 有摘要");

    assert_eq!(summary.count, 1, "单音符 ⇒ 颗数 1");
    assert_eq!(summary.min_pitch, note.pitch, "单音符 ⇒ 音高下界就是它自己");
    assert_eq!(summary.max_pitch, note.pitch, "单音符 ⇒ 音高上界就是它自己");
    assert_eq!(summary.start_tick, note.start_tick, "起点与投影一致");
    assert_eq!(summary.end_tick, note.end_tick, "终点与投影一致");
    assert!(
        !summary.track_names.is_empty(),
        "单音符必须能解析出所在轨名"
    );
    // 轨名必须来自投影自己的 clips，而不是宿主的第二次遍历。
    let clip = view
        .clips
        .iter()
        .find(|clip| clip.clip_id == note.clip_id)
        .expect("音符的 clip_id 必须能在投影里找到对应剪辑");
    assert!(
        summary
            .track_names
            .iter()
            .any(|name| name == &clip.track_name),
        "摘要轨名必须包含该音符所在剪辑的轨名 {:?}",
        clip.track_name
    );
}

#[test]
fn multi_note_summary_aggregates_count_pitch_range_tracks_and_union_span() {
    let view = view();
    assert!(view.notes.len() >= 2, "夹具必须至少两个音符");
    let ids: Vec<String> = view.notes.iter().map(|note| note.id.clone()).collect();
    let summary = view
        .selection_summary(&ids)
        .expect("选中存在的音符 ⇒ 有摘要");

    assert_eq!(
        summary.count as usize,
        view.notes.len(),
        "全选 ⇒ 颗数等于音符数"
    );
    let expected_min = view.notes.iter().map(|note| note.pitch).min().unwrap();
    let expected_max = view.notes.iter().map(|note| note.pitch).max().unwrap();
    assert_eq!(summary.min_pitch, expected_min, "音高下界 = 全选最小音高");
    assert_eq!(summary.max_pitch, expected_max, "音高上界 = 全选最大音高");
    let expected_start = view.notes.iter().map(|note| note.start_tick).min().unwrap();
    let expected_end = view.notes.iter().map(|note| note.end_tick).max().unwrap();
    assert_eq!(summary.start_tick, expected_start, "tick 并集起点");
    assert_eq!(summary.end_tick, expected_end, "tick 并集终点");

    // 轨名集合 = 选中音符所在剪辑的轨名去重，且与投影 clips 同口径。
    let mut expected_tracks: Vec<String> = view
        .notes
        .iter()
        .filter_map(|note| {
            view.clips
                .iter()
                .find(|clip| clip.clip_id == note.clip_id)
                .map(|clip| clip.track_name.clone())
        })
        .collect();
    expected_tracks.sort();
    expected_tracks.dedup();
    assert_eq!(
        summary.track_names, expected_tracks,
        "轨名集合必须与投影 clips 一致且去重"
    );
}

#[test]
fn empty_and_unknown_selection_have_no_summary() {
    let view = view();
    assert!(view.selection_summary(&[]).is_none(), "空选区 ⇒ 无摘要");
    assert!(
        view.selection_summary(&["01J8Z5Q0R7K3M9X2V4B6N8P0PZ".to_owned()])
            .is_none(),
        "选中的身份都不在工程里 ⇒ 无摘要"
    );
}

#[test]
fn summary_pitch_bounds_agree_with_span_semantics_on_playback_fixture() {
    // 换一个夹具再验一遍：摘要逻辑与具体工程无关。
    let view = ViewState::from_project(&filled_project_for_playback()).expect("投影");
    if view.notes.is_empty() {
        return;
    }
    let ids: Vec<String> = view.notes.iter().map(|note| note.id.clone()).collect();
    let summary = view.selection_summary(&ids).expect("有音符 ⇒ 有摘要");
    assert_eq!(summary.count as usize, view.notes.len());
    assert!(summary.min_pitch <= summary.max_pitch, "音高区间方向正确");
    assert!(summary.start_tick <= summary.end_tick, "tick 区间方向正确");
}
