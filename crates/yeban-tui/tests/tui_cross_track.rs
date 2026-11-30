//! T-FIX-1539 红对照：TUI 片段跨轨移动（两段式 `w` → `j/k` 目标轨 → `Enter`）。
//!
//! 基线（8d989e6）只有 `H/L` 横向平移；本文件覆盖单片段成功 + 一步撤销、
//! 多选组跨轨保持相对行、类型不符 / 主总线目标响亮拒绝且工程不变。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_model::ids::EntityId;
use yeban_model::project::{ClipPlacement, TrackKind, TrackV3, YebanProjectV1};
use yeban_model::samples::{default_project, filled_project};
use yeban_tui::app::App;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn char_key(ch: char) -> KeyEvent {
    key(KeyCode::Char(ch))
}

fn add_empty_midi(project: &mut YebanProjectV1, template: &TrackV3, name: &str) -> EntityId {
    let id = EntityId::new();
    let mut track = template.clone();
    track.id = id;
    track.name = name.to_owned();
    track.clips.clear();
    track.folder_id = None;
    project.tracks.insert(id, track);
    project.routing_graph.nodes.push(id);
    id
}

fn midi_template(filled: &YebanProjectV1) -> TrackV3 {
    filled
        .tracks
        .values()
        .find(|track| track.kind == TrackKind::Midi)
        .cloned()
        .expect("filled_project 必须有 MIDI 轨模板")
}

fn midi_placement_template(filled: &YebanProjectV1) -> ClipPlacement {
    filled
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .find(|placement| {
            filled
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| entry.content.notes().is_some())
        })
        .copied()
        .expect("filled_project 必须有 MIDI 摆放模板")
}

/// 三条空 MIDI 轨 + 前两条各一条 MIDI 摆放；第三条留给目标行。
fn three_midi_tracks_with_two_clips() -> (YebanProjectV1, [EntityId; 3], [EntityId; 2]) {
    let filled = filled_project();
    let template = midi_template(&filled);
    let placement_template = midi_placement_template(&filled);
    let mut project = default_project();
    let tracks = [
        add_empty_midi(&mut project, &template, "MIDI A"),
        add_empty_midi(&mut project, &template, "MIDI B"),
        add_empty_midi(&mut project, &template, "MIDI Target"),
    ];
    let mut pool = filled
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("filled_project 必须有 MIDI 片段池条目")
        .clone();
    pool.id = EntityId::new();
    let clip_id = pool.id;
    project.clip_pool.insert(clip_id, pool);

    let mut placements = [placement_template; 2];
    for (index, placement) in placements.iter_mut().enumerate() {
        placement.id = EntityId::new();
        placement.clip_id = clip_id;
        placement.start_tick = u64::try_from(index).unwrap() * 960;
        project
            .tracks
            .get_mut(&tracks[index])
            .expect("新轨")
            .clips
            .insert(placement.id, *placement);
    }
    (project, tracks, [placements[0].id, placements[1].id])
}

fn row_of(app: &App, track: EntityId) -> usize {
    app.track_ids
        .iter()
        .position(|candidate| *candidate == track)
        .expect("轨必须在显示轨序里")
}

fn move_target_to(app: &mut App, target_row: usize) {
    while app.selected < target_row {
        app.handle_key(char_key('j'));
    }
    while app.selected > target_row {
        app.handle_key(char_key('k'));
    }
}

#[test]
fn single_clip_cross_track_move_and_one_step_undo() {
    let (project, tracks, placements) = three_midi_tracks_with_two_clips();
    let mut app = App::with_project(project).expect("app");
    app.focus = yeban_tui::keymap::Pane::Grid;
    let source_row = row_of(&app, tracks[0]);
    let target_row = row_of(&app, tracks[2]);
    app.selected = source_row;
    app.cursor_bar = 0;
    app.handle_key(char_key('w'));
    assert!(app.is_clip_move_targeting());
    move_target_to(&mut app, target_row);
    app.handle_key(key(KeyCode::Enter));

    assert!(
        app.project.tracks[&tracks[0]].clips.is_empty(),
        "源轨必须清空"
    );
    assert_eq!(
        app.project.tracks[&tracks[2]].clips.len(),
        1,
        "目标轨必须收到片段"
    );
    assert_eq!(
        app.project.tracks[&tracks[2]]
            .clips
            .values()
            .next()
            .unwrap()
            .id,
        placements[0],
        "摆放身份必须保持"
    );
    app.undo(1);
    assert_eq!(
        app.project.tracks[&tracks[0]]
            .clips
            .values()
            .next()
            .unwrap()
            .id,
        placements[0],
        "一步撤销必须回到源轨且身份不变"
    );
    assert!(app.project.tracks[&tracks[2]].clips.is_empty());
}

#[test]
fn multi_selection_cross_track_keeps_relative_rows() {
    let (project, tracks, placements) = three_midi_tracks_with_two_clips();
    let mut app = App::with_project(project).expect("app");
    app.focus = yeban_tui::keymap::Pane::Grid;
    let row_a = row_of(&app, tracks[0]);
    let row_b = row_of(&app, tracks[1]);
    let (origin_row, target_row) = if row_a < row_b {
        (row_b, row_a)
    } else {
        (row_a, row_b)
    };
    app.selected = origin_row;
    app.clip_selection = placements.iter().copied().collect();
    app.handle_key(char_key('w'));
    assert!(app.is_clip_move_targeting());
    move_target_to(&mut app, target_row);
    app.handle_key(key(KeyCode::Enter));

    let first = app.project.tracks[&tracks[0]].clips.values().next();
    let second = app.project.tracks[&tracks[1]].clips.values().next();
    assert!(first.is_some() && second.is_some(), "组内两条都必须移动");
    let first_row = row_of(
        &app,
        app.project
            .tracks
            .iter()
            .find(|(_, track)| track.clips.contains_key(&placements[0]))
            .map(|(id, _)| *id)
            .expect("第一条仍须存在"),
    );
    let second_row = row_of(
        &app,
        app.project
            .tracks
            .iter()
            .find(|(_, track)| track.clips.contains_key(&placements[1]))
            .map(|(id, _)| *id)
            .expect("第二条仍须存在"),
    );
    assert_eq!(
        second_row as i64 - first_row as i64,
        row_b as i64 - row_a as i64,
        "组内相对行必须保持"
    );
    app.undo(1);
    assert!(
        app.project.tracks[&tracks[0]]
            .clips
            .contains_key(&placements[0])
    );
    assert!(
        app.project.tracks[&tracks[1]]
            .clips
            .contains_key(&placements[1])
    );
}

#[test]
fn audio_target_rejects_midi_clip_loudly_and_leaves_state_unchanged() {
    let project = filled_project();
    let midi_track = project
        .tracks
        .values()
        .find(|track| track.kind == TrackKind::Midi)
        .map(|track| track.id)
        .expect("MIDI 源轨");
    let audio_track = project
        .tracks
        .values()
        .find(|track| track.kind == TrackKind::Audio)
        .map(|track| track.id)
        .expect("音频目标轨");
    let placement_id = project.tracks[&midi_track]
        .clips
        .values()
        .find(|placement| {
            project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| entry.content.notes().is_some())
        })
        .map(|placement| placement.id)
        .expect("MIDI 摆放");
    let mut app = App::with_project(project).expect("app");
    app.focus = yeban_tui::keymap::Pane::Grid;
    let source_row = row_of(&app, midi_track);
    let target_row = row_of(&app, audio_track);
    let target_before = app.project.tracks[&audio_track].clips.clone();
    app.selected = source_row;
    app.cursor_bar = 0;
    app.handle_key(char_key('w'));
    move_target_to(&mut app, target_row);
    app.handle_key(key(KeyCode::Enter));

    assert!(
        app.project.tracks[&midi_track]
            .clips
            .contains_key(&placement_id),
        "拒绝后源片段必须原地不动"
    );
    assert_eq!(
        app.project.tracks[&audio_track].clips, target_before,
        "类型不符不得写入目标轨"
    );
    assert_eq!(app.selected, source_row, "拒绝后高亮必须还原");
    assert!(
        app.log
            .iter()
            .any(|line| line.contains("跨轨移动被拒绝") && line.contains("类型不符")),
        "必须响亮说明类型拒绝，logs={:?}",
        app.log
    );
}

#[test]
fn master_bus_target_rejects_loudly_and_leaves_state_unchanged() {
    let (project, tracks, placements) = three_midi_tracks_with_two_clips();
    let master = project.master_bus_track_id;
    let mut app = App::with_project(project).expect("app");
    app.focus = yeban_tui::keymap::Pane::Grid;
    let source_row = row_of(&app, tracks[0]);
    let master_row = row_of(&app, master);
    app.selected = source_row;
    app.cursor_bar = 0;
    app.handle_key(char_key('w'));
    move_target_to(&mut app, master_row);
    app.handle_key(key(KeyCode::Enter));

    assert!(
        app.project.tracks[&tracks[0]]
            .clips
            .contains_key(&placements[0]),
        "主总线拒绝后源片段必须原地不动"
    );
    assert_eq!(app.selected, source_row, "拒绝后高亮必须还原");
    assert!(
        app.log
            .iter()
            .any(|line| line.contains("跨轨移动被拒绝") && line.contains("主总线")),
        "必须响亮说明主总线拒绝，logs={:?}",
        app.log
    );
}
